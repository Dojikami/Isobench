//! One writer. Every state has a create-only snapshot pinned by SQLite.
//! A crash after publication can only attach the next legal transition.
use crate::{
    evidence,
    integrity::{Access, History},
    record::{Event, Failure, Record, Stage, valid_id},
};
use anyhow::{Context, Result, ensure};
#[cfg(test)]
use rusqlite::OptionalExtension;
use rusqlite::{Connection, TransactionBehavior::Immediate, params};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    time::Duration,
};
use wire::digest;

const SCHEMA: i64 = 9;

pub fn id() -> String {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("OS random");
    format!("{:032x}", u128::from_be_bytes(bytes))
}
pub struct Store {
    pub(crate) root: PathBuf,
    pub(super) history: crate::integrity::History,
    pub(crate) db: Connection,
    _lock: File,
}
impl Store {
    // A normal read-only SQLite open can still create WAL sidecars. Catalog
    // queries take a shared guard against our sole writer before using immutable
    // mode. Never ignore uncheckpointed data after a crash.
    pub fn catalog(root: &Path) -> Result<Self> {
        use rusqlite::OpenFlags;
        ensure!(
            fs::symlink_metadata(root.join("writer.lock"))?.is_file()
                && fs::symlink_metadata(root.join("controller.sqlite"))?.is_file(),
            "invalid installation"
        );
        let lock = File::open(root.join("writer.lock")).context("catalog not initialized")?;
        lock.try_lock_shared().context("catalog writer active")?;
        for name in ["controller.sqlite-wal", "controller.sqlite-journal"] {
            let path = root.join(name);
            ensure!(
                !path.try_exists()? || fs::metadata(path)?.len() == 0,
                "catalog requires writer recovery"
            );
        }
        let path = std::path::absolute(root.join("controller.sqlite"))?;
        let uri = path
            .to_str()
            .context("catalog path requires UTF-8")?
            .replace('%', "%25")
            .replace('?', "%3f")
            .replace('#', "%23");
        #[cfg(windows)]
        let uri = uri.replace('\\', "/");
        ensure!(!uri.starts_with("//"), "use a local catalog path");
        let db = Connection::open_with_flags(
            format!("file:{uri}?immutable=1"),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        )?;
        let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        ensure!(version == SCHEMA, "incompatible catalog");
        let root = root.canonicalize()?;
        let history = History::open(&db, &root, Access::Verify(&lock))
            .context("outcome_unknown: integrity check failed")?;
        Ok(Self {
            root,
            history,
            _lock: lock,
            db,
        })
    }
    pub fn open(root: &Path, write: bool) -> Result<Self> {
        if !write {
            return Self::catalog(root);
        }
        Self::writer(root, false)
    }
    pub fn finish_publication(root: &Path) -> Result<serde_json::Value> {
        let store = Self::writer(root, true)?;
        store.permit("administer", "*")?;
        Ok(store.history.status())
    }
    fn writer(root: &Path, finish: bool) -> Result<Self> {
        let path = root.join("controller.sqlite");
        let exists = path.try_exists()?;
        ensure!(!finish || exists, "no installation to verify");
        ensure!(
            exists == root.join("writer.lock").try_exists()?,
            "outcome_unknown: installation lock or database missing"
        );
        if exists {
            ensure!(
                fs::symlink_metadata(&path)?.is_file()
                    && fs::symlink_metadata(root.join("writer.lock"))?.is_file(),
                "invalid installation paths"
            );
        }
        let (db, lock) = {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(root)?;
            let lock = File::options()
                .read(true)
                .create_new(!exists)
                .truncate(false)
                .write(true)
                .open(root.join("writer.lock"))?;
            lock.try_lock()
                .context("another writer holds this installation")?;
            let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE;
            let db = if exists {
                Connection::open_with_flags(path, flags)?
            } else {
                Connection::open(path)?
            };
            (db, lock)
        };
        db.busy_timeout(Duration::from_secs(3))?;
        let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        ensure!(
            version == SCHEMA || (!exists && version == 0),
            "use a fresh 0.9 home. Historical stores need their pinned reader"
        );
        db.pragma_update(None, "foreign_keys", true)?;
        if !exists {
            db.pragma_update(None, "journal_mode", "WAL")?;
        }
        db.pragma_update(None, "synchronous", "FULL")?;
        let settings:(String,i64,bool)=db.query_row("SELECT journal_mode,synchronous,foreign_keys FROM pragma_journal_mode,pragma_synchronous,pragma_foreign_keys",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        ensure!(
            settings == ("wal".into(), 2, true),
            "required SQLite settings unavailable"
        );
        if version == 0 {
            db.execute_batch(include_str!("schema.sql"))?;
        }
        let root = root.canonicalize()?;
        let mut db = db;
        let access = if version == 0 {
            Access::Initialize(&lock)
        } else if finish {
            Access::Finish(&lock)
        } else {
            Access::Verify(&lock)
        };
        let mut history =
            History::open(&db, &root, access).context("outcome_unknown: integrity check failed")?;
        if version == 0 {
            let tx = db.transaction_with_behavior(Immediate)?;
            crate::governance::bootstrap(&tx, history.owner())?;
            history.commit(tx, "initialize")?;
        }
        Ok(Self {
            root,
            history,
            db,
            _lock: lock,
        })
    }
    pub fn snapshot(&self, path: &Path) -> Result<serde_json::Value> {
        self.permit_copy("backup", "*", path)?;
        // A full snapshot can disclose every record, including configuration,
        // protected answer inputs and earlier versions of each row.
        self.permit("administer", "*")?;
        self.permit("catalog_read", "*")?;
        self.permit("read", "*")?;
        self.permit("export", "*")?;
        let mut scope=self.db.prepare("SELECT id FROM experiments UNION SELECT id FROM runs WHERE id NOT IN (SELECT id FROM executions)")?;
        let targets = scope.query_map([], |row| row.get::<_, String>(0))?;
        for key in targets {
            let target = key?;
            self.permit("read", &target)?;
            self.permit("export", &target)?;
        }
        let mut opts = File::options();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.open(path)?;
        self.db.backup("main", path, None)?;
        file.sync_all()?;
        let copy = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        ensure!(
            copy.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == SCHEMA,
            "backup schema"
        );
        let history = History::open(&copy, &self.root, Access::Snapshot)?;
        ensure!(
            history.status() == self.history.status(),
            "backup divergence"
        );
        Ok(history.status())
    }
    fn path(&self, run: &str, n: usize) -> PathBuf {
        self.root
            .join("records")
            .join(run)
            .join(format!("{n}.json"))
    }
    pub fn list(&self) -> Result<Vec<serde_json::Value>> {
        let mut stmt = self
            .db
            .prepare("SELECT id,command,busy FROM runs ORDER BY rowid DESC")?;
        let rows=stmt.query_map([],|r|Ok(serde_json::json!({"run":r.get::<_,String>(0)?,"command":r.get::<_,String>(1)?,"unsettled":r.get::<_,bool>(2)?})))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
    #[cfg(test)]
    pub fn lookup(&self, command: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row("SELECT id FROM runs WHERE command=?", [command], |r| {
                r.get(0)
            })
            .optional()?)
    }
    pub fn load(&self, run: &str) -> Result<Record> {
        ensure!(valid_id(run), "invalid run id");
        let (command, n, sha, busy): (String, u32, String, bool) = self.db.query_row(
            "SELECT command,n,sha,busy FROM runs WHERE id=?",
            [run],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        let n = n as usize;
        ensure!(n <= 6, "invalid history length");
        let record: Record = evidence::checked(&self.path(run, n), &sha)?;
        ensure!(
            record.run == run
                && record.command == command
                && record.log.len() == n
                && record.verify()?.running() == busy,
            "database mismatch"
        );
        let mut prefix = record.clone();
        for idx in (0..=n).rev() {
            let pin: String = self.db.query_row(
                "SELECT sha FROM revisions WHERE run=? AND n=?",
                params![run, idx as i64],
                |r| r.get(0),
            )?;
            ensure!(
                pin == digest(&prefix)?
                    && evidence::bytes(&self.path(run, idx))? == serde_json::to_vec(&prefix)?,
                "history mismatch"
            );
            prefix.log.pop();
        }
        Ok(record)
    }
    pub fn create(&mut self, record: &Record) -> Result<()> {
        self.create_with_receipt(record, None)
    }
    pub fn create_with_receipt(
        &mut self,
        record: &Record,
        command_sha: Option<&str>,
    ) -> Result<()> {
        ensure!(record.verify()? == Stage::Pending, "expected pending work");
        let path = self.path(&record.run, 0);
        let sha = if path.try_exists()? {
            ensure!(
                evidence::bytes(&path)? == serde_json::to_vec(record)?,
                "initial snapshot mismatch"
            );
            digest(record)?
        } else {
            evidence::save(&path, record)?
        };
        let tx = self.db.transaction_with_behavior(Immediate)?;
        tx.execute(
            "INSERT INTO runs VALUES(?,?,0,?,0)",
            params![record.run, record.command, sha],
        )?;
        tx.execute(
            "INSERT INTO revisions VALUES(?,0,?)",
            params![record.run, sha],
        )?;
        if let Some(sha) = command_sha {
            crate::governance::authorize(&tx, &self.history, "start", "*")?;
            let result = serde_json::json!({"schema":"receipt/1","command_id":record.command,"fingerprint":sha,"references":{"run":record.run}});
            tx.execute(
                "INSERT INTO receipts VALUES(?,?,?,?)",
                params![
                    self.history.owner(),
                    record.command,
                    sha,
                    wire::commands::canonical(&result)?
                ],
            )?;
            tx.execute(
                "INSERT INTO receipt_access VALUES(?,?,?,?)",
                params![
                    self.history.owner(),
                    record.command,
                    self.history.actor(),
                    record.run
                ],
            )?;
        }
        self.history.commit(tx, "run.create")?;
        Ok(())
    }
    pub fn advance(&mut self, record: &mut Record, event: Event) -> Result<()> {
        let prev = digest(record)?;
        record.verify()?;
        if matches!(event, Event::Start { .. }) {
            ensure!(
                !self
                    .db
                    .query_row("SELECT EXISTS(SELECT 1 FROM runs WHERE busy=1)", [], |r| {
                        r.get::<_, bool>(0)
                    })?,
                "reconcile the outstanding operation first"
            );
        }
        record.log.push(event);
        let next = record.verify()?;
        let n = record.log.len();
        let path = self.path(&record.run, n);
        let sha = digest(record)?;
        let tx = self.db.transaction_with_behavior(Immediate)?;
        crate::experiment::execution::transition(&tx, record, self.history.actor())?;
        if let Some(Event::Start {
            role,
            operation,
            request_sha,
        }) = record.log.last()
        {
            crate::governance::issue(
                &tx,
                &self.history,
                &record.run,
                *role,
                operation,
                request_sha,
            )?;
        }
        if path.try_exists()? {
            ensure!(
                evidence::bytes(&path)? == serde_json::to_vec(record)?,
                "unreconciled snapshot"
            );
        } else {
            ensure!(evidence::save(&path, record)? == sha, "publication failed");
        }
        ensure!(
            tx.execute(
                "UPDATE runs SET n=?,sha=?,busy=? WHERE id=? AND n=? AND sha=?",
                params![
                    n as i64,
                    sha,
                    next.running(),
                    record.run,
                    n as i64 - 1,
                    prev
                ]
            )? == 1,
            "stale run"
        );
        tx.execute(
            "INSERT INTO revisions VALUES(?,?,?)",
            params![record.run, n as i64, sha],
        )?;
        self.history.commit(tx, "run.transition")?;
        Ok(())
    }
    pub fn recover(&mut self, record: &mut Record) -> Result<()> {
        let stage = record.verify()?;
        let path = self.path(&record.run, record.log.len() + 1);
        if !stage.running() {
            // This snapshot can only predate a start commit or cancellation.
            // No role could have been dispatched with an uncommitted start.
            if path.try_exists()? {
                let mut pending: Record = serde_json::from_slice(&evidence::bytes(&path)?)?;
                pending.verify()?;
                let event = pending.log.pop().context("empty pending transition")?;
                ensure!(
                    digest(&pending)? == digest(record)?,
                    "pending snapshot mismatch"
                );
                self.advance(record, event)?;
                if record.verify()?.running() {
                    self.advance(
                        record,
                        Event::Failure {
                            reason: Failure::Interrupted,
                        },
                    )?;
                }
            }
            return Ok(());
        }
        // No imports or external effects. A missing result stays interrupted.
        let event = if path.try_exists()? {
            let mut saved: Record = serde_json::from_slice(&evidence::bytes(&path)?)?;
            saved.verify()?;
            let event = saved.log.pop().context("missing event")?;
            ensure!(
                digest(&saved)? == digest(record)?,
                "recovery prefix mismatch"
            );
            event
        } else {
            Event::Failure {
                reason: Failure::Interrupted,
            }
        };
        self.advance(record, event)
    }
}

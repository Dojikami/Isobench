//! One writer. SQLite pins the cumulative method log. Store each event once.
use crate::{
    evidence,
    integrity::{Access, History},
    record::{Event, Failure, Record, Stage, valid_id},
};
use anyhow::{Context, Result, ensure};
use rusqlite::OptionalExtension;
use rusqlite::{Connection, TransactionBehavior::Immediate, params};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    time::Duration,
};
use wire::digest;

pub(crate) mod disclosure;
pub(crate) mod locks;
mod view;
pub(crate) use locks::{Live, RecoveryLocks, home_path};

const SCHEMA: i64 = 2100;

// Preserve historical row contents and identities. Replace the v901
// state guards and widen the assignment decision key in one transaction.
fn migrate(db: &Connection) -> Result<()> {
    let from = version(db)?;
    if from < 902 {
        db.execute_batch(include_str!("inference.sql"))?;
    }
    if from < 903 {
        db.execute_batch(include_str!("reconciliation.sql"))?;
    }
    if from < 904 {
        db.execute_batch(include_str!("agent.sql"))?;
    }
    if from < 905 {
        db.execute_batch(include_str!("tool.sql"))?;
    }
    if from < 906 {
        db.execute_batch(include_str!("runtime.sql"))?;
    }
    if from < 907 {
        db.execute_batch(include_str!("supervision.sql"))?;
    }
    if from < 908 {
        db.execute_batch(
            "ALTER TABLE supervisor_checkpoints RENAME TO old_heads;
     CREATE TABLE supervisor_checkpoints(
       operation TEXT PRIMARY KEY REFERENCES operations,
       seq INTEGER NOT NULL CHECK(seq BETWEEN 2 AND 200), head TEXT NOT NULL,
       requests INTEGER, calls INTEGER, revision INTEGER,
       CHECK((revision IS NULL AND requests IS NULL AND calls IS NULL AND seq IN (2,4))
           OR (revision>0 AND requests BETWEEN 0 AND 64 AND calls BETWEEN 0 AND 64))
     ) STRICT;
     INSERT INTO supervisor_checkpoints(operation,seq,head) SELECT * FROM old_heads;
     DROP TABLE old_heads;",
        )?;
        for (table, check) in [
            (
                "assignments",
                "NEW.state IN ('issued','active','closing','closed')",
            ),
            (
                "operations",
                "(NEW.state='running' AND NEW.reconciliation='pending') OR (NEW.state='unconfirmed' AND NEW.reconciliation='unresolved') OR (NEW.state IN ('completed','failed','timed_out','cancelled') AND NEW.reconciliation IN ('unresolved','resolved'))",
            ),
            (
                "planned_tasks",
                "NEW.disposition IN ('pending','produced','unattempted','blocked','unknown','cancelled')",
            ),
            (
                "evaluations",
                "NEW.outcome IS NULL OR NEW.outcome IN ('assessed','inconclusive','disputed','unverified')",
            ),
        ] {
            ensure!(
                !db.query_row(
                    &format!("SELECT EXISTS(SELECT 1 FROM {table} AS NEW WHERE NOT ({check}))"),
                    [],
                    |r| r.get::<_, bool>(0)
                )?,
                "invalid {table} state"
            );
            for event in ["INSERT", "UPDATE"] {
                db.execute_batch(&format!(
                    "DROP TRIGGER IF EXISTS validate_{table}_{event};
                CREATE TRIGGER validate_{table}_{event} BEFORE {event} ON {table}
                WHEN NOT ({check}) BEGIN SELECT RAISE(ABORT,'invalid {table} state'); END;"
                ))?;
            }
        }
    }
    if from < 1000 {
        db.execute_batch(include_str!("admission.sql"))?;
    }
    if from < 1100 {
        db.execute_batch(include_str!("concurrent.sql"))?;
    }
    if from < 1101 {
        db.execute_batch(
        "ALTER TABLE admissions ADD COLUMN instance_sha TEXT;
         CREATE UNIQUE INDEX admitted_instance ON admissions(instance_sha) WHERE instance_sha IS NOT NULL;"
    )?;
    }
    if from < 1200 {
        db.execute_batch(include_str!("preservation.sql"))?;
    }
    if from < 1300 {
        db.execute_batch(include_str!("evaluation.sql"))?;
    }
    if from < 1400 {
        db.execute_batch(include_str!("measurement.sql"))?;
    }
    if from < 1401 {
        db.execute_batch(include_str!("measurement_revision.sql"))?;
    }
    if from < 1700 {
        db.execute_batch(include_str!("replication.sql"))?;
        db.execute_batch(include_str!("analysis.sql"))?;
    }
    if from < 2000 {
        db.execute_batch(include_str!("organization.sql"))?;
    }
    if from < 2001 {
        db.execute_batch(include_str!("exchange.sql"))?;
    }
    db.execute_batch(include_str!("optimization.sql"))?;
    // Only the installation owner receives newly introduced actions.
    // Fresh installations receive all grants from governance::bootstrap.
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM actors WHERE id='local')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        for (since, action) in [(1400, "collect"), (1400, "qualify"), (1700, "analyze")] {
            if from < since {
                db.execute(
                    "INSERT INTO grants VALUES(?,1,'local','local',?,'*',NULL,0,NULL,NULL)",
                    params![id(), action],
                )?;
            }
        }
    }
    db.pragma_update(None, "user_version", SCHEMA)?;
    Ok(())
}

pub(super) fn current(db: &Connection) -> Result<bool> {
    Ok(version(db)? == SCHEMA)
}
pub(super) fn version(db: &Connection) -> Result<i64> {
    let v: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    ensure!(
        matches!(
            v,
            0 | 9 | 901
                ..=908
                    | 1000
                    | 1100
                    | 1101
                    | 1200
                    | 1300
                    | 1400
                    | 1401
                    | 1700
                    | 2000
                    | 2001
                    | SCHEMA
        ),
        "incompatible controller schema"
    );
    let mut present =
        db.prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name=?)")?;
    for (name, expected) in [
        ("validate_operations_INSERT", v >= 901),
        ("inference_calls", v >= 902),
        ("inference_evidence", (903..907).contains(&v)),
        ("agent_calls", v >= 904),
        ("tool_evidence", (905..907).contains(&v)),
        ("held_inference_resource", (906..=908).contains(&v)),
        ("balances", v >= 1000),
        ("running_role", v >= 1100),
        ("admitted_instance", v >= 1101),
        ("publications", v >= 1200),
        ("result_revisions", v >= 1300),
        ("observation_sources", v >= 1400),
        ("replications", v >= 1700),
        ("analysis_revisions", v >= 1700),
        ("analysis_inputs", v >= 1700),
        ("teams", v >= 2000),
        ("seats", v >= 2000),
        ("exchanges", v >= 2000),
        ("searches", v >= 2100),
        ("baseline_head", v >= 2100),
        ("search_trials", v >= 2100),
        ("measurement_dependencies", v >= 1700),
        ("held_position", v >= 1000),
        ("supervisor_checkpoints", v >= 907),
        ("effect_evidence", v >= 907),
    ] {
        ensure!(
            expected == present.query_row([name], |r| r.get::<_, bool>(0))?,
            "incompatible controller schema"
        );
    }
    if v >= 1400 {
        let revised:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('evaluation_qualifications') WHERE name='revision' AND pk=2)",[],|r|r.get(0))?;
        ensure!(revised == (v >= 1401), "incompatible controller schema");
    }
    Ok(v)
}

pub fn id() -> String {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("OS random");
    format!("{:032x}", u128::from_be_bytes(bytes))
}
pub(super) fn publication_lock(file: &File, shared: bool) -> Result<()> {
    let start = std::time::Instant::now();
    loop {
        let result = if shared {
            file.try_lock_shared()
        } else {
            file.try_lock()
        };
        match result {
            Ok(()) => return Ok(()),
            Err(std::fs::TryLockError::WouldBlock) if start.elapsed() < Duration::from_secs(3) => {
                std::thread::sleep(Duration::from_millis(2))
            }
            Err(e) => return Err(e).context("publication busy"),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Write<'a> {
    CreateOrOpen,
    Resident,
    Existing,
    Finish,
    Upgrade,
    MigrateLocks,
    Abandon(&'a str),
}

impl Write<'_> {
    fn transition(self) -> bool {
        matches!(self, Self::Upgrade | Self::MigrateLocks)
    }
}

// Run before an irreversible lock transition, and again inside the
// upgrade transaction. A busy installation still needs the old writer.
fn require_idle_for_upgrade(db: &Connection, version: i64) -> Result<()> {
    // Pending activities can require a pinned executable even between
    // operations, including a reassessment with no busy source run.
    let exists = |sql| db.query_row(sql, [], |r| r.get::<_, bool>(0));
    ensure!(
        !exists("SELECT EXISTS(SELECT 1 FROM runs WHERE busy)")?
            && !exists("SELECT EXISTS(SELECT 1 FROM operations WHERE state='running')")?
            && !exists(
                "SELECT EXISTS(SELECT 1 FROM executions WHERE state IN ('pending','running'))"
            )?
            && !exists(
                "SELECT EXISTS(SELECT 1 FROM evaluations v JOIN activities a ON a.id=v.activity
                       WHERE a.state IN ('pending','running','finalizing'))"
            )?
            && (version < 1200
                || !exists("SELECT EXISTS(SELECT 1 FROM publications WHERE state='pending')")?)
            // Retirement evidence is bound to the original executable even
            // after a workload completes. Preserve its ability to reconcile.
            && (version < 1700
                || !exists(
                    "SELECT EXISTS(SELECT 1 FROM reservations
                     WHERE kind='guest' AND released_by IS NULL)"
                )?),
        "reconcile with the pinned controller first"
    );
    Ok(())
}

/// One command borrows the resident writer or opens its own offline store.
/// Never carry representation or uncommitted audit links across requests.
#[derive(Default)]
pub struct Session<'a> {
    pub resident: Option<&'a mut Store>,
    pub local: Option<Store>,
}
impl Session<'_> {
    pub fn open(
        &mut self,
        actor: Option<&str>,
        init: impl FnOnce() -> Result<Store>,
    ) -> Result<&mut Store> {
        let db = if let Some(db) = self.resident.as_deref_mut() {
            db
        } else {
            self.local.insert(init()?)
        };
        db.history.represent(actor.unwrap_or("local"))?;
        Ok(db)
    }
}

pub struct Store {
    pub(crate) root: PathBuf,
    pub(super) history: crate::integrity::History,
    pub(crate) db: Connection,
    pub(crate) _lock: File,
    pub runtime: Option<crate::runtime::Runtime>,
}
impl Store {
    // No transaction or uncommitted decision crosses the service wait.
    // Reopen under the session lock and authenticate the entire new prefix
    // before allowing the caller to publish a result.
    pub fn wait_for_service<T>(&mut self, wait: impl FnOnce(&mut Store) -> T) -> Result<T> {
        ensure!(
            self.runtime.is_none(),
            "resident writer must retain its lock"
        );
        let actor = self.history.actor().to_owned();
        let head = self.history.status();
        self._lock.unlock()?;
        let result = wait(self);
        let start = std::time::Instant::now();
        loop {
            match Self::for_write(&self.root, false) {
                Ok(fresh) => {
                    let status = fresh.history.status();
                    ensure!(
                        head["installation"] == status["installation"]
                            && head["generation"] == status["generation"],
                        "installation changed"
                    );
                    *self = fresh.acting(Some(&actor))?;
                    return Ok(result);
                }
                Err(error)
                    if error.to_string().contains("another writer")
                        && start.elapsed() < Duration::from_secs(5) =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => return Err(error),
            }
        }
    }
    // A reader pins one WAL snapshot while publication is stable. It
    // releases the gate before serving queries and never owns the writer.
    pub fn catalog(root: &Path) -> Result<Self> {
        Self::reader(root, false)
    }
    pub fn inspect(root: &Path) -> Result<Self> {
        Self::reader(root, true)
    }
    fn reader(root: &Path, inspect: bool) -> Result<Self> {
        use rusqlite::OpenFlags;
        let root = home_path(root)?;
        ensure!(
            fs::symlink_metadata(root.join("writer.lock"))?.is_file()
                && fs::symlink_metadata(root.join("controller.sqlite"))?.is_file(),
            "invalid installation"
        );
        let lock = locks::reader(&root).context("catalog not initialized")?;
        ensure!(
            !root.join("recovery.pending").try_exists()?,
            "recovery pending"
        );
        for name in ["controller.sqlite-wal", "controller.sqlite-journal"] {
            let path = root.join(name);
            if path.try_exists()? {
                let meta = fs::symlink_metadata(path)?;
                ensure!(
                    meta.is_file()
                        && (meta.len() == 0 || (name.ends_with("-wal") && meta.len() >= 32)),
                    "catalog requires writer recovery"
                );
            }
        }
        let db = Connection::open_with_flags(
            root.join("controller.sqlite"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        db.busy_timeout(Duration::from_secs(3))?;
        db.execute_batch("PRAGMA query_only=ON; PRAGMA foreign_keys=ON; BEGIN")?;
        ensure!(version(&db)? != 0, "incompatible catalog");
        let history = History::open(
            &db,
            &root,
            if inspect {
                Access::Inspect(&lock)
            } else {
                Access::Verify(&lock)
            },
        )
        .context("outcome_unknown: integrity check failed")?;
        if inspect {
            lock.unlock()?;
        }
        Ok(Self {
            root,
            history,
            runtime: None,
            _lock: lock,
            db,
        })
    }
    #[cfg(test)]
    pub fn open(root: &Path, write: bool) -> Result<Self> {
        if !write {
            return Self::catalog(root);
        }
        Self::for_write(root, true)
    }
    pub fn resident(root: &Path) -> Result<Self> {
        Self::writer(root, Write::Resident)
    }
    pub fn for_write(root: &Path, create: bool) -> Result<Self> {
        Self::writer(
            root,
            if create {
                Write::CreateOrOpen
            } else {
                Write::Existing
            },
        )
    }
    pub fn finish_publication(root: &Path) -> Result<serde_json::Value> {
        let store = Self::writer(root, Write::Finish)?;
        store.permit("administer", "*")?;
        Ok(store.history.status())
    }
    pub fn upgrade(root: &Path) -> Result<serde_json::Value> {
        let store = Self::writer(root, Write::Upgrade)?;
        Ok(store.history.status())
    }
    pub fn migrate_locks(root: &Path) -> Result<serde_json::Value> {
        let store = Self::writer(root, Write::MigrateLocks)?;
        Ok(store.history.status())
    }
    pub fn abandon(root: &Path, digest: &str) -> Result<serde_json::Value> {
        let store = Self::writer(root, Write::Abandon(digest))?;
        Ok(store.history.status())
    }
    // Retain the SQLite writer reservation until both ownership barriers
    // are durable. No maintenance exception can waive history verification.
    fn transition_preflight(
        root: &Path,
        gate: &File,
        mode: Write<'_>,
        legacy: bool,
    ) -> Result<Self> {
        let db = Connection::open_with_flags(
            root.join("controller.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL; BEGIN IMMEDIATE")?;
        let version = version(&db)?;
        // A pre-transition 1401 store still requires the explicit ownership
        // handover before any schema change. Both steps are restartable.
        ensure!(
            match mode {
                Write::Upgrade => (1..SCHEMA).contains(&version) && !(legacy && version == 1401),
                Write::MigrateLocks => matches!(version, 1401 | SCHEMA),
                _ => false,
            },
            "expected earlier schema for integrity --upgrade or integrity --migrate-locks first for legacy schema 1401"
        );
        crate::recovery::check_database(&db)?;
        let access = if legacy {
            Access::Transition(gate)
        } else {
            Access::Verify(gate)
        };
        let history =
            History::open(&db, root, access).context("outcome_unknown: integrity check failed")?;
        let store = Self {
            root: root.into(),
            history,
            db,
            runtime: None,
            _lock: gate.try_clone()?,
        };
        require_idle_for_upgrade(&store.db, version)?;
        let mut standalone = store
            .db
            .prepare("SELECT id FROM runs WHERE id NOT IN (SELECT id FROM executions)")?;
        for run in standalone.query_map([], |row| row.get::<_, String>(0))? {
            ensure!(
                store.load(&run?)?.verify()?.next().is_none(),
                "reconcile with the pinned controller first"
            );
        }
        drop(standalone);
        crate::governance::decide(
            &store.db,
            &store.history,
            "local",
            "administer",
            "*",
            serde_json::json!({"transition":locks::PROTOCOL,"schema":version}),
        )?
        .require()?;
        Ok(store)
    }
    fn writer(root: &Path, mode: Write<'_>) -> Result<Self> {
        let maintenance = mode.transition() || matches!(mode, Write::Finish | Write::Abandon(_));
        let path = root.join("controller.sqlite");
        let exists = path.try_exists()?;
        ensure!(
            matches!(mode, Write::CreateOrOpen | Write::Resident) || exists,
            "installation_not_found"
        );
        ensure!(
            exists == root.join("writer.lock").try_exists()?,
            "outcome_unknown: installation lock or database missing"
        );
        if !exists {
            locks::create_parents(root)?;
        }
        let root = home_path(root)?;
        let path = root.join("controller.sqlite");
        if exists {
            ensure!(
                fs::symlink_metadata(&path)?.is_file(),
                "invalid installation paths"
            );
        }
        let activation = locks::writer(&root, !exists, mode, maintenance)?;
        let db = if exists {
            Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?
        } else {
            Connection::open(path)?
        };
        db.busy_timeout(Duration::from_secs(3))?;
        let version = version(&db)?;
        // version() has already checked the supported versions and tables.
        let earlier = (1..SCHEMA).contains(&version);
        ensure!(
            (!exists && version == 0) || version == SCHEMA || (maintenance && earlier),
            "schema {version} requires integrity --upgrade before writes"
        );
        ensure!(
            mode != Write::Upgrade || earlier,
            "expected earlier schema for integrity --upgrade"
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
        let mut db = db;
        let lock = &activation.gate;
        let access = if mode == Write::Resident {
            Access::Resident(lock, version == 0)
        } else if version == 0 {
            Access::Initialize(lock)
        } else if let Write::Abandon(digest) = mode {
            Access::Abandon(lock, digest)
        } else if mode == Write::Finish {
            Access::Finish(lock)
        } else {
            Access::Verify(lock)
        };
        let mut history =
            History::open(&db, &root, access).context("outcome_unknown: integrity check failed")?;
        let (live, writer) = activation.live()?;
        history.live = Some(live);
        if version == 0 {
            let tx = db.transaction_with_behavior(Immediate)?;
            migrate(&tx)?;
            crate::governance::bootstrap(&tx, history.owner())?;
            // Never backfill the coverage marker on an existing installation.
            history.commit(tx, disclosure::INITIALIZE)?;
        } else if mode == Write::Upgrade {
            fs::create_dir_all(history.witnesses())?;
            let tx = db.transaction_with_behavior(Immediate)?;
            crate::governance::authorize(&tx, &history, "administer", "*")?;
            require_idle_for_upgrade(&tx, version)?;
            migrate(&tx)?;
            history.commit(tx, &format!("schema.upgrade {version} {SCHEMA}"))?;
        } else if let Write::Abandon(digest) = mode {
            history.abandon(db.transaction_with_behavior(Immediate)?, digest)?;
        }
        Ok(Self {
            root,
            history,
            db,
            runtime: None,
            _lock: writer,
        })
    }
    pub fn snapshot(&self, path: &Path) -> Result<serde_json::Value> {
        self.permit_backup(path)?;
        self.snapshot_file(path)
    }
    pub(crate) fn permit_backup(&self, path: &Path) -> Result<()> {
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
        Ok(())
    }
    fn snapshot_file(&self, path: &Path) -> Result<serde_json::Value> {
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
        ensure!(version(&copy)? == version(&self.db)?, "backup schema");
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
            .prepare("SELECT id,command,busy FROM runs UNION ALL SELECT id,origin,0 FROM executions WHERE id NOT IN (SELECT id FROM runs)")?;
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
    fn event_path(&self, run: &str, n: usize, sha: &str) -> PathBuf {
        let path = self.path(run, n);
        // Only a result for an already committed operation may be picked up
        // after interruption. An uncommitted start or cancellation is inert.
        if n % 2 == 1 {
            path.with_file_name(format!("{n}-{sha}.json"))
        } else {
            path
        }
    }
    fn initial(&self, run: &str, command: &str) -> Result<Record> {
        let row = self.db.query_row(
            "SELECT p.frozen,b.combination,b.repetition,x.origin FROM executions x
             JOIN planned_runs b ON b.id=x.planned JOIN plans p ON p.experiment=b.experiment AND p.revision=b.revision
             WHERE x.id=?", [run], |r| Ok((r.get::<_,Vec<u8>>(0)?, r.get::<_,u16>(1)?,r.get::<_,u16>(2)?,r.get::<_,String>(3)?))
        ).optional()?;
        if let Some((data, c, n, origin)) = row {
            ensure!(origin == command, "origin mismatch");
            let definition =
                wire::decode::<crate::record::Definition>(&data)?.at(c.into(), n.into())?;
            Ok(Record {
                review: None,
                schema: "record/3".into(),
                run: run.into(),
                command: command.into(),
                fingerprint: digest(&definition)?,
                definition,
                log: vec![],
            })
        } else {
            Ok(serde_json::from_slice(&evidence::bytes(
                &self.path(run, 0),
            )?)?)
        }
    }
    pub fn load(&self, run: &str) -> Result<Record> {
        ensure!(valid_id(run), "invalid run id");
        let (command, n, sha, busy): (String, u32, String, bool) = self.db.query_row(
            "SELECT command,n,sha,busy FROM runs WHERE id=?",
            [run],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        ensure!(n <= 6, "invalid history length");
        let mut record = self.initial(run, &command)?;
        let base = self.path(run, 0);
        if base.try_exists()? {
            ensure!(
                evidence::bytes(&base)? == serde_json::to_vec(&record)?,
                "history mismatch"
            );
        }
        let mut pins = self
            .db
            .prepare("SELECT n,sha FROM revisions WHERE run=? ORDER BY n")?;
        let mut rows = pins.query([run])?;
        for idx in 0..=n as usize {
            let row = rows.next()?.context("missing revision")?;
            let pin: String = row.get(1)?;
            ensure!(
                row.get::<_, u32>(0)? as usize == idx && crate::catalog::sha(&pin),
                "invalid revision"
            );
            if idx == 0 {
                ensure!(
                    record.run == run && record.command == command && record.log.is_empty(),
                    "database mismatch"
                );
            } else {
                let path = self
                    .event_path(run, idx, &pin)
                    .with_file_name(format!("{idx}-{pin}.json"));
                let old = self.path(run, idx);
                let bytes = evidence::bytes(if !path.try_exists()? { &old } else { &path })?;
                if bytes.starts_with(br#"{"schema":"record/3","#) {
                    // Read historical cumulative snapshots without rewriting them.
                    let mut prior: Record = serde_json::from_slice(&bytes)?;
                    let event = prior.log.pop().context("empty snapshot")?;
                    ensure!(
                        digest(&prior)? == digest(&record)? && wire::hash(&bytes) == pin,
                        "history mismatch"
                    );
                    record.log.push(event);
                } else {
                    let event: Event = serde_json::from_slice(&bytes)?;
                    ensure!(bytes == serde_json::to_vec(&event)?, "noncanonical event");
                    record.log.push(event);
                }
            }
            ensure!(digest(&record)? == pin, "history mismatch");
        }
        ensure!(
            rows.next()?.is_none() && digest(&record)? == sha && record.verify()?.running() == busy,
            "database mismatch"
        );
        Ok(record)
    }
    pub fn load_review(&self, id: &str) -> Result<Record> {
        ensure!(valid_id(id), "invalid evaluation");
        let (run, data): (String, Vec<u8>) = self.db.query_row(
            "SELECT source_run,policy FROM evaluations WHERE id=? AND predecessor IS NOT NULL",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let mut record = self.load(&run)?;
        record.log.truncate(2);
        let review: crate::evaluation::Review = wire::decode(&data)?;
        ensure!(review.id == id, "evaluation mismatch");
        record.review = Some(review);
        let mut stmt = self
            .db
            .prepare("SELECT n,sha FROM evaluation_events WHERE evaluation=? ORDER BY n")?;
        let mut rows = stmt.query([id])?;
        while let Some(row) = rows.next()? {
            let n = row.get::<_, u32>(0)? as usize;
            let sha: String = row.get(1)?;
            ensure!(
                n == record.log.len() + 1 && crate::catalog::sha(&sha),
                "evaluation history mismatch"
            );
            let path = self.path(id, n).with_file_name(format!("{n}-{sha}.json"));
            let bytes = evidence::bytes(&if path.try_exists()? {
                path
            } else {
                self.path(id, n)
            })?;
            let event: Event = wire::decode(&bytes)?;
            ensure!(
                serde_json::to_vec(&event)? == bytes,
                "noncanonical evaluation event"
            );
            record.log.push(event);
            ensure!(digest(&record)? == sha, "evaluation history mismatch");
        }
        record.verify()?;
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
        let sha = if self.run_scope(&record.run)? == record.run {
            evidence::save(&self.path(&record.run, 0), record)?
        } else {
            ensure!(
                digest(&self.initial(&record.run, &record.command)?)? == digest(record)?,
                "plan mismatch"
            );
            digest(record)?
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
            crate::governance::authorize_start(
                &tx,
                &self.history,
                "start.plan",
                &record.fingerprint,
                &record.definition,
            )?;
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
        self.advance_bound(record, event, None, None)
    }
    pub fn advance_bound(
        &mut self,
        record: &mut Record,
        event: Event,
        installation: Option<&crate::installation::Installation>,
        report: Option<(&str, crate::inference::supervisor::Checkpoint)>,
    ) -> Result<()> {
        let prepared = self.prepare_event(record, event)?;
        let tx = self.db.transaction_with_behavior(Immediate)?;
        if let Some((op, head)) = report {
            head.commit(&tx, op)?;
        }
        Self::stage(&tx, &self.history, record, prepared, installation)?;
        self.history.commit(tx, "run.transition")
    }
    pub fn prepare_event(&self, record: &mut Record, mut event: Event) -> Result<PreparedEvent> {
        crate::preservation::prepare(&self.db, record, &mut event)?;
        let prev = digest(record)?;
        record.verify()?;
        if matches!(event, Event::Start { .. }) {
            ensure!(
                !self.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM runs WHERE busy=1 AND
                    (id=?1 OR ?2 OR NOT EXISTS(SELECT 1 FROM executions WHERE id=?1)
                    OR NOT EXISTS(SELECT 1 FROM executions WHERE id=runs.id)))
                    OR EXISTS(SELECT 1 FROM operations WHERE state='running' AND
                       (run=?1 OR ?2 OR NOT EXISTS(SELECT 1 FROM executions WHERE id=?1)))",
                    params![record.run, self.runtime.is_none()],
                    |r| { r.get::<_, bool>(0) }
                )?,
                "reconcile the outstanding operation first"
            );
        }
        let cancel = matches!(
            event,
            Event::Failure {
                reason: Failure::Cancelled
            }
        );
        record.log.push(event);
        let next = record.verify()?;
        let n = record.log.len();
        let sha = digest(record)?;
        let mut path = self.event_path(record.stream(), n, &sha);
        // An uncommitted cancellation must not become a recoverable result.
        if cancel {
            path.set_file_name(format!("{n}-{sha}.json"));
        }
        Ok(PreparedEvent {
            prev,
            sha,
            path,
            next,
        })
    }
    pub fn stage(
        tx: &rusqlite::Transaction<'_>,
        history: &History,
        record: &Record,
        prepared: PreparedEvent,
        installation: Option<&crate::installation::Installation>,
    ) -> Result<()> {
        let PreparedEvent {
            prev,
            sha,
            path,
            next,
        } = prepared;
        let n = record.log.len();
        let ceased = if record.definition.pins.tool.is_some() && record.log.len() == 2 {
            crate::inference::agent::settle_batch(tx, history, record)?
        } else {
            false
        };
        crate::experiment::execution::transition(
            tx,
            record,
            history.actor(),
            ceased,
            installation,
        )?;
        if let Some(Event::Start {
            role,
            operation,
            request_sha,
            ..
        }) = record.log.last()
        {
            crate::governance::issue(tx, history, &record.run, *role, operation, request_sha)?;
        }
        let bytes = serde_json::to_vec(record.log.last().context("missing event")?)?;
        if path.try_exists()? {
            ensure!(evidence::bytes(&path)? == bytes, "unreconciled event");
        } else {
            evidence::publish(&path, &bytes)?;
        }
        if let Some(review) = &record.review {
            ensure!(tx.execute("INSERT INTO evaluation_events SELECT ?1,?2,?3 WHERE
                (?2=3 OR EXISTS(SELECT 1 FROM evaluation_events WHERE evaluation=?1 AND n=?2-1 AND sha=?4))",
                params![review.id,n as i64,sha,prev])?==1,"stale evaluation");
            return Ok(());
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
        Ok(())
    }
    pub fn staged_result(&self, record: &Record) -> Result<Option<Event>> {
        let path = self.path(record.stream(), record.log.len() + 1);
        if path.try_exists()? {
            Ok(Some(wire::decode(&evidence::bytes(&path)?)?))
        } else {
            Ok(None)
        }
    }
    pub fn recover(&mut self, record: &mut Record) -> Result<()> {
        if !record.verify()?.running() {
            return Ok(());
        }
        let event = self.staged_result(record)?.unwrap_or(Event::Failure {
            reason: Failure::Interrupted,
        });
        self.advance(record, event)
    }
}
pub struct PreparedEvent {
    prev: String,
    sha: String,
    path: PathBuf,
    next: Stage,
}

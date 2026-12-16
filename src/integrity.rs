//! Transaction history for a single private controller. Replay compares both
//! sides of each change and the final database, including receipt and plan bytes.
use crate::{evidence, identity::Caller, storage::id};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, Transaction, params, types::ValueRef};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
use wire::{commands::canonical, hash};

type Index = BTreeMap<String, String>;
const MAX_ENTRY: usize = 64 * 1024 * 1024;

pub enum Access<'a> {
    Initialize(&'a fs::File),
    Verify(&'a fs::File),
    Finish(&'a fs::File),
    Snapshot,
}

#[derive(Clone, Copy, PartialEq)]
enum Publication {
    Pending,
    Archived,
    Checkpointed,
}

// Test subprocesses exit without destructors to leave the actual committed WAL.
#[cfg(test)]
fn interrupt(point: &str) {
    if std::env::var("ISOBENCH_TEST_STOP").as_deref() == Ok(point) {
        std::process::exit(73);
    }
}
#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Binding {
    schema: String,
    installation: String,
    generation: String,
    owner: String,
    location: String,
    checkpoint_store: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    key: String,
    before: Option<String>,
    after: Option<String>,
    row: Option<Value>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    schema: String,
    installation: String,
    generation: String,
    sequence: String,
    previous: String,
    caller: String,
    actor: String,
    authority: Option<String>,
    decision: String,
    changes: Vec<Change>,
}
pub struct History {
    actor: String,
    authority: std::cell::RefCell<Option<String>>,
    binding: Binding,
    guard: PathBuf,
    archive: PathBuf,
    seq: i64,
    head: String,
    index: Index,
}

fn fingerprint(v: &Value) -> Result<String> {
    Ok(hash(&canonical(v)?))
}

// Only application tables and the schema itself participate. Binary data
// is hex encoded, SQLite integer fields use exact decimal strings.
fn snapshot(db: &Connection, prior: &Index) -> Result<(Index, Vec<Change>)> {
    use std::fmt::Write;
    let mut schema=db.prepare("SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name!='history' ORDER BY name")?;
    let mut tables = schema
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    tables.push("sqlite_schema".into());
    let mut next = Index::new();
    let mut changes = vec![];
    for table in tables {
        ensure!(
            table
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_'),
            "unexpected schema"
        );
        let pk = if table == "sqlite_schema" {
            vec!["type".to_owned(), "name".to_owned()]
        } else {
            let mut s =
                db.prepare("SELECT name FROM pragma_table_info(?) WHERE pk>0 ORDER BY pk")?;
            s.query_map([&table], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        ensure!(!pk.is_empty(), "table missing key");
        let mut s = db.prepare(&format!("SELECT * FROM \"{table}\" ORDER BY rowid"))?;
        let names: Vec<String> = s.column_names().into_iter().map(String::from).collect();
        let mut rows = s.query([])?;
        while let Some(r) = rows.next()? {
            let mut row = serde_json::Map::new();
            for (i, name) in names.iter().enumerate() {
                if table == "sqlite_schema" && name == "rootpage" {
                    continue;
                }
                let v = match r.get_ref(i)? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(n) => json!(n.to_string()),
                    ValueRef::Text(t) => json!(std::str::from_utf8(t)?),
                    ValueRef::Blob(b) => {
                        let mut hex = String::with_capacity(2 * b.len());
                        for x in b {
                            write!(&mut hex, "{x:02x}")?;
                        }
                        json!({"hex":hex})
                    }
                    ValueRef::Real(_) => bail!("inexact recovery value"),
                };
                row.insert(name.clone(), v);
            }
            let key =
                serde_json::to_string(&(&table, pk.iter().map(|k| &row[k]).collect::<Vec<_>>()))?;
            let row = Value::Object(row);
            let sha = fingerprint(&row)?;
            if prior.get(&key) != Some(&sha) {
                changes.push(Change {
                    key: key.clone(),
                    before: prior.get(&key).cloned(),
                    after: Some(sha.clone()),
                    row: Some(row),
                });
            }
            ensure!(next.insert(key, sha).is_none(), "duplicate row identity");
        }
    }
    for (k, sha) in prior {
        if !next.contains_key(k) {
            changes.push(Change {
                key: k.clone(),
                before: Some(sha.clone()),
                after: None,
                row: None,
            });
        }
    }
    Ok((next, changes))
}

// Write once even when the independently administered directory allows
// creation but denies rename or replacement. Readers reject incomplete tails.
fn checkpoint(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut file = fs::File::options()
        .create_new(true)
        .write(true)
        .open(path)?;
    file.write_all(data)?;
    let mut permissions = file.metadata()?.permissions();
    permissions.set_readonly(true);
    file.set_permissions(permissions)?;
    file.sync_all()?;
    #[cfg(unix)]
    fs::File::open(path.parent().context("missing checkpoint directory")?)?.sync_all()?;
    Ok(())
}
impl History {
    pub fn actor(&self) -> &str {
        &self.actor
    }
    pub fn represent(&mut self, actor: &str) -> Result<()> {
        ensure!(wire::id(actor), "invalid_actor");
        self.actor = actor.to_owned();
        self.authority.replace(None);
        Ok(())
    }
    pub fn next_revision(&self) -> i64 {
        self.seq + 1
    }
    pub fn access(&self, decision: &Value) -> Result<String> {
        let bytes = canonical(&json!({"schema":"access/1","nonce":id(),
            "source":self.owner(),"destination":self.binding.installation,
            "generation":self.binding.generation,"head":self.head,"decision":decision}))?;
        let sha = hash(&bytes);
        let path = self.guard.join("access").join(format!("{sha}.json"));
        checkpoint(&path, &bytes).context("access_audit_unavailable")?;
        verify_protected(&path, &bytes)?;
        if decision["actor"] == self.actor && decision["context"]["phase"] != "reassessment" {
            self.authority.replace(Some(sha.clone()));
        }
        Ok(sha)
    }
    pub fn read_access(&self, sha: &str) -> Result<Value> {
        ensure!(
            sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
            "bad audit id"
        );
        let path = self.guard.join("access").join(format!("{sha}.json"));
        let bytes = evidence::bytes(&path)?;
        ensure!(
            hash(&bytes) == sha && path.metadata()?.permissions().readonly(),
            "access audit mismatch"
        );
        let log: Value = wire::decode(&bytes)?;
        ensure!(
            log["source"] == self.owner()
                && log["destination"] == self.binding.installation
                && log["generation"] == self.binding.generation,
            "access binding mismatch"
        );
        Ok(log)
    }
    pub fn access_ids(&self) -> Result<Vec<String>> {
        fs::read_dir(self.guard.join("access"))?
            .map(|item| {
                let name = item?
                    .file_name()
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("invalid audit file"))?;
                Ok(name
                    .strip_suffix(".json")
                    .context("invalid audit file")?
                    .to_owned())
            })
            .collect()
    }
    fn verify_lock(&self, mut file: &fs::File, fresh: bool) -> Result<()> {
        use std::io::{Read, Seek, Write};
        let expected = canonical(&serde_json::to_value(&self.binding)?)?;
        if fresh {
            file.write_all(&expected)?;
            file.sync_all()?;
            file.rewind()?;
        }
        let mut bytes = vec![];
        file.take(4096).read_to_end(&mut bytes)?;
        ensure!(
            bytes == expected,
            "outcome_unknown: installation lock mismatch"
        );
        Ok(())
    }
    pub fn owner(&self) -> &str {
        &self.binding.owner
    }
    pub fn status(&self) -> Value {
        self.checkpoint_for(self.seq, &self.head)
    }
    fn checkpoint_for(&self, seq: i64, digest: &str) -> Value {
        json!({"schema":"checkpoint/1","installation":self.binding.installation,
        "generation":self.binding.generation,"sequence":seq.to_string(),"digest":digest})
    }

    pub fn open(db: &Connection, root: &Path, access: Access<'_>) -> Result<Self> {
        let fresh = matches!(access, Access::Initialize(_));
        let caller = Caller::current()?;
        let location = hash(root.to_str().context("non UTF-8 home")?.as_bytes());
        let guard = std::env::var_os("ISOBENCH_CHECKPOINTS")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("checkpoints"));
        let archive = root.join("recovery");
        let binding_file = guard.join("owner.json");
        if fresh {
            ensure!(
                !archive.exists() && !binding_file.exists(),
                "outcome_unknown: existing installation"
            );
            fs::create_dir_all(&guard)?;
            fs::create_dir(&archive)?;
            let b = Binding {
                schema: "owner/3".into(),
                installation: id(),
                generation: "1".into(),
                owner: caller.id().into(),
                location: location.clone(),
                checkpoint_store: hash(
                    guard
                        .canonicalize()?
                        .to_str()
                        .context("invalid checkpoint path")?
                        .as_bytes(),
                ),
            };
            ensure!(
                fs::symlink_metadata(&guard)?.is_dir() && fs::read_dir(&guard)?.next().is_none(),
                "checkpoint directory must be empty"
            );
            checkpoint(&binding_file, &canonical(&serde_json::to_value(b)?)?)?;
            fs::create_dir(guard.join("access"))?;
        }
        ensure!(
            fs::symlink_metadata(&guard)?.is_dir() && fs::symlink_metadata(&archive)?.is_dir(),
            "invalid integrity store"
        );
        ensure!(
            binding_file.metadata()?.permissions().readonly(),
            "unprotected owner record"
        );
        let binding: Binding = wire::decode(&evidence::bytes(&binding_file)?)?;
        ensure!(
            binding.schema == "owner/3"
                && fs::symlink_metadata(guard.join("access"))?.is_dir()
                && binding.owner == caller.id()
                && binding.location == location
                && binding.checkpoint_store
                    == hash(
                        guard
                            .canonicalize()?
                            .to_str()
                            .context("invalid checkpoint path")?
                            .as_bytes()
                    )
                && binding.generation == "1",
            "owner or installation mismatch"
        );
        let head = hash(&canonical(&serde_json::to_value(&binding)?)?);
        let mut h = Self {
            actor: "local".into(),
            authority: Default::default(),
            binding,
            guard,
            archive,
            seq: 0,
            head,
            index: Index::new(),
        };
        match access {
            Access::Initialize(f) | Access::Verify(f) | Access::Finish(f) => {
                h.verify_lock(f, fresh)?
            }
            Access::Snapshot => (),
        }
        if fresh {
            return Ok(h);
        }
        let pending = h.archive.join("publishing");
        let marker = if present(&pending)? {
            ensure!(
                matches!(access, Access::Finish(_)),
                "publication unfinished"
            );
            Some(evidence::bytes(&pending)?)
        } else {
            None
        };
        let last: i64 =
            db.query_row("SELECT COALESCE(max(seq),0) FROM history", [], |r| r.get(0))?;
        ensure!(last > 0, "missing history");
        let mut tail = None;
        let mut stmt =
            db.prepare("SELECT seq,entry,sha,length(entry) FROM history ORDER BY seq")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let seq = r.get::<_, i64>(0)?;
            ensure!(
                r.get::<_, i64>(3)? <= MAX_ENTRY as i64,
                "oversized recovery entry"
            );
            let bytes: Vec<u8> = r.get(1)?;
            let sha: String = r.get(2)?;
            ensure!(seq == h.seq + 1 && hash(&bytes) == sha, "history gap");
            let entry: Entry = serde_json::from_slice(&bytes)?;
            ensure!(
                entry.schema == "recovery/2"
                    && entry.sequence == seq.to_string()
                    && entry.previous == h.head
                    && entry.installation == h.binding.installation
                    && entry.generation == h.binding.generation
                    && entry.caller == h.owner()
                    && wire::id(&entry.actor),
                "audit mismatch"
            );
            if let Some(ref sha) = entry.authority {
                ensure!(
                    h.read_access(sha)?["decision"]["actor"] == entry.actor,
                    "authority mismatch"
                );
            }
            for c in entry.changes {
                ensure!(
                    h.index.get(&c.key) == c.before.as_ref()
                        && c.row.as_ref().map(fingerprint).transpose()? == c.after,
                    "invalid recovery delta"
                );
                if let Some(after) = c.after {
                    h.index.insert(c.key, after);
                } else {
                    h.index.remove(&c.key);
                }
            }
            h.seq = seq;
            h.head = sha;
            let expected = canonical(&h.status())?;
            verify_protected(&h.intent(seq), &expected)?;
            let (path, witness) = h.paths();
            let stage = match (present(&path)?, present(&witness)?) {
                (false, false) => Publication::Pending,
                (false, true) => bail!("checkpoint without archive"),
                (true, false) => Publication::Archived,
                (true, true) => Publication::Checkpointed,
            };
            if seq == last
                && let Some(marker) = &marker
            {
                ensure!(*marker == expected, "publication marker mismatch");
                tail = Some((bytes, stage));
            } else {
                ensure!(
                    stage == Publication::Checkpointed,
                    "missing confirmed publication"
                );
                verify_archive(&path, &bytes)?;
                verify_protected(&witness, &expected)?;
            }
        }
        ensure!(h.seq == last, "incomplete history");
        ensure!(
            snapshot(db, &h.index)?.1.is_empty(),
            "database differs from verified history"
        );
        // Each path used to issue or reassess work and both parts of an
        // external review must retain the original protected decision.
        let mut audit = db.prepare(
            "SELECT decision,actor FROM assignment_authority
            UNION SELECT decision,actor FROM call_reviews
            UNION SELECT execution_decision,actor FROM call_reviews",
        )?;
        let mut referenced = audit.query([])?;
        while let Some(row) = referenced.next()? {
            ensure!(
                h.read_access(&row.get::<_, String>(0)?)?["decision"]["actor"]
                    == row.get::<_, String>(1)?,
                "authority reference mismatch"
            );
        }
        // Check for extra objects (including a later intent or checkpoint) before
        // writing anything. A valid prefix alone cannot authorize a repair.
        if let Some((bytes, stage)) = tail {
            h.inventory(Some(stage))?;
            crate::governance::authorize(db, &h, "administer", "*")?;
            h.publish(&bytes, stage)?;
        }
        h.inventory(None)?;
        Ok(h)
    }
    fn inventory(&self, pending: Option<Publication>) -> Result<()> {
        let n = self.seq as usize;
        // Owner and access directory, one intent and one checkpoint per sequence. Only the
        // unfinished tail can have a marker and lack either publication.
        let (guard, archive) = match pending {
            None => (2 * n + 1, n),
            Some(Publication::Pending) => (2 * n, n),
            Some(Publication::Archived) => (2 * n, n + 1),
            Some(Publication::Checkpointed) => (2 * n + 1, n + 1),
        };
        ensure!(
            count(&self.guard)? == guard + 1 && count(&self.archive)? == archive,
            "uncovered history"
        );
        Ok(())
    }
    fn intent(&self, seq: i64) -> PathBuf {
        self.guard.join(format!("{seq:020}.intent"))
    }
    fn paths(&self) -> (PathBuf, PathBuf) {
        let name = format!("{:020}.json", self.seq);
        (self.archive.join(&name), self.guard.join(name))
    }
    fn publish(&self, bytes: &[u8], stage: Publication) -> Result<()> {
        let (path, witness) = self.paths();
        let expected = canonical(&self.status())?;
        verify_protected(&self.intent(self.seq), &expected)?;
        let pending = self.archive.join("publishing");
        ensure!(
            evidence::bytes(&pending)? == expected,
            "publication marker mismatch"
        );
        if stage == Publication::Pending {
            evidence::publish_large(&path, bytes)?;
        }
        verify_archive(&path, bytes)?;
        #[cfg(test)]
        interrupt("after_archive");
        if stage != Publication::Checkpointed {
            self::checkpoint(&witness, &expected)?;
        }
        verify_protected(&witness, &expected)?;
        #[cfg(test)]
        interrupt("after_checkpoint");
        fs::remove_file(pending)?;
        #[cfg(unix)]
        fs::File::open(&self.archive)?.sync_all()?;
        #[cfg(test)]
        interrupt("before_reply");
        Ok(())
    }
    pub fn commit(&mut self, tx: Transaction<'_>, decision: &str) -> Result<()> {
        let (next, changes) = snapshot(&tx, &self.index)?;
        let seq = self.seq + 1;
        let entry = Entry {
            schema: "recovery/2".into(),
            installation: self.binding.installation.clone(),
            generation: self.binding.generation.clone(),
            sequence: seq.to_string(),
            previous: self.head.clone(),
            caller: self.owner().into(),
            actor: self.actor.clone(),
            authority: self.authority.borrow().clone(),
            decision: decision.into(),
            changes,
        };
        let bytes = canonical(&serde_json::to_value(entry)?)?;
        ensure!(bytes.len() <= MAX_ENTRY, "recovery batch too large");
        let sha = hash(&bytes);
        tx.execute(
            "INSERT INTO history VALUES(?,?,?)",
            params![seq, bytes, sha],
        )?;
        #[cfg(test)]
        interrupt("before_intent");
        // A create-only pin in the independent store authenticates the exact
        // candidate. Neither this intent nor the local marker proves commit.
        let expected = canonical(&self.checkpoint_for(seq, &sha))?;
        let finish = || -> Result<()> {
            let pin = self.intent(seq);
            checkpoint(&pin, &expected)?;
            verify_protected(&pin, &expected)?;
            #[cfg(test)]
            interrupt("after_intent");
            evidence::publish(&self.archive.join("publishing"), &expected)?;
            #[cfg(test)]
            interrupt("before_commit");
            tx.commit()?;
            #[cfg(test)]
            interrupt("after_commit");
            self.seq = seq;
            self.head = sha;
            self.index = next;
            self.publish(&bytes, Publication::Pending)
        };
        finish().context("outcome_unknown: publication incomplete")
    }
}

fn present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}
fn count(path: &Path) -> Result<usize> {
    Ok(fs::read_dir(path)?.try_fold(0usize, |n, entry| entry.map(|_| n + 1))?)
}
fn verify_protected(path: &Path, expected: &[u8]) -> Result<()> {
    ensure!(
        fs::symlink_metadata(path)?.permissions().readonly() && evidence::bytes(path)? == expected,
        "protected digest mismatch"
    );
    Ok(())
}
fn verify_archive(path: &Path, expected: &[u8]) -> Result<()> {
    let m = fs::symlink_metadata(path)?;
    ensure!(
        m.is_file() && m.len() == expected.len() as u64 && fs::read(path)? == expected,
        "archive mismatch"
    );
    Ok(())
}

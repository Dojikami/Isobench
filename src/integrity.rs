//! Transaction history for a single private controller. Replay compares both
//! sides of each change and the final database, including receipt and plan bytes.
use crate::{evidence, identity::Caller, storage::id};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, Transaction, params, types::ValueRef};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use wire::{commands::canonical, hash};

type Index = BTreeMap<String, String>;
const MAX_ENTRY: usize = 64 * 1024 * 1024;

pub enum Access<'a> {
    Initialize(&'a fs::File),
    Verify(&'a fs::File),
    Inspect(&'a fs::File),
    Finish(&'a fs::File),
    Abandon(&'a fs::File, &'a str),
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
pub(super) fn interrupt(point: &str) {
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
    // Legacy recovery/2 carried just the last check.
    #[serde(skip_serializing_if = "Option::is_none")]
    authority: Option<String>,
    #[serde(default)]
    checks: Vec<String>,
    state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    abandoned: Option<String>,
    decision: String,
    changes: Vec<Change>,
}
pub struct History {
    actor: String,
    checks: std::cell::RefCell<Vec<String>>,
    dirty: Arc<Mutex<BTreeSet<String>>>,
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
fn snapshot(
    db: &Connection,
    prior: &Index,
    dirty: Option<&BTreeSet<String>>,
) -> Result<(Index, Vec<Change>)> {
    use std::fmt::Write;
    let mut schema=db.prepare("SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name!='history' ORDER BY name")?;
    let mut tables = schema
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    tables.push("sqlite_schema".into());
    let mut next = Index::new();
    if let Some(changed) = dirty {
        tables.retain(|name| changed.contains(name));
        // Keys are serialized [table, primary key]. Keep clean tables intact.
        for (key, value) in prior {
            let name = key.split('"').nth(1).context("bad row key")?;
            if !changed.contains(name) {
                next.insert(key.clone(), value.clone());
            }
        }
    }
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

impl History {
    pub fn actor(&self) -> &str {
        &self.actor
    }
    pub fn represent(&mut self, actor: &str) -> Result<()> {
        ensure!(wire::id(actor), "invalid_actor");
        self.actor = actor.to_owned();
        self.checks.borrow_mut().clear();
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
        evidence::protected(&path, &bytes).context("access_audit_unavailable")?;
        verify_protected(&path, &bytes)?;
        self.checks.borrow_mut().push(sha.clone());
        Ok(sha)
    }
    pub fn read_access(&self, sha: &str) -> Result<Value> {
        ensure!(
            sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
            "bad audit id"
        );
        let path = self.guard.join("access").join(format!("{sha}.json"));
        let bytes = evidence::read_file(&path, wire::LIMIT, true)?;
        ensure!(hash(&bytes) == sha, "access audit mismatch");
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
            .filter(|item| {
                !item
                    .as_ref()
                    .is_ok_and(|d| evidence::staging(d).unwrap_or(false))
            })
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
            evidence::protected(&binding_file, &canonical(&serde_json::to_value(b)?)?)?;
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
            checks: Default::default(),
            dirty: Default::default(),
            binding,
            guard,
            archive,
            seq: 0,
            head,
            index: Index::new(),
        };
        match access {
            Access::Initialize(f)
            | Access::Verify(f)
            | Access::Inspect(f)
            | Access::Abandon(f, _)
            | Access::Finish(f) => h.verify_lock(f, fresh)?,
            Access::Snapshot => (),
        }
        // All application tables have rowids. An update marks the entire
        // table, so rolled-back callbacks can only cause extra work.
        let dirty = h.dirty.clone();
        db.update_hook(Some(
            move |_: rusqlite::hooks::Action, schema: &str, table: &str, _: i64| {
                if schema == "main" && table != "history" {
                    dirty
                        .lock()
                        .expect("history tracking")
                        .insert(table.to_owned());
                }
            },
        ))?;
        if fresh {
            return Ok(h);
        }
        let pending = h.archive.join("publishing");
        let marker = if present(&pending)? {
            ensure!(
                matches!(access, Access::Finish(_) | Access::Abandon(_, _)),
                "publication unfinished"
            );
            Some(evidence::bytes(&pending)?)
        } else {
            None
        };
        let last: i64 =
            db.query_row("SELECT COALESCE(max(seq),0) FROM history", [], |r| r.get(0))?;
        ensure!(last > 0, "missing history");
        if matches!(access, Access::Inspect(_)) && super::storage::current(db)? {
            h.inspect(db, last)?;
            return Ok(h);
        }
        let mut tail = None;
        // This map lives for one verification only. A reassessment can
        // represent a different actor from the writer of the transaction.
        let mut verified = BTreeMap::new();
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
                matches!(entry.schema.as_str(), "recovery/2" | "recovery/3")
                    && entry.sequence == seq.to_string()
                    && entry.previous == h.head
                    && entry.installation == h.binding.installation
                    && entry.generation == h.binding.generation
                    && entry.caller == h.owner()
                    && wire::id(&entry.actor),
                "audit mismatch"
            );
            h.verify_checks(&entry, &mut verified)?;
            if entry.abandoned.is_some() {
                ensure!(
                    canonical(&serde_json::to_value(&entry)?)? == bytes,
                    "noncanonical abandonment"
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
            if seq == last
                && let Some(state) = entry.state
            {
                ensure!(wire::digest(&h.index)? == state, "recovery state mismatch");
            }
            h.seq = seq;
            h.head = sha;
            let expected = canonical(&h.status())?;
            let pin =
                canonical(&h.checkpoint_for(seq, entry.abandoned.as_deref().unwrap_or(&h.head)))?;
            verify_protected(&h.intent(seq), &pin)?;
            let (path, witness) = h.paths();
            if seq == last
                && matches!(access, Access::Finish(_))
                && let Some(marker) = &marker
            {
                ensure!(*marker == pin, "publication marker mismatch");
                let stage = match (present(&path)?, present(&witness)?) {
                    (false, false) => Publication::Pending,
                    (false, true) => bail!("checkpoint without archive"),
                    (true, false) => Publication::Archived,
                    (true, true) => Publication::Checkpointed,
                };
                tail = Some((bytes, stage, pin));
            } else {
                verify_archive(&path, &bytes)?;
                verify_protected(&witness, &expected)?;
            }
        }
        ensure!(h.seq == last, "incomplete history");
        ensure!(
            snapshot(db, &h.index, None)?.1.is_empty(),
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
            let digest: String = row.get(0)?;
            let actor: String = row.get(1)?;
            let matches = match verified.get(&digest) {
                Some(seen) => seen == &actor,
                None => h.read_access(&digest)?["decision"]["actor"] == actor,
            };
            ensure!(matches, "authority reference mismatch");
        }
        // Check for extra objects (including a later intent or checkpoint) before
        // writing anything. A valid prefix alone cannot authorize a repair.
        if let Access::Abandon(_, digest) = access {
            let n = h.seq as usize;
            let pin = canonical(&h.checkpoint_for(h.seq + 1, digest))?;
            ensure!(
                crate::catalog::sha(digest)
                    && count(&h.guard)? == 2 * n + 3
                    && count(&h.archive)? == n + usize::from(marker.is_some())
                    && marker.is_none_or(|m| m == pin),
                "ambiguous unpublished intent"
            );
            verify_protected(&h.intent(h.seq + 1), &pin)?;
            return Ok(h);
        }
        if let Some((bytes, stage, pin)) = tail {
            h.inventory(Some(stage))?;
            crate::governance::authorize(db, &h, "administer", "*")?;
            h.publish(&bytes, stage, &pin)?;
        }
        h.inventory(None)?;
        Ok(h)
    }
    fn verify_checks(&self, entry: &Entry, verified: &mut BTreeMap<String, String>) -> Result<()> {
        if let Some(ref digest) = entry.abandoned {
            ensure!(
                entry.schema == "recovery/3"
                    && entry.actor == "local"
                    && entry.decision == "intent.abandoned"
                    && entry.changes.is_empty()
                    && crate::catalog::sha(digest)
                    && entry.checks.len() == 1,
                "invalid abandoned intent"
            );
            let log = self.read_access(&entry.checks[0])?;
            let d = &log["decision"];
            ensure!(
                d["allowed"] == true
                    && d["action"] == "administer"
                    && d["target"] == "*"
                    && d["context"]["abandon_intent"] == *digest,
                "missing abandonment authority"
            );
        }
        if entry.schema == "recovery/2" {
            ensure!(
                entry.checks.is_empty() && entry.state.is_none(),
                "legacy entry mismatch"
            );
            if let Some(sha) = &entry.authority {
                ensure!(
                    self.read_access(sha)?["decision"]["actor"] == entry.actor,
                    "authority mismatch"
                );
            }
            return Ok(());
        }
        ensure!(
            entry.authority.is_none() && entry.state.is_some(),
            "invalid authority format"
        );
        for sha in &entry.checks {
            let log = self.read_access(sha)?;
            let decision = &log["decision"];
            ensure!(
                log["head"] == entry.previous
                    && (decision["actor"] == entry.actor
                        || decision["context"]["phase"] == "reassessment"),
                "authority mismatch"
            );
            verified.insert(
                sha.clone(),
                decision["actor"]
                    .as_str()
                    .context("missing decision actor")?
                    .into(),
            );
        }
        Ok(())
    }

    // Monitoring reads authenticate the live logical state directly against
    // its independently confirmed head. Full replay remains mandatory for
    // mutation, integrity, backup and repair.
    fn inspect(&mut self, db: &Connection, last: i64) -> Result<()> {
        let (bytes, sha): (Vec<u8>, String) = db.query_row(
            "SELECT entry,sha FROM history WHERE seq=? AND length(entry)<=?",
            params![last, MAX_ENTRY as i64],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        ensure!(hash(&bytes) == sha, "head mismatch");
        ensure!(
            db.query_row(
                "SELECT min(seq)=1 AND count(*)=? FROM history",
                [last],
                |r| r.get::<_, bool>(0)
            )?,
            "history gap"
        );
        self.seq = last;
        self.head = sha;
        let expected = canonical(&self.status())?;
        let (archive, witness) = self.paths();
        verify_protected(&witness, &expected)?;
        verify_archive(&archive, &bytes)?;
        let entry: Entry = serde_json::from_slice(&bytes)?;
        ensure!(
            entry.schema == "recovery/3"
                && entry.sequence == last.to_string()
                && entry.generation == self.binding.generation
                && entry.installation == self.binding.installation
                && entry.caller == self.owner(),
            "head binding mismatch"
        );
        self.verify_checks(&entry, &mut BTreeMap::new())?;
        verify_protected(
            &self.intent(last),
            &canonical(
                &self.checkpoint_for(last, entry.abandoned.as_deref().unwrap_or(&self.head)),
            )?,
        )?;
        let (index, _) = snapshot(db, &Index::new(), None)?;
        ensure!(
            entry.state == Some(wire::digest(&index)?),
            "database differs from confirmed state"
        );
        // Check exact names, not just the number of files. An older
        // database plus an equal number of unrelated files is insufficient.
        for (dir, external) in [(&self.guard, true), (&self.archive, false)] {
            let mut seen = 0;
            for item in fs::read_dir(dir)? {
                let item = item?;
                if evidence::staging(&item)? {
                    continue;
                }
                let name = item.file_name();
                let name = name.to_str().context("invalid inventory")?;
                if external && matches!(name, "access" | "owner.json") {
                    continue;
                }
                let (n, ext) = name.split_once('.').context("unexpected object")?;
                ensure!(
                    item.file_type()?.is_file()
                        && n.len() == 20
                        && n.bytes().all(|c| c.is_ascii_digit())
                        && (1..=last).contains(&n.parse()?)
                        && (ext == "json" || (external && ext == "intent")),
                    "uncovered history"
                );
                seen += 1;
            }
            ensure!(
                seen == last * if external { 2 } else { 1 },
                "incomplete inventory"
            );
        }
        Ok(())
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
    fn publish(&self, bytes: &[u8], stage: Publication, pin: &[u8]) -> Result<()> {
        let (path, witness) = self.paths();
        let expected = canonical(&self.status())?;
        verify_protected(&self.intent(self.seq), pin)?;
        let pending = self.archive.join("publishing");
        ensure!(
            evidence::bytes(&pending)? == pin,
            "publication marker mismatch"
        );
        if stage == Publication::Pending {
            evidence::publish_large(&path, bytes)?;
        }
        verify_archive(&path, bytes)?;
        #[cfg(test)]
        interrupt("after_archive");
        if stage != Publication::Checkpointed {
            evidence::protected(&witness, &expected)?;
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
        self.record(tx, decision, None)
    }
    pub fn abandon(&mut self, tx: Transaction<'_>, digest: &str) -> Result<()> {
        crate::governance::decide(
            &tx,
            self,
            self.actor(),
            "administer",
            "*",
            json!({"abandon_intent":digest}),
        )?
        .require()?;
        self.record(tx, "intent.abandoned", Some(digest))
    }
    fn record(
        &mut self,
        tx: Transaction<'_>,
        decision: &str,
        abandoned: Option<&str>,
    ) -> Result<()> {
        let dirty = std::mem::take(&mut *self.dirty.lock().expect("history tracking"));
        let all = self.seq == 0 || decision.starts_with("schema.upgrade");
        let (next, changes) = snapshot(&tx, &self.index, (!all).then_some(&dirty))?;
        ensure!(
            abandoned.is_none() || changes.is_empty(),
            "abandonment cannot change application state"
        );
        let seq = self.seq + 1;
        let entry = Entry {
            schema: "recovery/3".into(),
            installation: self.binding.installation.clone(),
            generation: self.binding.generation.clone(),
            sequence: seq.to_string(),
            previous: self.head.clone(),
            caller: self.owner().into(),
            actor: self.actor.clone(),
            authority: None,
            checks: self.checks.take(),
            state: Some(wire::digest(&next)?),
            abandoned: abandoned.map(str::to_owned),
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
        let expected = canonical(&self.checkpoint_for(seq, abandoned.unwrap_or(&sha)))?;
        let gate = fs::File::options().read(true).write(true).open(
            self.archive
                .parent()
                .context("missing installation")?
                .join("writer.lock"),
        )?;
        crate::storage::publication_lock(&gate, false)?;
        self.verify_lock(&gate, false)?;
        let finish = || -> Result<()> {
            let pin = self.intent(seq);
            if abandoned.is_none() {
                evidence::protected(&pin, &expected)?;
            }
            verify_protected(&pin, &expected)?;
            #[cfg(test)]
            interrupt("after_intent");
            let marker = self.archive.join("publishing");
            if abandoned.is_some() && present(&marker)? {
                ensure!(
                    evidence::bytes(&marker)? == expected,
                    "publication marker mismatch"
                );
            } else {
                evidence::publish(&marker, &expected)?;
            }
            #[cfg(test)]
            interrupt("before_commit");
            tx.commit()?;
            #[cfg(test)]
            interrupt("after_commit");
            self.seq = seq;
            self.head = sha;
            self.index = next;
            self.publish(&bytes, Publication::Pending, &expected)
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
    let mut n = 0;
    for entry in fs::read_dir(path)? {
        if !evidence::staging(&entry?)? {
            n += 1;
        }
    }
    Ok(n)
}
fn verify_protected(path: &Path, expected: &[u8]) -> Result<()> {
    ensure!(
        evidence::read_file(path, expected.len() as u64, true)? == expected,
        "protected digest mismatch"
    );
    Ok(())
}
fn verify_archive(path: &Path, expected: &[u8]) -> Result<()> {
    ensure!(
        evidence::read_file(path, expected.len() as u64, false)? == expected,
        "archive mismatch"
    );
    Ok(())
}

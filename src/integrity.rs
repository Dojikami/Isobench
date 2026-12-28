//! Transaction history for a single private controller. Replay compares both
//! sides of each change and the final database, including receipt and plan bytes.
use crate::{evidence, identity::Caller, storage::id};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use wire::{commands::canonical, hash};

mod replay;
mod rows;
mod watch;
use rows::{Dirty, Index, snapshot};
const MAX_ENTRY: usize = 64 * 1024 * 1024;

pub enum Access<'a> {
    Initialize(&'a fs::File),
    Verify(&'a fs::File),
    /// Full preflight under the exclusively held original writer gate.
    Transition(&'a fs::File),
    Resident(&'a fs::File, bool),
    Inspect(&'a fs::File),
    Finish(&'a fs::File),
    Abandon(&'a fs::File, &'a str),
    Snapshot,
    /// Isolated data and archive, original identity and external checkpoints.
    Staged(&'a Path),
    /// Verify an older copy against the start of a longer staged history.
    /// Only the completed target may be used to inspect or approve recovery.
    Prefix(&'a Path),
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
#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Change {
    pub(crate) key: String,
    before: Option<String>,
    after: Option<String>,
    pub(crate) row: Option<Value>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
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
    pub(crate) changes: Vec<Change>,
}
pub struct History {
    pub(crate) live: Option<crate::storage::Live>,
    actor: String,
    checks: RefCell<Vec<String>>,
    dirty: Arc<Mutex<Dirty>>,
    binding: Binding,
    guard: PathBuf,
    archive: PathBuf,
    seq: i64,
    head: String,
    index: Index,
    failed: Cell<bool>,
    watch: Option<(i64, RefCell<watch::Watch>)>,
}

fn fingerprint(v: &Value) -> Result<String> {
    Ok(hash(&canonical(v)?))
}

impl History {
    pub(crate) fn check_live_session(&self, db: &Connection) -> Result<()> {
        if self.watch.is_some() {
            self.check_session(db)?;
        }
        Ok(())
    }

    pub fn check_session(&self, db: &Connection) -> Result<()> {
        if let Some(live) = &self.live {
            live.validate(None)?;
        }
        if let Some((version, watch)) = &self.watch {
            ensure!(
                *version
                    == db.pragma_query_value(None, "data_version", |row| row.get::<_, i64>(0))?,
                "outcome_unknown: external database change"
            );
            ensure!(!self.failed.get(), "outcome_unknown: reopen writer");
            self.failed.set(true);
            // NTFS can report an attribute write after a successful rename.
            // Check every such object against its independent digest.
            let mut checked = std::collections::BTreeSet::new();
            let mut last = None;
            for (name, kind) in watch
                .borrow_mut()
                .check(self.seq)
                .context("outcome_unknown: changed integrity store")?
            {
                let (key, ext) = name.split_once('.').context("invalid entry")?;
                if kind >= 3 {
                    // Both directory notifications validate the same pair
                    // under one lock. Never carry this set across polls.
                    if !checked.insert(key.to_owned()) {
                        continue;
                    }
                    crate::inference::supervisor::verify_operation(
                        db,
                        self.root(),
                        &self.witnesses(),
                        key,
                    )?;
                    continue;
                }
                if kind == 2 {
                    self.read_access(key)?;
                    continue;
                }
                let seq = key.parse::<i64>()?;
                // An intent, checkpoint and archive share one immutable
                // row. Authenticate each physical file independently.
                if !matches!(last, Some((seen, _, _)) if seq == seen) {
                    let (bytes, sha): (Vec<u8>, String) = db
                        .prepare_cached(
                            "SELECT entry,sha FROM history WHERE seq=? AND length(entry)<=?",
                        )?
                        .query_row(params![seq, MAX_ENTRY as i64], |r| {
                            Ok((r.get(0)?, r.get(1)?))
                        })?;
                    ensure!(hash(&bytes) == sha, "changed recovery entry");
                    last = Some((seq, bytes, sha));
                }
                let (_, bytes, sha) = last.as_ref().expect("verified history row");
                if kind == 0 {
                    verify_archive(&self.archive.join(name), bytes)?;
                } else {
                    let abandoned = if ext == "intent" {
                        serde_json::from_slice::<Entry>(bytes)?.abandoned
                    } else {
                        None
                    };
                    verify_protected(
                        &self.guard.join(name),
                        &canonical(&self.checkpoint_for(seq, abandoned.as_ref().unwrap_or(sha)))?,
                    )?;
                }
            }
            self.failed.set(false);
        }
        ensure!(
            !self.failed.get() && !present(&self.archive.join("publishing"))?,
            "outcome_unknown: publication unfinished"
        );
        if self.seq == 0 {
            return Ok(());
        }
        ensure!(
            db.query_row(
                "SELECT seq,sha FROM history ORDER BY seq DESC LIMIT 1",
                [],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            )? == (self.seq, self.head.clone()),
            "outcome_unknown: head mismatch"
        );
        Ok(())
    }
    pub(crate) fn root(&self) -> &Path {
        self.archive.parent().expect("installation")
    }
    pub(crate) fn witnesses(&self) -> PathBuf {
        self.guard.join("allocations")
    }
    pub(crate) fn guard(&self) -> &Path {
        &self.guard
    }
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
        self.try_access(decision)?
            .context("access_audit_unavailable")
    }

    // Only a failed create is deferrable for a verified restriction. Ownership,
    // encoding, readback and integrity errors still invalidate the operation.
    pub(crate) fn try_access(&self, decision: &Value) -> Result<Option<String>> {
        if let Some(live) = &self.live {
            live.validate(None)?;
        }
        let bytes = canonical(&json!({"schema":"access/1","nonce":id(),
            "source":self.owner(),"destination":self.binding.installation,
            "generation":self.binding.generation,"head":self.head,"decision":decision}))?;
        ensure!(
            bytes.len() as u64 <= wire::LIMIT,
            "oversized access evidence"
        );
        let sha = hash(&bytes);
        let path = self.guard.join("access").join(format!("{sha}.json"));
        if evidence::protected(&path, &bytes).is_err() {
            return Ok(None);
        }
        verify_protected(&path, &bytes)?;
        self.checks.borrow_mut().push(sha.clone());
        Ok(Some(sha))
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

    pub(crate) fn checkpoints(root: &Path) -> PathBuf {
        std::env::var_os("ISOBENCH_CHECKPOINTS")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("checkpoints"))
    }
    fn binding(home: &Path, guard: &Path, fresh: bool) -> Result<Binding> {
        let caller = Caller::current()?;
        let location = hash(home.to_str().context("non UTF-8 home")?.as_bytes());
        let binding_file = guard.join("owner.json");
        if fresh {
            let archive = home.join("recovery");
            ensure!(
                !archive.exists() && !binding_file.exists(),
                "outcome_unknown: existing installation"
            );
            fs::create_dir_all(guard)?;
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
                fs::symlink_metadata(guard)?.is_dir() && fs::read_dir(guard)?.next().is_none(),
                "checkpoint directory must be empty"
            );
            evidence::protected(&binding_file, &canonical(&serde_json::to_value(b)?)?)?;
            fs::create_dir(guard.join("access"))?;
        }
        crate::preservation::parents(&binding_file)?;
        let raw = evidence::read_file(&binding_file, 4096, true)?;
        let binding: Binding = wire::decode(&raw)?;
        ensure!(
            binding.schema == "owner/3"
                && canonical(&serde_json::to_value(&binding)?)? == raw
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
        Ok(binding)
    }
    pub(crate) fn owner_bytes(home: &Path, guard: &Path, fresh: bool) -> Result<Vec<u8>> {
        canonical(&serde_json::to_value(Self::binding(home, guard, fresh)?)?)
    }
    pub fn open(db: &Connection, root: &Path, access: Access<'_>) -> Result<Self> {
        let fresh = matches!(access, Access::Initialize(_) | Access::Resident(_, true));
        let home = if let Access::Staged(home) | Access::Prefix(home) = access {
            home
        } else {
            root
        };
        let guard = Self::checkpoints(root);
        let archive = root.join("recovery");
        ensure!(
            fs::symlink_metadata(&archive)?.is_dir(),
            "invalid integrity store"
        );
        let binding = Self::binding(home, &guard, false)?;
        if fresh || matches!(access, Access::Resident(..)) {
            fs::create_dir_all(guard.join("allocations"))?;
        }
        let watch = if matches!(access, Access::Resident(..)) {
            Some((
                db.pragma_query_value(None, "data_version", |row| row.get(0))?,
                RefCell::new(watch::Watch::new(&archive, &guard)?),
            ))
        } else {
            None
        };
        let head = hash(&canonical(&serde_json::to_value(&binding)?)?);
        let mut h = Self {
            live: None,
            actor: "local".into(),
            checks: Default::default(),
            dirty: Default::default(),
            binding,
            guard,
            archive,
            seq: 0,
            head,
            index: Index::default(),
            failed: Cell::new(false),
            watch,
        };
        match access {
            Access::Initialize(f)
            | Access::Resident(f, _)
            | Access::Verify(f)
            | Access::Inspect(f)
            | Access::Abandon(f, _)
            | Access::Finish(f) => crate::storage::locks::verify_gate(
                root,
                &h.guard,
                &canonical(&serde_json::to_value(&h.binding)?)?,
                f,
            )?,
            Access::Transition(f) => crate::storage::locks::verify_legacy(
                root,
                &canonical(&serde_json::to_value(&h.binding)?)?,
                f,
            )?,
            Access::Snapshot | Access::Staged(_) | Access::Prefix(_) => (),
        }
        // Hook notifications are hints. Re-read final rows inside the
        // transaction, including after a statement or savepoint rollback.
        let dirty = h.dirty.clone();
        db.update_hook(Some(
            move |action: rusqlite::hooks::Action, schema: &str, table: &str, row: i64| {
                if schema == "main" && table != "history" {
                    dirty
                        .lock()
                        .expect("history tracking")
                        .record(action, table, row);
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
            let entry = h.decode_entry(seq, &bytes, &mut verified)?;
            let staged = matches!(access, Access::Staged(_) | Access::Prefix(_));
            let mut changes = entry.changes;
            for c in &mut changes {
                ensure!(
                    h.index.rows.get(&c.key) == c.before.as_ref()
                        && c.row.as_ref().map(fingerprint).transpose()? == c.after,
                    "invalid recovery delta"
                );
                if staged {
                    continue;
                }
                if let Some(after) = c.after.take() {
                    h.index.rows.insert(std::mem::take(&mut c.key), after);
                } else {
                    h.index.rows.remove(&c.key);
                }
            }
            if staged {
                h.index.apply(&changes);
            } else if seq == last {
                h.index.rebuild();
            }
            if (staged || seq == last)
                && let Some(state) = entry.state
            {
                let actual = if entry.schema == "recovery/4" {
                    h.index.root()
                } else {
                    wire::digest(&h.index.rows)?
                };
                ensure!(actual == state, "recovery state mismatch");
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
            snapshot(db, &mut h.index, None)?.is_empty(),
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
        if matches!(access, Access::Prefix(_)) {
            // Supervisor files and store inventories cover the target, not
            // necessarily this prefix. Check them on the final staged open.
            return Ok(h);
        }
        crate::inference::supervisor::verify_all(db, root, &h.witnesses())?;
        // Check for extra objects (including a later intent or checkpoint) before
        // writing anything. A valid prefix alone cannot authorize a repair.
        if let Access::Abandon(_, digest) = access {
            let n = h.seq as usize;
            let pin = canonical(&h.checkpoint_for(h.seq + 1, digest))?;
            ensure!(
                crate::catalog::sha(digest)
                    && h.guard_count()? == 2 * n + 3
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
            let entry: Entry = serde_json::from_slice(&bytes)?;
            h.publish(&bytes, stage, &pin, &h.index.rowids(&entry.changes)?)?;
        }
        h.inventory(None)?;
        Ok(h)
    }
    fn decode_entry(
        &self,
        seq: i64,
        bytes: &[u8],
        verified: &mut BTreeMap<String, String>,
    ) -> Result<Entry> {
        let entry: Entry = serde_json::from_slice(bytes)?;
        ensure!(
            matches!(
                entry.schema.as_str(),
                "recovery/2" | "recovery/3" | "recovery/4"
            ) && entry.sequence == seq.to_string()
                && entry.previous == self.head
                && entry.installation == self.binding.installation
                && entry.generation == self.binding.generation
                && entry.caller == self.owner()
                && wire::id(&entry.actor),
            "audit mismatch"
        );
        self.verify_checks(&entry, verified)?;
        if entry.abandoned.is_some() {
            ensure!(
                canonical(&serde_json::to_value(&entry)?)? == bytes,
                "noncanonical abandonment"
            );
        }
        Ok(entry)
    }
    fn verify_checks(&self, entry: &Entry, verified: &mut BTreeMap<String, String>) -> Result<()> {
        if let Some(ref digest) = entry.abandoned {
            ensure!(
                matches!(entry.schema.as_str(), "recovery/3" | "recovery/4")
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
            matches!(entry.schema.as_str(), "recovery/3" | "recovery/4")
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
        let mut index = Index::default();
        let changes = snapshot(db, &mut index, None)?;
        index.apply(&changes);
        let root = if entry.schema == "recovery/4" {
            index.root()
        } else {
            wire::digest(&index.rows)?
        };
        ensure!(
            entry.state == Some(root),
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
                if external
                    && (matches!(name, "access" | "owner.json" | "control")
                        || (matches!(name, "allocations" | "forward")
                            && item.file_type()?.is_dir()))
                {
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

    fn guard_count(&self) -> Result<usize> {
        let forward = self.guard.join("forward");
        let retained = present(&forward)?;
        if retained {
            crate::preservation::directory(&forward, false)?;
        }
        Ok(count(&self.guard)?
            - usize::from(retained)
            - usize::from(self.witnesses().is_dir())
            - usize::from(self.guard.join("control").try_exists()?))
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
            self.guard_count()? == guard + 1 && count(&self.archive)? == archive,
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
    fn publish(&self, bytes: &[u8], stage: Publication, pin: &[u8], rowids: &[i64]) -> Result<()> {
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
        self.save_forward(self.seq, bytes, rowids)?;
        #[cfg(test)]
        interrupt("after_forward");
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
        self.check_live_session(&tx)?;
        ensure!(!self.failed.get(), "outcome_unknown: reopen writer");
        self.failed.set(true);
        let dirty = std::mem::take(&mut *self.dirty.lock().expect("history tracking"));
        let all = self.seq == 0 || decision.starts_with("schema.upgrade");
        let (changes, rowids) =
            rows::snapshot_ordered(&tx, &mut self.index, (!all).then_some(&dirty))?;
        ensure!(
            abandoned.is_none() || changes.is_empty(),
            "abandonment cannot change application state"
        );
        let seq = self.seq + 1;
        self.index.apply(&changes);
        let state = self.index.root();
        let entry = Entry {
            schema: "recovery/4".into(),
            installation: self.binding.installation.clone(),
            generation: self.binding.generation.clone(),
            sequence: seq.to_string(),
            previous: self.head.clone(),
            caller: self.owner().into(),
            actor: self.actor.clone(),
            authority: None,
            checks: self.checks.take(),
            state: Some(state),
            abandoned: abandoned.map(str::to_owned),
            decision: decision.into(),
            changes,
        };
        // Never resume a cached writer after a failed publication.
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
        let live = self.live.as_ref().context("no writer ownership")?;
        let _gate = live.publish()?;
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
            self.publish(&bytes, Publication::Pending, &expected, &rowids)
        };
        finish().context("outcome_unknown: publication incomplete")?;
        self.failed.set(false);
        Ok(())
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

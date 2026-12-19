//! Same-host data recovery under the surviving owner and independent pins.
//! Staging has no operational locks and cannot issue work. A set contains
//! recovery values, never authority to replace the installation.
use crate::{
    evidence,
    experiment::{assessment, measurement, query},
    governance, id,
    identity::Caller,
    integrity::{Access, History},
    preservation,
    storage::{self, Store},
};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    time::Instant,
};
use wire::{
    commands::{ExperimentId, canonical},
    hash,
};
mod image;
mod pack;
const MANIFEST_LIMIT: u64 = 128 * 1024 * 1024;
#[derive(clap::Subcommand, Serialize, Deserialize)]
pub enum Action {
    /// Protect a quiescent cut. Optional base is a separately retained SQLite snapshot.
    Backup {
        dir: PathBuf,
        #[arg(long)]
        rpo_seconds: u64,
        #[arg(long)]
        rto_seconds: u64,
        #[arg(long, requires = "base_sha")]
        base: Option<PathBuf>,
        #[arg(long, requires = "base")]
        base_sha: Option<String>,
    },
    /// Reconstruct and check all stores with dispatch disabled.
    Verify {
        dir: PathBuf,
        #[arg(long)]
        receipt: String,
        #[arg(long)]
        base: Option<PathBuf>,
    },
    /// Fill absent data only, after independent verification and operator review.
    Restore {
        dir: PathBuf,
        #[arg(long)]
        receipt: String,
        #[arg(long)]
        base: Option<PathBuf>,
        #[arg(long)]
        approve: String,
        #[arg(long)]
        policy: PathBuf,
        /// Independent, operator-retained reconciliation evidence pinned by policy.
        #[arg(long)]
        evidence: PathBuf,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Set {
    schema: String,
    encoding: String,
    id: String,
    created: i64,
    checkpoint: Value,
    controller: String,
    database_schema: i64,
    configuration: String,
    key_reference: String,
    retention: String,
    dependencies: Vec<String>,
    rpo_seconds: u64,
    rto_seconds: u64,
    image: image::Image,
    coverage: Value,
    inventory: pack::Inventory,
    #[serde(default)] // Read the controller pin of legacy sets before refusing them.
    directories: BTreeSet<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    schema: String,
    verification: String,
    positions_sha: String,
    scope: String,
    holds: Vec<String>,
    removals: Vec<String>,
    external_evidence_sha: String,
    reason: String,
}
fn protected(path: &Path) -> Result<Vec<u8>> {
    let (f, _) = evidence::open_file(path, wire::LIMIT, true)?;
    preservation::single(&f)?;
    evidence::read_file(path, wire::LIMIT, true)
}
pub(crate) fn receipt(guard: &Path, key: &str) -> Result<Value> {
    ensure!(crate::catalog::sha(key), "invalid release");
    preservation::parents(guard)?;
    preservation::directory(guard, false)?;
    preservation::directory(&guard.join("access"), false)?;
    let owner: Value = wire::decode(&protected(&guard.join("owner.json"))?)?;
    let raw = protected(&guard.join("access").join(format!("{key}.json")))?;
    let v: Value = wire::decode(&raw)?;
    ensure!(
        hash(&raw) == key
            && v["schema"] == "access/1"
            && owner["schema"] == "owner/3"
            && owner["owner"] == Caller::current()?.id()
            && owner["checkpoint_store"] == path_sha(&guard.canonicalize()?)?
            && owner["installation"] == v["destination"]
            && owner["owner"] == v["source"]
            && owner["generation"] == v["generation"],
        "receipt binding mismatch"
    );
    Ok(v)
}
fn path_sha(path: &Path) -> Result<String> {
    Ok(hash(path.to_str().context("path encoding")?.as_bytes()))
}
fn external(home: &Path) -> Result<PathBuf> {
    let dir = PathBuf::from(
        std::env::var_os("ISOBENCH_CHECKPOINTS").context("external checkpoints required")?,
    );
    preservation::parents(&dir)?;
    preservation::directory(&dir, false)?;
    let guard = dir.canonicalize()?;
    ensure!(
        !guard.starts_with(home) && !home.starts_with(&guard),
        "external checkpoints required"
    );
    Ok(guard)
}
fn experiment(value: String) -> Result<ExperimentId> {
    ExperimentId::try_from(value).map_err(anyhow::Error::msg)
}
fn coverage(s: &Store) -> Result<Value> {
    let db = &s.db;
    ensure!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))? == "ok"
            && !db.query_row(
                "SELECT EXISTS(SELECT * FROM pragma_foreign_key_check)",
                [],
                |r| r.get::<_, bool>(0)
            )?,
        "invalid database"
    );
    let count = |sql: &str| -> Result<i64> { Ok(db.query_row(sql, [], |r| r.get(0))?) };
    ensure!(
        count("SELECT count(*) FROM runs WHERE busy")? == 0
            && count("SELECT count(*) FROM operations WHERE state='running'")? == 0,
        "interrupt and reconcile live assignments before backup"
    );
    let ids = |sql: &str| -> Result<Vec<String>> {
        Ok(db
            .prepare(sql)?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    };
    let runs = ids("SELECT id FROM runs ORDER BY id")?;
    for key in &runs {
        let record = s.load(key)?;
        preservation::verify(s, &record)?;
    }
    for key in ids("SELECT id FROM evaluations WHERE predecessor IS NOT NULL")? {
        s.load_review(&key)?;
    }
    let pairs = |sql: &str| -> Result<Vec<(String, String)>> {
        Ok(db
            .prepare(sql)?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    };
    for (e, key) in pairs("SELECT experiment,id FROM evaluations WHERE report_sha IS NOT NULL")? {
        assessment::read(s, &experiment(e)?, &key)?;
    }
    for key in ids("SELECT DISTINCT artifact FROM observation_batches")? {
        preservation::measurement_file(&s.root, &key, None)?;
    }
    for (e, key) in pairs("SELECT experiment,id FROM measurements")? {
        measurement::read(s, &experiment(e)?, &key, false, None)?;
    }
    let logs = ids("SELECT operation FROM supervisor_checkpoints")?
        .into_iter()
        .map(|op| format!("{op}.log"))
        .collect::<BTreeSet<_>>();
    let dir = s.root.join("supervisor");
    let mut seen = BTreeSet::new();
    if dir.try_exists()? {
        preservation::directory(&dir, false)?;
        for f in fs::read_dir(dir)? {
            let f = f?;
            ensure!(f.file_type()?.is_file(), "unexpected supervisor entry");
            seen.insert(f.file_name().to_string_lossy().into_owned());
        }
    }
    ensure!(logs == seen, "unaccounted supervisor journal");
    crate::inference::supervisor::check_coverage(s)?;
    crate::portable::verify_imports(s)?;
    let rows = |sql: &str| query::rows(db, sql, "");
    let journals = rows(
        "SELECT s.operation,s.seq,s.head,s.processed,s.recoverable,o.assignment,o.state,o.reconciliation FROM supervisor_checkpoints s JOIN operations o ON o.id=s.operation WHERE ?='' ORDER BY s.operation",
    )?;
    let holds = rows(
        "SELECT operation,kind,resource,physical,position FROM reservations WHERE released_by IS NULL AND ?='' ORDER BY operation,kind",
    )?;
    let charges = rows(
        "SELECT operation,unit,part,maximum,verified FROM charges WHERE final IS NULL AND ?='' ORDER BY operation,unit,part",
    )?;
    let unresolved = rows(
        "SELECT id,assignment,state,reconciliation FROM operations WHERE reconciliation='unresolved' AND ?='' ORDER BY id",
    )?;
    let positions = json!({"held":holds,"open_charges":charges,"unresolved":unresolved,
        "revocations":count("SELECT count(*) FROM revocations")?,"effects":count("SELECT count(*) FROM effect_evidence")?,
        "policies":count("SELECT count(*) FROM policies")?,"checkpoint":s.history.status()});
    Ok(
        json!({"journals":journals,"positions_sha":hash(&canonical(&positions)?),"positions":positions,
        "runs":runs.len(),"reports":count("SELECT count(*) FROM evaluations WHERE report_sha IS NOT NULL")?,
        "measurements":count("SELECT count(*) FROM measurements")?,"observations":count("SELECT count(*) FROM observations")?}),
    )
}
fn authorize(s: &Store, dir: &Path) -> Result<()> {
    s.permit_backup(dir)?;
    s.permit("integrity", "*")?;
    for e in
        s.db.prepare("SELECT id FROM experiments")?
            .query_map([], |r| r.get::<_, String>(0))?
    {
        s.permit("evaluate", &e?)?;
    }
    Ok(())
}
fn stage(home: &Path, root: &Path, lock: &File) -> Result<Store> {
    let db = Connection::open_with_flags(
        root.join("controller.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    ensure!(storage::current(&db)?, "wrong database schema");
    db.execute_batch("PRAGMA query_only=ON;PRAGMA trusted_schema=OFF;BEGIN")?;
    let history = History::open(&db, root, Access::Staged(home))?;
    Ok(Store {
        root: root.into(),
        db,
        history,
        _lock: lock.try_clone()?,
        runtime: None,
    })
}
fn challenge(s: &Store, context: Value) -> Result<String> {
    Ok(
        governance::decide(&s.db, &s.history, "local", "administer", "*", context)?
            .require()?
            .digest,
    )
}

impl Action {
    pub fn run(self, home: &Path) -> Result<Value> {
        let start = Instant::now();
        preservation::parents(home)?;
        preservation::directory(home, false)?;
        let home = home.canonicalize()?;
        let guard = external(&home)?;
        if let Self::Backup {
            dir,
            rpo_seconds,
            rto_seconds,
            base,
            base_sha,
        } = self
        {
            ensure!(rto_seconds > 0, "invalid recovery objective");
            let s = Store::for_write(&home, false)?;
            authorize(&s, &dir)?;
            preservation::parents(&dir)?;
            ensure!(!dir.try_exists()?, "backup destination exists");
            let coverage = coverage(&s)?;
            preservation::directory(&dir, true)?;
            let image = image::create(&s, &dir, base.as_deref(), base_sha)?;
            let (inventory, directories) = pack::write(&s, &dir.join("evidence.pack"))?;
            let checkpoint = s.history.status();
            let set = Set {
                schema: "recovery-set/2".into(),
                encoding: "canonical-json/1".into(),
                id: id(),
                created: governance::now()?,
                checkpoint: checkpoint.clone(),
                controller: crate::build()?,
                configuration: pack::file_sha(&guard.join("owner.json"))?,
                key_reference: "private_local_volume".into(),
                retention: "retain_all".into(),
                dependencies: vec![
                    "independent owner, access records, intents, checkpoints and allocation witnesses".into(),
                    "original host, session, writer lock, volume keys, pinned methods, service receipts and current external resource evidence".into()
                ],
                database_schema: storage::version(&s.db)?,
                rpo_seconds, rto_seconds, image, coverage, inventory, directories,
            };
            let bytes = canonical(&serde_json::to_value(&set)?)?;
            ensure!(bytes.len() <= MANIFEST_LIMIT as usize, "manifest limit");
            let sha = hash(&bytes);
            let scratch = tempfile::tempdir_in(&dir)?;
            set.image
                .restore(&dir, base.as_deref(), &scratch.path().join("copy"))?;
            scratch.close()?;
            evidence::protected(&dir.join("recovery.json"), &bytes)?;
            ensure!(
                pack::file_sha(&dir.join("recovery.json"))? == sha,
                "manifest changed"
            );
            let receipt = challenge(
                &s,
                json!({"schema":"backup/1","manifest_sha":sha,"set":set.id}),
            )?;
            return Ok(
                json!({"schema":"backup/1","set":set.id,"receipt":receipt,"manifest_sha":sha,
                "checkpoint":checkpoint,"from":set.image.from,"through":set.image.through,"inventory":pack::summary(&set.inventory),
                "elapsed_ms":start.elapsed().as_millis(),"restoration_verified":false}),
            );
        }
        let (dir, key, base, request) = match self {
            Self::Verify { dir, receipt, base } => (dir, receipt, base, None),
            Self::Restore {
                dir,
                receipt,
                base,
                approve,
                policy,
                evidence,
            } => (dir, receipt, base, Some((approve, policy, evidence))),
            _ => unreachable!(),
        };
        let lock = |file: File| -> Result<File> {
            preservation::single(&file)?;
            storage::publication_lock(&file, false)?;
            Ok(file)
        };
        let _session = lock(evidence::open_file(&home.join("session.lock"), 4096, false)?.0)?;
        let mut gate = lock(evidence::open_writer_lock(&home.join("writer.lock"))?)?;
        let mut lock_bytes = Vec::new();
        gate.read_to_end(&mut lock_bytes)?;
        let owner = protected(&guard.join("owner.json"))?;
        let binding: Value = wire::decode(&owner)?;
        let normal = canonical(&binding)?;
        let suffix = lock_bytes
            .strip_prefix(normal.as_slice())
            .context("wrong installation")?;
        ensure!(
            binding["location"] == path_sha(&home)?
                && binding["owner"] == Caller::current()?.id()
                && normal.len() + 64 <= 4096,
            "wrong installation"
        );
        preservation::parents(&dir)?;
        preservation::directory(&dir, false)?;
        ensure!(
            dir.canonicalize()?.parent() == home.parent()
                && !dir.canonicalize()?.starts_with(&home),
            "copy_destination_denied"
        );
        let proof = receipt(&guard, &key)?;
        let context = &proof["decision"]["context"];
        let bytes = evidence::read_file(&dir.join("recovery.json"), MANIFEST_LIMIT, true)?;
        ensure!(
            proof["decision"]["allowed"] == true
                && proof["decision"]["actor"] == "local"
                && context["schema"] == "backup/1"
                && context["manifest_sha"] == hash(&bytes),
            "untrusted recovery set"
        );
        let set: Set = wire::decode(&bytes)?;
        ensure!(
            set.controller == crate::build()?,
            "recovery controller mismatch"
        );
        ensure!(
            set.schema == "recovery-set/2"
                && !set.directories.is_empty()
                && set.encoding == "canonical-json/1"
                && set.id == context["set"]
                && set.configuration == hash(&owner)
                && set.checkpoint["digest"] == proof["head"]
                && set.retention == "retain_all"
                && set.key_reference == "private_local_volume",
            "untrusted configuration"
        );
        let pending = home.join("recovery.pending");
        let approval = if let Some((approve, policy, evidence)) = request {
            let verified = receipt(&guard, &approve)?;
            let v = &verified["decision"];
            ensure!(
                v["allowed"] == true
                    && v["actor"] == "local"
                    && v["context"]["schema"] == "verified-set/1"
                    && v["context"]["receipt"] == key
                    && verified["head"] == proof["head"],
                "unverified recovery point"
            );
            for path in [&policy, &evidence] {
                preservation::parents(path)?;
                let resolved = path.canonicalize()?;
                ensure!(
                    !resolved.starts_with(dir.canonicalize()?) && !resolved.starts_with(&home),
                    "policy and evidence must be external"
                );
            }
            let raw = evidence::bytes(&policy)?;
            let review: Review = wire::decode(&raw)?;
            ensure!(
                review.schema == "resumption/1"
                    && review.verification == approve
                    && review.positions_sha == set.coverage["positions_sha"]
                    && review.scope == "same_host_retain_all"
                    && evidence.metadata()?.len() > 0
                    && pack::file_sha(&evidence)? == review.external_evidence_sha
                    && !review.reason.trim().is_empty()
                    && review.reason.len() <= 1024
                    && review.holds.iter().all(|h| crate::catalog::sha(h)),
                "reconciliation required"
            );
            ensure!(
                review.removals.is_empty(),
                "removal conflict: keep backup restricted"
            );
            Some(
                json!({"verification":approve,"review_sha":hash(&raw),"external_evidence_sha":review.external_evidence_sha,
                "reason":review.reason,"holds":review.holds}),
            )
        } else {
            None
        };
        let intent = approval
            .as_ref()
            .map(|a| canonical(&json!({"receipt":key,"approval":a})))
            .transpose()?;
        let stamp = intent.as_deref().map(hash);
        ensure!(
            suffix.is_empty() || stamp.as_deref().map(str::as_bytes) == Some(suffix),
            "different recovery pending"
        );
        let marked = pending.try_exists()?;
        if marked {
            ensure!(
                intent.as_deref() == Some(evidence::bytes(&pending)?.as_slice()),
                "different recovery pending"
            );
        }
        // Establish current authority outside the lost database before
        // materializing any data. The old root and protected store must survive.
        let through = set.image.through;
        ensure!(
            through > 0
                && set.checkpoint["sequence"]
                    .as_str()
                    .and_then(|n| n.parse::<i64>().ok())
                    == Some(through)
                && protected(&guard.join(format!("{through:020}.json")))?
                    == canonical(&set.checkpoint)?
                && !guard
                    .join(format!("{:020}.intent", through + 1))
                    .try_exists()?,
            "stale recovery point"
        );
        let scratch = tempfile::tempdir_in(home.parent().context("missing parent")?)?;
        let root = scratch.path().canonicalize()?;
        #[cfg(windows)]
        let cleanup = pack::Scratch(&root, &set.inventory);
        set.image
            .restore(&dir, base.as_deref(), &root.join("controller.sqlite"))?;
        pack::stage_directories(&root, &set.directories)?;
        pack::verify(
            &dir.join("evidence.pack"),
            &set.inventory,
            Some((&root, &guard)),
        )?;
        let s = stage(&home, &root, &gate)?;
        ensure!(
            s.history.status() == set.checkpoint && storage::version(&s.db)? == set.database_schema,
            "checkpoint mismatch"
        );
        authorize_at_home(&s, &home, &dir)?;
        ensure!(coverage(&s)? == set.coverage, "coverage mismatch");
        let missing = pack::compare(&home, &guard, &set.inventory, &set.directories, true)?;
        let db = home.join("controller.sqlite");
        let lost = !db.try_exists()?;
        for name in [
            "controller.sqlite-wal",
            "controller.sqlite-shm",
            "controller.sqlite-journal",
        ] {
            let path = home.join(name);
            if path.try_exists()? {
                ensure!(!lost, "unresolved SQLite sidecar");
                let limit = if name.ends_with("-shm") { u64::MAX } else { 0 };
                let (file, _) = evidence::open_file(&path, limit, false)
                    .context("unresolved SQLite sidecar")?;
                preservation::single(&file)?;
            }
        }
        if !lost {
            let f = evidence::open_file(&db, u64::MAX, false)?.0;
            preservation::single(&f)?;
            let path = root.join("surviving.sqlite");
            std::io::copy(&mut &f, &mut File::create_new(&path)?)?;
            let current =
                Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            ensure!(
                History::open(&current, &root, Access::Staged(&home))?.status() == set.checkpoint,
                "surviving database mismatch"
            );
        }
        let mut response = json!({"schema":"recovery-report/1","set":set.id,"checkpoint":set.checkpoint,
            "from":set.image.from,"through":through,"positions":set.coverage["positions"],"positions_sha":set.coverage["positions_sha"],
            "journals":set.coverage["journals"].as_array().unwrap().len(),"inventory":pack::summary(&set.inventory),
            "absent_files":missing.files.len(),"absent_directories":missing.directories.len(),"lost_database":lost,"dispatch":false,"lost_decisions":0,
            "rpo_seconds":set.rpo_seconds,"rto_seconds":set.rto_seconds,"rpo_met":true,
            "age_seconds":governance::now()?.saturating_sub(set.created),"retention":"retain_all"});
        if let (Some(approval), Some(intent), Some(stamp)) = (approval, intent, stamp) {
            // All retained controllers require EXACT owner bytes on this same
            // stable lock. Fence before publishing the marker or filling data.
            // A crash on either side of marker publication/removal leaves
            // only the identical approved intent eligible to finish.
            if suffix.is_empty() {
                gate.write_all(stamp.as_bytes())?;
            }
            gate.sync_all()?;
            if !marked {
                evidence::publish(&pending, &intent)?;
            }
            challenge(
                &s,
                json!({"schema":"resume-intent/1","set":set.id,"approval":approval}),
            )?;
            pack::fill(&root, &home, &set.inventory, &missing)?;
            if lost {
                let mut tmp = tempfile::NamedTempFile::new_in(&home)?;
                std::io::copy(&mut File::open(root.join("controller.sqlite"))?, &mut tmp)?;
                tmp.as_file().sync_all()?;
                tmp.persist_noclobber(&db)?;
            }
            let final_store = stage(&home, &home, &gate)?;
            ensure!(
                final_store.history.status() == set.checkpoint
                    && coverage(&final_store)? == set.coverage,
                "installed data mismatch"
            );
            pack::compare(&home, &guard, &set.inventory, &set.directories, false)?;
            response["resumption"] = json!(challenge(
                &final_store,
                json!({"schema":"resumption/1","set":set.id,
                "approval":approval,"positions_sha":set.coverage["positions_sha"]})
            )?);
            // Do not clear a conflicting fence or shorten the owner binding.
            gate.rewind()?;
            let mut fenced = Vec::new();
            gate.read_to_end(&mut fenced)?;
            ensure!(
                fenced.strip_prefix(normal.as_slice()) == Some(stamp.as_bytes())
                    && evidence::bytes(&pending)? == intent,
                "recovery fence changed"
            );
            fs::remove_file(&pending)?;
            #[cfg(unix)]
            File::open(&home)?.sync_all()?;
            gate.set_len(normal.len() as u64)?;
            gate.sync_all()?;
        } else {
            response["verification"] = json!(challenge(
                &s,
                json!({"schema":"verified-set/1","receipt":key,
                "positions_sha":set.coverage["positions_sha"],"elapsed_ms":start.elapsed().as_millis()})
            )?);
        }
        drop(s);
        #[cfg(windows)]
        drop(cleanup);
        scratch.close()?;
        let elapsed = start.elapsed();
        response["elapsed_ms"] = json!(elapsed.as_millis());
        response["rto_met"] = json!(elapsed <= std::time::Duration::from_secs(set.rto_seconds));
        Ok(response)
    }
}
fn authorize_at_home(s: &Store, home: &Path, dir: &Path) -> Result<()> {
    ensure!(
        s.root.parent() == home.parent(),
        "incorrect staging boundary"
    );
    authorize(s, dir)
}

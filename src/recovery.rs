//! Same-host data recovery under the surviving owner and independent pins.
//! Staging has no operational locks and cannot issue work. A set contains
//! recovery values, never authority to replace the installation.
use crate::{
    evidence,
    experiment::{assessment, measurement, optimization, query},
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
    path::{Path, PathBuf},
    time::Instant,
};
use wire::{
    commands::{ExperimentId, canonical},
    hash,
};
mod forward;
mod image;
mod pack;
pub(crate) use forward::{retain_import, retained_manifest};
#[cfg(test)]
mod tests;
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
        /// Advance from this earlier verification receipt to the latest witnessed commit.
        #[arg(long)]
        forward: Option<String>,
        #[arg(long)]
        base: Option<PathBuf>,
    },
    /// Fill absent data only, after independent verification and operator review.
    Restore {
        dir: PathBuf,
        #[arg(long)]
        receipt: String,
        /// Advance from this earlier verification receipt to the latest witnessed commit.
        #[arg(long)]
        forward: Option<String>,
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
    #[serde(default)]
    retained_holds: BTreeSet<String>,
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
pub(crate) fn check_database(db: &Connection) -> Result<()> {
    // Logical row fingerprints do not cover persistent header settings.
    // Activation must leave a database the writer can actually reopen.
    ensure!(
        db.pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0))? == "wal",
        "unsupported recovery journal mode"
    );
    ensure!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))? == "ok"
            && !db.query_row(
                "SELECT EXISTS(SELECT * FROM pragma_foreign_key_check)",
                [],
                |r| r.get::<_, bool>(0)
            )?,
        "invalid database"
    );
    Ok(())
}
fn coverage(s: &Store) -> Result<(Value, BTreeSet<String>)> {
    let db = &s.db;
    check_database(db)?;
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
        measurement::verify(s, &experiment(e)?, &key)?;
    }
    for key in ids("SELECT id FROM analysis_revisions")? {
        crate::experiment::analysis::verify(db, &key)?;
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
            if evidence::staging(&f)? {
                continue;
            }
            ensure!(f.file_type()?.is_file(), "unexpected supervisor entry");
            seen.insert(f.file_name().to_string_lossy().into_owned());
        }
    }
    ensure!(logs == seen, "unaccounted supervisor journal");
    crate::inference::supervisor::check_coverage(s)?;
    // Access records can advance independently of the SQLite checkpoint.
    // An earlier set must not erase a later hold. Include approved intents
    // as well as completed reviews so an interrupted retry stays restricted.
    let mut retained = BTreeSet::new();
    let mut disclosures = optimization::recovery::Disclosures::default();
    let entries = s.history.access_ids()?.into_iter().map(|key| {
        let entry = s.history.read_access(&key)?;
        let d = &entry["decision"];
        let c = &d["context"];
        disclosures.record(key, d)?;
        if d["allowed"] == true
            && matches!(
                c["schema"].as_str(),
                Some("resume-intent/1" | "resumption/1")
            )
        {
            ensure!(
                d["actor"] == "local" && d["action"] == "administer",
                "invalid hold authority"
            );
            for hold in c["approval"]["holds"]
                .as_array()
                .context("missing hold references")?
            {
                let pin = hold.as_str().context("invalid hold reference")?;
                ensure!(crate::catalog::sha(pin), "invalid hold digest");
                retained.insert(pin.to_owned());
            }
        }
        Ok(entry)
    });
    crate::portable::verify_imports(s, entries)?;
    let optimization = optimization::recovery::positions(db, disclosures)?;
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
    let obligations = rows(
        "SELECT b.id,b.operation,o.assignment,a.id AS activity,a.funding,b.unit,b.amount,b.source,
        CAST(b.revision AS TEXT) AS revision,b.updated FROM obligations b JOIN operations o ON o.id=b.operation
        JOIN activities a ON a.id=o.activity WHERE ?='' AND b.evidence IS NULL ORDER BY b.rowid",
    )?;
    let unresolved = rows(
        "SELECT id,assignment,state,reconciliation FROM operations WHERE reconciliation='unresolved' AND ?='' ORDER BY id",
    )?;
    let positions = json!({"held":holds,"open_charges":charges,"open_obligations":obligations,"unresolved":unresolved,
        "optimization":optimization,
        "revocations":count("SELECT count(*) FROM revocations")?,"effects":count("SELECT count(*) FROM effect_evidence")?,
        "policies":count("SELECT count(*) FROM policies")?,"checkpoint":s.history.status()});
    Ok((
        json!({"journals":journals,"positions_sha":hash(&canonical(&positions)?),"positions":positions,
        "runs":runs.len(),"reports":count("SELECT count(*) FROM evaluations WHERE report_sha IS NOT NULL")?,
        "analyses":count("SELECT count(*) FROM analysis_revisions")?,
        "replications":count("SELECT count(*) FROM replications")?,
        "measurements":count("SELECT count(*) FROM measurements")?,"observations":count("SELECT count(*) FROM observations")?}),
        retained,
    ))
}
fn authorize(s: &Store, dir: &Path) -> Result<()> {
    s.permit_backup(dir)?;
    s.permit("integrity", "*")?;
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
        let home = storage::home_path(home)?;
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
            let (coverage, retained_holds) = coverage(&s)?;
            preservation::directory(&dir, true)?;
            let image = image::create(&s, &dir, base.as_deref(), base_sha)?;
            let (inventory, directories) = pack::write(&s, &dir.join("evidence.pack"))?;
            let checkpoint = s.history.status();
            let set = Set {
                schema: "recovery-set/3".into(),
                encoding: "canonical-json/1".into(),
                id: id(),
                created: governance::now()?,
                checkpoint: checkpoint.clone(),
                controller: crate::build()?,
                configuration: pack::file_sha(&guard.join("owner.json"))?,
                key_reference: "private_local_volume".into(),
                retention: "retain_all".into(),
                retained_holds,
                dependencies: vec![
                    "independent owner, access records, intents, checkpoints and allocation witnesses".into(),
                    "original host, external control directory and binding, volume keys, pinned methods, service receipts and current external resource evidence".into()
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
                "checkpoint":checkpoint,"replay":Value::Null,"from":set.image.from,"through":set.image.through,"inventory":pack::summary(&set.inventory),
                "elapsed_ms":start.elapsed().as_millis(),"restoration_verified":false}),
            );
        }
        let (dir, key, base, forward, request) = match self {
            Self::Verify {
                dir,
                receipt,
                base,
                forward,
            } => (dir, receipt, base, forward, None),
            Self::Restore {
                dir,
                receipt,
                base,
                forward,
                approve,
                policy,
                evidence,
            } => (
                dir,
                receipt,
                base,
                forward,
                Some((approve, policy, evidence)),
            ),
            _ => unreachable!(),
        };
        let owner = protected(&guard.join("owner.json"))?;
        let binding: Value = wire::decode(&owner)?;
        ensure!(
            binding["location"] == path_sha(&home)?
                && binding["owner"] == Caller::current()?.id()
                && binding["generation"] == "1",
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
        let mut set: Set = wire::decode(&bytes)?;
        ensure!(
            set.controller == crate::build()?,
            "recovery controller mismatch"
        );
        ensure!(
            set.schema == "recovery-set/3"
                && !set.directories.is_empty()
                && set.encoding == "canonical-json/1"
                && set.id == context["set"]
                && set.configuration == hash(&owner)
                && set.checkpoint["digest"] == proof["head"]
                && set.retention == "retain_all"
                && set.key_reference == "private_local_volume",
            "untrusted configuration"
        );
        let mut locks = storage::RecoveryLocks::acquire(&home, &guard, &owner)?;
        let anchor = set.image.through;
        let anchor_sha = proof["head"].clone();
        let (confirmed, observed) = forward::latest(&guard)?;
        let mut verified_through = None;
        let run = || -> Result<Value> {
            let through = if let Some(prior) = &forward {
                let earlier = receipt(&guard, prior)?;
                let decision = &earlier["decision"];
                ensure!(
                    earlier["head"] == anchor_sha
                        && decision["allowed"] == true
                        && decision["actor"] == "local"
                        && decision["action"] == "administer"
                        && decision["context"]["schema"] == "verified-set/1"
                        && decision["context"]["receipt"] == key
                        && decision["context"]["forward"].is_null()
                        && decision["context"]["positions_sha"] == set.coverage["positions_sha"],
                    "unverified recovery base"
                );
                confirmed
            } else {
                anchor
            };
            ensure!(
                anchor > 0
                    && confirmed == through
                    && observed == through
                    && set.checkpoint["sequence"]
                        .as_str()
                        .and_then(|n| n.parse::<i64>().ok())
                        == Some(anchor)
                    && protected(&guard.join(format!("{anchor:020}.json")))?
                        == canonical(&set.checkpoint)?,
                "stale recovery point"
            );
            let checkpoint: Value =
                wire::decode(&protected(&guard.join(format!("{through:020}.json")))?)?;
            let pending = home.join("recovery.pending");
            let mut approved = None;
            let approval = if let Some((approve, policy, evidence)) = request {
                let verified = receipt(&guard, &approve)?;
                let v = &verified["decision"];
                ensure!(
                    v["allowed"] == true
                        && v["actor"] == "local"
                        && v["context"]["schema"] == "verified-set/1"
                        && v["context"]["receipt"] == key
                        && v["action"] == "administer"
                        && v["context"]["forward"] == json!(forward)
                        && verified["head"] == checkpoint["digest"],
                    "unverified recovery point"
                );
                approved = Some(v["context"].clone());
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
                        && review.positions_sha == v["context"]["positions_sha"]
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
            locks.check(stamp.as_deref())?;
            let marked = pending.try_exists()?;
            if marked {
                ensure!(
                    intent.as_deref() == Some(evidence::bytes(&pending)?.as_slice()),
                    "different recovery pending"
                );
            }
            let scratch = tempfile::tempdir_in(home.parent().context("missing parent")?)?;
            let root = scratch.path().canonicalize()?;
            #[cfg(windows)]
            let cleanup = pack::Scratch(&root);
            pack::stage_directories(&root, &set.directories)?;
            pack::verify(
                &dir.join("evidence.pack"),
                &set.inventory,
                Some((&root, &guard)),
            )?;
            let replay_start = Instant::now();
            set.image
                .restore(&dir, base.as_deref(), &root.join("controller.sqlite"))?;
            let replay = if forward.is_some() {
                forward::advance(&home, &root, &guard, &mut set, through)?;
                json!({"anchor":anchor_sha,"verification":forward})
            } else {
                Value::Null
            };
            ensure!(set.checkpoint == checkpoint, "checkpoint mismatch");
            let image_ms = replay_start.elapsed().as_millis();
            let s = stage(&home, &root, locks.gate())?;
            ensure!(
                s.history.status() == set.checkpoint
                    && storage::version(&s.db)? == set.database_schema,
                "checkpoint mismatch"
            );
            authorize_at_home(&s, &home, &dir)?;
            let (covered, mut retained) = coverage(&s)?;
            ensure!(
                (forward.is_some() || covered == set.coverage)
                    && set.retained_holds.is_subset(&retained),
                "coverage mismatch"
            );
            set.coverage = covered;
            let binding = wire::digest(&(
                &set.inventory,
                &set.directories,
                &set.coverage,
                s.history.order(),
            ))?;
            if let Some(context) = approved {
                ensure!(
                    context["positions_sha"] == set.coverage["positions_sha"]
                        && context["material_sha"] == binding,
                    "unverified recovery point"
                );
            }
            if let Some(review) = &approval {
                let proposed: BTreeSet<String> = serde_json::from_value(review["holds"].clone())?;
                ensure!(retained.is_subset(&proposed), "missing retained hold");
                retained = proposed;
            }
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
                current.execute_batch("PRAGMA trusted_schema=OFF")?;
                ensure!(
                    storage::current(&current)?,
                    "surviving database schema mismatch"
                );
                check_database(&current)?;
                let survivor = History::open(&current, &root, Access::Staged(&home))?;
                ensure!(
                    survivor.status() == set.checkpoint && survivor.order() == s.history.order(),
                    "surviving database mismatch"
                );
            }
            locks.check(stamp.as_deref())?;
            verified_through = Some(through);
            let recovered = set.checkpoint["sequence"]
                .as_str()
                .context("invalid checkpoint")?
                .parse::<i64>()?;
            let gap = confirmed
                .checked_sub(recovered)
                .context("checkpoint overflow")?;
            ensure!(gap == 0, "uncovered decisions");
            let uncovered = if gap == 0 { Some(0u64) } else { None };
            let isolated_ms = start.elapsed().as_millis();
            let repair_start = Instant::now();
            let mut response = json!({"schema":"recovery-report/1","set":set.id,"checkpoint":set.checkpoint,
            "from":if forward.is_some(){anchor}else{set.image.from},"through":through,"confirmed_through":confirmed,"material_sha":binding,"positions":set.coverage["positions"],"positions_sha":set.coverage["positions_sha"],
            "journals":set.coverage["journals"].as_array().unwrap().len(),"inventory":pack::summary(&set.inventory),
            "absent_files":missing.files.len(),"absent_directories":missing.directories.len(),"lost_database":lost,"dispatch":false,"lost_decisions":gap,
            "replayed":if forward.is_some() { through - anchor } else {0},
            "retained_holds":retained,"replay":replay,"image_ms":image_ms,"isolated_ms":isolated_ms,
            "uncovered_confirmed_seconds":uncovered,"service_recovery_ms":null,
            "rpo_seconds":set.rpo_seconds,"rto_seconds":set.rto_seconds,"rpo_met":uncovered.is_some_and(|seconds|seconds<=set.rpo_seconds),
            "age_seconds":governance::now()?.saturating_sub(set.created),"retention":"retain_all"});
            if let (Some(approval), Some(intent), Some(stamp)) = (approval, intent, stamp) {
                // Fence the independent store before recreating any local locks.
                locks.fence(&stamp)?;
                if !marked {
                    evidence::publish(&pending, &intent)?;
                }
                challenge(
                    &s,
                    json!({"schema":"resume-intent/1","set":set.id,"approval":approval}),
                )?;
                #[cfg(test)]
                crate::integrity::interrupt("after_marker");
                pack::fill(&root, &home, &set.inventory, &missing)?;
                if lost {
                    let mut tmp = tempfile::NamedTempFile::new_in(&home)?;
                    std::io::copy(&mut File::open(root.join("controller.sqlite"))?, &mut tmp)?;
                    tmp.as_file().sync_all()?;
                    #[cfg(test)]
                    crate::integrity::interrupt("before_database");
                    tmp.persist_noclobber(&db)?;
                }
                #[cfg(unix)]
                File::open(&home)?.sync_all()?;
                locks.check(Some(&stamp))?;
                #[cfg(test)]
                crate::integrity::interrupt("after_database");
                let final_store = stage(&home, &home, locks.gate())?;
                let (installed, installed_holds) = coverage(&final_store)?;
                ensure!(
                    final_store.history.status() == set.checkpoint
                        && final_store.history.order() == s.history.order()
                        && installed == set.coverage
                        && installed_holds == retained,
                    "installed data mismatch"
                );
                pack::compare(&home, &guard, &set.inventory, &set.directories, false)?;
                authorize_at_home(&final_store, &home, &dir)?;
                response["resumption"] = json!(challenge(
                    &final_store,
                    json!({"schema":"resumption/1","set":set.id,
                "approval":approval,"positions_sha":set.coverage["positions_sha"]})
                )?);
                locks.check(Some(&stamp))?;
                ensure!(
                    evidence::bytes(&pending)? == intent,
                    "recovery fence changed"
                );
                #[cfg(test)]
                crate::integrity::interrupt("after_resumption");
                fs::remove_file(&pending)?;
                #[cfg(unix)]
                File::open(&home)?.sync_all()?;
                #[cfg(test)]
                crate::integrity::interrupt("after_marker_removal");
                locks.clear(&stamp)?;
                response["repair_ms"] = json!(repair_start.elapsed().as_millis());
            } else {
                response["verification"] = json!(challenge(
                    &s,
                    json!({"schema":"verified-set/1","receipt":key,"forward":forward,"material_sha":binding,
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
        };
        run().with_context(||json!({"schema":"recovery-refusal/1","snapshot":anchor,
            "highest_checkpoint":confirmed,"highest_observed":observed,"verified_through":verified_through,
            "unverified_since_snapshot":if verified_through.is_some(){0}else{(confirmed-anchor).max(0)},
            "lost_decisions":null,"uncovered_confirmed_seconds":null,"rpo_met":false,
            "elapsed_ms":start.elapsed().as_millis(),"dispatch":false}).to_string())
    }
}
fn authorize_at_home(s: &Store, home: &Path, dir: &Path) -> Result<()> {
    ensure!(
        s.root.parent() == home.parent(),
        "incorrect staging boundary"
    );
    authorize(s, dir)
}

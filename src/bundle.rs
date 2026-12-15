//! Portable exports are data only. Checking one never dispatches an adapter.
use crate::{
    analysis, controller, evidence,
    storage::{Experiment, Store},
};
use anyhow::{Context, Result, ensure};
use contracts::{Plan, digest, hash};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: String,
    record_sha: String,
    plan_sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ablation: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    programs: Option<Value>,
}

fn object(root: &Path, sha: &str) -> Result<PathBuf> {
    ensure!(
        sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid object digest"
    );
    Ok(root.join("objects").join(sha))
}

pub fn export(db: &Store, id: &str, dir: &Path) -> Result<Value> {
    let r = controller::verify(db, id)?;
    ensure!(
        r.experiment.state != "active",
        "finish the experiment before export"
    );
    fs::create_dir(dir).context("choose a new export directory")?;
    let record_sha = evidence::save(&dir.join("records/experiment.json"), &r.experiment)?;
    let plan_sha = evidence::save(&object(dir, &r.experiment.plan_sha)?, &r.plan)?;
    ensure!(plan_sha == r.experiment.plan_sha, "plan encoding mismatch");
    for op in r.experiment.runs.iter().flat_map(|r| &r.operations) {
        let receipt = op.receipt_sha.as_ref().context("operation pending")?;
        for (name, sha) in [("request.json", &op.request_sha), ("receipt.json", receipt)] {
            let bytes = evidence::bytes(&db.folder(&op.id).join(name))?;
            ensure!(hash(&bytes) == *sha, "object changed during export");
            evidence::publish(&object(dir, sha)?, &bytes)?;
        }
    }
    let manifest = Manifest {
        schema: "export/1".into(),
        record_sha,
        plan_sha,
        ablation: analysis::ablation(&r),
        programs: analysis::program_report(&r),
    };
    let seal = evidence::save(&dir.join("export.json"), &manifest)?;
    check(dir, Some(&seal))
}
pub fn check(dir: &Path, expected: Option<&str>) -> Result<Value> {
    let (record, seal) = read_record(dir, expected)?;
    Ok(json!({"summary":analysis::summary(&record),"integrity":"verified","export_sha":seal}))
}
pub fn read_record(dir: &Path, expected: Option<&str>) -> Result<(controller::Record, String)> {
    for folder in [dir.to_owned(), dir.join("objects"), dir.join("records")] {
        ensure!(
            fs::symlink_metadata(folder)?.is_dir(),
            "invalid evidence directory"
        );
    }
    let bytes = evidence::bytes(&dir.join("export.json"))?;
    let seal = hash(&bytes);
    ensure!(
        expected.is_none_or(|sha| sha == seal),
        "export seal mismatch"
    );
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    ensure!(manifest.schema == "export/1", "unsupported export");
    let e: Experiment =
        evidence::checked(&dir.join("records/experiment.json"), &manifest.record_sha)?;
    ensure!(
        e.plan_sha == manifest.plan_sha && e.state != "active",
        "wrong or incomplete plan"
    );
    let p: Plan = evidence::checked(&object(dir, &e.plan_sha)?, &e.plan_sha)?;
    ensure!(digest(&p)? == e.plan_sha, "noncanonical plan");
    let record = controller::validate_record(e, p, |_, _, sha| {
        let bytes = evidence::bytes(&object(dir, sha)?)?;
        ensure!(hash(&bytes) == sha, "object digest mismatch");
        Ok(bytes)
    })?;
    ensure!(
        manifest.ablation == analysis::ablation(&record),
        "ablation report drift"
    );
    ensure!(
        manifest.programs == analysis::program_report(&record),
        "program report drift"
    );
    Ok((record, seal))
}

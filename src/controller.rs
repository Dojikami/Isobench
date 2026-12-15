use crate::{
    evidence,
    storage::{Experiment, Run, Store, id},
    supervisor,
};
use anyhow::{Context, Result, bail, ensure};
use contracts::*;
use std::{env, path::Path, process::Command};

pub struct Record {
    pub experiment: Experiment,
    pub plan: Plan,
    pub receipts: Vec<Vec<Receipt>>,
}

fn job(plan: &Plan, run: &Run, prior: &[Receipt]) -> Result<Job> {
    if prior.is_empty() {
        return Ok(if plan.is_program() {
            Job::Build(plan.build(run.variant))
        } else {
            Job::Work(plan.work(run.variant))
        });
    }
    let Outcome::Submission(s) = &prior[0].outcome else {
        bail!("cannot evaluate a failed workload")
    };
    let sha = run.operations[0]
        .receipt_sha
        .clone()
        .context("submission not sealed")?;
    if plan.is_program() {
        Ok(Job::Grade(program::grade(plan, run.variant, s, sha)?))
    } else {
        Ok(Job::Evaluate(evaluation(plan, s, sha)))
    }
}

fn reconcile(req: &Request, receipt: &Receipt, prior: &[Receipt]) -> Result<()> {
    req.check_reply(receipt)?;
    let instance = match &receipt.outcome {
        Outcome::Report(r) => Some(&r.instance),
        Outcome::Grades(r) => Some(&r.instance),
        _ => None,
    };
    if let Some(instance) = instance {
        let Outcome::Submission(s) = &prior[0].outcome else {
            bail!("missing submission")
        };
        ensure!(
            instance != &s.environment.instance,
            "evaluation reused workload instance"
        );
    }
    Ok(())
}

// Walk back from the SQLite decisions through both files for each operation.
// Reconstruct inputs from the frozen plan, including the sealed scoring target.
pub fn verify(db: &Store, key: &str) -> Result<Record> {
    let experiment = db.get(key)?;
    let plan = db.plan(&experiment)?;
    validate_record(experiment, plan, |op, name, sha| {
        let file = db.folder(op).join(name);
        let bytes = evidence::bytes(&file)?;
        ensure!(
            hash(&bytes) == sha,
            "digest mismatch for {}",
            file.display()
        );
        Ok(bytes)
    })
}
pub fn validate_record(
    experiment: Experiment,
    plan: Plan,
    read: impl Fn(&str, &str, &str) -> Result<Vec<u8>>,
) -> Result<Record> {
    plan.validate(experiment.external)?;
    ensure!(
        valid_id(&experiment.id)
            && valid_id(&experiment.command_id)
            && experiment.parent.as_deref().is_none_or(valid_id),
        "invalid record ID"
    );
    ensure!(
        matches!(
            experiment.state.as_str(),
            "active" | "concluded" | "cancelled"
        ),
        "invalid experiment state"
    );
    let mut ids = std::collections::HashSet::new();
    let width = plan.variants.len();
    ensure!(
        experiment.runs.len() == plan.repetitions as usize * width,
        "incomplete matrix"
    );
    let mut receipts = Vec::new();
    for (n, run) in experiment.runs.iter().enumerate() {
        ensure!(
            run.variant == plan.scheduled((n / width) as u32 + 1, n % width)
                && run.repetition as usize == 1 + n / width
                && valid_id(&run.id),
            "wrong planned run"
        );
        ensure!(ids.insert(&run.id), "duplicate run");
        let mut prior = vec![];
        for (i, op) in run.operations.iter().enumerate() {
            let expected_stage = if i == 0 { "work" } else { "evaluate" };
            ensure!(
                i < 2 && op.stage == expected_stage && i == prior.len(),
                "broken operation order"
            );
            ensure!(
                valid_id(&op.id)
                    && ids.insert(&op.id)
                    && op.receipt_sha.is_some() == op.finished.is_some(),
                "invalid operation record"
            );
            let req: Request =
                serde_json::from_slice(&read(&op.id, "request.json", &op.request_sha)?)?;
            ensure!(
                req.schema == "request/1"
                    && req.operation == op.id
                    && req.run == run.id
                    && req.timeout_s == plan.timeout_s
                    && req.job == job(&plan, run, &prior)?,
                "assignment drift"
            );
            if let Some(sha) = &op.receipt_sha {
                let r: Receipt = serde_json::from_slice(&read(&op.id, "receipt.json", sha)?)?;
                reconcile(&req, &r, &prior)?;
                prior.push(r);
            }
        }
        let count = prior
            .last()
            .and_then(|r| crate::storage::outcome_state(&r.outcome).1);
        ensure!(
            count == run.accepted && (run.evaluation == "completed") == count.is_some(),
            "score mismatch"
        );
        let phase = |i: usize| match prior.get(i) {
            Some(r) => crate::storage::outcome_state(&r.outcome).0,
            None if run.operations.len() > i => "running",
            None if experiment.state == "cancelled" => "cancelled",
            None => "pending",
        };
        let work = phase(0);
        let scoring = if matches!(
            prior.first().map(|r| &r.outcome),
            Some(Outcome::Failed { .. })
        ) {
            "blocked"
        } else {
            phase(1)
        };
        ensure!(
            work == run.workload && scoring == run.evaluation,
            "activity state mismatch"
        );
        ensure!(
            experiment.state == "active" || !matches!(scoring, "pending" | "running"),
            "premature conclusion"
        );
        receipts.push(prior);
    }
    Ok(Record {
        experiment,
        plan,
        receipts,
    })
}

pub fn drive(
    db: &mut Store,
    key: &str,
    profile: Option<&Path>,
    mut steps: Option<u32>,
) -> Result<Record> {
    let backend = supervisor::identity(profile)?;
    let mut issued = None;
    loop {
        let record = verify(db, key)?;
        let e = &record.experiment;
        ensure!(
            backend == e.backend && profile.is_some() == e.external,
            "backend drift"
        );
        if e.state != "active" {
            return Ok(record);
        }
        if let Some(owner) = db.outstanding()? {
            ensure!(owner == key, "reserved by {owner}, resume it first");
        }
        let Some((i, run)) = e
            .runs
            .iter()
            .enumerate()
            .find(|(_, r)| matches!(r.evaluation.as_str(), "pending" | "running"))
        else {
            db.close(key, false)?;
            return verify(db, key);
        };
        if steps == Some(0) {
            return Ok(record);
        }
        let prior = &record.receipts[i];
        let Some(op) = run.operations.get(prior.len()) else {
            let req = Request {
                schema: "request/1".into(),
                operation: id(),
                run: run.id.clone(),
                timeout_s: record.plan.timeout_s,
                job: job(&record.plan, run, prior)?,
            };
            db.admit(key, &req)?;
            issued = Some(req.operation);
            continue;
        };
        let dir = db.folder(&op.id);
        let req: Request = evidence::checked(&dir.join("request.json"), &op.request_sha)?;
        let mut child = Command::new(env::current_exe()?);
        child
            .arg("supervise")
            .arg(&dir)
            .arg(&backend)
            .arg(&op.request_sha);
        // Only the process that committed a new assignment may authorize a first dispatch.
        if issued.take().as_ref() != Some(&op.id) {
            child.arg("--reconcile");
        }
        if let Some(p) = profile {
            child.arg("--adapter").arg(p);
        }
        eprintln!("{} {} run {} operation {}", key, op.stage, run.id, op.id);
        ensure!(
            child.status()?.success(),
            "unsettled operation {}, use resume {key} after checking the adapter",
            op.id
        );
        let bytes = evidence::bytes(&dir.join("receipt.json"))?;
        let receipt: Receipt = serde_json::from_slice(&bytes)?;
        reconcile(&req, &receipt, prior)?;
        db.settle(&receipt, &hash(&bytes))?;
        steps = steps.map(|n| n - 1);
        // A known service failure should not send the rest of a matrix to a broken backend.
        if profile.is_some()
            && matches!(
                receipt.outcome,
                Outcome::Failed {
                    reason: Failure::Infrastructure | Failure::Protocol
                }
            )
        {
            steps = Some(0);
        }
    }
}

//! State transitions committed together with their command receipt.
use super::*;
use rusqlite::{Transaction, params};
use wire::commands::*;

pub fn active(tx: &Connection, e: &ExperimentId) -> Result<()> {
    ensure!(
        tx.query_row(
            "SELECT state FROM experiments WHERE id=?",
            [e.as_str()],
            |r| r.get::<_, String>(0)
        )
        .optional()?
        .as_deref()
            == Some("active"),
        "experiment_not_active"
    );
    Ok(())
}
fn add_run(
    tx: &Transaction<'_>,
    e: &ExperimentId,
    p: &PlannedRunId,
    prior: Option<&RunId>,
    d: &Definition,
    funds: (&str, &str),
    origin: (&str, &CommandId),
) -> Result<RunId> {
    let run: RunId = fresh();
    let work: ActivityId = fresh();
    let eval: ActivityId = fresh();
    let evaluation: EvaluationId = fresh();
    for (a, kind, fund, deliverable) in [
        (&work, "workload", funds.0, "published_submission"),
        (
            &eval,
            "evaluation",
            funds.1,
            "checked_assessment_or_documented_gap",
        ),
    ] {
        tx.execute("INSERT INTO activities(id,experiment,kind,funding,required,deliverable) VALUES(?,?,?,?,1,?)",params![a.as_str(),e.as_str(),kind,fund,deliverable])?;
    }
    tx.execute(
        "INSERT INTO dependencies VALUES(?,?,?)",
        params![e.as_str(), eval.as_str(), work.as_str()],
    )?;
    tx.execute(
        "INSERT INTO executions(id,experiment,planned,predecessor,activity,owner,origin) VALUES(?,?,?,?,?,?,?)",
        params![
            run.as_str(),
            e.as_str(),
            p.as_str(),
            prior.map(RunId::as_str),
            work.as_str(),origin.0,origin.1.as_str()
        ],
    )?;
    tx.execute(
        "INSERT INTO evaluations(id,experiment,source_run,activity) VALUES(?,?,?,?)",
        params![evaluation.as_str(), e.as_str(), run.as_str(), eval.as_str()],
    )?;
    for t in &d.plan.tasks {
        let task = TaskId::try_from(t.id.clone()).map_err(anyhow::Error::msg)?;
        tx.execute(
            "INSERT INTO planned_tasks(run,task) VALUES(?,?)",
            params![run.as_str(), task.as_str()],
        )?;
    }
    Ok(run)
}
pub(super) fn start(
    tx: &Transaction<'_>,
    p: &planning::Prepared,
    (work_funding, evaluation_funding): (&str, &str),
    origin: (&str, &CommandId),
    replica: Option<(&ExperimentId, &str)>,
    admissions: Option<u32>,
) -> Result<Value> {
    let e: ExperimentId = fresh();
    let d = &p.definition;
    tx.execute(
        "INSERT INTO experiments VALUES(?,'active',1,?,NULL)",
        params![e.as_str(), d.plan.objective],
    )?;
    tx.execute(
        "INSERT INTO plans VALUES(?,1,?,?,?,?)",
        params![
            e.as_str(),
            p.fingerprint,
            serde_json::to_vec(d)?,
            work_funding,
            evaluation_funding
        ],
    )?;
    if let Some((source, expect)) = replica {
        replication::link(tx, source, &e, expect)?;
    }
    let mut runs = vec![];
    crate::admission::initialize(tx, e.as_str(), &d.pins, admissions)?;
    for (c, n) in d.coordinates() {
        let row: PlannedRunId = fresh();
        tx.execute(
            "INSERT INTO planned_runs VALUES(?,?,1,?,?)",
            params![row.as_str(), e.as_str(), c as i64, n as i64],
        )?;
        runs.push(add_run(
            tx,
            &e,
            &row,
            None,
            d,
            (work_funding, evaluation_funding),
            origin,
        )?);
    }
    Ok(json!({"experiment":e,"preview_sha":p.fingerprint,"runs":runs}))
}

pub fn apply(
    tx: &Transaction<'_>,
    action: &Action,
    prepared: Option<&planning::Prepared>,
    effect: Option<crate::inference::Evidence>,
    origin: (&str, &CommandId),
) -> Result<Value> {
    match action {
        Action::Start {
            work_funding,
            evaluation_funding,
            ..
        }
        | Action::Replicate {
            work_funding,
            evaluation_funding,
            ..
        } => {
            ensure!(
                wire::id(work_funding) && wire::id(evaluation_funding),
                "invalid_funding_reference"
            );
            let p = prepared.context("plan_required")?;
            if let Action::Start {
                expect: Some(sha), ..
            } = action
            {
                ensure!(*sha == p.fingerprint, "plan_changed");
            }
            let replica = match action {
                Action::Replicate { source, expect, .. } => Some((source, expect.as_str())),
                _ => None,
            };
            start(
                tx,
                p,
                (work_funding, evaluation_funding),
                origin,
                replica,
                None,
            )
        }
        Action::Retry { experiment: e, run } => {
            active(tx, e)?;
            let (planned,data,wf,ef):(String,Vec<u8>,String,String)=tx.query_row(
                "SELECT x.planned,p.frozen,p.work_funding,p.evaluation_funding FROM executions x
                 JOIN planned_runs b ON b.id=x.planned JOIN plans p ON p.experiment=b.experiment AND p.revision=b.revision
                 JOIN evaluations v ON v.source_run=x.id AND v.predecessor IS NULL
                 WHERE x.experiment=? AND x.id=? AND x.state NOT IN ('pending','running')
                 AND NOT EXISTS(SELECT 1 FROM activities WHERE id IN (x.activity,v.activity) AND state IN ('pending','running','finalizing'))
                 AND NOT EXISTS(SELECT 1 FROM evaluations ev JOIN activities a ON a.id=ev.activity WHERE ev.source_run=x.id AND a.state IN ('pending','running','finalizing'))
                 AND NOT EXISTS(SELECT 1 FROM operations WHERE run=x.id AND reconciliation<>'resolved')
                 AND NOT EXISTS(SELECT 1 FROM executions WHERE predecessor=x.id)",
                params![e.as_str(),run.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?.context("retry_unavailable")?;
            let planned = PlannedRunId::try_from(planned).map_err(anyhow::Error::msg)?;
            let d = wire::decode(&data)?;
            let next = add_run(tx, e, &planned, Some(run), &d, (&wf, &ef), origin)?;
            bump(tx, e)?;
            Ok(json!({"experiment":e,"planned":planned,"run":next,"predecessor":run}))
        }
        Action::Measure { .. } => bail!("measurement preparation required"),
        Action::Optimize { .. } => bail!("optimization preparation required"),
        Action::Analyze { .. } => bail!("analysis preparation required"),
        Action::Reassess { .. } => bail!("evaluation approval required"),
        Action::Evaluate {
            experiment,
            evaluation,
            steps,
        } => {
            ensure!((1..=2).contains(steps), "invalid_steps");
            Ok(json!({"experiment":experiment,"evaluation":evaluation,"accepted_steps":steps}))
        }
        Action::Resume {
            experiment: e,
            steps,
            load,
        } => {
            active(tx, e)?;
            ensure!((1..=256).contains(steps), "invalid_steps");
            let mut refs = json!({"experiment":e,"accepted_steps":steps});
            if let Some(target) = load {
                ensure!(target.steps() == *steps, "invalid_steps");
                refs["load"] = json!(target);
            }
            Ok(refs)
        }
        Action::CancelEvaluation {
            experiment: e,
            evaluation,
        } => {
            // A staged role failure may already have closed this activity.
            // Never convert a stored response into a published result here.
            let (activity, state): (String, String) = tx.query_row(
                "SELECT a.id,a.state FROM evaluations v JOIN activities a ON a.id=v.activity
                 WHERE v.id=? AND v.experiment=? AND v.report_sha IS NULL",
                params![evaluation.as_str(), e.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let state = match state.as_str() {
                "pending" | "finalizing" => {
                    tx.execute(
                        "UPDATE activities SET state='cancelled',reason='owner_cancelled',
                         revision=revision+1 WHERE id=?",
                        [&activity],
                    )?;
                    tx.execute(
                        "UPDATE evaluations SET outcome='unverified',gap='owner_cancelled',
                         pending=NULL WHERE id=?",
                        [evaluation.as_str()],
                    )?;
                    crate::admission::activity_end(tx, &activity)?;
                    bump(tx, e)?;
                    "cancelled"
                }
                closed @ ("cancelled" | "failed" | "timed_out") => closed,
                _ => bail!("unsettled evaluation operation"),
            };
            Ok(json!({"experiment":e,"evaluation":evaluation,"activity":activity,"state":state}))
        }
        Action::Cancel { experiment: e } => {
            active(tx, e)?;
            tx.execute(
                "UPDATE experiments SET state='cancelled',revision=revision+1 WHERE id=?",
                [e.as_str()],
            )?;
            tx.execute("UPDATE executions SET state='cancelled' WHERE experiment=? AND state IN ('pending','running')",[e.as_str()])?;
            crate::organization::restrict(tx)?;
            tx.execute("UPDATE activities SET revision=revision+1,state='cancelled',reason='owner_cancelled' WHERE experiment=? AND state IN ('pending','running','finalizing')",[e.as_str()])?;
            tx.execute("UPDATE planned_tasks SET disposition='cancelled' WHERE disposition='pending' AND run IN (SELECT id FROM executions WHERE experiment=?)",[e.as_str()])?;
            tx.execute("UPDATE publications SET state='cancelled' WHERE state='pending' AND run IN (SELECT id FROM executions WHERE experiment=?)",[e.as_str()])?;
            tx.execute("UPDATE evaluations SET gap='owner_cancelled',pending=NULL WHERE experiment=? AND activity IN (SELECT id FROM activities WHERE state='cancelled')",[e.as_str()])?;
            let mut stmt=tx.prepare("SELECT DISTINCT b.scope FROM balances b WHERE experiment=? AND level='activity' AND settled=0")?;
            for activity in stmt.query_map([e.as_str()], |r| r.get::<_, String>(0))? {
                crate::admission::activity_end(tx, &activity?)?;
            }
            Ok(json!({"experiment":e,"state":"cancelled"}))
        }
        Action::Conclude {
            experiment: e,
            findings,
        } => {
            active(tx, e)?;
            ensure!(
                !findings.trim().is_empty() && findings.len() <= 16384,
                "findings_required"
            );
            ensure!(tx.execute("UPDATE experiments SET state='concluded',findings=?,revision=revision+1
                WHERE id=? AND NOT EXISTS(SELECT 1 FROM activities WHERE experiment=? AND required AND state IN ('pending','running','finalizing'))",
                params![findings,e.as_str(),e.as_str()])?==1,"required_activity_open");
            Ok(json!({"experiment":e,"state":"concluded"}))
        }
        Action::Reconcile {
            experiment,
            operation,
        } => {
            let evidence = effect.context("inference_evidence_unavailable")?;
            let (references, changed) = evidence.apply(
                tx,
                experiment.as_str(),
                operation.as_str(),
                origin.1.as_str(),
            )?;
            if changed {
                bump(tx, experiment)?;
            }
            Ok(references)
        }
        Action::Charge {
            experiment: e,
            operation,
            unit,
            amount,
            source,
        } => {
            ensure!(
                wire::id(unit)
                    && wire::id(source)
                    && amount
                        .parse::<u64>()
                        .is_ok_and(|n| n > 0 && n.to_string() == *amount),
                "invalid_charge"
            );
            let obligation: ObligationId = fresh();
            ensure!(tx.execute("INSERT INTO obligations SELECT ?,id,?,?,?,1,CAST(unixepoch() AS TEXT),NULL FROM operations
                WHERE id=? AND activity IN (SELECT id FROM activities WHERE experiment=?)
                AND NOT EXISTS(SELECT 1 FROM obligations WHERE source=?)",
                params![obligation.as_str(),source,amount,unit,operation.as_str(),e.as_str(),source])?==1,"invalid_operation_or_duplicate_charge");
            bump(tx, e)?;
            Ok(json!({"experiment":e,"obligation":obligation}))
        }
        Action::Settle {
            experiment: e,
            obligation,
            evidence,
        } => {
            ensure!(crate::catalog::sha(evidence), "invalid_evidence_reference");
            ensure!(tx.execute("UPDATE obligations SET evidence=?,revision=revision+1,updated=CAST(unixepoch() AS TEXT)
                WHERE id=? AND evidence IS NULL AND operation IN (SELECT o.id FROM operations o JOIN activities a ON a.id=o.activity WHERE a.experiment=?)",
                params![evidence,obligation.as_str(),e.as_str()])?==1,"obligation_unavailable");
            bump(tx, e)?;
            Ok(json!({"experiment":e,"obligation":obligation,"recorded":true}))
        }
    }
}
pub fn bump(tx: &Connection, e: &ExperimentId) -> Result<()> {
    ensure!(
        tx.execute(
            "UPDATE experiments SET revision=revision+1 WHERE id=?",
            [e.as_str()]
        )? == 1,
        "experiment_missing"
    );
    Ok(())
}

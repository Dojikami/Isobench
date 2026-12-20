//! Evaluation activities consume preserved inputs. Reports use the same
//! create-only publication and transaction boundary as workload evidence.
use super::*;
use crate::{
    evaluation::{Inputs, Review},
    preservation,
    record::Record,
};
use wire::{Role, Verdict};

fn bind(db: &Connection, r: &Record, inputs: &Inputs) -> Result<()> {
    for a in &inputs.attempts {
        ensure!(db.query_row("SELECT EXISTS(SELECT 1 FROM attempts WHERE run=? AND task=? AND number=? AND source=? AND selected)",
            params![r.run,a.task,a.number,a.source],|row| row.get::<_,bool>(0))?,"wrong selected attempt");
        db.execute(
            "INSERT INTO assessment_targets VALUES(?,?,?,?,?) ON CONFLICT(target) DO NOTHING",
            params![r.run, a.task, a.number, inputs.input_sha, a.target],
        )?;
    }
    Ok(())
}
pub(super) fn original(db: &Connection, r: &Record, verified: bool) -> Result<()> {
    let inputs = r.inputs()?;
    if verified {
        bind(db, r, &inputs)?;
    }
    let id = db.query_row(
        "SELECT id FROM evaluations WHERE source_run=? AND predecessor IS NULL",
        [&r.run],
        |row| row.get(0),
    )?;
    let review = Review {
        id,
        controller: r.definition.controller.clone(),
        policy: r.policy_record()?,
    };
    let seal = r.submission().filter(|_| verified).map(|(_, s)| s);
    ensure!(
        db.execute(
            "UPDATE evaluations SET target=?,policy=?,input_sha=? WHERE id=? AND policy IS NULL",
            params![
                seal,
                serde_json::to_vec(&review)?,
                inputs.input_sha,
                review.id
            ]
        )? == 1,
        "duplicate evaluation target"
    );
    Ok(())
}

pub(super) fn commission(
    db: &Connection,
    cmd: &Action,
    r: &Record,
    install: &Installation,
    actor: &str,
) -> Result<Value> {
    let Action::Reassess {
        experiment: e,
        run,
        previous,
        target,
        kind,
        reason,
        funding,
    } = cmd
    else {
        bail!("not a review")
    };
    ensure!(
        wire::id(funding) && !reason.trim().is_empty() && reason.len() <= 2048,
        "invalid review terms"
    );
    let (work,prior):(String,Option<Vec<u8>>)=db.query_row(
        "SELECT x.activity,(SELECT policy FROM evaluations WHERE source_run=x.id AND kind<>'exploratory' ORDER BY rowid DESC LIMIT 1)
        FROM evaluations v JOIN executions x ON x.id=v.source_run
        JOIN activities a ON a.id=v.activity JOIN experiments e ON e.id=x.experiment
        JOIN publications p ON p.run=x.id WHERE x.experiment=? AND x.id=? AND v.id=? AND v.target=?
        AND x.state='completed' AND p.state='verified' AND a.state IN ('completed','failed','timed_out','cancelled')
        AND e.state IN ('active','concluded') AND NOT EXISTS(SELECT 1 FROM evaluations WHERE predecessor=v.id)",
        params![e.as_str(),run.as_str(),previous.as_str(),target],|row|Ok((row.get(0)?,row.get(1)?)))
        .optional()?.context("stale or unsealed evaluation")?;
    ensure!(
        r.submission().is_some_and(|(_, s)| s == target)
            && r.definition.plan.method == install.pins.method,
        "wrong evaluation source"
    );
    let p = install
        .pins
        .evaluation
        .as_ref()
        .context("evaluation approval required")?;
    p.current()?;
    p.bound(&r.definition)?;
    for role in [Role::Assessor, Role::Checker] {
        install.code(role)?;
    }
    let old = if let Some(bytes) = prior {
        wire::decode::<Review>(&bytes)?.policy
    } else {
        r.policy_record()?
    };
    let method = old.method()?;
    // Commissioning a correction approves the method for future comparisons.
    // Only verified publication selects a result. Exploration changes neither.
    let same = p.criterion == old.criterion && p.scope == old.scope;
    ensure!(
        match kind.as_str() {
            "repeat" => same && p.method()? == method && p.corrects.is_none(),
            "correction" => same && p.corrects.as_ref() == Some(&method) && p.method()? != method,
            "exploratory" => p.corrects.is_none(),
            _ => false,
        },
        "invalid review classification"
    );
    let inputs = r.inputs()?;
    bind(db, r, &inputs)?;
    let activity = id();
    let review = Review {
        id: id(),
        policy: p.clone(),
        controller: crate::build()?,
    };
    db.execute(
        "INSERT INTO activities(id,experiment,kind,funding,required,deliverable)
        VALUES(?,?,'evaluation',?,1,'checked_assessment_or_documented_gap')",
        params![activity, e.as_str(), funding],
    )?;
    db.execute(
        "INSERT INTO dependencies VALUES(?,?,?)",
        params![e.as_str(), activity, work],
    )?;
    db.execute("INSERT INTO evaluations(id,experiment,source_run,activity,target,predecessor,kind,reason,policy,input_sha)
        VALUES(?,?,?,?,?,?,?,?,?,?)",params![review.id,e.as_str(),r.run,activity,target,previous.as_str(),kind,reason,serde_json::to_vec(&review)?,inputs.input_sha])?;
    crate::admission::precheck(db, &r.definition, e.as_str(), &activity, actor, true, None)?;
    decision::bump(db, e)?;
    Ok(
        json!({"experiment":e,"evaluation":review.id,"activity":activity,"previous":previous,
        "target":target,"input_sha":inputs.input_sha,"method_sha":p.method()?,"criterion":p.criterion,"kind":kind}),
    )
}

// Check the exact activity before staging anything. A pending evaluation
// cannot cancel or strand a workload that has yet to publish its handoff.
pub(super) fn cancellable(
    store: &Store,
    e: &ExperimentId,
    id: &EvaluationId,
) -> Result<Option<Record>> {
    let (run, review, running): (String, bool, bool) = store.db.query_row(
        "SELECT v.source_run,v.predecessor IS NOT NULL,
            EXISTS(SELECT 1 FROM operations WHERE activity=v.activity AND state='running')
         FROM evaluations v JOIN activities a ON a.id=v.activity JOIN experiments e ON e.id=v.experiment
         JOIN publications p ON p.run=v.source_run
         WHERE v.id=? AND e.id=? AND e.state IN ('active','concluded')
         AND v.target IS NOT NULL AND p.state='verified' AND v.report_sha IS NULL
         AND a.kind='evaluation' AND a.state IN ('pending','running','finalizing')",
        params![id.as_str(), e.as_str()],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional()?.context("evaluation not open for cancellation")?;
    if !running {
        return Ok(None);
    }
    let r = if review {
        store.load_review(id.as_str())?
    } else {
        store.load(&run)?
    };
    ensure!(
        matches!(
            r.verify()?,
            crate::record::Stage::Assessing | crate::record::Stage::Checking
        ),
        "evaluation operation mismatch"
    );
    Ok(Some(r))
}

pub(super) fn permit(
    store: &Store,
    e: &ExperimentId,
    id: &str,
    install: &Installation,
) -> Result<()> {
    let pending:bool=store.db.query_row("SELECT v.pending IS NOT NULL FROM evaluations v JOIN activities a ON a.id=v.activity
        WHERE v.id=? AND v.experiment=? AND v.predecessor IS NOT NULL AND a.state IN ('pending','running','finalizing')",
        params![id,e.as_str()],|row|row.get(0)).optional()?.context("closed evaluation")?;
    let r = store.load_review(id)?;
    let review = r.review.as_ref().context("missing evaluation")?;
    ensure!(
        !store.running(&r.run)
            && review.controller == crate::build()?
            && install.pins.method == r.definition.plan.method
            && install.pins.evaluation.as_ref() == Some(&review.policy),
        "review installation changed or busy"
    );
    if !pending && !r.verify()?.running() {
        review.policy.current()?;
    }
    Ok(())
}

pub(super) fn verify_binding(db: &Connection, r: &Record, activity: &str) -> Result<()> {
    let inputs = r.inputs()?;
    let bytes:Vec<u8>=db.query_row("SELECT policy FROM evaluations WHERE activity=? AND source_run=? AND input_sha=? AND target=? AND pending IS NULL",
        params![activity,r.run,inputs.input_sha,r.submission().context("missing target")?.1],|row|row.get(0))?;
    let review: Review = wire::decode(&bytes)?;
    ensure!(
        review.policy == r.policy_record()? && r.review.as_ref().is_none_or(|v| v.id == review.id),
        "evaluation mismatch"
    );
    for a in inputs.attempts {
        ensure!(db.query_row("SELECT EXISTS(SELECT 1 FROM assessment_targets WHERE target=? AND run=? AND task=? AND number=? AND input_sha=?)",
            params![a.target,r.run,a.task,a.number,inputs.input_sha],|row|row.get::<_,bool>(0))?,"wrong assessment target");
    }
    Ok(())
}

pub(super) fn gap(
    store: &mut Store,
    e: &ExperimentId,
    activity: &str,
    r: &Record,
    reason: &str,
) -> Result<()> {
    let tx = store.db.transaction_with_behavior(Immediate)?;
    if tx.query_row(
        "SELECT policy IS NULL FROM evaluations WHERE activity=?",
        [activity],
        |row| row.get::<_, bool>(0),
    )? {
        original(&tx, r, false)?;
    }
    ensure!(tx.execute("UPDATE activities SET state='finalizing',revision=revision+1 WHERE id=? AND state IN ('pending','finalizing')",[activity])?==1,"closed evaluation");
    tx.execute(
        "UPDATE evaluations SET pending='inconclusive',gap=? WHERE activity=?",
        params![reason, activity],
    )?;
    decision::bump(&tx, e)?;
    store.history.commit(tx, "evaluation.evidence_gap")?;
    finalize(store, e, activity, r)?;
    Ok(())
}

#[derive(serde::Serialize)]
struct Judgment {
    target: String,
    task: Option<String>,
    number: Option<i64>,
    verdict: Verdict,
    limitation: Option<String>,
}

fn report(db: &Connection, id: &str, r: &Record) -> Result<(Value, Vec<Judgment>)> {
    let mut v=query::rows(db,"SELECT v.id,v.experiment,v.activity,v.source_run,v.predecessor,v.kind,v.reason,v.target,v.input_sha,v.gap,
        coalesce(v.pending,v.outcome) AS outcome,a.funding FROM evaluations v JOIN activities a ON a.id=v.activity WHERE v.id=?",id)?
        .pop().context("evaluation missing")?;
    let policy = r.policy_record()?;
    let inputs = r.inputs()?;
    ensure!(
        v["source_run"] == r.run && v["input_sha"] == inputs.input_sha,
        "report source mismatch"
    );
    v["schema"] = json!("evaluation-report/1");
    v["method_sha"] = json!(policy.method()?);
    v["qualification"] = json!(if r.policy().is_some() {
        "operator_evidence"
    } else {
        "unverified"
    });
    v["approval"] = json!(policy);
    v["controller"] = json!(
        r.review
            .as_ref()
            .map_or(&r.definition.controller, |v| &v.controller)
    );
    v["inputs"] = json!(inputs);
    v["events"] = json!(r.log.get(2..).unwrap_or_default());
    v["operations"]=json!(query::rows(db,"SELECT o.id,o.actor,o.assignment,o.action,o.request_sha,d.contract_sha
        FROM operations o JOIN evaluations v ON v.activity=o.activity JOIN admissions d ON d.operation=o.id WHERE v.id=? ORDER BY o.rowid",id)?);
    v["independence"] = json!("not_established");
    let mut judgments = Vec::new();
    let gap = v["gap"].as_str();
    let disputed = v["outcome"] == "disputed";
    let mut record =
        |target: &str, task: Option<&str>, number: Option<i64>, key: Option<&str>| -> Result<()> {
            let finding = r
                .assessment()
                .and_then(|a| a.findings.iter().find(|f| f.task.as_deref() == key));
            let limitation = gap.or_else(|| {
                if disputed {
                    Some("checker_disagreement")
                } else if finding.is_none() {
                    Some("no_matching_finding")
                } else if finding.is_some_and(|f| f.verdict == Verdict::Inconclusive) {
                    Some("assessor_uncertain")
                } else {
                    None
                }
            });
            let verdict = if limitation.is_some() {
                Verdict::Inconclusive
            } else {
                finding.context("missing finding")?.verdict
            };
            judgments.push(Judgment {
                target: target.into(),
                task: task.map(String::from),
                number,
                verdict,
                limitation: limitation.map(String::from),
            });
            Ok(())
        };
    if policy.scope == "run" || inputs.attempts.is_empty() || v["target"].is_null() {
        record(&inputs.input_sha, None, None, None)?;
    } else {
        for a in &inputs.attempts {
            let key = if policy.scope == "attempts" {
                &a.target
            } else if a.boundary == "submission" {
                &a.task
            } else {
                // Legacy methods only speak about final task outputs.
                ""
            };
            record(&a.target, Some(&a.task), Some(a.number), Some(key))?;
        }
    }
    v["judgments"] = json!(judgments);
    Ok((v, judgments))
}

fn results(db: &Connection, r: &Record, v: &Value, judgments: &[Judgment]) -> Result<()> {
    let eval = v["id"].as_str().context("evaluation")?;
    let criterion = v["approval"]["criterion"].as_str().context("criterion")?;
    let perspective = match v["kind"].as_str() {
        Some("original") => "original",
        Some("exploratory") => "exploratory",
        _ => "retrospective",
    };
    for j in judgments {
        let assessment = id();
        db.execute(
            "INSERT INTO assessments VALUES(?,?,?,?,?,?,?,?,?,?)",
            params![
                assessment,
                eval,
                r.run,
                v["input_sha"].as_str(),
                j.task,
                j.number,
                j.target,
                criterion,
                json!(j.verdict).as_str(),
                j.limitation
            ],
        )?;
        let previous: Option<String> = db
            .query_row(
                "SELECT id FROM result_revisions WHERE target=? AND criterion=?
            AND (?='exploratory' OR perspective<>'exploratory') ORDER BY rowid DESC LIMIT 1",
                params![j.target, criterion, perspective],
                |row| row.get(0),
            )
            .optional()?;
        db.execute(
            "INSERT INTO result_revisions VALUES(?,?,?,?,?,'latest_checked',?)",
            params![id(), previous, j.target, criterion, assessment, perspective],
        )?;
    }
    Ok(())
}

pub(super) fn finalize(
    store: &mut Store,
    e: &ExperimentId,
    activity: &str,
    r: &Record,
) -> Result<bool> {
    let Some(id) = store
        .db
        .query_row(
            "SELECT id FROM evaluations WHERE activity=? AND pending IS NOT NULL",
            [activity],
            |row| row.get::<_, String>(0),
        )
        .optional()?
    else {
        return Ok(false);
    };
    let (v, judgments) = report(&store.db, &id, r)?;
    let bytes = serde_json::to_vec(&v)?;
    #[cfg(test)]
    crate::integrity::interrupt("before_report");
    let result = preservation::report(&store.root, &id, &bytes, true);
    execution::retry_interrupted(&result)?;
    #[cfg(test)]
    crate::integrity::interrupt("after_report");
    let tx = store.db.transaction_with_behavior(Immediate)?;
    let (state, reason, sha) = if result.is_ok() {
        results(&tx, r, &v, &judgments)?;
        ("completed", v["gap"].as_str(), Some(wire::hash(&bytes)))
    } else {
        ("failed", Some("report_publication_failed"), None)
    };
    ensure!(tx.execute("UPDATE evaluations SET outcome=CASE WHEN ?1 IS NULL THEN 'unverified' ELSE pending END,
        pending=NULL,gap=?2,report_sha=?1 WHERE id=?3 AND pending IS NOT NULL",params![sha,reason,id])?==1,"closed report");
    ensure!(tx.execute("UPDATE activities SET state=?,reason=?,evidence=?,revision=revision+1 WHERE id=? AND state='finalizing'",
        params![state,reason,sha,activity])?==1,"stale report");
    if sha.is_some() {
        super::measurement::mark(&tx, activity, "result_received")?;
    }
    crate::admission::activity_end(&tx, activity)?;
    decision::bump(&tx, e)?;
    store.history.commit(tx, "evaluation.publication")?;
    Ok(true)
}

pub(crate) fn read(store: &Store, e: &ExperimentId, id: &str) -> Result<Value> {
    let (run,review,sha):(String,bool,String)=store.db.query_row(
        "SELECT source_run,predecessor IS NOT NULL,report_sha FROM evaluations WHERE id=? AND experiment=? AND report_sha IS NOT NULL",
        params![id,e.as_str()],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?)))?;
    let r = if review {
        store.load_review(id)?
    } else {
        store.load(&run)?
    };
    let (v, _) = report(&store.db, id, &r)?;
    let bytes = serde_json::to_vec(&v)?;
    ensure!(wire::hash(&bytes) == sha, "report digest mismatch");
    preservation::report(&store.root, id, &bytes, false)?;
    Ok(v)
}

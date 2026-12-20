//! Execution state is independent of publication, assessment and accounting.
use super::*;
use crate::record::{Event, Failure, Record, Stage};
use rusqlite::{Transaction, params};
use wire::{
    Role,
    commands::{ActivityId, AssignmentId},
    digest,
};

struct Work {
    experiment: ExperimentId,
    work: ActivityId,
    evaluation: ActivityId,
}
fn work(db: &Connection, run: &str) -> Result<Option<Work>> {
    // An execution with an unsupported template must never fall through to
    // standalone execution. Only this pair can authorize local role calls.
    let row = db.query_row(
        "SELECT x.experiment,x.activity,v.activity,
            w.kind='workload' AND w.required AND w.deliverable='published_submission'
            AND a.kind='evaluation' AND a.required AND a.deliverable='checked_assessment_or_documented_gap'
            AND NOT EXISTS(SELECT 1 FROM dependencies WHERE activity=w.id)
            AND EXISTS(SELECT 1 FROM dependencies WHERE activity=a.id AND predecessor=w.id)
            AND NOT EXISTS(SELECT 1 FROM dependencies WHERE activity=a.id AND predecessor<>w.id)
         FROM executions x
         LEFT JOIN activities w ON w.id=x.activity
         LEFT JOIN evaluations v ON v.source_run=x.id AND v.rowid=(SELECT min(rowid) FROM evaluations WHERE source_run=x.id)
         LEFT JOIN activities a ON a.id=v.activity WHERE x.id=?",
        [run], |r| Ok((r.get::<_,String>(0)?, r.get::<_,String>(1)?,
                      r.get::<_,Option<String>>(2)?, r.get::<_,Option<bool>>(3)?))
    ).optional()?;
    row.map(|(e, w, v, supported)| {
        ensure!(supported == Some(true), "unsupported_activity_template");
        let v = v.context("missing evaluation")?;
        Ok(Work {
            experiment: e.parse().map_err(anyhow::Error::msg)?,
            work: w.parse().map_err(anyhow::Error::msg)?,
            evaluation: v.parse().map_err(anyhow::Error::msg)?,
        })
    })
    .transpose()
}

pub fn standalone(db: &Connection, run: &str) -> Result<()> {
    ensure!(work(db, run)?.is_none(), "use experiment resume or cancel");
    Ok(())
}
pub fn exportable(store: &Store, run: &str) -> Result<()> {
    let db = &store.db;
    if let Some(w) = work(db, run)? {
        ensure!(
            state(db, &w.work)? == "completed",
            "submission not published"
        );
        let expected: String = db.query_row(
            "SELECT evidence FROM activities WHERE id=?",
            [w.work.as_str()],
            |r| r.get(0),
        )?;
        let path = store
            .root
            .join("published")
            .join(run)
            .join("submission.json");
        let _: wire::Submission =
            evidence::checked(&path, &expected).context("published submission unavailable")?;
        crate::preservation::verify(store, &store.load(run)?)
            .context("published submission unavailable")?;
    }
    Ok(())
}
fn state(db: &Connection, id: &ActivityId) -> Result<String> {
    Ok(db.query_row(
        "SELECT state FROM activities WHERE id=?",
        [id.as_str()],
        |r| r.get(0),
    )?)
}
fn advance(
    tx: &Connection,
    a: &ActivityId,
    next: &str,
    reason: Option<&str>,
    evidence: Option<&str>,
) -> Result<()> {
    ensure!(
        tx.execute(
            "UPDATE activities SET state=?,reason=?,evidence=?,revision=revision+1
        WHERE id=? AND state IN ('pending','running','finalizing')",
            params![next, reason, evidence, a.as_str()]
        )? == 1,
        "closed_activity"
    );
    Ok(())
}

// This hook runs inside the same transaction as the authoritative record pointer.
pub fn transition(
    tx: &Transaction<'_>,
    r: &Record,
    caller: &str,
    executor_ceased: bool,
    session: Option<&crate::harness::Runtime>,
) -> Result<()> {
    let Some(mut w) = work(tx, &r.run)? else {
        return Ok(());
    };
    if let Some(review) = &r.review {
        w.evaluation = review_activity(tx, &w.experiment, &review.id)?;
    } else {
        decision::active(tx, &w.experiment)?;
    }
    let event = r.log.last().context("missing event")?;
    let (role, op, request, instance) = r
        .log
        .iter()
        .rev()
        .find_map(|event| match event {
            Event::Start {
                role,
                operation,
                request_sha,
                instance_sha,
            } => Some((*role, operation, request_sha, instance_sha.as_deref())),
            _ => None,
        })
        .context("missing operation")?;
    let a = if role == Role::Executor {
        &w.work
    } else {
        &w.evaluation
    };
    let action = match role {
        Role::Executor => "execute",
        Role::Assessor => "assess",
        Role::Checker => "check",
        _ => bail!("bad operation"),
    };
    if matches!(event, Event::Start { .. }) {
        if role != Role::Executor {
            ensure!(state(tx, &w.work)? == "completed", "publication_required");
            assessment::verify_binding(tx, r, a.as_str())?;
        }
        if role == Role::Checker {
            ensure!(state(tx, a)? == "finalizing", "missing assessment");
        } else {
            ensure!(state(tx, a)? == "pending", "activity_started");
            advance(tx, a, "running", None, None)?;
        }
        if role == Role::Executor {
            ensure!(
                tx.execute(
                    "UPDATE executions SET state='running' WHERE id=? AND state='pending'",
                    [&r.run]
                )? == 1,
                "run_started"
            );
        }
        let assignment: AssignmentId = fresh();
        tx.execute(
            "INSERT INTO assignments VALUES(?,?,'local-restricted',?,1,'issued',1,NULL)",
            params![assignment.as_str(), a.as_str(), action],
        )?;
        tx.execute(
            "INSERT INTO operations VALUES(?,?,?,?,?,?,?,'running','pending')",
            params![
                op,
                a.as_str(),
                assignment.as_str(),
                caller,
                action,
                r.run,
                request
            ],
        )?;
        tx.execute(
            "INSERT INTO operation_tasks SELECT ?,run,task FROM planned_tasks WHERE run=?",
            params![op, r.run],
        )?;
        crate::admission::issue(tx, r, op, instance, session)?;
        if role == Role::Executor
            && r.definition.pins.tool.is_none()
            && let Some(pin) = &r.definition.pins.inference
        {
            crate::inference::reserve(tx, w.experiment.as_str(), op, pin)?;
        }
    } else {
        let (status, reason) = match event {
            Event::Failure {
                reason: Failure::BudgetExhausted,
            } => ("failed", "budget_exhausted"),
            Event::Failure {
                reason: Failure::Deadline,
            } => ("timed_out", "deadline"),
            Event::Failure {
                reason: Failure::Interrupted,
            } => ("failed", "interrupted"),
            Event::Failure {
                reason: Failure::Cancelled,
            } => ("cancelled", "owner_cancelled"),
            Event::Failure {
                reason: Failure::Revoked,
            } => ("failed", "authority_lost"),
            Event::Failure {
                reason: Failure::Unconfirmed,
            } => ("failed", "unconfirmed"),
            Event::Withheld { .. }
            | Event::Failure {
                reason: Failure::Restricted,
            } => ("failed", "restricted"),
            Event::Failure { .. } => ("failed", "role_failed"),
            _ => ("completed", "reply_recorded"),
        };
        let live = role == Role::Executor && r.definition.pins.inference.is_some();
        let delegated = live && r.definition.pins.tool.is_some();
        let resolved = if !live {
            // Before activation a local role cannot run. After activation
            // only the verified supervisor result proves the child ended.
            !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM supervisor_checkpoints WHERE operation=? AND seq<4)",
                [op],
                |row| row.get::<_, bool>(0),
            )?
        } else if delegated {
            executor_ceased
        } else {
            crate::inference::settle(
                tx,
                op,
                event,
                reason,
                &crate::admission::tariff(&r.definition)?,
            )?
        };
        // Settlement can return an unused request while the local
        // preparation is still unconfirmed. Conversely, a service offer
        // proves the preparation ended even if the remote effect is lost.
        let execution_available = if live && !delegated {
            !matches!(
                event,
                Event::Failure {
                    reason: Failure::Interrupted | Failure::Cancelled | Failure::Unconfirmed
                }
            ) || tx.query_row(
                "SELECT parameters_sha IS NOT NULL FROM inference_details WHERE operation=?",
                [op],
                |row| row.get::<_, bool>(0),
            )?
        } else {
            resolved
        };
        let (operation, reconciliation, assignment) = if resolved && execution_available {
            (status, "resolved", "closed")
        } else if matches!(event, Event::Seal { .. }) {
            // The sealed output is verified. Environment cessation is separate.
            ("completed", "unresolved", "closing")
        } else {
            ("unconfirmed", "unresolved", "closing")
        };
        ensure!(
            tx.execute(
                "UPDATE operations SET state=?, reconciliation=? WHERE id=? AND state='running'",
                params![operation, reconciliation, op]
            )? == 1,
            "operation_closed"
        );
        if delegated {
            crate::inference::agent::finish_assignment(tx, op, resolved, reason)?;
        } else {
            tx.execute("UPDATE assignments SET state=?,revision=revision+1,reason=? WHERE id=(SELECT assignment FROM operations WHERE id=?)",params![assignment,reason,op])?;
        }
        if role == Role::Executor {
            ensure!(
                tx.execute(
                    "UPDATE executions SET state=? WHERE id=? AND state='running'",
                    params![status, r.run]
                )? == 1,
                "terminal_run"
            );
        }
        match event {
            Event::Seal { submission, .. } => {
                advance(tx, a, "finalizing", None, None)?;
                for item in &submission.items {
                    let disposition = serde_json::to_value(item.state)?;
                    ensure!(
                        tx.execute(
                            "UPDATE planned_tasks SET disposition=? WHERE run=? AND task=?",
                            params![disposition.as_str(), r.run, item.task]
                        )? == 1,
                        "unknown_task"
                    );
                }
            }
            Event::Assessed { assessment } => {
                advance(tx, a, "finalizing", None, Some(&digest(assessment)?))?;
            }
            Event::Checked { agrees, .. } => {
                let assessment = r.assessment().context("missing assessment")?;
                let outcome = if !agrees {
                    "disputed"
                } else if assessment.findings.is_empty()
                    || assessment
                        .findings
                        .iter()
                        .all(|f| f.verdict == wire::Verdict::Inconclusive)
                {
                    "inconclusive"
                } else {
                    "assessed"
                };
                tx.execute(
                    "UPDATE evaluations SET pending=? WHERE activity=?",
                    params![outcome, a.as_str()],
                )?;
            }
            Event::Withheld { .. } | Event::Failure { .. } => {
                let evidence = if role == Role::Checker && status == "cancelled" {
                    r.assessment().map(digest).transpose()?
                } else {
                    None
                };
                advance(tx, a, status, Some(reason), evidence.as_deref())?;
                if role == Role::Executor {
                    tx.execute(
                        "UPDATE planned_tasks SET disposition=? WHERE run=?",
                        params![
                            if status == "cancelled" {
                                "cancelled"
                            } else {
                                "unknown"
                            },
                            r.run
                        ],
                    )?;
                } else {
                    tx.execute(
                        "UPDATE evaluations SET outcome='unverified',gap=? WHERE activity=?",
                        params![reason, a.as_str()],
                    )?;
                }
            }
            _ => bail!("unsupported operation transition"),
        }
        if role == Role::Executor {
            super::measurement::mark(tx, a.as_str(), "work_finished")?;
            crate::preservation::journal(tx, r, reason)?;
        }
        crate::admission::finish(tx, op, execution_available, delegated)?;
    }
    decision::bump(tx, &w.experiment)
}

// The caller joined the local worker after cancellation. No request was
// offered, so the unused service allocation was already returned.
pub fn preparation_ceased(store: &mut Store, op: &str) -> Result<()> {
    let tx = store.db.transaction_with_behavior(Immediate)?;
    let (experiment, assignment, revision, closed): (String, String, i64, bool) = tx.query_row(
        "SELECT i.experiment,o.assignment,a.revision,a.state='closed' AND o.reconciliation='resolved'
         FROM inference_details i JOIN operations o ON o.id=i.operation
         JOIN assignments a ON a.id=o.assignment
         WHERE o.id=? AND o.action='execute' AND a.supervisor='local-restricted'
         AND i.outcome='owner_cancelled' AND i.parameters_sha IS NULL AND i.offer_sha IS NULL",
        [op],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    if closed {
        // Preserve the original release attribution and revision on replay.
        return Ok(());
    }
    close_execution(&tx, op, &assignment, revision, "cancelled")?;
    crate::admission::release(&tx, op, "method", op)?;
    decision::bump(&tx, &experiment.parse().map_err(anyhow::Error::msg)?)?;
    store.history.commit(tx, "preparation.ceased")
}

pub fn close_execution(
    tx: &Connection,
    op: &str,
    assignment: &str,
    revision: i64,
    terminal: &str,
) -> Result<()> {
    ensure!(
        tx.execute(
            "UPDATE operations SET state=?,reconciliation='resolved'
             WHERE id=? AND assignment=? AND reconciliation='unresolved'
             AND action IN ('execute','assess','check')",
            params![terminal, op, assignment]
        )? == 1,
        "stale execution"
    );
    ensure!(
        tx.execute(
            "UPDATE assignments SET state='closed',revision=revision+1
             WHERE id=? AND revision=? AND state='closing' AND ownership=1",
            params![assignment, revision]
        )? == 1,
        "stale assignment"
    );
    Ok(())
}

pub(super) fn frozen(db: &Connection, e: &ExperimentId) -> Result<Definition> {
    let data: Vec<u8> = db.query_row(
        "SELECT frozen FROM plans WHERE experiment=? AND revision=1",
        [e.as_str()],
        |r| r.get(0),
    )?;
    let d: Definition = wire::decode(&data)?;
    d.validate()?;
    Ok(d)
}
pub fn validate(store: &Store, e: &ExperimentId, install: &Installation) -> Result<()> {
    let d = frozen(&store.db, e)?;
    ensure!(
        d.pins == install.pins && d.controller == crate::build()?,
        "installation_changed"
    );
    if let Some(selection) = &d.selection {
        selection.current(install, &d)?;
    }
    // The command checks every frozen module before accepting the receipt.
    // Resume repeats interface inspection off the writer before issuing work.
    for role in wire::ROLES {
        install.code(role)?;
    }
    Ok(())
}
pub fn outstanding(store: &Store, e: &ExperimentId) -> Result<Vec<Record>> {
    let mut stmt=store.db.prepare("SELECT r.id FROM runs r JOIN executions x ON x.id=r.id WHERE x.experiment=? AND r.busy=1 ORDER BY r.rowid")?;
    let mut running = stmt
        .query_map([e.as_str()], |r| r.get::<_, String>(0))?
        .map(|row| store.load(&row?))
        .collect::<Result<Vec<_>>>()?;
    let mut reviews=store.db.prepare("SELECT v.id FROM evaluations v JOIN operations o ON o.activity=v.activity WHERE v.experiment=? AND v.predecessor IS NOT NULL AND o.state='running'")?;
    for id in reviews.query_map([e.as_str()], |row| row.get::<_, String>(0))? {
        running.push(store.load_review(&id?)?);
    }
    Ok(running)
}

pub(super) fn retry_interrupted(result: &Result<()>) -> Result<()> {
    if let Err(err) = result
        && err.downcast_ref::<std::io::Error>().is_some_and(|e| {
            !matches!(
                e.kind(),
                std::io::ErrorKind::AlreadyExists
                    | std::io::ErrorKind::InvalidInput
                    | std::io::ErrorKind::NotFound
                    | std::io::ErrorKind::NotADirectory
            )
        })
    {
        anyhow::bail!("publication interrupted, retain source and resume")
    }
    Ok(())
}
fn publish(store: &mut Store, w: &Work, r: &Record) -> Result<()> {
    let (sub, _) = r.submission().context("no sealed submission")?;
    let expected = digest(sub)?;
    let result = crate::preservation::publish(store, r);
    retry_interrupted(&result)?;
    let tx = store.db.transaction_with_behavior(Immediate)?;
    crate::preservation::attach(&tx, r, result.is_ok())?;
    if result.is_ok() {
        advance(&tx, &w.work, "completed", None, Some(&expected))?;
        assessment::original(&tx, r, true)?;
    } else {
        advance(&tx, &w.work, "failed", Some("publication_failed"), None)?;
    }
    crate::admission::activity_end(&tx, w.work.as_str())?;
    decision::bump(&tx, &w.experiment)?;
    store.history.commit(tx, "workload.publication")
}

fn review_activity(db: &Connection, e: &ExperimentId, id: &str) -> Result<ActivityId> {
    let a:String=db.query_row("SELECT v.activity FROM evaluations v JOIN experiments e ON e.id=v.experiment WHERE v.id=? AND e.id=? AND v.predecessor IS NOT NULL AND e.state IN ('active','concluded')",params![id,e.as_str()],|row|row.get(0))?;
    a.parse().map_err(anyhow::Error::msg)
}

type Coordinate = (String, u16, u16, String);
fn next_run(
    store: &Store,
    e: &ExperimentId,
    load: Option<&LoadStep>,
    first: bool,
) -> Result<Option<Coordinate>> {
    // Recheck the selected phase both before accepting the command and
    // after asynchronous preflight. No fallback to a different run.
    let (target, required) = match load {
        None => (None, None),
        Some(LoadStep::Offer(run)) if first => (Some(run.as_str()), Some("pending")),
        Some(LoadStep::Offer(run) | LoadStep::Finish(run)) => {
            (Some(run.as_str()), Some("completed"))
        }
    };
    let mut stmt=store.db.prepare(
        "SELECT x.id,p.combination,p.repetition,x.origin FROM executions x JOIN planned_runs p ON p.id=x.planned
         JOIN evaluations v ON v.source_run=x.id AND v.predecessor IS NULL JOIN activities a ON a.id=v.activity
         WHERE x.experiment=?1 AND a.state IN ('pending','running','finalizing')
         AND (?2 IS NULL OR (x.id=?2 AND x.predecessor IS NULL AND x.state=?3)) ORDER BY x.rowid")?;
    let mut rows = stmt.query(params![e.as_str(), target, required])?;
    while let Some(r) = rows.next()? {
        let id: String = r.get(0)?;
        if !store.running(&id) {
            return Ok(Some((id, r.get(1)?, r.get(2)?, r.get(3)?)));
        }
    }
    Ok(None)
}

fn check_load(store: &Store, e: &ExperimentId, target: &LoadStep) -> Result<()> {
    ensure!(store.runtime.is_some(), "resident_required");
    store.permit("read", e.as_str())?;
    frozen(&store.db, e)?
        .selection
        .context("missing load")?
        .load()?
        .context("missing load")?;
    if matches!(target, LoadStep::Offer(_)) {
        // Execution can be completed before publication fails. Pending publication
        // alone still belongs to a healthy sibling and must not stop new offers.
        ensure!(
            query::unresolved(store, e.as_str())?
                .iter()
                .all(|op| op["live"] == true)
                && !store.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM executions x WHERE x.experiment=?
                     AND (x.predecessor IS NOT NULL OR x.state NOT IN ('pending','running','completed')
                          OR EXISTS(SELECT 1 FROM publications WHERE run=x.id AND state='conflict')
                          OR EXISTS(SELECT 1 FROM capture_gaps WHERE run=x.id)))",
                    [e.as_str()],
                    |r| r.get::<_, bool>(0)
                )?,
            "load_interrupted"
        );
    }
    Ok(())
}

// Refuse an already prohibited first step before issuing a resume receipt.
// Every later step and actual invocation still passes its own current check.
pub fn permit_next(
    store: &Store,
    e: &ExperimentId,
    load: impl FnOnce() -> Result<Installation>,
    target: Option<&LoadStep>,
) -> Result<()> {
    if let Some(t) = target {
        check_load(store, e, t)?;
    }
    let Some((run, c, n, _)) = next_run(store, e, target, true)? else {
        ensure!(target.is_none(), "load_step_unavailable");
        ensure!(outstanding(store, e)?.is_empty(), "inference_in_progress");
        return validate(store, e, &load()?);
    };
    let work = work(&store.db, &run)?.context("unknown_run")?;
    let phase = state(&store.db, &work.work)?;
    let action = match phase.as_str() {
        "pending" | "running" | "finalizing" => "execute",
        _ => "evaluate",
    };
    store.permit(action, e.as_str())?;
    let installation = load()?;
    validate(store, e, &installation)?;
    match phase.as_str() {
        "pending" => {
            installation.instance(&store.db, &run)?;
            let d = frozen(&store.db, e)?.at(c.into(), n.into())?;
            crate::inference::precheck(
                store,
                &d,
                e.as_str(),
                work.work.as_str(),
                installation.session.as_ref(),
            )?;
        }
        "running"
            if store.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM reservations r JOIN operations o ON o.id=r.operation
             WHERE o.run=? AND o.state='running' AND r.kind='inference')",
                [run],
                |r| r.get::<_, bool>(0),
            )? =>
        {
            drop(crate::inference::supervisor_lock(store)?);
        }
        _ => {}
    }
    Ok(())
}
enum Step {
    Done,
    Advanced,
    Invoke(Box<Record>),
}
fn evaluation_step(
    store: &mut Store,
    e: &ExperimentId,
    activity: &ActivityId,
    r: Record,
) -> Result<Step> {
    store.permit("evaluate", e.as_str())?;
    let a = activity.as_str();
    if !matches!(
        state(&store.db, activity)?.as_str(),
        "pending" | "finalizing"
    ) || assessment::finalize(store, e, a, &r)?
    {
        return Ok(Step::Done);
    }
    if crate::preservation::verify(store, &r).is_err() {
        assessment::gap(store, e, a, &r, "evidence_unavailable")?;
    } else if store.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM capture_gaps WHERE run=?)",
        [&r.run],
        |row| row.get::<_, bool>(0),
    )? {
        assessment::gap(store, e, a, &r, "missing_attempt")?;
    } else if matches!(r.verify()?.next(), Some(Role::Assessor | Role::Checker)) {
        return Ok(Step::Invoke(Box::new(r)));
    } else {
        bail!("invalid evaluation stage");
    }
    Ok(Step::Advanced)
}
fn step(
    store: &mut Store,
    e: &ExperimentId,
    install: &Installation,
    first: bool,
    review: Option<&str>,
    target: Option<&LoadStep>,
) -> Result<Step> {
    if let Some(id) = review {
        let a = review_activity(&store.db, e, id)?;
        let mut r = store.load_review(id)?;
        ensure!(!store.running(&r.run), "evaluation in progress");
        store.recover(&mut r)?;
        return evaluation_step(store, e, &a, r);
    }
    let Some((run, c, n, command)) = next_run(store, e, target, first)? else {
        ensure!(!first || target.is_none(), "load_step_unavailable");
        return Ok(Step::Done);
    };
    let w = work(&store.db, &run)?.context("unknown_run")?;
    let phase = state(&store.db, &w.work)?;
    if !first && matches!(target, Some(LoadStep::Offer(_))) && phase != "finalizing" {
        return Ok(Step::Done);
    }
    if phase == "pending" {
        ensure!(
            !matches!(target, Some(LoadStep::Finish(_))),
            "load_step_unavailable"
        );
        // A multi-step resume can finish publication and evaluation. A
        // second disposable execution always needs its own selection.
        if !first && install.pins.environment_sha.is_some() {
            return Ok(Step::Done);
        }
        let d = frozen(&store.db, e)?.at(c.into(), n.into())?;
        // One load client slot can start at most one request. An early
        // refusal must never spend leftover steps on the next position.
        if !first
            && let Some(selection) = &d.selection
            && selection.load()?.is_some()
        {
            return Ok(Step::Done);
        }
        store.permit("execute", e.as_str())?;
        install.instance(&store.db, &run)?;
        crate::inference::precheck(
            store,
            &d,
            e.as_str(),
            w.work.as_str(),
            install.session.as_ref(),
        )?;
    }
    if !store.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM runs WHERE id=?)",
        [&run],
        |r| r.get::<_, bool>(0),
    )? {
        let definition = frozen(&store.db, e)?.at(c.into(), n.into())?;
        let r = Record {
            review: None,
            schema: "record/3".into(),
            run: run.clone(),
            command,
            fingerprint: digest(&definition)?,
            definition,
            log: vec![],
        };
        store.create(&r)?;
    }
    let mut r = store.load(&run)?;
    store.recover(&mut r)?;
    match state(&store.db, &w.work)?.as_str() {
        "finalizing" => {
            store.permit("execute", e.as_str())?;
            publish(store, &w, &r)?
        }
        "failed" | "timed_out" => {
            store.permit("evaluate", e.as_str())?;
            if !assessment::finalize(store, e, w.evaluation.as_str(), &r)? {
                assessment::gap(
                    store,
                    e,
                    w.evaluation.as_str(),
                    &r,
                    "submission_unavailable",
                )?;
            }
        }
        "completed" => return evaluation_step(store, e, &w.evaluation, r),
        "pending" => {
            ensure!(r.verify()? == Stage::Pending, "execution_mismatch");
            return Ok(Step::Invoke(Box::new(r)));
        }
        _ => bail!("reconciliation_required"),
    }
    Ok(Step::Advanced)
}
pub fn reconcile(
    store: &mut Store,
    e: &ExperimentId,
    install: Option<&Installation>,
) -> Result<()> {
    for mut r in outstanding(store, e)? {
        if store.running(&r.run) {
            continue;
        }
        if r.verify()? == Stage::Executing && r.definition.pins.inference.is_some() {
            crate::inference::recover(store, &mut r, install.context("installation required")?)?;
        } else {
            store.recover(&mut r)?;
        }
    }
    Ok(())
}
pub async fn drive(
    writer: &crate::runtime::Writer<'_>,
    e: &ExperimentId,
    install: &Installation,
    steps: u16,
    review: Option<&str>,
    target: Option<&LoadStep>,
) -> Result<()> {
    if let Some(id) = review {
        assessment::permit(&writer.borrow(), e, id, install)?;
    } else {
        let mut store = writer.borrow_mut();
        validate(&store, e, install)?;
        if let Some(t) = target {
            check_load(&store, e, t)?;
        } else {
            reconcile(&mut store, e, Some(install))?;
        }
    }
    for index in 0..steps {
        let next = {
            let mut store = writer.borrow_mut();
            if store.db.query_row(
                "SELECT state='cancelled' FROM experiments WHERE id=?",
                [e.as_str()],
                |r| r.get::<_, bool>(0),
            )? {
                break;
            }
            step(&mut store, e, install, index == 0, review, target)?
        };
        match next {
            Step::Done => break,
            Step::Advanced => (),
            Step::Invoke(record) => {
                let id = record.run.clone();
                if let Some(rt) = &mut writer.borrow_mut().runtime {
                    ensure!(rt.live.insert(id.clone()), "duplicate execution");
                }
                let result = crate::drive(writer, *record, install, Some(1)).await;
                if let Some(rt) = &mut writer.borrow_mut().runtime {
                    rt.live.remove(&id);
                }
                result?;
                let mut store = writer.borrow_mut();
                let pending:Option<String>=store.db.query_row("SELECT activity FROM evaluations WHERE source_run=? AND pending IS NOT NULL",[&id],|row|row.get(0)).optional()?;
                if let Some(a) = pending {
                    let r = if let Some(eval) = review {
                        store.load_review(eval)?
                    } else {
                        store.load(&id)?
                    };
                    assessment::finalize(&mut store, e, &a, &r)?;
                }
            }
        }
        crate::runtime::turn().await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue_checker(store: &mut Store, r: &mut Record) -> Result<String> {
        let w = work(&store.db, &r.run)?.unwrap();
        for role in [Role::Executor, Role::Assessor, Role::Checker] {
            let op = id();
            let request_sha = digest(&r.request(role, &op)?)?;
            store.advance(
                r,
                Event::Start {
                    role,
                    instance_sha: None,
                    operation: op.clone(),
                    request_sha,
                },
            )?;
            if role == Role::Checker {
                return Ok(op);
            }
            let output = match role {
                Role::Executor => wire::Output::Submission(wire::Submission {
                    items: vec![],
                    events: vec![],
                }),
                Role::Assessor => wire::Output::Assessment(wire::Assessment {
                    target: r.submission().unwrap().1.into(),
                    findings: vec![wire::Finding {
                        task: None,
                        verdict: wire::Verdict::Pass,
                        detail: json!({"count":0}),
                    }],
                }),
                _ => unreachable!(),
            };
            let event = crate::finish(r, &op, output)?;
            store.advance(r, event)?;
            if role == Role::Executor {
                publish(store, &w, r)?;
            }
        }
        unreachable!()
    }

    fn cancel_evaluation(store: &mut Store) -> Result<bool> {
        let (experiment, evaluation): (String, String) =
            store
                .db
                .query_row("SELECT experiment,id FROM evaluations", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
        let (command, sha) = commands::decode(&serde_json::to_vec(&json!({
            "command_id":"e".repeat(32), "request":{"schema":"evaluation.cancel/1",
              "experiment":experiment,"evaluation":evaluation}
        }))?)?;
        let (receipt, fresh) = super::super::accept(store, None, &command, &sha)?;
        assert_eq!(receipt["references"]["state"], "cancelled");
        Ok(fresh)
    }

    #[test]
    fn cancel_checker_retains_assessment_and_uncertain_capacity() -> Result<()> {
        for active in [false, true] {
            let (_dir, mut store, _, mut r) = super::super::tests::pending();
            let op = issue_checker(&mut store, &mut r)?;
            let evidence = digest(r.assessment().unwrap())?;
            if active {
                // Model loss after committed activation and before verified cessation.
                let tx = store.db.transaction_with_behavior(Immediate)?;
                crate::admission::activate(&tx, &op)?;
                tx.execute(
                    "UPDATE assignments SET state='active',revision=2
                    WHERE id=(SELECT assignment FROM operations WHERE id=?)",
                    [&op],
                )?;
                tx.execute(
                    "INSERT INTO supervisor_checkpoints(operation,seq,head) VALUES(?,2,?)",
                    params![op, "a".repeat(64)],
                )?;
                store.history.commit(tx, "fixture.activate")?;
            }
            assert!(cancel_evaluation(&mut store)?);
            assert!(!cancel_evaluation(&mut store)?);
            assert!(store.db.query_row(
                "SELECT a.state='cancelled' AND a.evidence=?2 AND x.state='completed'
                 AND (o.reconciliation='unresolved')=?3 AND (s.state='closing')=?3
                 AND (r.released_by IS NULL)=?3 FROM operations o
                 JOIN activities a ON a.id=o.activity JOIN assignments s ON s.id=o.assignment
                 JOIN executions x ON x.id=o.run JOIN reservations r ON r.operation=o.id
                 WHERE o.id=?1 AND r.kind='method'",
                params![op, evidence, active],
                |r| r.get::<_, bool>(0)
            )?);
        }
        Ok(())
    }

    #[test]
    fn cancel_keeps_staged_checker_reply_without_publishing() -> Result<()> {
        let (_dir, mut store, e, mut r) = super::super::tests::pending();
        let op = issue_checker(&mut store, &mut r)?;
        let event = crate::finish(&r, &op, wire::Output::Checked(true))?;
        // A result file survived an interrupted transition. Its record
        // pointer and the evaluation outcome have yet to commit.
        let path = store.root.join("records").join(&r.run).join("6.json");
        crate::evidence::save(&path, &event)?;
        r.log.push(event);
        assert!(cancel_evaluation(&mut store)?);
        assert_eq!(digest(&store.load(&r.run)?)?, digest(&r)?);
        let view = query::inspect(&store, &e, false)?;
        assert_eq!(view["evaluations"][0]["gap"], "owner_cancelled");
        assert_eq!(view["operations"][2]["state"], "completed");
        assert_eq!(view["result_revisions"], json!([]));
        Ok(())
    }

    #[test]
    fn report_child() -> Result<()> {
        if let Some(path) = std::env::var_os("ISOBENCH_REPORT_TEST") {
            let mut s = Store::open(std::path::Path::new(&path), true)?;
            if std::env::var_os("ISOBENCH_CANCEL_TEST").is_some() {
                cancel_evaluation(&mut s)?;
                return Ok(());
            }
            let r = s.load(&std::env::var("ISOBENCH_REPORT_RUN")?)?;
            let w = work(&s.db, &r.run)?.unwrap();
            assessment::finalize(&mut s, &w.experiment, w.evaluation.as_str(), &r)?;
        }
        Ok(())
    }
    #[test]
    fn recover_authenticated_report_without_reissuing_either_role() -> Result<()> {
        for point in ["before_report", "after_report"] {
            let (dir, mut store, e, mut r) = super::super::tests::pending();
            let w = work(&store.db, &r.run)?.unwrap();
            let op = issue_checker(&mut store, &mut r)?;
            let event = crate::finish(&r, &op, wire::Output::Checked(true))?;
            store.advance(&mut r, event)?;
            let pin = digest(&r)?;
            let eval: String = store
                .db
                .query_row("SELECT id FROM evaluations", [], |row| row.get(0))?;
            drop(store);
            let exit = std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", "experiment::execution::tests::report_child"])
                .env("ISOBENCH_REPORT_TEST", dir.path())
                .env("ISOBENCH_REPORT_RUN", &r.run)
                .env("ISOBENCH_TEST_STOP", point)
                .output()?;
            assert_eq!(exit.status.code(), Some(73), "{exit:?}");
            let mut store = Store::open(dir.path(), true)?;
            assert_eq!(state(&store.db, &w.evaluation)?, "finalizing");
            assert!(assessment::read(&store, &e, &eval).is_err());
            assert_eq!(
                store
                    .root
                    .join("reports")
                    .join(format!("{eval}.json"))
                    .exists(),
                point == "after_report"
            );
            let r = store.load(&r.run)?;
            assert_eq!(digest(&r)?, pin);
            assert!(matches!(
                evaluation_step(&mut store, &e, &w.evaluation, r.clone())?,
                Step::Done
            ));
            assert_eq!(state(&store.db, &w.evaluation)?, "completed");

            assert!(!assessment::finalize(
                &mut store,
                &e,
                w.evaluation.as_str(),
                &r
            )?);
            assert_eq!(assessment::read(&store, &e, &eval)?["outcome"], "assessed");
            let v = query::inspect(&store, &e, false)?;
            for (name, n) in [
                ("operations", 3),
                ("assignments", 3),
                ("assessments", 1),
                ("result_revisions", 1),
            ] {
                assert_eq!(v[name].as_array().unwrap().len(), n);
            }
        }
        Ok(())
    }
    #[test]
    fn interrupted_cancellation_keeps_unpublished_report_out_of_results() -> Result<()> {
        let (dir, mut store, e, mut r) = super::super::tests::pending();
        let w = work(&store.db, &r.run)?.unwrap();
        let op = issue_checker(&mut store, &mut r)?;
        let event = crate::finish(&r, &op, wire::Output::Checked(true))?;
        store.advance(&mut r, event)?;
        let pin = digest(&r)?;
        let eval: String = store
            .db
            .query_row("SELECT id FROM evaluations", [], |row| row.get(0))?;
        let report = dir.path().join("reports").join(format!("{eval}.json"));
        drop(store);
        for stop in ["after_report", "after_commit"] {
            let mut child = std::process::Command::new(std::env::current_exe()?);
            if stop == "after_commit" {
                child.env("ISOBENCH_CANCEL_TEST", "1");
            }
            let exit = child
                .args(["--exact", "experiment::execution::tests::report_child"])
                .env("ISOBENCH_REPORT_TEST", dir.path())
                .env("ISOBENCH_REPORT_RUN", &r.run)
                .env("ISOBENCH_TEST_STOP", stop)
                .output()?;
            assert_eq!(exit.status.code(), Some(73), "{exit:?}");
            assert!(report.exists());
        }
        let bytes = std::fs::read(&report)?;
        Store::finish_publication(dir.path())?;
        let mut store = Store::open(dir.path(), true)?;
        assert!(!cancel_evaluation(&mut store)?);
        assert_eq!(state(&store.db, &w.evaluation)?, "cancelled");
        assert!(!assessment::finalize(
            &mut store,
            &e,
            w.evaluation.as_str(),
            &r
        )?);
        assert!(assessment::read(&store, &e, &eval).is_err());
        let v = query::inspect(&store, &e, false)?;
        assert_eq!(v["result_revisions"], json!([]));
        assert_eq!(v["assessments"], json!([]));
        assert_eq!(std::fs::read(&report)?, bytes);
        assert_eq!(digest(&store.load(&r.run)?)?, pin);
        Ok(())
    }

    #[test]
    fn publish_child() -> Result<()> {
        if let Some(path) = std::env::var_os("ISOBENCH_CAPTURE_TEST") {
            let mut s = Store::open(std::path::Path::new(&path), true)?;
            let r = s.load(&std::env::var("ISOBENCH_CAPTURE_RUN")?)?;
            let w = work(&s.db, &r.run)?.unwrap();
            publish(&mut s, &w, &r)?;
        }
        Ok(())
    }

    #[test]
    fn interrupted_publication_uses_one_intent_and_only_frozen_bytes() -> Result<()> {
        for point in ["artifact", "before_manifest", "after_manifest", "conflict"] {
            let task = wire::Task {
                id: "first".into(),
                input: json!({}),
                needs: vec![],
                outputs: vec!["a".into(), "b".into()],
            };
            let (dir, mut s, _, mut r) = super::super::tests::with_tasks(vec![task]);
            let role = Role::Executor;
            let operation = id();
            let request_sha = digest(&r.request(role, &operation)?)?;
            s.advance(
                &mut r,
                Event::Start {
                    instance_sha: None,
                    role,
                    operation: operation.clone(),
                    request_sha,
                },
            )?;
            let sub = wire::Submission {
                items: vec![wire::Item {
                    task: "first".into(),
                    state: wire::State::Produced,
                    inputs: vec![],
                    artifacts: vec![
                        wire::Artifact {
                            name: "a".into(),
                            bytes: vec![0, 255],
                        },
                        wire::Artifact {
                            name: "b".into(),
                            bytes: vec![3; 16384],
                        },
                    ],
                }],
                events: vec![],
            };
            let seal = crate::finish(&r, &operation, wire::Output::Submission(sub))?;
            s.advance(&mut r, seal)?;
            let sha = digest(&r)?;
            drop(s);
            let result = std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", "experiment::execution::tests::publish_child"])
                .env("ISOBENCH_CAPTURE_TEST", dir.path())
                .env("ISOBENCH_CAPTURE_RUN", &r.run)
                .env(
                    "ISOBENCH_TEST_STOP",
                    if point == "conflict" {
                        "artifact"
                    } else {
                        point
                    },
                )
                .output()?;
            assert_eq!(result.status.code(), Some(73), "{result:?}");
            let mut s = Store::open(dir.path(), true)?;
            let r = s.load(&r.run)?;
            assert_eq!(digest(&r)?, sha);
            let w = work(&s.db, &r.run)?.unwrap();
            let path = s.root.join("published").join(&r.run);
            let count = |p: &str| std::fs::read_dir(path.join(p)).unwrap().count();
            assert_eq!(count("manifests"), usize::from(point == "after_manifest"));
            assert_eq!(
                count("objects"),
                if matches!(point, "artifact" | "conflict") {
                    1
                } else {
                    2
                }
            );
            assert!(exportable(&s, &r.run).is_err());
            let prior: String = s.db.query_row(
                "SELECT operation FROM publications WHERE state='pending' AND receipt IS NULL",
                [],
                |row| row.get(0),
            )?;
            if point == "conflict" {
                let first = std::fs::read_dir(path.join("objects"))?
                    .next()
                    .unwrap()?
                    .path();
                // Replace the object with a later, otherwise valid artifact.
                let other = &r.submission().unwrap().0.items[0].artifacts[1].bytes;
                std::fs::rename(&first, dir.path().join("original"))?;
                evidence::protected(&first, other)?;
                publish(&mut s, &w, &r)?;
                assert_eq!(evidence::bytes(&first)?, *other);
                assert_eq!(count("manifests"), 0);
                assert!(exportable(&s, &r.run).is_err());
                continue;
            }
            publish(&mut s, &w, &r)?;
            exportable(&s, &r.run)?;
            assert!(publish(&mut s, &w, &r).is_err());
            assert_eq!((count("manifests"), count("objects")), (1, 2));
            assert_eq!(s.db.query_row("SELECT count(*) FROM publications WHERE operation=? AND state='verified' AND receipt IS NOT NULL",
                [prior],|row|row.get::<_,u32>(0))?,1);
            assert_eq!(
                s.db.query_row("SELECT count(*) FROM operations", [], |row| row
                    .get::<_, u32>(0))?,
                1
            );
        }
        Ok(())
    }

    fn activity(
        db: &Connection,
        experiment: &str,
        id: &str,
        kind: &str,
    ) -> rusqlite::Result<usize> {
        db.execute(
            "INSERT INTO activities(id,experiment,kind,funding,required,deliverable)
             VALUES(?,?,?,'review',1,'document')",
            params![id, experiment, kind],
        )
    }

    #[test]
    fn local_activation_without_cessation_keeps_the_operation_open() -> Result<()> {
        let (dir, mut store, e, mut record) = super::super::tests::pending();
        let op = id();
        let role = Role::Executor;
        let request_sha = digest(&record.request(role, &op)?)?;
        store.advance(
            &mut record,
            Event::Start {
                instance_sha: None,
                role,
                operation: op.clone(),
                request_sha,
            },
        )?;
        // Simulate losing a child after durable activation, before receiving
        // a verified process wait. Exercise the controller transition in isolation.
        let tx = store.db.transaction_with_behavior(Immediate)?;
        crate::admission::activate(&tx, &op)?;
        tx.execute("UPDATE assignments SET state='active', revision=2", [])?;
        tx.execute(
            "INSERT INTO supervisor_checkpoints(operation,seq,head) VALUES(?,2,?)",
            params![op, "a".repeat(64)],
        )?;
        record.log.push(Event::Failure {
            reason: Failure::Interrupted,
        });
        transition(&tx, &record, store.history.actor(), false, None)?;
        assert!(tx.query_row("SELECT o.state='unconfirmed' AND o.reconciliation='unresolved'
            AND a.state='closing' AND x.state='failed' FROM operations o JOIN assignments a ON a.id=o.assignment
            JOIN executions x ON x.id=o.run WHERE o.id=?", [&op],|r|r.get::<_,bool>(0))?);
        assert!(tx.query_row(
            "SELECT released_by IS NULL FROM reservations WHERE operation=? AND kind='method'",
            [&op],
            |row| row.get::<_, bool>(0),
        )?);
        tx.commit()?;
        let err = crate::inference::reconcile(&store, e.as_str(), &op, dir.path())
            .err()
            .unwrap();
        assert_eq!(err.to_string(), "execution_evidence_unavailable");
        Ok(())
    }

    fn stopped_preparation(reason: Failure) -> Result<(tempfile::TempDir, Store, String)> {
        let (dir, mut store, e, mut record) = super::super::tests::pending();
        let tx = store.db.transaction_with_behavior(Immediate)?;
        let op = id();
        record.definition.pins.inference = Some(crate::installation::Inference {
            stream: false,
            adapter_sha: "a".repeat(64),
            destination: "fixture".into(),
            model: "fixture".into(),
            requests: 1,
            max_tokens: 64,
            timeout_ms: 5000,
        });
        record.definition.plan.config = json!({"limit":{"value":64}});
        tx.execute(
            "INSERT INTO balances(scope,unit,experiment,level,allocated,destination)
            VALUES(?1,'requests',?1,'experiment',1,'fixture')",
            [e.as_str()],
        )?;
        record.log.push(Event::Start {
            instance_sha: None,
            role: Role::Executor,
            operation: op.clone(),
            request_sha: "c".repeat(64),
        });
        let caller = store.history.actor();
        transition(&tx, &record, caller, false, None)?;
        record.log.push(Event::Failure { reason });
        transition(&tx, &record, caller, false, None)?;
        let held: String = tx.query_row(
            "SELECT group_concat(kind) FROM reservations WHERE operation=? AND released_by IS NULL",
            [&op],
            |row| row.get(0),
        )?;
        assert_eq!(held, "method");
        assert!(tx.query_row(
            "SELECT o.state='unconfirmed' AND o.reconciliation='unresolved' AND a.state='closing'
             AND i.offer_sha IS NULL AND i.parameters_sha IS NULL AND i.allocation='returned'
             FROM operations o JOIN assignments a ON a.id=o.assignment
             JOIN inference_calls i ON i.operation=o.id WHERE o.id=?",
            [&op],
            |row| row.get::<_, bool>(0),
        )?);
        assert!(tx.query_row(
            "SELECT committed=0 AND consumed=0 FROM balances WHERE unit='requests' AND scope=?",
            [e.as_str()],
            |row| row.get::<_, bool>(0),
        )?);
        store.history.commit(tx, "fixture.preparation")?;
        // Still eligible for status lookup, though this fixture has no observer.
        let err = crate::inference::reconcile(&store, e.as_str(), &op, dir.path())
            .err()
            .unwrap();
        assert_eq!(err.to_string(), "execution_evidence_unavailable");
        Ok((dir, store, op))
    }

    #[test]
    fn lost_preparation_retains_only_the_local_method() -> Result<()> {
        stopped_preparation(Failure::Interrupted)?;
        stopped_preparation(Failure::Unconfirmed)?;
        Ok(())
    }

    #[test]
    fn confirmed_stop_after_preparation_cancellation_closes_once() -> Result<()> {
        let (dir, mut store, op) = stopped_preparation(Failure::Cancelled)?;
        preparation_ceased(&mut store, &op)?;
        drop(store);
        let mut store = Store::open(dir.path(), true)?;
        let status = store.history.status();
        preparation_ceased(&mut store, &op)?;
        assert_eq!(store.history.status(), status);
        assert!(store.db.query_row(
            "SELECT o.state='cancelled' AND o.reconciliation='resolved' AND x.state='cancelled'
             AND a.state='closed' AND a.revision=3 AND a.reason='owner_cancelled'
             AND r.released_by=o.id AND i.parameters_sha IS NULL AND i.offer_sha IS NULL
             AND i.allocation='returned' AND i.slot='released'
             FROM operations o JOIN assignments a ON a.id=o.assignment
             JOIN executions x ON x.id=o.run JOIN inference_calls i ON i.operation=o.id
             JOIN reservations r ON r.operation=o.id WHERE o.id=? AND r.kind='method'",
            [&op],
            |row| row.get::<_, bool>(0),
        )?);
        Ok(())
    }

    #[test]
    fn activity_graph_is_independent_of_the_local_pair() {
        let (tmp, mut store, e, r) = super::super::tests::pending();
        let tx = store.db.transaction_with_behavior(Immediate).unwrap();
        let local = work(&tx, &r.run).unwrap().unwrap();
        let (left, right, report, review) = (id(), id(), id(), id());
        for (key, kind) in [
            (&left, "analysis.1"),
            (&right, "analysis.1"),
            (&report, "report"),
            (&review, "review"),
        ] {
            activity(&tx, e.as_str(), key, kind).unwrap();
        }
        for kind in ["", ".hidden", "bad kind", "a\0b", &"a".repeat(97)] {
            assert!(activity(&tx, e.as_str(), &id(), kind).is_err());
        }
        let edge = |a: &str, b: &str| {
            tx.execute(
                "INSERT INTO dependencies VALUES(?,?,?)",
                params![e.as_str(), a, b],
            )
        };
        edge(&left, local.evaluation.as_str()).unwrap();
        edge(&right, local.evaluation.as_str()).unwrap();
        edge(&report, &left).unwrap();
        edge(&report, &right).unwrap();
        edge(&review, &report).unwrap();
        assert!(edge(&review, &review).is_err());
        assert!(edge(&report, &left).is_err());
        assert!(
            edge(&left, &review)
                .unwrap_err()
                .to_string()
                .contains("dependency cycle")
        );
        assert!(
            tx.execute(
                "UPDATE dependencies SET predecessor=? WHERE activity=?",
                params![review, left]
            )
            .is_err()
        );
        let other = id();
        tx.execute(
            "INSERT INTO experiments VALUES(?,'active',1,'second',NULL)",
            [&other],
        )
        .unwrap();
        let foreign = id();
        activity(&tx, &other, &foreign, "analysis.1").unwrap();
        assert!(edge(&left, &foreign).is_err());
        assert!(edge(&foreign, &left).is_err());
        store.history.commit(tx, "fixture.graph").unwrap();
        drop(store);

        let store = Store::open(tmp.path(), false).unwrap();
        let view = query::inspect(&store, &e, false).unwrap();
        assert_eq!(view["activities"].as_array().unwrap().len(), 6);
        assert_eq!(view["dependencies"].as_array().unwrap().len(), 6);
        assert_eq!(view["open_deliverables"].as_array().unwrap().len(), 6);
        assert_eq!(view["operations"], json!([]));
        assert!(work(&store.db, &r.run).unwrap().is_some());
    }

    #[test]
    fn unsupported_templates_cannot_authorize_dispatch_or_fall_back() {
        let (_tmp, mut store, e, r) = super::super::tests::pending();
        for change in [
            "kind",
            "missing_edge",
            "extra_input",
            "work_input",
            "missing_evaluation",
        ] {
            let tx = store.db.transaction_with_behavior(Immediate).unwrap();
            let pair = work(&tx, &r.run).unwrap().unwrap();
            let input = id();
            activity(&tx, e.as_str(), &input, "analysis.1").unwrap();
            match change {
                "kind" => tx.execute(
                    "UPDATE activities SET kind='analysis.1' WHERE id=?",
                    [pair.work.as_str()],
                ),
                "missing_edge" => tx.execute("DELETE FROM dependencies", []),
                "missing_evaluation" => tx.execute("DELETE FROM evaluations", []),
                _ => {
                    let target = if change == "extra_input" {
                        pair.evaluation
                    } else {
                        pair.work
                    };
                    tx.execute(
                        "INSERT INTO dependencies VALUES(?,?,?)",
                        params![e.as_str(), target.as_str(), input],
                    )
                }
            }
            .unwrap();
            assert!(
                standalone(&tx, &r.run)
                    .unwrap_err()
                    .to_string()
                    .contains("unsupported_activity_template")
            );
            let mut record = r.clone();
            let operation = id();
            let role = Role::Executor;
            let request_sha = digest(&record.request(role, &operation).unwrap()).unwrap();
            record.log.push(Event::Start {
                instance_sha: None,
                role,
                operation,
                request_sha,
            });
            assert!(
                transition(&tx, &record, store.history.owner(), false, None)
                    .unwrap_err()
                    .to_string()
                    .contains("unsupported_activity_template")
            );
            assert_eq!(
                tx.query_row("SELECT COUNT(*) FROM assignments", [], |row| row
                    .get::<_, i64>(0))
                    .unwrap(),
                0
            );
        }
    }
}

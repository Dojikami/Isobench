//! One executor, one reserved request, one text artifact. No per-method
//! scoring, credentials, endpoint paths or retry decisions live here.
use crate::{
    governance,
    installation::{Inference, Installation},
    record::{Event, Failure, Record},
    storage::Store,
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, TransactionBehavior::Immediate, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::File,
    time::{Duration, Instant},
};
use supervision::adapter::Session;
use wire::{Generation, Submission, authority::Exchange, digest, hash};

mod reconciliation;
pub use reconciliation::{Evidence, reconcile};

fn capacity(db: &Connection, e: &str) -> Result<()> {
    ensure!(
        db.query_row(
            "SELECT requests>(SELECT COUNT(*) FROM inference_calls
        WHERE experiment=?1 AND allocation<>'returned') FROM inference_budgets WHERE experiment=?1",
            [e],
            |r| r.get::<_, bool>(0)
        )?,
        "inference_budget_exhausted"
    );
    ensure!(
        !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM inference_calls WHERE slot='held')",
            [],
            |r| r.get::<_, bool>(0)
        )?,
        "inference_capacity_unavailable"
    );
    Ok(())
}

pub fn precheck(store: &Store, e: &str) -> Result<()> {
    use rusqlite::OptionalExtension;
    let destination: Option<String> = store
        .db
        .query_row(
            "SELECT destination FROM inference_budgets WHERE experiment=?",
            [e],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(d) = destination {
        store.permit("inference", &d)?;
        if let Err(err) = capacity(&store.db, e) {
            governance::denial(&store.history, "inference", &err.to_string())?;
            return Err(err);
        }
    }
    Ok(())
}

pub fn reserve(tx: &Connection, e: &str, op: &str, pin: &Inference) -> Result<()> {
    capacity(tx, e)?;
    tx.execute(
        "INSERT INTO inference_calls(operation,experiment,destination,model,adapter_sha,allocation)
       VALUES(?,?,?,?,?,'reserved')",
        params![op, e, pin.destination, pin.model, pin.adapter_sha],
    )?;
    Ok(())
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    schema: String,
    offer_sha: String,
    operation: String,
    parameters_sha: String,
    response_sha: String,
    model: String,
    provider_id: String,
    finish: String,
    elapsed_us: u64,
    prompt_tokens: u32,
    completion_tokens: u32,
    text_sha: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    observation: Observation,
    text: String,
}

// A validated controller-generated observation is part of the sealed result.
// Recheck its binding in the same transaction that consumes the reservation,
// including after a crash with a staged method event.
pub fn settle(tx: &Connection, op: &str, event: &Event, reason: &str) -> Result<bool> {
    if let Event::Seal { submission, .. } = event {
        let [e] = submission.events.as_slice() else {
            anyhow::bail!("missing observation")
        };
        let obs: Observation = serde_json::from_value(e.data.clone())?;
        let item = &submission.items[0];
        ensure!(
            obs.operation == op
                && obs.schema == "chat.observation/1"
                && crate::catalog::sha(&obs.response_sha)
                && wire::id(&obs.provider_id)
                && matches!(obs.finish.as_str(), "length" | "stop")
                && item.state == wire::State::Produced
                && obs.text_sha == hash(&item.artifacts[0].bytes)
                && e.task.as_ref() == Some(&item.task)
                && e.seq == 1,
            "invalid inference observation"
        );
        ensure!(tx.execute("UPDATE inference_calls SET allocation='consumed',slot='released',response_sha=?,provider_id=?,finish=?,elapsed_us=?,
                prompt_tokens=?,completion_tokens=?,outcome='response' WHERE operation=? AND allocation='reserved'
                AND offer_sha=? AND parameters_sha=? AND model=? AND max_tokens>=?",
                params![obs.response_sha,obs.provider_id,obs.finish,i64::try_from(obs.elapsed_us)?,obs.prompt_tokens,
                    obs.completion_tokens,op,obs.offer_sha,obs.parameters_sha,obs.model,obs.completion_tokens])?==1,"unbound inference result");
        return Ok(true);
    }
    // An Issued assignment cannot have dispatched. Once activation was
    // durable, even a local timeout or a lost pipe can hide a real effect.
    let resolved = tx.query_row(
        "UPDATE inference_calls SET outcome=?,
        slot=CASE WHEN offer_sha IS NULL THEN 'released' ELSE 'held' END,
        allocation=CASE WHEN offer_sha IS NULL THEN 'returned' ELSE 'unresolved' END
        WHERE operation=? AND allocation='reserved' RETURNING allocation='returned'",
        params![reason, op],
        |r| r.get(0),
    )?;
    Ok(resolved)
}

pub fn supervisor_lock(store: &Store) -> Result<File> {
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(store.root.join("inference.lock"))?;
    file.try_lock().context("inference_in_progress")?;
    Ok(file)
}

fn start(install: &Installation, pin: &Inference) -> Result<Session> {
    let a = install.adapter.as_ref().context("adapter required")?;
    ensure!(&a.pin()? == pin, "adapter changed");
    Session::start(&a.program, &a.args)
}

fn checked_reply(
    r: &Record,
    op: &str,
    offer: &str,
    parameters: &str,
    data: Value,
) -> Result<Reply> {
    let answer: Reply = serde_json::from_value(data)?;
    let obs = &answer.observation;
    let pin = r
        .definition
        .pins
        .inference
        .as_ref()
        .context("no inference")?;
    ensure!(
        answer.text.len() <= 65536
            && obs.schema == "chat.observation/1"
            && obs.operation == op
            && obs.offer_sha == offer
            && obs.parameters_sha == parameters
            && obs.model == pin.model
            && obs.text_sha == hash(answer.text.as_bytes())
            && wire::id(&obs.provider_id)
            && crate::catalog::sha(&obs.response_sha)
            && obs.elapsed_us <= u64::from(pin.timeout_ms) * 1000
            && matches!(obs.finish.as_str(), "stop" | "length")
            && u64::from(obs.completion_tokens)
                <= r.definition.plan.config["limit"]["value"]
                    .as_u64()
                    .context("invalid limit")?,
        "invalid adapter receipt"
    );
    Ok(answer)
}

fn result(r: &Record, op: &str, offer: &str, parameters: &str, data: Value) -> Result<Event> {
    let answer = checked_reply(r, op, offer, parameters, data)?;
    let obs = &answer.observation;
    let task = &r.definition.plan.tasks[0];
    let submission = Submission {
        items: vec![wire::Item {
            task: task.id.clone(),
            state: wire::State::Produced,
            inputs: vec![],
            artifacts: vec![wire::Artifact {
                name: task.outputs[0].clone(),
                bytes: answer.text.into_bytes(),
            }],
        }],
        events: vec![wire::Event {
            seq: 1,
            task: Some(task.id.clone()),
            data: serde_json::to_value(obs)?,
        }],
    };
    crate::finish(r, op, wire::Output::Submission(submission))
}

fn active(db: &Connection, op: &str) -> Result<bool> {
    Ok(db.query_row("SELECT a.state='active' AND o.state='running' FROM operations o JOIN assignments a ON o.assignment=a.id WHERE o.id=?",[op],|r|r.get(0))?)
}

pub fn execute(
    store: &mut Store,
    install: &Installation,
    r: &Record,
    op: &str,
    scope: &Exchange,
    g: Generation,
) -> Result<Option<Event>> {
    let pin = r
        .definition
        .pins
        .inference
        .as_ref()
        .context("missing inference binding")?;
    let assignment = scope
        .assignment
        .as_ref()
        .context("experiment required")?
        .as_str();
    let fail = |reason| Ok(Some(Event::Failure { reason }));
    if g.prompt.trim().is_empty()
        || g.prompt.len() > 32768
        || !(1..=pin.max_tokens).contains(&g.max_tokens)
        || r.definition.plan.config["limit"]["value"] != g.max_tokens
    {
        return fail(Failure::InvalidReply);
    }
    let _guard = supervisor_lock(store)?;
    let body = serde_json::to_string(
        &json!({"model":pin.model,"max_tokens":g.max_tokens,"temperature":0,
        "stream":false,"messages":[{"role":"user","content":g.prompt}]}),
    )?;
    let parameters = hash(body.as_bytes());
    let offer = json!({"schema":"chat.assign/1","exchange":scope,"run":r.run,"operation":op,
        "revision":1,"ownership":1,"requests":1,"destination":pin.destination,"model":pin.model,
        "parameters_sha":parameters,"adapter_sha":pin.adapter_sha,"max_tokens":g.max_tokens,"timeout_ms":pin.timeout_ms});
    let sha = digest(&offer)?;
    // Pin the Wasm dispatch check to its original head before another
    // writer can change it. This records intent only, never activation.
    let tx = store.db.transaction_with_behavior(Immediate)?;
    store
        .history
        .commit(tx, &format!("inference.offer {sha}"))?;
    let prepare = || -> Result<(Session, String)> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut session = start(install, pin)?;
        session.send(&offer, deadline)?;
        let accepted = session.receive(deadline, || Ok(()))?;
        let challenge = accepted["challenge"]
            .as_str()
            .context("missing challenge")?;
        ensure!(
            crate::valid_id(challenge)
                && accepted
                    == json!({"schema":"chat.accept/1","offer_sha":sha,"challenge":challenge}),
            "adapter refused offer"
        );
        Ok((session, challenge.into()))
    };
    // Discovery can block on a remote command. Permit cancellation and
    // policy changes while the assignment is still Issued, before sending
    // any workload input. The held operation lock excludes recovery.
    let acceptance = store.wait_for_service(|_| prepare())?;
    if !store.load(&r.run)?.verify()?.running() {
        return Ok(None);
    }
    let Ok((mut session, challenge)) = acceptance else {
        return fail(Failure::Unavailable);
    };
    let tx = store.db.transaction_with_behavior(Immediate)?;
    let h = &store.history;
    let ctx = json!({"phase":"activate","offer_sha":sha,"challenge":challenge,"operation":op,"assignment":assignment,"parameters_sha":parameters});
    let execute = governance::decide(&tx, h, h.actor(), "execute", &scope.target, ctx.clone())?;
    let call = governance::decide(&tx, h, h.actor(), "inference", &pin.destination, ctx)?;
    let (Ok(execute), Ok(call)) = (execute.require(), call.require()) else {
        drop(tx);
        return fail(Failure::Revoked);
    };
    let expires = execute
        .expires()
        .into_iter()
        .chain(call.expires())
        .fold(scope.expires, i64::min);
    if governance::now()? >= expires {
        drop(tx);
        return fail(Failure::Deadline);
    }
    for d in [&execute, &call] {
        governance::index(&tx, h, assignment, d)?;
    }
    ensure!(tx.execute("UPDATE assignments SET state='active',revision=2 WHERE id=? AND revision=1 AND ownership=1
        AND state='issued' AND supervisor='local-restricted' AND EXISTS(
        SELECT 1 FROM operations o JOIN executions x ON o.run=x.id JOIN activities a ON a.id=o.activity
        JOIN experiments e ON e.id=x.experiment WHERE o.id=? AND o.assignment=assignments.id
        AND o.actor=? AND o.run=? AND o.state='running' AND o.request_sha=? AND x.state='running'
        AND a.state='running' AND e.id=? AND e.state='active')",
        params![assignment,op,h.actor(),r.run,scope.request_sha,scope.target])?==1,"stale assignment");
    ensure!(tx.execute("UPDATE inference_calls SET offer_sha=?,parameters_sha=?,expires=?,max_tokens=?
        WHERE operation=? AND allocation='reserved' AND offer_sha IS NULL AND adapter_sha=? AND destination=? AND model=?",
        params![sha,parameters,expires,g.max_tokens,op,pin.adapter_sha,pin.destination,pin.model])?==1,"no reservation");
    store.history.commit(tx, "inference.activate")?;
    // No other writer can intervene between these checks and confirmation.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    let valid = Duration::from_secs(expires.try_into()?)
        .saturating_sub(now)
        .min(Duration::from_millis(pin.timeout_ms.into()));
    if now.as_secs() < scope.issued as u64 || valid.as_millis() == 0 || !active(&store.db, op)? {
        return fail(Failure::Deadline);
    }
    let deadline = Instant::now() + valid;
    let confirmation = json!({"schema":"chat.activate/1","revision":2,"offer_sha":sha,
        "challenge":challenge,"valid_ms":valid.as_millis(),
        "execution":execute.digest,"authority":call.digest,"expires":expires,"body":body});
    if session.send(&confirmation, deadline).is_err() {
        return fail(Failure::Unconfirmed);
    }
    let response = store.wait_for_service(move |db| {
        let response = session.receive(deadline, || {
            ensure!(active(db, op)?, "stop requested");
            let now = governance::now()?;
            ensure!(now >= scope.issued && now < expires, supervision::Deadline);
            Ok(())
        });
        drop(session);
        response
    })?;
    if !active(&store.db, op)? {
        // A concurrent cancellation commits its own event with the receipt.
        if !store.load(&r.run)?.verify()?.running() {
            return Ok(None);
        }
        return fail(Failure::Revoked);
    }
    match response {
        Ok(value) => match result(r, op, &sha, &parameters, value) {
            Ok(event) => Ok(Some(event)),
            Err(_) => fail(Failure::InvalidReply),
        },
        Err(err) if err.is::<supervision::Deadline>() => fail(Failure::Deadline),
        Err(_) => fail(Failure::Unconfirmed),
    }
}

fn status(install: &Installation, pin: &Inference, op: &str, sha: &str) -> Result<Value> {
    let mut session = start(install, pin)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    session.send(
        &json!({"schema":"chat.status/1","operation":op,"offer_sha":sha}),
        deadline,
    )?;
    session.receive(deadline, || Ok(()))
}

// Only a status lookup is permitted after a crash. It has no request body
// or activation. An intact staged result takes precedence over the transport.
pub fn recover(store: &mut Store, r: &mut Record, install: &Installation) -> Result<()> {
    let _guard = supervisor_lock(store)?;
    if store.staged_result(r)?.is_some() {
        return store.recover(r);
    }
    let Some(Event::Start { operation: op, .. }) = r.log.last() else {
        anyhow::bail!("missing operation")
    };
    let (offer,parameters):(Option<String>,Option<String>)=store.db.query_row(
        "SELECT offer_sha,parameters_sha FROM inference_calls WHERE operation=? AND allocation='reserved'",[op],|row|Ok((row.get(0)?,row.get(1)?)))?;
    if let (Some(sha), Some(parameters)) = (offer, parameters)
        && active(&store.db, op)?
    {
        let pin = r
            .definition
            .pins
            .inference
            .as_ref()
            .context("missing binding")?;
        let response = status(install, pin, op, &sha)?;
        if response != json!({"schema":"chat.unknown/1","offer_sha":sha})
            && response["schema"] != "chat.effect/1"
        {
            let event = result(r, op, &sha, &parameters, response)?;
            return store.advance(r, event);
        }
    }
    store.recover(r)
}

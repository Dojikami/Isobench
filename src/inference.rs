//! One service exchange per reservation. No per-method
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

pub mod agent;
mod reconciliation;
pub mod supervisor;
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
            "SELECT EXISTS(SELECT 1 FROM inference_calls WHERE slot='held'
                AND (resource IS NULL OR resource=(SELECT destination FROM inference_budgets WHERE experiment=?)))",
            [e],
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
        if store.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM tool_budgets WHERE experiment=?)",
            [e],
            |r| r.get::<_, bool>(0),
        )? {
            ensure!(
                store.db.query_row(
                    "SELECT kind='agent' FROM actors WHERE id=?",
                    [store.history.actor()],
                    |r| r.get::<_, bool>(0)
                )?,
                "agent_actor_required"
            );
        }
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
        "INSERT INTO inference_calls(operation,experiment,destination,model,adapter_sha,allocation,resource)
       VALUES(?,?,?,?,?,'reserved',?3)",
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    supervisor: Option<supervisor::Checkpoint>,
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
        if let Some(cursor) = &obs.supervisor {
            cursor.commit(tx, op)?;
        }
        consume(tx, op, &obs)?;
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

fn consume(tx: &Connection, op: &str, obs: &Observation) -> Result<()> {
    ensure!(tx.execute("UPDATE inference_calls SET allocation='consumed',slot='released',response_sha=?,provider_id=?,finish=?,elapsed_us=?,
                prompt_tokens=?,completion_tokens=?,outcome='response' WHERE operation=? AND allocation='reserved'
                AND offer_sha=? AND parameters_sha=? AND model=? AND max_tokens>=?",
                params![obs.response_sha,obs.provider_id,obs.finish,i64::try_from(obs.elapsed_us)?,obs.prompt_tokens,
                    obs.completion_tokens,op,obs.offer_sha,obs.parameters_sha,obs.model,obs.completion_tokens])?==1,"unbound inference result");
    Ok(())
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
    let pin = r
        .definition
        .pins
        .inference
        .as_ref()
        .context("no inference")?;
    validate_chat(
        pin,
        r.definition.plan.config["limit"]["value"]
            .as_u64()
            .context("invalid limit")?,
        op,
        offer,
        parameters,
        data,
    )
}
fn validate_chat(
    pin: &Inference,
    limit: u64,
    op: &str,
    offer: &str,
    parameters: &str,
    data: Value,
) -> Result<Reply> {
    let answer: Reply = serde_json::from_value(data)?;
    let obs = &answer.observation;
    ensure!(
        answer.text.len() <= 65536
            && obs.schema == "chat.observation/1"
            && obs.supervisor.is_none()
            && obs.operation == op
            && obs.offer_sha == offer
            && obs.parameters_sha == parameters
            && obs.model == pin.model
            && obs.text_sha == hash(answer.text.as_bytes())
            && wire::id(&obs.provider_id)
            && crate::catalog::sha(&obs.response_sha)
            && obs.elapsed_us <= u64::from(pin.timeout_ms) * 1000
            && matches!(obs.finish.as_str(), "stop" | "length")
            && u64::from(obs.completion_tokens) <= limit,
        "invalid adapter receipt"
    );
    Ok(answer)
}

fn result(
    r: &Record,
    op: &str,
    offer: &str,
    parameters: &str,
    data: Value,
    checkpoint: Option<supervisor::Checkpoint>,
) -> Result<Event> {
    let mut answer = checked_reply(r, op, offer, parameters, data)?;
    answer.observation.supervisor = checkpoint;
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
    let _guard = supervisor_lock(store)?;
    let Some(call) = Call::chat(r, g)? else {
        return Ok(Some(Event::Failure {
            reason: Failure::InvalidReply,
        }));
    };
    let allocation = supervisor::Allocation::issue(&store.db, r, scope, op)?;
    Ok(
        match dispatch(store, install, r, op, scope, &call, &allocation)? {
            Dispatch::Cancelled => None,
            Dispatch::Failed(reason) => Some(Event::Failure { reason }),
            Dispatch::Reply {
                sha,
                value,
                checkpoint,
                ..
            } => Some(
                result(r, op, &sha, &call.parameters, value, checkpoint).unwrap_or(
                    Event::Failure {
                        reason: Failure::InvalidReply,
                    },
                ),
            ),
        },
    )
}

struct Call<'a> {
    action: &'static str,
    destination: &'a str,
    adapter_sha: &'a str,
    timeout_ms: u32,
    body: String,
    parameters: String,
}

impl<'a> Call<'a> {
    fn chat(r: &'a Record, g: Generation) -> Result<Option<Self>> {
        let pin = r
            .definition
            .pins
            .inference
            .as_ref()
            .context("missing inference binding")?;
        Self::generation(
            pin,
            r.definition.plan.config["limit"]["value"]
                .as_u64()
                .context("missing limit")?,
            g,
        )
    }
    fn generation(pin: &'a Inference, limit: u64, g: Generation) -> Result<Option<Self>> {
        if g.prompt.trim().is_empty()
            || g.prompt.len() > 32768
            || !(1..=pin.max_tokens).contains(&g.max_tokens)
            || limit != u64::from(g.max_tokens)
        {
            return Ok(None);
        }
        let body = serde_json::to_string(
            &json!({"model":pin.model,"max_tokens":g.max_tokens,"temperature":0,
                    "stream":false,"messages":[{"role":"user","content":g.prompt}]}),
        )?;
        Ok(Some(Self {
            action: "inference",
            destination: &pin.destination,
            adapter_sha: &pin.adapter_sha,
            timeout_ms: pin.timeout_ms,
            parameters: hash(body.as_bytes()),
            body,
        }))
    }
}

enum Dispatch {
    Cancelled,
    Failed(Failure),
    Reply {
        sha: String,
        value: Value,
        reacquire_us: [u64; 2],
        checkpoint: Option<supervisor::Checkpoint>,
    },
}

// The collocated harness supervisor and service adapters accept the same
// single-owner offer. Activation is committed before confirmation.
fn activate(
    tx: &Connection,
    assignment: &str,
    op: &str,
    run: &str,
    scope: &Exchange,
) -> Result<()> {
    ensure!(tx.execute("UPDATE assignments SET state='active',revision=2 WHERE id=? AND revision=1 AND ownership=1
        AND state='issued' AND supervisor='local-restricted' AND EXISTS(
        SELECT 1 FROM operations o JOIN executions x ON o.run=x.id JOIN activities a ON a.id=o.activity
        JOIN experiments e ON e.id=x.experiment WHERE o.id=? AND o.assignment=assignments.id
        AND o.activity=x.activity AND a.experiment=e.id AND o.actor=? AND o.run=? AND o.state='running' AND o.request_sha=? AND x.state='running'
        AND a.state='running' AND e.id=? AND e.state='active')",
        params![assignment,op,scope.actor,run,scope.request_sha,scope.target])?==1,"stale assignment");
    Ok(())
}

fn dispatch(
    store: &mut Store,
    install: &Installation,
    r: &Record,
    op: &str,
    scope: &Exchange,
    request: &Call<'_>,
    allocation: &supervisor::Allocation,
) -> Result<Dispatch> {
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
    let fail = |reason| Ok(Dispatch::Failed(reason));
    let tool = request.action == "tool";
    let protocol = if tool { "tool" } else { "chat" };
    let parameters = &request.parameters;
    let mut offer = json!({"schema":format!("{protocol}.assign/1"),"exchange":scope,"run":r.run,"operation":op,
        "revision":1,"ownership":1,"requests":1,"destination":request.destination,
        "parameters_sha":parameters,"adapter_sha":request.adapter_sha,"timeout_ms":request.timeout_ms});
    let max_tokens = &r.definition.plan.config["limit"]["value"];
    if !tool {
        offer["model"] = json!(pin.model);
        offer["max_tokens"] = max_tokens.clone();
    }
    let sha = digest(&offer)?;
    // Pin the Wasm dispatch check to its original head before another
    // writer can change it. This records intent only, never activation.
    if r.definition.pins.tool.is_none() {
        let tx = store.db.transaction_with_behavior(Immediate)?;
        store
            .history
            .commit(tx, &format!("inference.offer {sha}"))?;
    }
    let supervised = store.runtime.is_some();
    let prepare = |db: &mut Store| -> Result<(Session, String, Option<supervisor::Checkpoint>)> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut session = if let Some(runtime) = &mut db.runtime {
            runtime.channel(&db.root)?
        } else if tool {
            let a = install.tool.as_ref().context("tool adapter required")?;
            ensure!(
                a.pin()?.adapter_sha == request.adapter_sha,
                "adapter changed"
            );
            Session::start(&a.program, &a.args)?
        } else {
            start(install, pin)?
        };
        let frame = if supervised {
            let adapter = if tool {
                serde_json::to_value(&install.tool)?
            } else {
                serde_json::to_value(&install.adapter)?
            };
            json!({"offer":offer,"adapter":adapter,"allocation":allocation})
        } else {
            offer.clone()
        };
        session.send(&frame, deadline)?;
        let accepted = session.receive(deadline, || db.poll_controls().map(drop))?;
        let (cursor, accepted) = if supervised {
            let (cursor, v) = supervisor::Checkpoint::read(db, op, accepted, 2, &sha)?;
            (Some(cursor), v)
        } else {
            (None, accepted)
        };
        let challenge = accepted["challenge"]
            .as_str()
            .context("missing challenge")?;
        ensure!(
            crate::valid_id(challenge)
                && accepted
                    == json!({"schema":format!("{protocol}.accept/1"),"offer_sha":sha,"challenge":challenge}),
            "adapter refused offer"
        );
        Ok((session, challenge.into(), cursor))
    };
    // Discovery can block on a remote command. Permit cancellation and
    // policy changes while the assignment is still Issued, before sending
    // any workload input. The held operation lock excludes recovery.
    let (acceptance, after_offer) = store.wait_for_service(prepare)?;
    if !store.load(&r.run)?.verify()?.running() {
        return Ok(Dispatch::Cancelled);
    }
    let Ok((mut session, challenge, cursor)) = acceptance else {
        return fail(Failure::Unavailable);
    };
    let tx = store.db.transaction_with_behavior(Immediate)?;
    let h = &store.history;
    // Execute permission can be restored while an offer is in flight.
    // That does not reopen a parent already moved to Closing.
    if r.definition.pins.tool.is_some()
        && !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_calls c JOIN operations p ON c.parent=p.id
         JOIN assignments a ON a.id=p.assignment WHERE c.operation=? AND p.run=? AND p.actor=?
         AND p.state='running' AND a.state='active' AND a.revision=2 AND a.ownership=1)",
            params![op, r.run, h.actor()],
            |row| row.get::<_, bool>(0),
        )?
    {
        return fail(Failure::Revoked);
    }
    let ctx = json!({"phase":"activate","offer_sha":sha,"challenge":challenge,"operation":op,"assignment":assignment,"parameters_sha":parameters});
    let execute = governance::decide(&tx, h, h.actor(), "execute", &scope.target, ctx.clone())?;
    let call = governance::decide(&tx, h, h.actor(), request.action, request.destination, ctx)?;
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
    activate(&tx, assignment, op, &r.run, scope)?;
    if r.definition.pins.tool.is_some() {
        ensure!(tx.execute("UPDATE agent_calls SET offer_sha=?,activated_revision=? WHERE operation=? AND parameters_sha=? AND offer_sha IS NULL
            AND (tool_allocation='reserved' OR tool_allocation IS NULL)",params![sha,h.next_revision(),op,parameters])?==1,"unbound call");
    }
    if !tool {
        ensure!(tx.execute("UPDATE inference_calls SET offer_sha=?,parameters_sha=?,expires=?,max_tokens=?
        WHERE operation=? AND allocation='reserved' AND offer_sha IS NULL AND adapter_sha=? AND destination=? AND model=?",
        params![sha,parameters,expires,max_tokens.as_i64(),op,pin.adapter_sha,pin.destination,pin.model])?==1,"no reservation");
    }
    if let Some(cursor) = cursor {
        cursor.commit(&tx, op)?;
    }
    store
        .history
        .commit(tx, &format!("{}.activate", request.action))?;
    // No other writer can intervene between these checks and confirmation.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    let valid = Duration::from_secs(expires.try_into()?)
        .saturating_sub(now)
        .min(Duration::from_millis(request.timeout_ms.into()));
    if now.as_secs() < scope.issued as u64 || valid.as_millis() == 0 || !active(&store.db, op)? {
        return fail(Failure::Deadline);
    }
    let deadline = Instant::now() + valid;
    let confirmation = json!({"schema":format!("{protocol}.activate/1"),"revision":2,"offer_sha":sha,
        "challenge":challenge,"valid_ms":valid.as_millis(),
        "execution":execute.digest,"authority":call.digest,"expires":expires,"body":request.body});
    if tool {
        session.enable_cooperative_stop();
    }
    if session.send(&confirmation, deadline).is_err() {
        return fail(Failure::Unconfirmed);
    }
    let (response, after_result) = store.wait_for_service(move |db| {
        let response = session.receive(deadline, || {
            if db.poll_controls()? {
                ensure!(active(&db.db, op)?, "stop requested");
            }
            let now = governance::now()?;
            ensure!(now >= scope.issued && now < expires, supervision::Deadline);
            Ok(())
        });
        if response.is_ok()
            && let Some(runtime) = &mut db.runtime
        {
            runtime.supervisor = Some(session);
        }
        response
    })?;
    if !active(&store.db, op)? {
        // A concurrent cancellation commits its own event with the receipt.
        if !store.load(&r.run)?.verify()?.running() {
            return Ok(Dispatch::Cancelled);
        }
        return fail(Failure::Revoked);
    }
    match response {
        Ok(value) => {
            let (checkpoint, value) = if supervised {
                let (cursor, v) = supervisor::Checkpoint::read(store, op, value, 4, &sha)?;
                (Some(cursor), v)
            } else {
                (None, value)
            };
            Ok(Dispatch::Reply {
                sha,
                value,
                checkpoint,
                reacquire_us: [after_offer, after_result],
            })
        }
        Err(err) if err.is::<supervision::Deadline>() => fail(Failure::Deadline),
        Err(_) => fail(Failure::Unconfirmed),
    }
}

fn status(mut session: Session, protocol: &str, op: &str, sha: &str) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(10);
    session.send(
        &json!({"schema":format!("{protocol}.status/1"),"operation":op,"offer_sha":sha}),
        deadline,
    )?;
    session.receive(deadline, || Ok(()))
}

// Only a status lookup is permitted after a crash. It has no request body
// or activation. An intact staged result takes precedence over the transport.
pub fn recover(store: &mut Store, r: &mut Record, install: &Installation) -> Result<()> {
    let _guard = supervisor_lock(store)?;
    if r.definition.pins.tool.is_some() || store.staged_result(r)?.is_some() {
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
        let response = status(start(install, pin)?, "chat", op, &sha)?;
        if response != json!({"schema":"chat.unknown/1","offer_sha":sha})
            && response["schema"] != "chat.effect/1"
        {
            let event = result(r, op, &sha, &parameters, response, None)?;
            return store.advance(r, event);
        }
    }
    store.recover(r)
}

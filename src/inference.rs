//! One service exchange per reservation. No per-method
//! scoring, credentials, endpoint paths or retry decisions live here.
use crate::runtime::Writer;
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
mod native;
mod reconciliation;
mod stream;
pub mod supervisor;
pub use reconciliation::{Conflict, Evidence, Resolution, reconcile};

pub fn precheck(
    store: &Store,
    d: &crate::record::Definition,
    e: &str,
    a: &str,
    installation: &Installation,
) -> Result<()> {
    if let Some(pin) = &d.pins.inference {
        if let Some(tool) = &d.pins.tool {
            crate::organization::precheck(store, a)?;
            if crate::organization::activity_tools(&store.db, a)? {
                store.permit("tool", &tool.destination)?;
            }
        }
        store.permit("inference", &pin.destination)?;
    }
    if let Err(err) = crate::admission::precheck(
        &store.db,
        d,
        e,
        a,
        store.history.actor(),
        false,
        Some(installation),
    ) {
        governance::denial(&store.history, "admission", &err.to_string())?;
        return Err(err);
    }
    Ok(())
}

pub fn reserve(tx: &Connection, e: &str, op: &str, pin: &Inference) -> Result<()> {
    tx.execute(
        "INSERT INTO inference_details(operation,experiment,destination,model,adapter_sha)
        VALUES(?,?,?,?,?)",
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
    stream: Option<stream::Capture>,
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
pub fn settle(
    tx: &Connection,
    op: &str,
    event: &Event,
    reason: &str,
    t: &crate::admission::Tariff,
) -> Result<bool> {
    let receipt = match event {
        Event::Withheld { observation } => {
            Some(serde_json::from_value::<Observation>(observation.clone())?)
        }
        Event::Seal { submission, .. } => {
            let [e] = submission.events.as_slice() else {
                anyhow::bail!("missing observation")
            };
            let obs: Observation = serde_json::from_value(e.data.clone())?;
            let item = &submission.items[0];
            ensure!(
                item.state == wire::State::Produced
                    && obs.text_sha == hash(&item.artifacts[0].bytes)
                    && e.task.as_ref() == Some(&item.task)
                    && e.seq == 1,
                "invalid inference observation"
            );
            Some(obs)
        }
        _ => None,
    };
    if let Some(obs) = receipt {
        ensure!(
            obs.operation == op
                && obs.schema == "chat.observation/1"
                && crate::catalog::sha(&obs.response_sha)
                && crate::catalog::sha(&obs.text_sha)
                && wire::id(&obs.provider_id)
                && matches!(obs.finish.as_str(), "length" | "stop"),
            "invalid inference observation"
        );
        if let Some(cursor) = &obs.supervisor {
            cursor.commit(tx, op)?;
        }
        consume(tx, op, &obs, t)?;
        return Ok(true);
    }
    // An Issued assignment cannot have dispatched. Once activation was
    // durable, even a local timeout or a lost pipe can hide a real effect.
    let resolved = tx.query_row(
        "UPDATE inference_details SET outcome=? WHERE operation=? AND outcome IS NULL RETURNING offer_sha IS NULL",
        params![reason,op],|r|r.get::<_,bool>(0))?;
    if resolved {
        crate::admission::settle(
            tx,
            op,
            t,
            crate::admission::Evidence {
                tool: false,
                settlement: Some("returned"),
                usage: None,
                elapsed: None,
                available: true,
                source: op,
            },
        )?;
    }
    Ok(resolved)
}

fn consume(
    tx: &Connection,
    op: &str,
    obs: &Observation,
    t: &crate::admission::Tariff,
) -> Result<()> {
    ensure!(tx.execute("UPDATE inference_details SET response_sha=?,provider_id=?,finish=?,elapsed_us=?,
                prompt_tokens=?,completion_tokens=?,outcome='response' WHERE operation=? AND outcome IS NULL
                AND offer_sha=? AND parameters_sha=? AND model=? AND max_tokens>=?",
                params![obs.response_sha,obs.provider_id,obs.finish,i64::try_from(obs.elapsed_us)?,obs.prompt_tokens,
                    obs.completion_tokens,op,obs.offer_sha,obs.parameters_sha,obs.model,obs.completion_tokens])?==1,"unbound inference result");
    crate::admission::settle(
        tx,
        op,
        t,
        crate::admission::Evidence {
            tool: false,
            settlement: Some("consumed"),
            usage: Some((obs.prompt_tokens, obs.completion_tokens)),
            elapsed: Some(obs.elapsed_us.try_into()?),
            available: true,
            source: &obs.response_sha,
        },
    )
}

pub fn supervisor_lock(store: &Store) -> Result<Option<File>> {
    // The resident session already excludes other writers. Only offline
    // CLI invocations release the session lock across a service wait.
    if store.runtime.is_some() {
        return Ok(None);
    }
    Ok(Some(
        store
            .history
            .live
            .as_ref()
            .context("no writer ownership")?
            .supervisor()?,
    ))
}

pub(crate) fn allowed(store: &Store, op: &str, active: bool) -> Result<bool> {
    Ok(store.db.query_row(
        "SELECT a.state=?2 AND a.ownership=1 AND o.state='running' AND a.reason IS NULL
        AND NOT EXISTS(SELECT 1 FROM activities x JOIN collection_profiles p ON x.experiment=p.experiment
            WHERE x.id=o.activity AND p.blocked IS NOT NULL)
        FROM assignments a JOIN operations o ON o.assignment=a.id WHERE o.id=?1",
        params![op, if active { "active" } else { "issued" }],
        |r| r.get(0),
    )?)
}

// A malformed acceptance cannot supply an activation challenge.
fn accepted_challenge<'a>(value: &'a Value, offer: &str) -> Option<&'a str> {
    let challenge = value["challenge"].as_str()?;
    (crate::valid_id(challenge)
        && value["schema"] == "chat.accept/1"
        && value["offer_sha"] == offer
        && value.as_object()?.len() == 3)
        .then_some(challenge)
}

async fn receive(
    writer: &Writer<'_>,
    session: &mut Session,
    op: &str,
    deadline: Instant,
    mut link: Option<&mut supervisor::Link>,
) -> Result<Result<Value>> {
    let activated = link.is_some();
    // Only transport errors can become a failure event. Losing the writer
    // or its verified history must abort the entire controller operation.
    if writer.borrow().runtime.is_none() {
        let reply = writer
            .borrow_mut()
            .wait_for_service(|db| -> Result<Value> {
                loop {
                    let reply = session.receive(deadline, || {
                        ensure!(allowed(db, op, activated)?, "authority lost");
                        Ok(())
                    });
                    if !allowed(db, op, activated)? {
                        if let Some(lease) = link.as_deref_mut() {
                            lease.restrict(session, &db.db, op);
                        }
                        anyhow::bail!("authority lost");
                    }
                    let reply = reply?;
                    if let Some(ref mut lease) = link {
                        if let Some(value) = lease.respond(session, reply, deadline, None)? {
                            return Ok(value);
                        }
                    } else {
                        return Ok(reply);
                    }
                }
            })?;
        return Ok(reply);
    }
    Ok(poll_supervisor(writer, session, op, deadline, link).await)
}

async fn poll_supervisor(
    writer: &Writer<'_>,
    session: &mut Session,
    op: &str,
    deadline: Instant,
    mut link: Option<&mut supervisor::Link>,
) -> Result<Value> {
    let activated = link.is_some();
    loop {
        if !allowed(&writer.borrow(), op, activated)? {
            if let Some(lease) = link {
                lease.restrict(session, &writer.borrow().db, op)
            }
            anyhow::bail!("authority lost")
        }
        ensure!(Instant::now() < deadline, supervision::Deadline);
        if let Some(reply) = session.poll()? {
            if let Some(ref mut lease) = link {
                if let Some(value) = lease.respond(
                    session,
                    reply,
                    deadline,
                    Some((&mut writer.borrow_mut(), op)),
                )? {
                    return Ok(value);
                }
            } else {
                return Ok(reply);
            }
        }
        crate::runtime::turn().await;
    }
}

fn start(install: &Installation, pin: &Inference) -> Result<Session> {
    let a = install.adapter.as_ref().context("adapter required")?;
    ensure!(&a.pin()? == pin, "adapter changed");
    Session::start(&a.program, &a.args)
}

fn checked_reply(
    r: &Record,
    native: bool,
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
    let reply = validate_chat(
        pin,
        native,
        r.definition.plan.config["limit"]["value"]
            .as_u64()
            .context("invalid limit")?,
        op,
        offer,
        parameters,
        data,
    )?;
    let obs = &reply.observation;
    crate::admission::tariff(&r.definition)?.parts(
        false,
        Some((obs.prompt_tokens, obs.completion_tokens)),
        None,
    )?;
    Ok(reply)
}
fn validate_chat(
    pin: &Inference,
    native: bool,
    limit: u64,
    op: &str,
    offer: &str,
    parameters: &str,
    data: Value,
) -> Result<Reply> {
    let answer: Reply = serde_json::from_value(data)?;
    let obs = &answer.observation;
    let valid_finish = if native {
        !pin.stream
            && match obs.finish.as_str() {
                "stop" | "tool_calls" => true,
                "length" | "content_filter" | "function_call" => answer.text.is_empty(),
                _ => false,
            }
    } else {
        matches!(obs.finish.as_str(), "stop" | "length")
    };
    ensure!(
        answer.text.len() <= 65536
            && obs.schema == "chat.observation/1"
            && obs.stream.is_some() == pin.stream
            && obs.supervisor.is_none()
            && obs.operation == op
            && obs.offer_sha == offer
            && obs.parameters_sha == parameters
            && obs.model == pin.model
            && obs.text_sha == hash(answer.text.as_bytes())
            && wire::id(&obs.provider_id)
            && crate::catalog::sha(&obs.response_sha)
            && obs.elapsed_us <= u64::from(pin.timeout_ms) * 1000
            && valid_finish
            && u64::from(obs.completion_tokens) <= limit,
        "invalid adapter receipt"
    );
    if let Some(capture) = &obs.stream {
        capture.verify(obs, &answer.text)?;
    }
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
    let mut answer = checked_reply(r, false, op, offer, parameters, data)?;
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
    if !crate::preservation::allowed(&submission, crate::preservation::limit(&r.definition.pins)) {
        return Ok(Event::Withheld {
            observation: serde_json::to_value(obs)?,
        });
    }
    crate::finish(r, op, wire::Output::Submission(submission))
}

fn active(db: &Connection, op: &str) -> Result<bool> {
    Ok(db.query_row("SELECT a.state='active' AND o.state='running' FROM operations o JOIN assignments a ON o.assignment=a.id WHERE o.id=?",[op],|r|r.get(0))?)
}

pub async fn execute(
    writer: &Writer<'_>,
    install: &Installation,
    r: &Record,
    op: &str,
    scope: &Exchange,
    g: Generation,
) -> Result<Option<Event>> {
    let _guard = supervisor_lock(&writer.borrow())?;
    let Some(call) = Call::chat(r, g)? else {
        return Ok(Some(Event::Failure {
            reason: Failure::InvalidReply,
        }));
    };
    let allocation = supervisor::Allocation::issue(&writer.borrow().db, r, scope, op, None)?;
    Ok(
        match dispatch(writer, install, r, op, scope, &call, &allocation).await? {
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
    fn offer(&self, scope: &Exchange, plan: &supervisor::Allocation, op: &str) -> Value {
        let mut v = json!({"schema":if self.action=="tool"{"tool.assign/1"}else{"chat.assign/1"},
            "exchange":scope,"run":plan.run,"operation":op,"revision":1,"ownership":1,"requests":1,
            "destination":self.destination,"parameters_sha":self.parameters,
            "adapter_sha":self.adapter_sha,"timeout_ms":self.timeout_ms});
        if self.action == "inference" {
            v["model"] = json!(plan.chat.model);
            v["max_tokens"] = json!(plan.limit);
        }
        v
    }
    fn chat(r: &'a Record, g: Generation) -> Result<Option<Self>> {
        if let Some(selection) = &r.definition.selection
            && selection.load()?.is_some()
            && !matches!(r.definition.plan.tasks.as_slice(), [task] if task.input == g.prompt)
        {
            return Ok(None);
        }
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
            false,
        )
    }
    fn generation(
        pin: &'a Inference,
        limit: u64,
        g: Generation,
        native: bool,
    ) -> Result<Option<Self>> {
        if g.prompt.trim().is_empty()
            || g.prompt.len() > 32768
            || !(1..=pin.max_tokens).contains(&g.max_tokens)
            || limit != u64::from(g.max_tokens)
        {
            return Ok(None);
        }
        // Only conversational data comes from the runtime. Never forward
        // provider options, model selection or request limits from a prompt.
        let mut request = json!({"model":pin.model,"max_tokens":g.max_tokens,"temperature":0,
                    "stream":pin.stream});
        if native {
            let Some(mut input) = native::conversation(&g.prompt).filter(|_| !pin.stream) else {
                return Ok(None);
            };
            request["messages"] = input["messages"].take();
            request["tools"] = input["tools"].take();
        } else {
            request["messages"] = json!([{"role":"user","content":g.prompt}]);
        }
        if pin.stream {
            request["stream_options"] = json!({"include_usage":true});
        }
        let body = serde_json::to_string(&request)?;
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
        AND state='issued' AND reason IS NULL AND supervisor='local-restricted' AND EXISTS(
        SELECT 1 FROM operations o JOIN executions x ON o.run=x.id JOIN activities a ON a.id=o.activity
        JOIN experiments e ON e.id=x.experiment WHERE o.id=? AND o.assignment=assignments.id
        AND a.experiment=e.id AND o.actor=? AND o.run=? AND o.state='running' AND o.request_sha=?
        AND ((o.action='execute' AND o.activity=x.activity AND x.state='running' AND a.state='running')
        OR (o.action IN ('assess','check') AND x.state='completed' AND a.state=CASE o.action WHEN 'assess' THEN 'running' ELSE 'finalizing' END
        AND EXISTS(SELECT 1 FROM evaluations v WHERE v.source_run=x.id AND v.activity=o.activity AND v.target IS NOT NULL)))
        AND e.id=? AND (e.state='active' OR (e.state='concluded' AND EXISTS(SELECT 1 FROM evaluations v WHERE v.activity=o.activity AND v.predecessor IS NOT NULL))))",
        params![assignment,op,scope.actor,run,scope.request_sha,scope.target])?==1,"stale assignment");
    Ok(())
}

async fn dispatch(
    writer: &Writer<'_>,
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
    let protocol = "chat";
    let parameters = &request.parameters;
    let max_tokens = &r.definition.plan.config["limit"]["value"];
    let offer = request.offer(scope, allocation, op);
    let sha = digest(&offer)?;
    // Preparation may have yielded. Bind the exact offer to a new service
    // decision before discovery. Only a later activation permits a body.
    {
        let store = &mut **writer.borrow_mut();
        let tx = store.db.transaction_with_behavior(Immediate)?;
        let h = &store.history;
        let decision = governance::decide(
            &tx,
            h,
            h.actor(),
            request.action,
            request.destination,
            json!({"phase":"dispatch","offer_sha":sha,"operation":op,"assignment":assignment,
            "parameters_sha":parameters}),
        )?;
        // Persist the locally prepared parameters before discovery can yield.
        // Only activation can bind offer_sha and authorize a service effect.
        ensure!(
            tx.execute(
                "UPDATE inference_details SET parameters_sha=?
            WHERE operation=? AND parameters_sha IS NULL AND offer_sha IS NULL AND outcome IS NULL",
                params![parameters, op]
            )? == 1,
            "no reservation"
        );
        let permitted = decision.require().is_ok();
        store
            .history
            .commit(tx, &format!("inference.offer {sha}"))?;
        if !permitted {
            return fail(Failure::Revoked);
        }
        if governance::now()? >= scope.expires {
            return fail(Failure::Deadline);
        }
    }
    let mut session = supervisor::channel(&mut writer.borrow_mut())?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let owner = supervisor::Owner::bind(&writer.borrow(), &session, scope, op, allocation)?;
    let frame = json!({"schema":"supervision.assign/1","owner":owner,"witness":writer.borrow().history.witnesses().canonicalize()?,"offer":offer,"adapter":install.adapter,"allocation":allocation});
    session.send(&frame, supervisor::write_limit(deadline))?;
    let reply = receive(writer, &mut session, op, deadline, None).await?;
    let (deadline, mut link, confirmation) = {
        let store = &mut **writer.borrow_mut();
        if !store.load(&r.run)?.verify()?.running() {
            return Ok(Dispatch::Cancelled);
        }
        if !allowed(store, op, false)? {
            return fail(Failure::Revoked);
        }
        let Ok(accepted) = reply else {
            return fail(Failure::Unavailable);
        };
        if accepted["value"]["schema"] == "supervision.refused/1" {
            supervisor::Checkpoint::record_refusal(store, op, &accepted, &sha, &owner, allocation)?;
            return fail(Failure::Unavailable);
        }
        let Ok((cursor, accepted)) = supervisor::Checkpoint::read(store, op, accepted, 2, &sha)
        else {
            return fail(Failure::Unavailable);
        };
        let Some(challenge) = accepted_challenge(&accepted, &sha) else {
            return fail(Failure::Unavailable);
        };
        if let Some(s) = &r.definition.selection
            && s.current(install, &r.definition).is_err()
        {
            return fail(Failure::Unavailable);
        }
        let tx = store.db.transaction_with_behavior(Immediate)?;
        let h = &store.history;
        let ctx = json!({"phase":"activate","offer_sha":sha,"challenge":challenge,"operation":op,"assignment":assignment,"parameters_sha":parameters});
        let execute = governance::decide(&tx, h, h.actor(), "execute", &scope.target, ctx.clone())?;
        let call = governance::decide(&tx, h, h.actor(), request.action, request.destination, ctx)?;
        let (Ok(execute), Ok(call)) = (execute.require(), call.require()) else {
            drop(tx);
            return fail(Failure::Revoked);
        };
        let review_expiry = crate::admission::activate(&tx, op)?;
        let expires = execute
            .expires()
            .into_iter()
            .chain(call.expires())
            .chain(review_expiry)
            .fold(scope.expires, i64::min);
        if governance::now()? >= expires {
            drop(tx);
            return fail(Failure::Deadline);
        }
        for d in [&execute, &call] {
            governance::index(&tx, h, assignment, d)?;
        }
        activate(&tx, assignment, op, &r.run, scope)?;
        {
            ensure!(tx.execute("UPDATE inference_details SET offer_sha=?,expires=?,max_tokens=?
        WHERE operation=? AND parameters_sha=? AND outcome IS NULL AND offer_sha IS NULL AND adapter_sha=? AND destination=? AND model=?",
        params![sha,expires,max_tokens.as_i64(),op,parameters,pin.adapter_sha,pin.destination,pin.model])?==1,"no reservation");
        }
        cursor.commit(&tx, op)?;
        store
            .history
            .commit(tx, &format!("{}.activate", request.action))?;
        // Derive a fixed upper bound from the original grant.
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
        let valid = Duration::from_secs(expires.try_into()?)
            .saturating_sub(now)
            .min(Duration::from_millis(request.timeout_ms.into()));
        if now.as_secs() < scope.issued as u64 || valid.as_millis() == 0 || !active(&store.db, op)?
        {
            return fail(Failure::Deadline);
        }
        let deadline = Instant::now() + valid;
        let confirmation = json!({"schema":format!("{protocol}.activate/1"),"revision":2,"offer_sha":sha,
        "challenge":challenge,"valid_ms":valid.as_millis(),
        "execution":execute.digest,"authority":call.digest,"expires":expires,"body":request.body});
        let link = supervisor::Link::new(&owner, store.history.next_revision() - 1)?;
        (deadline, link, confirmation)
    };
    crate::runtime::turn().await;
    writer.borrow_mut().check_session()?;
    if !allowed(&writer.borrow(), op, true)? {
        if !writer.borrow().load(&r.run)?.verify()?.running() {
            return Ok(Dispatch::Cancelled);
        }
        return fail(Failure::Revoked);
    }
    if session
        .send(
            &link.confirm(confirmation),
            supervisor::write_limit(deadline),
        )
        .is_err()
    {
        return fail(Failure::Unconfirmed);
    }
    let response = receive(writer, &mut session, op, deadline, Some(&mut link)).await?;
    if response.is_err() {
        supervisor::observe_stop(&mut link, &mut session).await;
    }
    let store = &mut **writer.borrow_mut();
    if response.is_ok()
        && let Some(rt) = &mut store.runtime
    {
        rt.supervisors.push(session)
    }
    if !active(&store.db, op)? {
        // A concurrent cancellation commits its own event with the receipt.
        if !store.load(&r.run)?.verify()?.running() {
            return Ok(Dispatch::Cancelled);
        }
        return fail(Failure::Revoked);
    }
    match response {
        Ok(value) => {
            let (cursor, value) = supervisor::Checkpoint::read(store, op, value, 4, &sha)?;
            Ok(Dispatch::Reply {
                sha,
                value,
                checkpoint: Some(cursor),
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
            let event =
                result(r, op, &sha, &parameters, response, None).unwrap_or(Event::Failure {
                    reason: Failure::Unconfirmed,
                });
            return store.advance(r, event);
        }
    }
    store.recover(r)
}

//! A serial executor continuation. Only typed data crosses the guest boundary.
//! Each effect has a fresh operation, reservation and one-use activation.
use super::*;
use rusqlite::OptionalExtension;
use wire::{Output, Request, Role};

fn issue(
    store: &mut Store,
    r: &Record,
    parent: &Request,
    scope: &Exchange,
    call: &Call<'_>,
    op: &str,
    seq: u32,
) -> Result<std::result::Result<Exchange, Failure>> {
    let tx = store.db.transaction_with_behavior(Immediate)?;
    let h = &store.history;
    let b = &parent.binding;
    let e = &scope.target;
    let assignment = crate::id();
    let ctx = json!({"phase":"reserve","parent":b.operation,"run":b.run,"seq":seq,
        "operation":op,"assignment":assignment,"parameters_sha":call.parameters});
    let execute = governance::decide(&tx, h, h.actor(), "execute", e, ctx.clone())?;
    let permit = governance::decide(&tx, h, h.actor(), call.action, call.destination, ctx)?;
    let (Ok(execute), Ok(permit)) = (execute.require(), permit.require()) else {
        return Ok(Err(Failure::Revoked));
    };
    let tool = call.action == "tool";
    let funded = if tool {
        tx.query_row("SELECT calls>(SELECT count(*) FROM agent_calls WHERE experiment=?1 AND tool_allocation<>'returned')
             FROM tool_budgets WHERE experiment=?1 AND destination=?2",params![e,call.destination],|row|row.get::<_,bool>(0))?
    } else {
        match capacity(&tx, e) {
            Ok(()) => true,
            Err(err) if err.to_string() == "inference_budget_exhausted" => false,
            Err(err) => return Err(err),
        }
    };
    if !funded {
        governance::denial(h, call.action, "budget_exhausted")?;
        return Ok(Err(Failure::BudgetExhausted));
    }
    if tool
        && tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_calls WHERE tool_slot='held' AND (tool_resource IS NULL OR tool_resource=?))",
            [call.destination],
            |row| row.get::<_, bool>(0),
        )?
    {
        governance::denial(h, call.action, "tool_capacity_unavailable")?;
        return Ok(Err(Failure::Unavailable));
    }
    let activity = scope
        .activity
        .as_ref()
        .context("missing activity")?
        .as_str();
    let mut child = scope.clone();
    child.assignment = Some(assignment.clone().try_into().map_err(anyhow::Error::msg)?);
    child.request_sha = call.parameters.clone();
    child.authorization = permit.digest.clone();
    child.issued = governance::now()?;
    child.expires = execute
        .expires()
        .into_iter()
        .chain(permit.expires())
        .fold(child.issued + 30, i64::min);
    ensure!(tx.execute("INSERT INTO assignments SELECT ?,p.activity,'local-restricted',?,1,'issued',1,NULL
        FROM operations p JOIN assignments a ON p.assignment=a.id
        WHERE p.id=? AND p.run=? AND p.actor=? AND p.activity=? AND p.state='running' AND p.action='execute'
        AND a.id=? AND a.state='active' AND a.revision=2 AND a.ownership=1",
        params![assignment,call.action,b.operation,b.run,h.actor(),activity,scope.assignment.as_ref().context("missing parent")?.as_str()])?==1,"inactive parent");
    tx.execute(
        "INSERT INTO operations VALUES(?,?,?,?,?,?,?,'running','pending')",
        params![
            op,
            activity,
            assignment,
            h.actor(),
            call.action,
            b.run,
            call.parameters
        ],
    )?;
    tx.execute(
        "INSERT INTO operation_tasks SELECT ?,run,task FROM operation_tasks WHERE operation=?",
        params![op, b.operation],
    )?;
    for d in [&execute, &permit] {
        governance::index(&tx, h, &assignment, d)?;
    }
    tx.execute(
        "INSERT INTO agent_calls(operation,parent,seq,experiment,parameters_sha,tool_allocation,tool_slot,reserved_revision,tool_resource)
        VALUES(?,?,?,?,?,?,?,?,?)",
        params![
            op,
            b.operation,
            seq,
            e,
            call.parameters,
            tool.then_some("reserved"),tool.then_some("held"),h.next_revision(),tool.then_some(call.destination)
        ],
    )?;
    if !tool {
        reserve(
            &tx,
            e,
            op,
            r.definition
                .pins
                .inference
                .as_ref()
                .context("missing engine")?,
        )?;
    }
    store.history.commit(tx, "agent.reserve")?;
    Ok(Ok(child))
}

fn close(tx: &Connection, op: &str, resolved: bool, reason: &str) -> Result<()> {
    let (state, disposition) = if resolved {
        (
            if reason == "response" {
                "completed"
            } else {
                "cancelled"
            },
            "resolved",
        )
    } else {
        ("unconfirmed", "unresolved")
    };
    ensure!(
        tx.execute(
            "UPDATE operations SET state=?,reconciliation=? WHERE id=? AND state='running'",
            params![state, disposition, op]
        )? == 1,
        "child closed"
    );
    finish_assignment(tx, op, resolved, reason)
}

// Each assignment owns its own effects. The local harness stops at the
// terminal event. An activated child may still owe evidence or a charge.
pub fn finish_assignment(tx: &Connection, op: &str, resolved: bool, reason: &str) -> Result<()> {
    let revision: i64 = tx.query_row(
        "SELECT a.revision FROM assignments a JOIN operations o ON o.assignment=a.id
         WHERE o.id=? AND a.ownership=1 AND a.supervisor='local-restricted'
         AND ((a.state='issued' AND a.revision=1) OR (a.state='active' AND a.revision=2)
           OR (a.state='closing' AND a.reason='authority_lost' AND a.revision=3))",
        [op],
        |row| row.get(0),
    )?;
    if revision < 3 {
        ensure!(
            tx.execute(
                "UPDATE assignments SET state='closing',reason=?,revision=revision+1
             WHERE id=(SELECT assignment FROM operations WHERE id=?) AND revision=?",
                params![reason, op, revision]
            )? == 1,
            "stale assignment"
        );
    }
    if resolved {
        ensure!(
            tx.execute(
                "UPDATE assignments SET state='closed',revision=revision+1
             WHERE id=(SELECT assignment FROM operations WHERE id=? AND reconciliation='resolved')
             AND state='closing' AND revision=?",
                params![op, (revision + 1).min(3)]
            )? == 1,
            "stale assignment"
        );
    }
    Ok(())
}

// Parent failure, crash and cancellation use the same atomic disposition.
// Never replay a tool. An activated effect without a receipt stays committed.
pub fn close_pending(tx: &Connection, parent: &str, event: &Event, reason: &str) -> Result<()> {
    if let Event::Seal { submission, .. } = event
        && let Some(cursor) = submission
            .events
            .last()
            .and_then(|event| event.data.get("harness_checkpoint"))
    {
        serde_json::from_value::<supervisor::Checkpoint>(cursor.clone())?.commit(tx, parent)?;
    }
    let pending:Option<(String,bool,bool)>=tx.query_row(
        "SELECT c.operation,c.tool_allocation IS NOT NULL,c.offer_sha IS NOT NULL
        FROM agent_calls c JOIN operations o ON o.id=c.operation WHERE c.parent=? AND o.state='running'",
        [parent],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).optional()?;
    if let Some((op, tool, activated)) = pending {
        ensure!(
            matches!(event, Event::Failure { .. }),
            "pending child at seal"
        );
        let resolved = if tool {
            tx.execute(
                "UPDATE agent_calls SET tool_allocation=?,tool_slot=? WHERE operation=?",
                params![
                    if activated { "unresolved" } else { "returned" },
                    if activated { "held" } else { "released" },
                    op
                ],
            )?;
            !activated
        } else {
            settle(tx, &op, event, reason)?
        };
        close(tx, &op, resolved, reason)?;
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolReply {
    schema: String,
    operation: String,
    offer_sha: String,
    parameters_sha: String,
    elapsed_us: u64,
    text: String,
    text_sha: String,
}

pub(super) struct Receipt {
    pub(super) text: String,
    elapsed: u64,
    chat: Option<Observation>,
}

pub(super) fn verify(
    allocation: &supervisor::Allocation,
    op: &str,
    call: &Call<'_>,
    sha: &str,
    value: Value,
) -> Result<Receipt> {
    if call.action == "tool" {
        let a: ToolReply = serde_json::from_value(value)?;
        ensure!(
            a.schema == "tool.result/1"
                && a.operation == op
                && a.offer_sha == sha
                && a.parameters_sha == call.parameters
                && a.text.len() <= 32768
                && a.text_sha == hash(a.text.as_bytes())
                && a.elapsed_us <= u64::from(call.timeout_ms) * 1000,
            "invalid tool result"
        );
        Ok(Receipt {
            text: a.text,
            elapsed: a.elapsed_us,
            chat: None,
        })
    } else {
        let reply = validate_chat(
            &allocation.chat,
            allocation.limit.into(),
            op,
            sha,
            &call.parameters,
            value,
        )?;
        Ok(Receipt {
            text: reply.text,
            elapsed: reply.observation.elapsed_us,
            chat: Some(reply.observation),
        })
    }
}

pub fn run(
    store: &mut Store,
    install: &Installation,
    r: &Record,
    initial: &Request,
    scope: Exchange,
) -> Result<Option<Event>> {
    let result = trajectory(store, install, r, initial, scope);
    if !matches!(&result, Ok(Some(Event::Seal { .. })))
        && let Some(runtime) = &mut store.runtime
    {
        runtime.supervisor.take();
    }
    result
}
fn trajectory(
    store: &mut Store,
    install: &Installation,
    r: &Record,
    initial: &Request,
    scope: Exchange,
) -> Result<Option<Event>> {
    let _guard = supervisor_lock(store)?;
    ensure!(install.pins.tool.is_some(), "missing tool");
    let parent = &initial.binding.operation;
    let assignment = scope
        .assignment
        .as_ref()
        .context("missing parent assignment")?
        .as_str();
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("executor.wasm"),
        install.code(Role::Executor)?,
    )?;
    let allocation = supervisor::Allocation::issue(&store.db, r, &scope, parent)?;
    let pending = supervisor::prepare(store, &allocation, &scope, dir.path())?;
    let tx = store.db.transaction_with_behavior(Immediate)?;
    let h = &store.history;
    let decision = governance::decide(
        &tx,
        h,
        h.actor(),
        "execute",
        &scope.target,
        json!({"phase":"activate","operation":parent,"assignment":assignment,
               "request_sha":scope.request_sha,"destination":scope.module_sha}),
    )?
    .require()?;
    ensure!(
        governance::now()? < scope.expires && scope.actor == h.actor(),
        "stale parent"
    );
    governance::index(&tx, h, assignment, &decision)?;
    activate(&tx, assignment, parent, &r.run, &scope)?;
    if let Some(p) = &pending {
        p.cursor.commit(&tx, parent)?;
    }
    store
        .history
        .commit(tx, &format!("agent.activate {}", digest(&allocation)?))?;
    let started = Instant::now();
    let elapsed = || started.elapsed().as_micros() as u64;
    let mut events = vec![];
    let mut generated = false;
    let fail = |reason| Ok(Some(Event::Failure { reason }));
    let offer = pending.as_ref().map(|p| p.offer.clone());
    let mut terminal = None;
    let mut harness = if let Some(mut pending) = pending {
        pending.activate(initial, &scope, &decision.digest)?;
        store
            .runtime
            .as_mut()
            .context("lost controller")?
            .supervisor = Some(pending.session);
        None
    } else {
        Some(Session::private("__harness", dir.path())?)
    };
    let mut message = json!({"scope":scope,"request":initial});
    loop {
        let begin = elapsed();
        if begin >= 300_000_000 {
            return fail(Failure::Deadline);
        }
        if !active(&store.db, parent)? {
            return fail(Failure::Revoked);
        }
        let deadline =
            (Instant::now() + Duration::from_secs(10)).min(started + Duration::from_secs(300));
        let output = (|| -> Result<Output> {
            let mut channel = if harness.is_none() {
                store.runtime.as_mut().and_then(|r| r.supervisor.take())
            } else {
                None
            };
            let role = if let Some(h) = &mut harness {
                h.send(&message, deadline)?;
                h
            } else {
                channel.as_mut().context("supervisor lost")?
            };
            let response = role.receive(deadline, || {
                if store.poll_controls()? {
                    ensure!(active(&store.db, parent)?, "inactive assignment");
                }
                Ok(())
            })?;
            if let Some(s) = channel {
                store
                    .runtime
                    .as_mut()
                    .context("missing controller")?
                    .supervisor = Some(s);
            }
            let response = if let Some(sha) = &offer
                && response.get("sequence").is_some()
            {
                let (cursor, reply) =
                    supervisor::Checkpoint::read(store, parent, response, 4, sha)?;
                terminal = Some(cursor);
                reply
            } else {
                response
            };
            ensure!(response["seq"] == events.len() + 1, "out of order reply");
            Ok(serde_json::from_value(response["output"].clone())?)
        })();
        if !active(&store.db, parent)? {
            if !store.load(&r.run)?.verify()?.running() {
                return Ok(None);
            }
            return fail(Failure::Revoked);
        }
        let invoked = elapsed();
        let call = match output {
            Ok(output @ (Output::Generate(_) | Output::Tool(_))) => allocation.call(output)?,
            Ok(Output::Submission(mut sub)) if generated && sub.events.is_empty() => {
                if offer.is_some() {
                    let last: &mut wire::Event = events.last_mut().context("missing final call")?;
                    last.data["harness_checkpoint"] =
                        json!(terminal.context("missing workload receipt")?);
                }
                sub.events = events;
                return match crate::finish(r, parent, Output::Submission(sub)) {
                    Ok(event) => Ok(Some(event)),
                    Err(_) => fail(Failure::InvalidReply),
                };
            }
            Ok(Output::Rejected) => return fail(Failure::Rejected),
            Err(err) if err.is::<supervision::Deadline>() => return fail(Failure::Deadline),
            Err(_) => return fail(Failure::Unavailable),
            _ => None,
        };
        let Some(call) = call else {
            return fail(Failure::InvalidReply);
        };
        if events.len() >= 64 {
            return fail(Failure::BudgetExhausted);
        }
        let seq = events.len() as u32 + 1;
        let op = crate::id();
        let child = match issue(store, r, initial, &scope, &call, &op, seq)? {
            Ok(child) => child,
            Err(reason) => return fail(reason),
        };
        let reserved = elapsed();
        let (sha, value, reacquire_us, checkpoint) =
            match dispatch(store, install, r, &op, &child, &call, &allocation)? {
                Dispatch::Cancelled => return Ok(None),
                Dispatch::Failed(reason) => return fail(reason),
                Dispatch::Reply {
                    sha,
                    value,
                    reacquire_us,
                    checkpoint,
                } => (sha, value, reacquire_us, checkpoint),
            };
        let received = elapsed();
        let Ok(reply) = verify(&allocation, &op, &call, &sha, value) else {
            return fail(Failure::InvalidReply);
        };
        let result = hash(reply.text.as_bytes());
        let tx = store.db.transaction_with_behavior(Immediate)?;
        if let Some(cursor) = checkpoint {
            cursor.commit(&tx, &op)?;
        }
        if let Some(obs) = &reply.chat {
            consume(&tx, &op, obs)?;
        }
        ensure!(tx.execute("UPDATE agent_calls SET result_sha=?,elapsed_us=?,
          tool_allocation=CASE WHEN tool_allocation='reserved' THEN 'consumed' END,
          tool_slot=CASE WHEN tool_slot='held' THEN 'released' END,
          observed_revision=?,controller_us=?,reacquire_us=?
          WHERE operation=? AND parent=? AND offer_sha=? AND parameters_sha=? AND result_sha IS NULL",
          params![result,i64::try_from(reply.elapsed)?,store.history.next_revision(),
              serde_json::to_string(&[begin,invoked,reserved,received])?,
              serde_json::to_string(&reacquire_us)?,op,parent,sha,call.parameters])?==1,"invalid child receipt");
        close(&tx, &op, true, "response")?;
        store.history.commit(tx, "agent.observe")?;
        let settled = elapsed();
        events.push(wire::Event{seq,task:Some(r.definition.plan.tasks[0].id.clone()),
            data:json!({"schema":"agent.observation/1","operation":op,"actor":child.actor,"action":call.action,
            "destination":call.destination,"assignment":child.assignment,"parameters_sha":call.parameters,
            "offer_sha":sha,"result_sha":result,"service_us":reply.elapsed,"inference":reply.chat,
            "tool_result":if call.action=="tool" {Some(&reply.text)} else {None},
            "controller_us":[begin,invoked,reserved,received,settled],"reacquire_us":reacquire_us,
            "revision":store.history.next_revision()-1})});
        generated |= call.action == "inference";
        message = json!({"action":call.action,"seq":seq,"result":reply.text});
    }
}

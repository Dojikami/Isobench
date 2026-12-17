//! A serial executor continuation. Only typed data crosses the guest boundary.
//! Each effect has a fresh operation, reservation and one-use activation.
use super::*;
use rusqlite::OptionalExtension;
use wire::{Continuation, Output, Request, Role, Turn};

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
    if tool && tx.query_row("SELECT EXISTS(SELECT 1 FROM agent_calls WHERE tool_allocation IN ('reserved','unresolved'))",
        [],|row|row.get::<_,bool>(0))? {
        governance::denial(h,call.action,"tool_capacity_unavailable")?;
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
    child.expires = execute
        .expires()
        .into_iter()
        .chain(permit.expires())
        .fold(scope.expires, i64::min);
    ensure!(tx.execute("INSERT INTO assignments SELECT ?,activity,'local-restricted',?,1,'issued',1,NULL
        FROM operations WHERE id=? AND run=? AND actor=? AND activity=? AND state='running' AND action='execute'",
        params![assignment,call.action,b.operation,b.run,h.actor(),activity])?==1,"inactive parent");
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
        "INSERT INTO agent_calls(operation,parent,seq,experiment,parameters_sha,tool_allocation)
        VALUES(?,?,?,?,?,?)",
        params![
            op,
            b.operation,
            seq,
            e,
            call.parameters,
            tool.then_some("reserved")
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
    let (state, disposition, assignment) = if resolved {
        (
            if reason == "response" {
                "completed"
            } else {
                "cancelled"
            },
            "resolved",
            "closed",
        )
    } else {
        ("unconfirmed", "unresolved", "closing")
    };
    ensure!(
        tx.execute(
            "UPDATE operations SET state=?,reconciliation=? WHERE id=? AND state='running'",
            params![state, disposition, op]
        )? == 1,
        "child closed"
    );
    tx.execute("UPDATE assignments SET state=?,reason=?,revision=revision+1 WHERE id=(SELECT assignment FROM operations WHERE id=?)",
        params![assignment,reason,op])?;
    Ok(())
}

// Parent failure, crash and cancellation use the same atomic disposition.
// Never replay a tool. An activated effect without a receipt stays committed.
pub fn close_pending(tx: &Connection, parent: &str, event: &Event, reason: &str) -> Result<()> {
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
                "UPDATE agent_calls SET tool_allocation=? WHERE operation=?",
                params![if activated { "unresolved" } else { "returned" }, op],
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

struct Receipt {
    text: String,
    elapsed: u64,
    chat: Option<Observation>,
}

fn verify(r: &Record, op: &str, call: &Call<'_>, sha: &str, value: Value) -> Result<Receipt> {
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
        let reply = checked_reply(r, op, sha, &call.parameters, value)?;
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
    mut scope: Exchange,
) -> Result<Option<Event>> {
    let _guard = supervisor_lock(store)?;
    let tool = install.pins.tool.as_ref().context("missing tool")?;
    let parent = &initial.binding.operation;
    let started = Instant::now();
    let elapsed = || started.elapsed().as_micros() as u64;
    let mut req = initial.clone();
    let mut history = Continuation {
        plan: r.definition.plan.clone(),
        turns: vec![],
    };
    let mut events = vec![];
    let fail = |reason| Ok(Some(Event::Failure { reason }));
    loop {
        let begin = elapsed();
        if begin >= 300_000_000 {
            return fail(Failure::Deadline);
        }
        let output = install.invoke_bound(&req, &scope);
        let invoked = elapsed();
        let call = match output {
            Ok(Output::Generate(g)) => Call::chat(r, g)?,
            Ok(Output::Tool(body)) if !body.is_empty() && body.len() <= 32768 => Some(Call {
                action: "tool",
                destination: &tool.destination,
                adapter_sha: &tool.adapter_sha,
                timeout_ms: tool.timeout_ms,
                parameters: hash(body.as_bytes()),
                body,
            }),
            Ok(Output::Submission(mut sub))
                if history.turns.iter().any(|t| t.action == "inference")
                    && sub.events.is_empty() =>
            {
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
        let (sha, value, reacquire_us) = match dispatch(store, install, r, &op, &child, &call)? {
            Dispatch::Cancelled => return Ok(None),
            Dispatch::Failed(reason) => return fail(reason),
            Dispatch::Reply {
                sha,
                value,
                reacquire_us,
            } => (sha, value, reacquire_us),
        };
        let received = elapsed();
        let Ok(reply) = verify(r, &op, &call, &sha, value) else {
            return fail(Failure::InvalidReply);
        };
        let result = hash(reply.text.as_bytes());
        let tx = store.db.transaction_with_behavior(Immediate)?;
        if let Some(obs) = &reply.chat {
            consume(&tx, &op, obs)?;
        }
        ensure!(tx.execute("UPDATE agent_calls SET result_sha=?,elapsed_us=?,
          tool_allocation=CASE WHEN tool_allocation='reserved' THEN 'consumed' END
          WHERE operation=? AND parent=? AND offer_sha=? AND parameters_sha=? AND result_sha IS NULL",
          params![result,i64::try_from(reply.elapsed)?,op,parent,sha,call.parameters])?==1,"invalid child receipt");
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
        history.turns.push(Turn {
            action: call.action.into(),
            result: reply.text,
        });
        req = Request::new(
            Role::Executor,
            &install.pins.method,
            &r.run,
            parent,
            &history,
        )?;
        if serde_json::to_vec(&req)?.len() > wire::MESSAGE {
            return fail(Failure::InvalidReply);
        }
        scope = store.bound_exchange(&req, &scope.module_sha, &digest(initial)?)?;
    }
}

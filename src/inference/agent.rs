//! A serial executor continuation. Only typed data crosses the guest boundary.
//! Each effect has a fresh operation, reservation and one-use activation.
use super::*;
use rusqlite::OptionalExtension;
use wire::{Output, Request, Role};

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
    pub(super) elapsed: u64,
    pub(super) chat: Option<Observation>,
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

use crate::integrity::History;
use supervisor::{Authority, Checkpoint};

fn head(db: &Connection, parent: &str) -> Result<Option<Checkpoint>> {
    Ok(db.query_row("SELECT seq,head FROM supervisor_checkpoints WHERE operation=? AND revision IS NOT NULL",
        [parent],|r|Ok(Checkpoint{seq:r.get(0)?,head:r.get(1)?})).optional()?)
}

pub(crate) fn restrict(db: &Connection, h: &History, assignment: &str) -> Result<()> {
    let op: String = db.query_row(
        "SELECT id FROM operations WHERE assignment=?",
        [assignment],
        |r| r.get(0),
    )?;
    if let Some(anchor) = head(db, &op)? {
        supervisor::segment(h.root(), &h.witnesses(), &op, &anchor, true)?;
    }
    Ok(())
}

pub fn run(
    store: &mut Store,
    install: &Installation,
    r: &Record,
    initial: &Request,
    scope: Exchange,
) -> Result<Option<Event>> {
    let _guard = supervisor_lock(store)?;
    let parent = &initial.binding.operation;
    let assignment = scope
        .assignment
        .as_ref()
        .context("missing parent")?
        .as_str();
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("executor.wasm"),
        install.code(Role::Executor)?,
    )?;
    let plan = supervisor::Allocation::issue(&store.db, r, &scope, parent)?;
    let tool = &plan.tool.as_ref().context("no tool")?.destination;
    let fail = |reason| Ok(Some(Event::Failure { reason }));
    if store.db.query_row("SELECT EXISTS(SELECT 1 FROM agent_calls WHERE tool_slot='held' AND (tool_resource IS NULL OR tool_resource=?))",
        [tool],|row|row.get::<_,bool>(0))? {
        governance::denial(&store.history,"tool","tool_capacity_unavailable")?;
        return fail(Failure::Unavailable);
    }
    capacity(&store.db, &scope.target)?;
    let mut pending = supervisor::prepare(store, &plan, &scope, dir.path(), install)?;
    let tx = store.db.transaction_with_behavior(Immediate)?;
    let h = &store.history;
    let ctx = json!({"phase":"allocate","operation":parent,"assignment":assignment,"request_sha":scope.request_sha,
        "allocation":digest(&plan)?,"accepted":pending.cursor.head});
    let mut expires = governance::now()? + 300;
    let mut allow = |action: &str, target: &str| -> Result<Option<String>> {
        let d = governance::decide(&tx, h, h.actor(), action, target, ctx.clone())?;
        let Ok(d) = d.require() else { return Ok(None) };
        governance::index(&tx, h, assignment, &d)?;
        if let Some(end) = d.expires() {
            expires = expires.min(end);
        }
        Ok(Some(d.digest))
    };
    let (Some(execute), Some(tool), Some(inference)) = (
        allow("execute", &scope.target)?,
        allow("tool", tool)?,
        allow("inference", &plan.chat.destination)?,
    ) else {
        return fail(Failure::Revoked);
    };
    let revision = h.next_revision();
    let authority = Authority {
        execute,
        tool,
        inference,
        expires,
        revision,
    };
    activate(&tx, assignment, parent, &r.run, &scope)?;
    pending.cursor.commit(&tx, parent)?;
    tx.execute(
        "UPDATE supervisor_checkpoints SET requests=?,calls=?,revision=? WHERE operation=?",
        params![plan.requests, plan.calls, revision, parent],
    )?;
    store.history.commit(tx, "agent.allocate")?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    let remaining = |end: i64| Duration::from_secs(end.max(0) as u64).saturating_sub(now);
    let instant = Instant::now();
    let activation =
        instant + remaining(scope.expires.min(authority.expires)).min(Duration::from_secs(10));
    let deadline = instant + remaining(authority.expires).min(Duration::from_secs(300));
    if activation <= instant
        || pending
            .activate(initial, &scope, &authority, activation)
            .is_err()
    {
        supervisor::segment(
            &store.root,
            &store.history.witnesses(),
            parent,
            &pending.cursor,
            true,
        )?;
        return fail(Failure::Interrupted);
    }
    let anchor = pending.cursor;
    let session = pending.session;
    let waiting = store.wait_for_service(|db| {
        session.receive(deadline, || {
            ensure!(
                governance::now()? < authority.expires,
                supervision::Deadline
            );
            if db.runtime.is_some() {
                db.check_session()?;
                if db.poll_controls()? {
                    ensure!(active(&db.db, parent)?, "authority lost");
                }
            }
            Ok(())
        })
    });
    // Fence while the session is still owned, including receive errors.
    let segment = supervisor::segment(
        &store.root,
        &store.history.witnesses(),
        parent,
        &anchor,
        true,
    )?;
    let (response, _) = waiting?;
    if !active(&store.db, parent)? {
        if !store.load(&r.run)?.verify()?.running() {
            return Ok(None);
        }
        return fail(Failure::Revoked);
    }
    if Instant::now() >= deadline || governance::now()? >= authority.expires {
        return fail(Failure::Deadline);
    }
    let Ok(report) = response else {
        return fail(Failure::Interrupted);
    };
    let cursor = segment.cursor;
    let entries = segment.entries;
    ensure!(!segment.interrupted, "interrupted supervisor report");
    let last = entries.last().context("empty journal")?;
    let value = &report["value"];
    ensure!(
        report["head"] == cursor.head
            && report["sequence"] == cursor.seq
            && last["event"] == "finished"
            && last["data"]["digest"] == digest(value)?,
        "unconfirmed supervisor report"
    );
    if let Some(reason) = value.get("failure") {
        return fail(serde_json::from_value(reason.clone())?);
    }
    let Output::Submission(mut sub) = serde_json::from_value(value["output"].clone())? else {
        return fail(Failure::InvalidReply);
    };
    ensure!(sub.events.is_empty(), "untrusted observations");
    for item in entries.iter().filter(|i| i["event"] == "call_observed") {
        sub.events.push(wire::Event {
            seq: sub.events.len() as u32 + 1,
            task: Some(r.definition.plan.tasks[0].id.clone()),
            data: item["data"].clone(),
        });
    }
    if let Some(runtime) = &mut store.runtime {
        runtime.supervisor = Some(session);
    }
    match crate::finish(r, parent, Output::Submission(sub)) {
        Ok(e) => Ok(Some(e)),
        Err(_) => fail(Failure::InvalidReply),
    }
}

fn string<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().context("invalid journal field")
}

// Normal completion, interruption, cancellation and staged-event recovery
// converge here. The parent, all observed charges and any outstanding
// commitment are published in the same controller transaction.
pub(crate) fn settle_batch(tx: &Connection, h: &History, r: &Record) -> Result<bool> {
    let Event::Start {
        operation: parent, ..
    } = &r.log[0]
    else {
        anyhow::bail!("missing start")
    };
    let Some(anchor) = head(tx, parent)? else {
        // No activation decision was committed.
        return Ok(true);
    };
    ensure!(anchor.seq == 2, "allocation already processed");
    let segment = supervisor::segment(h.root(), &h.witnesses(), parent, &anchor, true)?;
    let end = segment.cursor;
    let items = segment.entries;
    let plan: supervisor::Allocation =
        serde_json::from_value(items[0]["data"]["allocation"].clone())?;
    let (experiment,actor,activity,revision):(String,String,String,i64)=tx.query_row(
        "SELECT a.experiment,o.actor,a.id,s.revision FROM operations o JOIN activities a ON o.activity=a.id
        JOIN supervisor_checkpoints s ON s.operation=o.id WHERE o.id=? AND o.run=? AND o.state='running' AND s.requests=? AND s.calls=?",
        params![parent,r.run,plan.requests,plan.calls],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)))?;
    ensure!(
        plan.parent == *parent
            && Some(&plan.chat) == r.definition.pins.inference.as_ref()
            && plan.tool == r.definition.pins.tool,
        "allocation changed"
    );
    let mut index = 2;
    if let Some(intent) = items.get(index) {
        ensure!(
            intent["event"] == "dispatch_intent"
                && intent["data"]["authority"]["revision"] == revision,
            "invalid activation"
        );
        index += 1;
    }
    let mut seq = 0;
    let (mut requests, mut calls) = (plan.requests, plan.calls);
    let seal = if let Event::Seal { submission, .. } = &r.log[1] {
        Some(submission)
    } else {
        None
    };
    while let Some(item) = items.get(index) {
        if item["event"] == "finished" {
            break;
        }
        index += 1;
        seq += 1;
        ensure!(
            seq <= 64
                && item["event"] == "reserved"
                && item["data"]["seq"] == seq
                && item["data"]["revision"] == revision,
            "invalid reservation"
        );
        let offer = &item["data"]["offer"];
        let op = string(offer, "operation")?;
        let x: Exchange = serde_json::from_value(offer["exchange"].clone())?;
        let id = x.assignment.as_ref().context("no assignment")?.as_str();
        let tool = offer["schema"] == "tool.assign/1";
        let action = if tool { "tool" } else { "inference" };
        let units = if tool { &mut calls } else { &mut requests };
        let authority = &items[2]["data"]["authority"];
        ensure!(
            *units > 0
                && plan.permits(&x, x.issued)
                && x.target == experiment
                && x.actor == actor
                && x.authorization == authority[action]
                && x.expires <= authority["expires"].as_i64().context("expiry")?
                && crate::valid_id(op)
                && offer["parameters_sha"] == x.request_sha
                && offer["run"] == r.run,
            "unbound reservation"
        );
        *units -= 1;
        let sha = digest(offer)?;
        let activated = items
            .get(index)
            .is_some_and(|i| i["event"] == "call_intent");
        if activated {
            let intent = &items[index]["data"];
            ensure!(
                intent["operation"] == op && intent["offer_sha"] == sha,
                "invalid intent"
            );
            index += 1;
        }
        // A torn intent cannot prove prevention. Preserve the original
        // reservation and offer for status, never dispatch it again.
        let activated = activated || (segment.interrupted && index == items.len());
        let obs = items
            .get(index)
            .filter(|i| activated && i["event"] == "call_observed")
            .map(|i| &i["data"]);
        if let Some(data) = obs {
            ensure!(
                data["operation"] == op
                    && data["offer_sha"] == sha
                    && data["actor"] == actor
                    && data["assignment"] == id
                    && data["action"] == action
                    && data["parameters_sha"] == x.request_sha,
                "invalid observation"
            );
            if let Some(sub) = seal {
                ensure!(
                    sub.events.get(seq - 1).is_some_and(|ev| ev.data == *data),
                    "staged receipt mismatch"
                );
            }
            index += 1;
        } else {
            ensure!(
                seal.is_none() && items.get(index).is_none_or(|v| v["event"] == "finished"),
                "continued after lost effect"
            );
        }
        let (state, recon, reason, allocation, slot) = if obs.is_some() {
            ("completed", "resolved", "response", "consumed", "released")
        } else if activated {
            (
                "unconfirmed",
                "unresolved",
                "unconfirmed",
                "unresolved",
                "held",
            )
        } else {
            ("cancelled", "resolved", "prevented", "returned", "released")
        };
        let (a_state, rev) = if recon == "unresolved" {
            ("closing", 3)
        } else {
            ("closed", if activated { 4 } else { 3 })
        };
        tx.execute(
            "INSERT INTO assignments VALUES(?,?,'local-restricted',?,1,?,?,?)",
            params![id, activity, action, a_state, rev, reason],
        )?;
        tx.execute(
            "INSERT INTO operations VALUES(?,?,?,?,?,?,?,?,?)",
            params![
                op,
                activity,
                id,
                actor,
                action,
                r.run,
                x.request_sha,
                state,
                recon
            ],
        )?;
        tx.execute(
            "INSERT INTO operation_tasks SELECT ?,run,task FROM operation_tasks WHERE operation=?",
            params![op, parent],
        )?;
        let tool_dest = &plan.tool.as_ref().context("tool binding")?.destination;
        tx.execute("INSERT INTO agent_calls(operation,parent,seq,experiment,parameters_sha,tool_allocation,tool_slot,
            reserved_revision,activated_revision,observed_revision,tool_resource,offer_sha,result_sha,elapsed_us)
            VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)",params![op,parent,seq as u32,experiment,x.request_sha,tool.then_some(allocation),
            tool.then_some(slot),revision,activated.then_some(revision),obs.map(|_|h.next_revision()),tool.then_some(tool_dest),
            activated.then_some(&sha),obs.map(|v|string(v,"result_sha")).transpose()?,obs.and_then(|v|v["service_us"].as_i64())])?;
        if !tool {
            reserve(tx, &experiment, op, &plan.chat)?;
            if activated {
                tx.execute("UPDATE inference_calls SET offer_sha=?,parameters_sha=?,expires=?,max_tokens=? WHERE operation=?",
                    params![sha,x.request_sha,x.expires,plan.limit,op])?;
            }
            if let Some(v) = obs {
                let receipt: Observation = serde_json::from_value(v["inference"].clone())?;
                ensure!(
                    receipt.operation == op && receipt.text_sha == v["result_sha"],
                    "wrong receipt"
                );
                consume(tx, op, &receipt)?;
            } else {
                settle(tx, op, &r.log[1], reason)?;
            }
        }
    }
    if let Some(sub) = seal {
        ensure!(
            sub.events.len() == seq
                && seq > 0
                && items.get(index).is_some_and(|v| v["event"] == "finished"),
            "incomplete submission"
        );
    }
    ensure!(
        index == items.len() || index + 1 == items.len(),
        "journal suffix"
    );
    if segment.interrupted {
        ensure!(seal.is_none(), "interrupted sealed result");
        ensure!(tx.execute("UPDATE supervisor_checkpoints SET seq=?,head=? WHERE operation=? AND seq=2 AND head=?",
            params![end.seq,end.head,parent,anchor.head])?==1,"stale interruption");
    } else if end.seq > 2 {
        end.commit(tx, parent)?;
    }
    // No authority after the fence, but a workload already admitted can
    // outlive both the controller and its transport. Only the local
    // private harness has a directly verifiable process wait.
    Ok(!segment.interrupted
        && (items.len() == 2
            || (r.definition.pins.workload_sha.is_none()
                && items.last().is_some_and(|v| {
                    v["event"] == "finished" && v["data"]["local_ceased"] == true
                }))))
}

// While the assignment owns its units the controller cannot offer them
// to another caller. Expose in-flight progress without a database write.
pub(crate) fn show_allocation(store: &Store, e: &str, v: &mut Value) -> Result<()> {
    let row = store
        .db
        .query_row(
            "SELECT o.id,s.requests,s.calls,s.revision FROM supervisor_checkpoints s
        JOIN operations o ON s.operation=o.id JOIN activities a ON o.activity=a.id
        WHERE s.revision IS NOT NULL AND o.state='running' AND a.experiment=?",
            [e],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            },
        )
        .optional()?;
    if let Some((op, requests, calls, revision)) = row {
        let anchor = head(&store.db, &op)?.context("allocation missing")?;
        let segment =
            supervisor::segment(&store.root, &store.history.witnesses(), &op, &anchor, false)?;
        let cursor = segment.cursor;
        let items = segment.entries;
        v["supervisor_allocation"] = json!({"interrupted":segment.interrupted,"operation":op,"requests":requests,"calls":calls,"revision":revision,
            "sequence":cursor.seq,"head":cursor.head,"last_event":items.last().context("empty segment")?["event"],
            "latest_call":items.iter().rev().find(|v|v["event"]=="reserved").map(|v|&v["data"]["offer"]["operation"])});
        for (name, amount) in [("inference_budget", requests), ("tool_budget", calls)] {
            let b = &mut v[name];
            b["available"] = json!(b["available"].as_i64().context("balance")? - amount);
            let protocol = if name == "tool_budget" {
                "tool.assign/1"
            } else {
                "chat.assign/1"
            };
            let mut committed = 0;
            let mut consumed = 0;
            for frames in items.windows(2) {
                if frames[0]["event"] == "reserved"
                    && frames[0]["data"]["offer"]["schema"] == protocol
                    && frames[1]["event"] == "call_intent"
                {
                    committed += 1;
                }
                if frames[0]["event"] == "call_intent"
                    && frames[1]["event"] == "call_observed"
                    && (frames[1]["data"]["action"] == "tool") == (name == "tool_budget")
                {
                    committed -= 1;
                    consumed += 1;
                }
            }
            b["committed"] =
                json!(b["committed"].as_i64().context("commitments")? + amount - consumed);
            b["consumed"] = json!(b["consumed"].as_i64().context("consumption")? + consumed);
            // Both outstanding effects and unused shares are commitments.
            b["in_flight"] = json!(committed);
            b["delegated"] = json!(amount - committed - consumed);
        }
    }
    Ok(())
}

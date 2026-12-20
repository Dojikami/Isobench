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
            allocation.runtime.as_ref().is_some_and(|rt| rt.native()),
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

pub async fn run(
    writer: &Writer<'_>,
    install: &Installation,
    r: &Record,
    initial: &Request,
    scope: Exchange,
) -> Result<Option<Event>> {
    let _guard = supervisor_lock(&writer.borrow())?;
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
    let plan = supervisor::Allocation::issue(
        &writer.borrow().db,
        r,
        &scope,
        parent,
        install.session.clone(),
    )?;
    let tool = &plan.tool.as_ref().context("no tool")?.destination;
    let fail = |reason| Ok(Some(Event::Failure { reason }));
    let prepared = supervisor::prepare(writer, &plan, &scope, dir.path(), install).await?;
    let (mut pending, activation, deadline, authority, mut link) = {
        let store = &mut **writer.borrow_mut();
        if !store.load(&r.run)?.verify()?.running() {
            return Ok(None);
        }
        if !allowed(store, parent, false)? {
            return fail(Failure::Revoked);
        }
        let Some(pending) = prepared else {
            return fail(Failure::Unavailable);
        };
        if let Some(s) = &r.definition.selection
            && s.current(install, &r.definition).is_err()
        {
            return fail(Failure::Unavailable);
        }
        let tx = store.db.transaction_with_behavior(Immediate)?;
        let h = &store.history;
        let ctx = json!({"phase":"allocate","operation":parent,"assignment":assignment,"request_sha":scope.request_sha,
        "allocation":digest(&plan)?,"accepted":pending.cursor.head});
        let duration = plan
            .runtime
            .as_ref()
            .map_or(Duration::from_secs(300), |s| s.duration());
        // Authorization uses whole wall-clock seconds. Round outwards,
        // keeping the hard 300 s bound. Monotonic deadlines stay exact.
        let authority_secs = (duration.as_millis().div_ceil(1000) as i64 + 1).min(300);
        let mut expires = (governance::now()? + authority_secs)
            .min(crate::admission::activate(&tx, parent)?.unwrap_or(i64::MAX));
        let mut allow = |action: &str, target: &str| -> Result<Option<String>> {
            let d = governance::decide(&tx, h, h.actor(), action, target, ctx.clone())?;
            let Ok(d) = d.require() else { return Ok(None) };
            governance::index(&tx, h, assignment, &d)?;
            if let Some(end) = d.expires() {
                expires = expires.min(end);
            }
            Ok(Some(d.digest))
        };
        let Some(execute) = allow("execute", &scope.target)? else {
            return fail(Failure::Revoked);
        };
        let tool = if plan.team && !crate::organization::tools(&tx, &r.run)? {
            ensure!(plan.count("calls") == 0, "unexpected tool allocation");
            None
        } else {
            let Some(permission) = allow("tool", tool)? else {
                return fail(Failure::Revoked);
            };
            Some(permission)
        };
        let Some(inference) = allow("inference", &plan.chat.destination)? else {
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
            params![
                plan.count("requests"),
                plan.count("calls"),
                revision,
                parent
            ],
        )?;
        store.history.commit(tx, "agent.allocate")?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
        let remaining = |end: i64| Duration::from_secs(end.max(0) as u64).saturating_sub(now);
        let instant = Instant::now();
        let activation =
            instant + remaining(scope.expires.min(authority.expires)).min(Duration::from_secs(10));
        let deadline = instant + remaining(authority.expires).min(duration);
        let link = supervisor::Link::new(&pending.owner, revision)?;
        (pending, activation, deadline, authority, link)
    };
    crate::runtime::turn().await;
    {
        let store = &mut **writer.borrow_mut();
        store.check_session()?;
        if !allowed(store, parent, true)? {
            if !store.load(&r.run)?.verify()?.running() {
                return Ok(None);
            }
            return fail(Failure::Revoked);
        }
        if activation <= Instant::now()
            || pending
                .activate(initial, &scope, &authority, &link, activation)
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
    }
    let (mut session, anchor) = (pending.session, pending.cursor);
    let response = receive(writer, &mut session, parent, deadline, Some(&mut link)).await?;
    // Fence while the session is still owned, including receive errors.
    let segment = {
        let store = writer.borrow();
        supervisor::segment(
            &store.root,
            &store.history.witnesses(),
            parent,
            &anchor,
            true,
        )?
    };
    let expired = Instant::now() >= deadline || governance::now()? >= authority.expires;
    if response.is_err() && plan.runtime.is_some() {
        // Admission is already fenced. Keep the supervisor's control pipe
        // open through nested service and broker cleanup. Never renew or
        // import a reply here. Its lease watchdog remains independent.
        link.stop(&mut session);
        let until = Instant::now() + supervisor::OBSERVE;
        while Instant::now() < until && session.poll().is_ok() {
            crate::runtime::turn().await;
        }
    }
    let store = &mut **writer.borrow_mut();
    if !active(&store.db, parent)? {
        if !store.load(&r.run)?.verify()?.running() {
            return Ok(None);
        }
        return fail(Failure::Revoked);
    }
    if expired {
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
        runtime.supervisors.push(session);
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
        // No service activation was committed. An already provisioned
        // disposable guest still needs its independent retirement receipt.
        return Ok(r.definition.pins.environment_sha.is_none());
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
        params![parent,r.run,plan.count("requests"),plan.count("calls")],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)))?;
    ensure!(
        plan.parent == *parent
            && plan.team == crate::organization::assigned(tx, parent)?
            && plan.run == r.run
            && plan.workload_sha == r.definition.pins.workload_sha
            && plan
                .runtime
                .as_ref()
                .map(crate::harness::Runtime::pin)
                .transpose()?
                == r.definition.pins.session_sha
            && plan.instance_sha
                == tx.query_row(
                    "SELECT instance_sha FROM admissions WHERE operation=?",
                    [parent],
                    |row| row.get::<_, Option<String>>(0)
                )?
            && plan.guest_position == crate::admission::guest_position(tx, &r.definition, parent)?
            && Some(&plan.chat) == r.definition.pins.inference.as_ref()
            && plan.tool == r.definition.pins.tool
            && plan.share == crate::admission::shares(tx, parent)?
            && plan.tariff == crate::admission::tariff(&r.definition)?,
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
    let (mut requests, mut calls) = (plan.count("requests"), plan.count("calls"));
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
            item["data"]["maximum"] == json!(plan.tariff.maximum(tool)?)
                && *units > 0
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
        let confirmed_intent = activated;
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
        let (state, recon, reason, allocation, release) = if let Some(data) = obs {
            (
                "completed",
                "resolved",
                "response",
                "consumed",
                Some(digest(data)?),
            )
        } else if activated {
            (
                "unconfirmed",
                "unresolved",
                "unconfirmed",
                "unresolved",
                None,
            )
        } else {
            (
                "cancelled",
                "resolved",
                "prevented",
                "returned",
                Some(digest(item)?),
            )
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
        if tool && activated {
            crate::preservation::tool_boundary(tx, r, op, confirmed_intent, obs.is_some())?;
        }
        let elapsed = obs.and_then(|v| v["service_us"].as_i64());
        tx.execute(
            "INSERT INTO agent_details(operation,parent,seq,experiment,parameters_sha,
            reserved_revision,activated_revision,observed_revision,offer_sha,result_sha,elapsed_us)
            VALUES(?,?,?,?,?,?,?,?,?,?,?)",
            params![
                op,
                parent,
                seq as u32,
                experiment,
                x.request_sha,
                revision,
                activated.then_some(revision),
                obs.map(|_| h.next_revision()),
                activated.then_some(&sha),
                obs.map(|v| string(v, "result_sha")).transpose()?,
                elapsed
            ],
        )?;
        crate::admission::child(tx, parent, op, id, tool, &plan.tariff, release.as_deref())?;
        if let (true, Some(source)) = (tool, release.as_deref()) {
            crate::admission::settle(
                tx,
                op,
                &plan.tariff,
                crate::admission::Evidence {
                    tool: true,
                    settlement: Some(allocation),
                    usage: None,
                    elapsed,
                    available: true,
                    source,
                },
            )?;
        }
        if !tool {
            reserve(tx, &experiment, op, &plan.chat)?;
            if activated {
                tx.execute("UPDATE inference_details SET offer_sha=?,parameters_sha=?,expires=?,max_tokens=? WHERE operation=?",
                    params![sha,x.request_sha,x.expires,plan.limit,op])?;
            }
            if let Some(v) = obs {
                let receipt: Observation = serde_json::from_value(v["inference"].clone())?;
                ensure!(
                    receipt.operation == op && receipt.text_sha == v["result_sha"],
                    "wrong receipt"
                );
                consume(tx, op, &receipt, &plan.tariff)?;
            } else {
                settle(tx, op, &r.log[1], reason, &plan.tariff)?;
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
        && plan.instance_sha.is_none()
        && (items.len() == 2
            || (r.definition.pins.workload_sha.is_none()
                && items.last().is_some_and(|v| {
                    v["event"] == "finished" && v["data"]["local_ceased"] == true
                }))))
}

// While the assignment owns its units the controller cannot offer them
// to another caller. Expose in-flight progress without a database write.
pub(crate) fn show_allocation(store: &Store, e: &str, v: &mut Value) -> Result<()> {
    let mut stmt = store.db.prepare(
        "SELECT o.id,s.requests,s.calls,s.revision FROM supervisor_checkpoints s
        JOIN operations o ON s.operation=o.id JOIN activities a ON o.activity=a.id
        WHERE s.revision IS NOT NULL AND o.state='running' AND a.experiment=? ORDER BY o.rowid",
    )?;
    let mut reports = Vec::new();
    for row in stmt.query_map([e], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })? {
        let (op, requests, calls, revision) = row?;
        let anchor = head(&store.db, &op)?.context("allocation missing")?;
        let segment =
            supervisor::segment(&store.root, &store.history.witnesses(), &op, &anchor, false)?;
        let cursor = segment.cursor;
        let items = segment.entries;
        let mut allocation = json!({"interrupted":segment.interrupted,"operation":op,"requests":requests,"calls":calls,"revision":revision,
            "sequence":cursor.seq,"head":cursor.head,"last_event":items.last().context("empty segment")?["event"],
            "latest_call":items.iter().rev().find(|v|v["event"]=="reserved").map(|v|&v["data"]["offer"]["operation"])});
        if let Some(runtime) = items[0]["data"]["allocation"].get("runtime") {
            allocation["runtime"] = runtime.clone();
            allocation["reported_progress"] = json!(
                items
                    .iter()
                    .rev()
                    .find_map(|v| v["data"]["progress"].as_array()?.last())
            );
        }
        if v["balances"].is_array() {
            project_share(&store.db, &op, v, &items)?;
            reports.push(allocation);
            continue;
        }
        // RC2.1 reader only. Earlier allocations were not posted to balances.
        v["supervisor_allocation"] = allocation;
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
    if reports.len() == 1 {
        v["supervisor_allocation"] = reports[0].clone()
    }
    if !reports.is_empty() {
        v["supervisor_allocations"] = json!(reports)
    }
    Ok(())
}

// Witnessed progress is a read projection. The next import posts the same
// facts once, even after a controller restart.
fn project_share(db: &Connection, op: &str, v: &mut Value, items: &[Value]) -> Result<()> {
    use crate::admission::{Amounts, totals};
    let plan: supervisor::Allocation =
        serde_json::from_value(items[0]["data"]["allocation"].clone())?;
    let assignment: String =
        db.query_row("SELECT assignment FROM operations WHERE id=?", [op], |r| {
            r.get(0)
        })?;
    let mut spent = Amounts::new();
    let mut flight = Amounts::new();
    for entry in items {
        let data = &entry["data"];
        match entry["event"].as_str() {
            Some("reserved") => flight = serde_json::from_value(data["maximum"].clone())?,
            Some("call_observed") => {
                let tool = data["action"] == "tool";
                let usage = if tool {
                    None
                } else {
                    let obs: Observation = serde_json::from_value(data["inference"].clone())?;
                    Some((obs.prompt_tokens, obs.completion_tokens))
                };
                for (u, n) in totals(&plan.tariff.parts(
                    tool,
                    usage,
                    data["service_us"].as_i64(),
                )?)? {
                    ensure!(
                        flight.get(&u).is_some_and(|max| *max >= n),
                        "invalid observed amount"
                    );
                    *spent.entry(u).or_default() += n;
                }
                flight.clear();
            }
            _ => {}
        }
    }
    for (u, amount) in plan.share {
        let used = spent.get(&u).copied().unwrap_or(0);
        let held = flight.get(&u).copied().unwrap_or(0);
        ensure!(used <= amount - held, "invalid share");
        let unused = amount - used - held;
        let actor = format!(
            "{}:{}",
            v["experiment"].as_str().context("missing experiment")?,
            plan.actor
        );
        for b in v["balances"].as_array_mut().context("balances")? {
            if b["unit"] != u {
                continue;
            }
            let local = b["scope"] == assignment;
            if !local
                && b["scope"] != plan.activity
                && b["scope"] != actor
                && b["level"] != "experiment"
            {
                continue;
            }
            b["consumed"] = json!(b["consumed"].as_i64().context("consumption")? + used);
            b["committed"] = json!(if local {
                held
            } else {
                b["committed"].as_i64().context("commitment")? - used
            });
            if local {
                b["available"] = json!(unused);
            }
            b["in_flight"] = json!(b["in_flight"].as_i64().unwrap_or(0) + held);
            b["delegated"] = json!(b["delegated"].as_i64().unwrap_or(0) + unused);
        }
        if let Some(name) = match u.as_str() {
            "requests" => Some("inference_budget"),
            "calls" => Some("tool_budget"),
            _ => None,
        } {
            let b = &mut v[name];
            b["consumed"] = json!(b["consumed"].as_i64().context("consumption")? + used);
            b["committed"] = json!(b["committed"].as_i64().context("commitment")? - used);
            b["in_flight"] = json!(b["in_flight"].as_i64().unwrap_or(0) + held);
            b["delegated"] = json!(b["delegated"].as_i64().unwrap_or(0) + unused);
        }
    }
    Ok(())
}

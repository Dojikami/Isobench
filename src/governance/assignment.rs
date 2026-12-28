use super::*;
use wire::{
    Request, Role,
    authority::{Call, Exchange},
};

fn action(role: Role) -> Result<&'static str> {
    match role {
        Role::Executor => Ok("execute"),
        Role::Assessor | Role::Checker => Ok("evaluate"),
        _ => bail!("invalid assignment role"),
    }
}
pub fn index(db: &Connection, h: &History, assignment: &str, d: &Decision) -> Result<()> {
    db.execute(
        "INSERT INTO assignment_authority VALUES(?,?,?,?,?,?,?,?)",
        params![
            d.digest,
            assignment,
            d.actor,
            d.action,
            d.target,
            h.next_revision(),
            d.denied.is_none(),
            d.expires()
        ],
    )?;
    for (id, revision) in &d.path.grants {
        db.execute(
            "INSERT INTO assignment_grants VALUES(?,?,?)",
            params![d.digest, id, revision],
        )?;
    }
    for revision in &d.path.policies {
        db.execute(
            "INSERT INTO assignment_policies VALUES(?,?)",
            params![d.digest, revision],
        )?;
    }
    Ok(())
}

// Same immediate transaction as the assignment. Standalone calls have no
// assignment row, but still need authorization at issue and before dispatch.
pub fn issue(
    db: &Connection,
    h: &History,
    run: &str,
    role: Role,
    operation: &str,
    request: &str,
) -> Result<()> {
    let linked:Option<(String,String,String)>=db.query_row(
        "SELECT x.experiment,o.activity,o.assignment FROM operations o JOIN executions x ON x.id=o.run WHERE o.id=? AND o.run=?",
        params![operation,run],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
    let target = linked.as_ref().map_or(run, |t| t.0.as_str());
    let d = decide(
        db,
        h,
        h.actor(),
        action(role)?,
        target,
        json!({"run":run,"operation":operation,"request_sha":request,
        "activity":linked.as_ref().map(|t|&t.1),"assignment":linked.as_ref().map(|t|&t.2)}),
    )?
    .require()?;
    if let Some((_, _, assignment)) = linked {
        if role == Role::Executor {
            crate::organization::bind(db, run, operation, h.actor())?;
        }
        index(db, h, &assignment, &d)?;
        let mut services=db.prepare("SELECT kind,resource FROM reservations WHERE operation=? AND kind IN ('inference','tool')")?;
        let mut rows = services.query([operation])?;
        while let Some(row) = rows.next()? {
            let action: String = row.get(0)?;
            let destination: String = row.get(1)?;
            if action == "tool" {
                ensure!(
                    db.query_row(
                        "SELECT kind='agent' OR EXISTS(SELECT 1 FROM seats WHERE parent=?2 AND principal=?1) FROM actors WHERE id=?1",
                        params![h.actor(),operation],
                        |r| r.get::<_, bool>(0)
                    )?,
                    "agent_actor_required"
                );
            }
            let call = decide(db,h,h.actor(),&action,&destination,
                json!({"phase":"reserve","run":run,"operation":operation,"assignment":assignment,"request_sha":request}))?.require()?;
            index(db, h, &assignment, &call)?;
        }
    }
    Ok(())
}

impl Store {
    pub fn exchange(&self, req: &Request, module_sha: &str) -> Result<Exchange> {
        let b = &req.binding;
        let target = self.run_scope(&b.run)?;
        let h = &self.history;
        let d = decide(
            &self.db,
            h,
            h.actor(),
            action(b.role)?,
            &target,
            json!({"phase":"dispatch","request_sha":wire::digest(req)?,"destination":module_sha}),
        )?
        .require()?;
        let request_sha = wire::digest(req)?;
        let link:Option<(String,String)>=self.db.query_row(
            "SELECT o.activity,o.assignment FROM operations o JOIN assignments a ON a.id=o.assignment
            JOIN assignment_authority d ON d.assignment=a.id
            WHERE o.id=? AND o.run=? AND o.request_sha=? AND o.actor=? AND o.state='running'
            AND a.state=? AND a.revision=? AND a.supervisor='local-restricted' AND a.ownership=1 AND a.reason IS NULL
            AND d.revision=(SELECT MAX(revision) FROM assignment_authority WHERE assignment=a.id)
            AND d.permitted AND d.actor=? AND d.action=? AND d.target=?",
            params![b.operation,b.run,request_sha,h.actor(),"issued",1,h.actor(),d.action,target],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        ensure!(link.is_some() || target == b.run, "inactive_assignment");
        let (activity, assignment) = link.unzip();
        let at = now()?;
        let expiry: Option<i64> = self
            .db
            .query_row(
                "SELECT expires FROM admissions WHERE operation=?",
                [&b.operation],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let expires = d
            .expires()
            .into_iter()
            .chain(expiry)
            .fold(at + 30, i64::min);
        ensure!(at < expires, "expired_grant");
        Ok(Exchange {
            schema: "local.exchange/1".into(),
            installation: h.status()["installation"]
                .as_str()
                .context("installation")?
                .into(),
            generation: h.status()["generation"]
                .as_str()
                .context("generation")?
                .into(),
            caller: h.owner().into(),
            actor: h.actor().into(),
            authorization: d.digest,
            target,
            request_sha,
            module_sha: module_sha.into(),
            activity: activity
                .map(TryInto::try_into)
                .transpose()
                .map_err(anyhow::Error::msg)?,
            assignment: assignment
                .map(TryInto::try_into)
                .transpose()
                .map_err(anyhow::Error::msg)?,
            issued: at,
            expires,
        })
    }
}

pub(super) struct Review {
    pub count: usize,
    pub fenced: BTreeSet<String>,
    pub incomplete: BTreeSet<String>,
}

// A waiting call admits control changes. Revocation can interrupt the
// transport but cannot prove that the service has stopped.
pub(super) fn reassess(db: &Connection, h: &History, restrictive: bool) -> Result<Review> {
    let mut stmt=db.prepare("SELECT a.id,d.actor,d.action,d.target,d.expires,d.decision FROM assignments a JOIN assignment_authority d ON d.assignment=a.id
        WHERE a.state IN ('issued','active') AND d.revision=(SELECT MAX(revision) FROM assignment_authority WHERE assignment=a.id)")?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut checks = std::collections::BTreeMap::new();
    let mut fenced = BTreeSet::new();
    for (id, actor, action, target, previous_expiry, previous) in &rows {
        let check = evaluate(
            db,
            h,
            actor,
            action,
            target,
            json!({"assignment":id,"revision":h.next_revision(),"phase":"reassessment","previous":previous}),
            Some(previous),
        )?;
        // A shorter replacement path must not leave an older, longer
        // lease in force. Only a new assignment can obtain new authority.
        if check.denied.is_some()
            || check
                .path
                .expires
                .is_some_and(|end| previous_expiry.is_none_or(|old| end < old))
        {
            fenced.insert(id.clone());
        }
        checks
            .entry(id)
            .or_insert_with(Vec::new)
            .push((previous, check));
    }
    // Close admission under the supervisor's existing journal lock before
    // attempting access publication. Never install a partial MAX(revision)
    // set or point the index at an access file that could not be written.
    if restrictive {
        for id in &fenced {
            fence(db, h, id)?;
        }
    }
    let mut incomplete = BTreeSet::new();
    let count = checks.len();
    for (id, group) in checks {
        let mut recorded = Vec::new();
        let mut changed = false;
        for (previous, check) in group {
            if restrictive && !fenced.contains(id) {
                let mut stmt = db.prepare_cached(
                    "SELECT grant_id,revision FROM assignment_grants WHERE decision=?",
                )?;
                let prior = stmt
                    .query_map([previous], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<BTreeSet<(String, i64)>>>()?;
                changed |= prior.len() != check.path.grants.len()
                    || check.path.grants.iter().any(|g| !prior.contains(g));
            }
            if let Some(d) = check.record(h)? {
                recorded.push(d);
            } else {
                ensure!(restrictive, "access_audit_unavailable");
                incomplete.insert(id.clone());
            }
        }
        // A changed path needs a complete recorded replacement. An unrelated
        // assignment can still rely on its unchanged, verified decision set.
        if incomplete.contains(id) {
            if changed && fenced.insert(id.clone()) {
                fence(db, h, id)?;
            }
        } else {
            for d in recorded {
                index(db, h, id, &d)?;
            }
        }
    }
    if !restrictive {
        for id in &fenced {
            fence(db, h, id)?;
        }
    }
    Ok(Review {
        count,
        fenced,
        incomplete,
    })
}

pub fn fence(db: &Connection, h: &History, id: &str) -> Result<()> {
    crate::inference::agent::restrict(db, h, id)?;
    db.execute("UPDATE assignments SET state='closing',reason='authority_lost',revision=revision+1 WHERE id=? AND state='active'", [id])?;
    db.execute(
        "UPDATE assignments SET reason='authority_lost' WHERE id=? AND state='issued'",
        [id],
    )?;
    Ok(())
}

pub fn affected(
    store: &Store,
    grant: Option<String>,
    revision: Option<i64>,
    policy: Option<i64>,
) -> Result<Value> {
    ensure!(
        policy.is_none() || revision.is_none(),
        "unexpected_revision"
    );
    let db = &store.db;
    let mut stmt=db.prepare(
        "SELECT d.assignment,d.decision,d.revision,d.actor,d.action,d.target,d.permitted,a.state,o.id,o.reconciliation,
         (SELECT permitted FROM assignment_authority WHERE assignment=a.id AND action=d.action ORDER BY revision DESC LIMIT 1),o.state,a.reason
         FROM assignment_authority d JOIN assignments a ON a.id=d.assignment JOIN operations o ON o.assignment=a.id
         WHERE EXISTS(SELECT 1 FROM assignment_grants g WHERE g.decision=d.decision AND g.grant_id=?1 AND (?2 IS NULL OR g.revision=?2))
         OR EXISTS(SELECT 1 FROM assignment_policies p WHERE p.decision=d.decision AND p.revision=?3) ORDER BY d.revision,a.rowid")?;
    let rows=stmt.query_map(params![grant,revision,policy],|r|Ok(json!({
        "assignment":r.get::<_,String>(0)?,"decision":r.get::<_,String>(1)?,"revision":r.get::<_,i64>(2)?,
        "actor":r.get::<_,String>(3)?,"action":r.get::<_,String>(4)?,"target":r.get::<_,String>(5)?,
        "permitted_at_revision":r.get::<_,bool>(6)?,"state":r.get::<_,String>(7)?,"reason":r.get::<_,Option<String>>(12)?,
        "operation":r.get::<_,String>(8)?,"reconciliation":r.get::<_,String>(9)?,"last_decision_permitted":r.get::<_,bool>(10)?,"operation_state":r.get::<_,String>(11)?
    })))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let delegated = crate::storage::version(db)? >= 908;
    let mut decisions = Vec::new();
    for decision in rows {
        decisions.push(decision.clone());
        if matches!(decision["action"].as_str(), Some("tool" | "inference")) && delegated {
            project_children(store, &decision, &mut decisions)?;
        }
    }
    Ok(json!({"decisions":decisions,"live_revocation":"unavailable","stop_verified":false}))
}

// Decisions stay on the assignment that made them. Project the child
// identity at query time, including the period before its atomic import.
fn project_children(store: &Store, d: &Value, out: &mut Vec<Value>) -> Result<()> {
    let db = &store.db;
    let parent = d["operation"].as_str().context("parent operation")?;
    let Some((seq,head,revision))=db.query_row(
        "SELECT seq,head,revision FROM supervisor_checkpoints WHERE operation=? AND revision IS NOT NULL",
        [parent],|r|Ok((r.get(0)?,r.get(1)?,r.get::<_,i64>(2)?))).optional()? else {return Ok(())};
    // The original issue check did not authorize any delegated calls.
    if d["revision"].as_i64().is_some_and(|r| r < revision) {
        return Ok(());
    }
    let action = d["action"].as_str().context("decision action")?;
    let target = d["target"].as_str().context("decision target")?;
    let mut row = d.clone();
    row["parent"] = json!(parent);
    row["parent_assignment"] = d["assignment"].clone();
    row["allocation_revision"] = json!(revision);
    row["provenance"] = json!(if d["revision"] == revision {
        "allocation"
    } else {
        "reassessment"
    });
    if d["operation_state"] == "running" {
        use crate::inference::supervisor::{Checkpoint, segment};
        let segment = segment(
            &store.root,
            &store.history.witnesses(),
            parent,
            &Checkpoint { seq, head },
            false,
        )?;
        for (i, item) in segment
            .entries
            .iter()
            .enumerate()
            .filter(|(_, v)| v["event"] == "reserved")
        {
            let offer = &item["data"]["offer"];
            if offer["destination"] != target
                || offer["schema"]
                    != if action == "tool" {
                        "tool.assign/1"
                    } else {
                        "chat.assign/1"
                    }
            {
                continue;
            }
            row["assignment"] = offer["exchange"]["assignment"].clone();
            row["operation"] = offer["operation"].clone();
            let next = segment.entries.get(i + 1);
            let intent = next.is_some_and(|x| x["event"] == "call_intent");
            let observed = segment
                .entries
                .get(i + 2)
                .is_some_and(|x| x["event"] == "call_observed");
            row["operation_state"] = json!(if observed {
                "observed"
            } else if intent || (next.is_none() && segment.interrupted) {
                "unconfirmed"
            } else {
                "reserved"
            });
            row["state"] = json!(if observed {
                "closing"
            } else if intent {
                "active"
            } else {
                "issued"
            });
            row["reconciliation"] = json!("pending");
            out.push(row.clone());
        }
    } else {
        let mut stmt = db.prepare_cached(
            "SELECT o.assignment,o.id,a.state,o.state,o.reconciliation FROM agent_calls c
            JOIN operations o ON o.id=c.operation JOIN assignments a ON a.id=o.assignment
            LEFT JOIN inference_calls i ON i.operation=o.id
            WHERE c.parent=? AND o.action=? AND coalesce(c.tool_resource,i.destination)=?
            AND c.reserved_revision=? ORDER BY c.seq",
        )?;
        let mut rows = stmt.query(params![parent, action, target, revision])?;
        while let Some(child) = rows.next()? {
            for (index, key) in [
                "assignment",
                "operation",
                "state",
                "operation_state",
                "reconciliation",
            ]
            .iter()
            .enumerate()
            {
                row[*key] = json!(child.get::<_, String>(index)?);
            }
            out.push(row.clone());
        }
    }
    Ok(())
}

pub fn check(store: &mut Store, path: &Path) -> Result<Value> {
    let call: Call = wire::decode(&crate::evidence::bytes(path)?)?;
    let h = &store.history;
    let at = now()?;
    if call.schema != "call.scope/1"
        || !matches!(call.action.as_str(), "inference" | "tool")
        || !wire::id(&call.destination)
        || !crate::catalog::sha(&call.parameters_sha)
        || call.expires <= at
        || call.expires > at + 30
    {
        denial(h, "call.check", "invalid_or_stale_scope")?;
        bail!("invalid_or_stale_scope");
    }
    let target = store.run_scope(call.run.as_str())?;
    store.permit("read", &target)?;
    let execution = store.permit("execute", &target)?;
    if !store.db.query_row("SELECT EXISTS(SELECT 1 FROM executions WHERE id=? AND activity=? AND state IN ('pending','running'))",
        params![call.run.as_str(),call.activity.as_str()],|r|r.get::<_,bool>(0))? {
        denial(h,"call.check","call_scope_mismatch")?;
        bail!("call_scope_mismatch");
    }
    let fingerprint = wire::hash(&wire::commands::canonical(
        &json!({"caller":h.owner(),"actor":h.actor(),"scope":call}),
    )?);
    let tx = store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let previous: Option<String> = tx
        .query_row(
            "SELECT fingerprint FROM call_reviews WHERE operation=?",
            [call.operation.as_str()],
            |r| r.get(0),
        )
        .optional()?;
    if previous.as_ref().is_some_and(|pin| *pin != fingerprint)
        || tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM operations WHERE id=?)",
            [call.operation.as_str()],
            |r| r.get::<_, bool>(0),
        )?
    {
        denial(h, "call.check", "operation_conflict")?;
        bail!("operation_conflict");
    }
    let d = decide(
        &tx,
        h,
        h.actor(),
        &call.action,
        &call.destination,
        json!({"scope":call,"purpose":"prospective_only","forwarded":false}),
    )?
    .require()?;
    if [d.expires(), execution.expires()]
        .into_iter()
        .flatten()
        .any(|limit| call.expires > limit)
    {
        denial(h, "call.check", "scope_outlives_grant")?;
        bail!("scope_outlives_grant")
    }
    if previous.is_none() {
        tx.execute(
            "INSERT INTO call_reviews VALUES(?,?,?,?,?,?)",
            params![
                call.operation.as_str(),
                fingerprint,
                h.actor(),
                call.activity.as_str(),
                d.digest,
                execution.digest
            ],
        )?;
        store.history.commit(tx, "call.review")?;
    }
    Ok(
        json!({"execution_decision":execution.digest,"schema":"call.review/1","scope":call,"actor":store.history.actor(),"decision":d.digest,"controller_authorized":true,
        "admitted":false,"forwarded":false,"operational":false,"missing":["reservation","supervisor_activation","governed_adapter","settlement"]}),
    )
}

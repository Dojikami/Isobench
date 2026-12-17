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
        index(db, h, &assignment, &d)?;
        let destination: Option<String> = db
            .query_row(
                "SELECT destination FROM inference_calls WHERE operation=?",
                [operation],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(destination) = destination {
            let call = decide(db,h,h.actor(),"inference",&destination,
                json!({"phase":"reserve","run":run,"operation":operation,"assignment":assignment,"request_sha":request}))?.require()?;
            index(db, h, &assignment, &call)?;
        }
    }
    Ok(())
}

impl Store {
    pub fn exchange(&self, req: &Request, module_sha: &str) -> Result<Exchange> {
        self.bound_exchange(req, module_sha, None)
    }
    // A continuation retains the initial executor operation. Its new message
    // is independently bound to this dispatch and never replaces the start.
    pub fn bound_exchange(
        &self,
        req: &Request,
        module_sha: &str,
        initial: Option<&str>,
    ) -> Result<Exchange> {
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
        let (state, revision) = if initial.is_some() {
            ("active", 2)
        } else {
            ("issued", 1)
        };
        let request_sha = wire::digest(req)?;
        let link:Option<(String,String)>=self.db.query_row(
            "SELECT o.activity,o.assignment FROM operations o JOIN assignments a ON a.id=o.assignment
            JOIN assignment_authority d ON d.assignment=a.id
            WHERE o.id=? AND o.run=? AND o.request_sha=? AND o.actor=? AND o.state='running'
            AND a.state=? AND a.revision=? AND a.supervisor='local-restricted' AND a.ownership=1
            AND d.revision=(SELECT MAX(revision) FROM assignment_authority WHERE assignment=a.id)
            AND d.permitted AND d.actor=? AND d.action=? AND d.target=?",
            params![b.operation,b.run,initial.unwrap_or(&request_sha),h.actor(),state,revision,h.actor(),d.action,target],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        ensure!(
            link.is_some() || (initial.is_none() && target == b.run),
            "inactive_assignment"
        );
        let (activity, assignment) = link.unzip();
        let at = now()?;
        let expires = d.expires().unwrap_or(at + 30).min(at + 30);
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

// A live call yields the writer while awaiting its reply. Revocation can
// interrupt the transport but cannot prove that the service has stopped.
pub fn reassess(db: &Connection, h: &History) -> Result<usize> {
    let mut stmt=db.prepare("SELECT a.id,d.actor,d.action,d.target FROM assignments a JOIN assignment_authority d ON d.assignment=a.id
        WHERE a.state IN ('issued','active') AND d.revision=(SELECT MAX(revision) FROM assignment_authority WHERE assignment=a.id)")?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, actor, action, target) in &rows {
        let d = decide(
            db,
            h,
            actor,
            action,
            target,
            json!({"assignment":id,"revision":h.next_revision(),"phase":"reassessment"}),
        )?;
        index(db, h, id, &d)?;
        if d.denied.is_some() {
            db.execute("UPDATE assignments SET state='closing',reason='authority_lost',revision=revision+1 WHERE id=? AND state='active'", [id])?;
        }
    }
    Ok(rows.iter().map(|r| &r.0).collect::<BTreeSet<_>>().len())
}

pub fn affected(
    db: &Connection,
    grant: Option<String>,
    revision: Option<i64>,
    policy: Option<i64>,
) -> Result<Value> {
    ensure!(
        policy.is_none() || revision.is_none(),
        "unexpected_revision"
    );
    let mut stmt=db.prepare(
        "SELECT d.assignment,d.decision,d.revision,d.actor,d.action,d.target,d.permitted,a.state,o.id,o.reconciliation,
         (SELECT permitted FROM assignment_authority WHERE assignment=a.id AND action=d.action ORDER BY revision DESC LIMIT 1)
         FROM assignment_authority d JOIN assignments a ON a.id=d.assignment JOIN operations o ON o.assignment=a.id
         WHERE EXISTS(SELECT 1 FROM assignment_grants g WHERE g.decision=d.decision AND g.grant_id=?1 AND (?2 IS NULL OR g.revision=?2))
         OR EXISTS(SELECT 1 FROM assignment_policies p WHERE p.decision=d.decision AND p.revision=?3) ORDER BY d.revision,a.rowid")?;
    let rows=stmt.query_map(params![grant,revision,policy],|r|Ok(json!({
        "assignment":r.get::<_,String>(0)?,"decision":r.get::<_,String>(1)?,"revision":r.get::<_,i64>(2)?,
        "actor":r.get::<_,String>(3)?,"action":r.get::<_,String>(4)?,"target":r.get::<_,String>(5)?,
        "permitted_at_revision":r.get::<_,bool>(6)?,"state":r.get::<_,String>(7)?,
        "operation":r.get::<_,String>(8)?,"reconciliation":r.get::<_,String>(9)?,"last_decision_permitted":r.get::<_,bool>(10)?
    })))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(json!({"decisions":rows,"live_revocation":"unavailable","stop_verified":false}))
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

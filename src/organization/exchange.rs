use super::*;

// A queued reply can satisfy a wait before its next poll. Follow only
// unexpired dependencies that still need the peer to make progress.
fn would_cycle(db: &Connection, run: &str, peer: &str, now: i64) -> Result<bool> {
    Ok(db.query_row(
        "WITH RECURSIVE blocked(run) AS (SELECT ?1 UNION
           SELECT e.recipient FROM exchanges e JOIN blocked b ON b.run=e.sender
           WHERE e.outcome='waiting' AND e.deadline>?3 AND NOT EXISTS(
             SELECT 1 FROM exchanges m WHERE m.sender=e.recipient AND m.recipient=e.sender
             AND m.label=e.label AND m.action='send' AND m.outcome='sent'
             AND NOT EXISTS(SELECT 1 FROM exchanges WHERE source=m.id)))
           SELECT EXISTS(SELECT 1 FROM blocked WHERE run=?2)",
        params![peer, run, now],
        |r| r.get(0),
    )?)
}

// A wait only holds its own assignment. Re-poll the original call, without
// opening a new effect or extending the original deadline.
pub fn coordinate(
    store: &mut Store,
    parent: &str,
    revision: i64,
    operation: &str,
    seq: u32,
    request: &Coordination,
    until_ms: u64,
) -> Result<Option<String>> {
    let started = std::time::Instant::now();
    request.validate()?;
    ensure!(
        crate::inference::allowed(store, parent, true)?,
        "inactive_assignment"
    );
    let db = store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let (org,run,name,actor):(String,String,String,String)=db.query_row(
        "SELECT s.organization,s.run,s.name,s.principal FROM seats s JOIN operations o ON s.parent=o.id
        JOIN supervisor_checkpoints c ON c.operation=o.id JOIN admissions a ON a.operation=o.id
        WHERE s.parent=? AND s.departed IS NULL AND s.principal=o.actor AND o.run=s.run
        AND c.revision=? AND (a.expires IS NULL OR a.expires>?) AND a.delivery='active'
        AND 3=(SELECT count(DISTINCT d.action) FROM assignment_authority d WHERE d.assignment=o.assignment AND d.revision=?
            AND d.action IN ('execute','inference','tool') AND d.actor=o.actor AND d.permitted
            AND (d.expires IS NULL OR d.expires>?))",
        params![parent,revision,crate::governance::now()?,revision,crate::governance::now()?],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    ensure!(actor == store.history.actor(), "wrong_actor");
    let (version, team) = current(&db, &org)?.context("missing_team")?;
    let (action, peer, key, timeout, payload) = match request {
        Coordination::Send { peer, key, text } => ("send", peer, key, None, Some(text)),
        Coordination::Ready { peer, key } => ("ready", peer, key, None, None),
        Coordination::Wait {
            peer,
            key,
            timeout_ms,
        } => ("wait", peer, key, Some(*timeout_ms as i64), None),
    };
    let target = team
        .members
        .iter()
        .find(|m| m.name == *peer)
        .context("unavailable_peer")?;
    let dest = &target.run;
    let route = if payload.is_some() {
        (name, peer.clone())
    } else {
        (peer.clone(), name)
    };
    ensure!(team.routes.contains(&route), "route_denied");
    let fingerprint = wire::digest(&(parent, revision, seq, request, dest))?;
    let now = millis()?;
    let existing: Option<(String, String, i64, Option<i64>)> = db
        .query_row(
            "SELECT fingerprint,outcome,started,deadline FROM exchanges WHERE id=?",
            [operation],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let is_new = existing.is_none();
    let deadline = if let Some((pin, state, start, end)) = existing {
        ensure!(
            state == "waiting" && pin == fingerprint && start <= now,
            "invalid_coordination_replay"
        );
        end
    } else {
        let next: u32 = db.query_row(
            "SELECT count(*)+1 FROM exchanges WHERE parent=?",
            [parent],
            |r| r.get(0),
        )?;
        ensure!(
            next == seq && seq <= 64 && crate::valid_id(operation),
            "invalid_coordination_order"
        );
        timeout.map(|t| now + t)
    };
    let available:bool=db.query_row(
        "SELECT x.state IN ('pending','running') AND (a.state IS NULL OR
         (a.state IN ('issued','active') AND a.reason IS NULL)) FROM executions x JOIN seats s ON s.run=x.id
         LEFT JOIN operations o ON o.id=s.parent LEFT JOIN assignments a ON a.id=o.assignment
         WHERE x.id=? AND s.departed IS NULL",[dest],|r|r.get(0))?;
    let mut source = None;
    let mut sha = None;
    let (state, result) = if deadline.is_some_and(|end| end <= now) {
        ("timeout", None)
    } else if let Some(text) = payload {
        if available {
            sha = Some(wire::hash(text.as_bytes()));
            ("sent", Some(json!({"key":key,"sha256":sha})))
        } else {
            ("peer_terminated", None)
        }
    } else {
        let message:Option<(String,String,String)>=db.query_row(
            "SELECT id,payload,sha256 FROM exchanges e WHERE sender=? AND recipient=? AND label=?
             AND action='send' AND outcome='sent' AND NOT EXISTS(SELECT 1 FROM exchanges WHERE source=e.id)",
             params![dest,run,key],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        if action == "ready" {
            (
                "observed",
                Some(json!({"ready":message.is_some(),"available":available})),
            )
        } else if let Some((id, text, hash)) = message {
            ensure!(wire::hash(text.as_bytes()) == hash, "artifact_mismatch");
            source = Some(id);
            sha = Some(hash);
            (
                "received",
                Some(json!({"from":peer,"key":key,"sha256":sha,"text":text})),
            )
        } else if !available {
            ("peer_terminated", None)
        } else if would_cycle(&db, &run, dest, now)? {
            ("cycle", None)
        } else {
            ("waiting", None)
        }
    };
    let ended = (state != "waiting").then_some(now);
    let decision_us = i64::try_from(started.elapsed().as_micros())?;
    ensure!(millis()? < i64::try_from(until_ms)?, supervision::Deadline);
    if is_new {
        db.execute(
            "INSERT INTO exchanges VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                operation,
                parent,
                seq,
                version,
                revision,
                run,
                dest,
                action,
                key,
                fingerprint,
                now,
                deadline,
                ended,
                state,
                payload,
                sha,
                source,
                decision_us
            ],
        )?;
    } else if ended.is_some() {
        db.execute(
            "UPDATE exchanges SET outcome=?,ended=?,sha256=?,source=?,decision_us=decision_us+? WHERE id=?",
            params![state, ended, sha, source, decision_us, operation],
        )?;
    } else {
        return Ok(None);
    }
    store
        .history
        .commit(db, &format!("team.{action} {operation} {state}"))?;
    ensure!(state == "waiting" || result.is_some(), "team_{state}");
    Ok(result.map(|v| v.to_string()))
}

#[test]
fn team_wait_graph_ignores_a_matching_queued_reply_before_poll() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE exchanges(id,sender,recipient,label,action,outcome,deadline,source);
         INSERT INTO exchanges VALUES
           (1,'b','a','request','wait','waiting',100,NULL),
           (2,'c','b','answer','wait','waiting',200,NULL),
           (3,'a','b','other','send','sent',NULL,NULL);",
    )?;
    assert!(would_cycle(&db, "a", "b", 99)?);
    assert!(would_cycle(&db, "a", "c", 99)?);
    assert!(!would_cycle(&db, "a", "c", 100)?);
    db.execute(
        "INSERT INTO exchanges VALUES(4,'a','b','request','send','sent',NULL,NULL)",
        [],
    )?;
    assert!(!would_cycle(&db, "a", "b", 99)?);
    assert!(!would_cycle(&db, "a", "c", 99)?);
    db.execute(
        "INSERT INTO exchanges VALUES(5,'b','a','request','wait','received',NULL,4)",
        [],
    )?;
    assert!(would_cycle(&db, "a", "c", 99)?);
    Ok(())
}

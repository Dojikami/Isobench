use super::*;
use std::time::Duration;

// The two ends of this local control pipe share a host monotonic epoch.
// Never compare these readings across a writer restart or a host transfer.
#[cfg(windows)]
pub(crate) fn micros() -> Result<i64> {
    use windows_sys::Win32::System::Performance::{
        QueryPerformanceCounter, QueryPerformanceFrequency,
    };
    let (mut ticks, mut hz) = (0, 0);
    // SAFETY: both output pointers refer to live, writable i64 values.
    let ok = unsafe {
        QueryPerformanceFrequency(&mut hz) != 0 && QueryPerformanceCounter(&mut ticks) != 0
    };
    ensure!(ok && hz > 0 && ticks >= 0, "monotonic_clock_unavailable");
    Ok((i128::from(ticks) * 1_000_000 / i128::from(hz)).try_into()?)
}

#[cfg(unix)]
pub(crate) fn micros() -> Result<i64> {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: t is a valid writable timespec for the duration of the call.
    ensure!(
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) } == 0,
        "monotonic_clock_unavailable"
    );
    Ok((i128::from(t.tv_sec) * 1_000_000 + i128::from(t.tv_nsec) / 1000).try_into()?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TeamCall {
    pub operation: String,
    seq: u32,
    request: Coordination,
    until_us: i64,
    wait_until_us: Option<i64>,
}

impl TeamCall {
    pub fn validate(&self, lease: Duration) -> Result<()> {
        self.request.validate()?;
        let now = micros()?;
        ensure!(
            crate::valid_id(&self.operation)
                && (1..=64).contains(&self.seq)
                && (1..=i64::try_from(lease.as_micros())?)
                    .contains(&self.until_us.saturating_sub(now)),
            "invalid team call"
        );
        match self.request {
            Coordination::Wait { timeout_ms, .. } => ensure!(
                self.wait_until_us.is_some_and(
                    |end| end >= self.until_us && end - now <= (timeout_ms as i64) * 1000
                ),
                "invalid wait deadline"
            ),
            _ => ensure!(self.wait_until_us.is_none(), "unexpected wait deadline"),
        }
        Ok(())
    }

    fn may_commit(&self, now: Moment, expires: i64) -> bool {
        now.tick < self.until_us && now.wall / 1000 < expires
    }

    fn same_wait(&self, start_us: i64, deadline_us: Option<i64>, now: Moment) -> bool {
        start_us <= now.tick && deadline_us.is_some() && deadline_us == self.wait_until_us
    }
}

#[derive(Clone, Copy)]
struct Moment {
    wall: i64,
    tick: i64,
}

impl Moment {
    fn now() -> Result<Self> {
        Ok(Self {
            wall: millis()?,
            tick: micros()?,
        })
    }
}

// All terminal paths use the same revision cut, including commands issued
// by the owner on behalf of a different principal. Only a wait can change.
fn terminate(db: &Connection, id: Option<&str>, reason: &str, now: Moment) -> Result<usize> {
    Ok(db.execute(
        "UPDATE exchanges SET outcome=CASE WHEN deadline_us<=?1 THEN 'timeout' ELSE ?2 END,
            ended=?3,end_us=?1,
            terminal_revision=(SELECT max(t.revision) FROM teams t JOIN seats s ON t.organization=s.organization WHERE s.run=exchanges.sender),
            terminal_authority=(SELECT max(d.revision) FROM assignment_authority d JOIN operations o ON o.assignment=d.assignment WHERE o.id=exchanges.parent),
            terminal_decision=(SELECT max(seq)+1 FROM history)
         WHERE (?4 IS NULL OR id=?4) AND outcome='waiting'",
        params![id.map(|_|now.tick), reason, now.wall, id],
    )?)
}

// No new writer has the previous supervisor's private pipe. A new monotonic
// epoch cannot prove expiry, receipt, or cessation of any of its resources.
pub(crate) fn interrupt_waits(store: &mut Store) -> Result<()> {
    let tx = store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if terminate(&tx, None, "interrupted", Moment::now()?)? != 0 {
        store.history.commit(tx, "team.interrupted")?;
    }
    Ok(())
}

// Reassessment and the replacement team (if any) are already staged in this
// transaction. Close dependencies before the controller exposes a new policy.
pub(crate) fn restrict(db: &Connection) -> Result<()> {
    let mut stmt = db.prepare(
        "SELECT e.id,s.organization,s.name,p.name,
         CASE WHEN s.departed IS NOT NULL OR a.reason='authority_lost' THEN 'authority_lost'
              WHEN p.departed IS NOT NULL THEN 'peer_removed'
              WHEN x.state='cancelled' OR b.reason='authority_lost' THEN 'peer_terminated' END
         FROM exchanges e JOIN seats s ON s.run=e.sender JOIN seats p ON p.run=e.recipient
         JOIN operations o ON o.id=e.parent JOIN assignments a ON a.id=o.assignment
         JOIN executions x ON x.id=p.run LEFT JOIN operations r ON r.id=p.parent LEFT JOIN assignments b ON b.id=r.assignment
         WHERE e.outcome='waiting'")?;
    let pending = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, org, receiver, sender, restriction) in pending {
        if let Some(reason) = restriction {
            terminate(db, Some(&id), &reason, Moment::now()?)?;
        } else if !current(db, &org)?
            .context("missing_team")?
            .1
            .routes
            .contains(&(sender, receiver))
        {
            terminate(db, Some(&id), "route_removed", Moment::now()?)?;
        }
    }
    Ok(())
}

pub(crate) fn finish(db: &Connection, parent: &str, reason: &str) -> Result<()> {
    // A successful send can outlive its sender. Leave a satisfiable wait for
    // its receiver unless the member or the route itself has been removed.
    let mut stmt=db.prepare(
        "SELECT id,parent=?1 FROM exchanges e WHERE e.outcome='waiting' AND
         (e.parent=?1 OR (e.recipient=(SELECT run FROM seats WHERE parent=?1)
          AND NOT EXISTS(SELECT 1 FROM exchanges m WHERE m.sender=e.recipient AND m.recipient=e.sender
              AND m.label=e.label AND m.action='send' AND m.outcome='sent'
              AND NOT EXISTS(SELECT 1 FROM exchanges WHERE source=m.id))))")?;
    let waiting = stmt
        .query_map([parent], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, own) in waiting {
        terminate(
            db,
            Some(&id),
            if own { reason } else { "peer_terminated" },
            Moment::now()?,
        )?;
    }
    Ok(())
}

// A queued reply can satisfy a wait before its next poll. Follow only
// unexpired dependencies that still need the peer to make progress.
fn would_cycle(db: &Connection, run: &str, peer: &str, now: i64) -> Result<bool> {
    Ok(db.query_row(
        "WITH RECURSIVE blocked(run) AS (SELECT ?1 UNION
           SELECT e.recipient FROM exchanges e JOIN blocked b ON b.run=e.sender
           WHERE e.outcome='waiting' AND e.deadline_us>?3 AND NOT EXISTS(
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
pub(crate) fn coordinate(
    store: &mut Store,
    parent: &str,
    revision: i64,
    call: &TeamCall,
    deadline: std::time::Instant,
) -> Result<Option<String>> {
    let started = std::time::Instant::now();
    let TeamCall {
        operation, request, ..
    } = call;
    let seq = call.seq;
    ensure!(
        crate::inference::allowed(store, parent, true)?,
        "inactive_assignment"
    );
    let db = store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let (org,run,name,actor,authority,expiry):(String,String,String,String,i64,i64)=db.query_row(
        "SELECT s.organization,s.run,s.name,s.principal,
        (SELECT max(revision) FROM assignment_authority WHERE assignment=o.assignment),
        min(coalesce(a.expires,9223372036854775807),coalesce((SELECT min(expires) FROM assignment_authority WHERE assignment=o.assignment),9223372036854775807))
        FROM seats s JOIN operations o ON s.parent=o.id
        JOIN supervisor_checkpoints c ON c.operation=o.id JOIN admissions a ON a.operation=o.id
        WHERE s.parent=? AND s.departed IS NULL AND s.principal=o.actor AND o.run=s.run
        AND c.revision=? AND (a.expires IS NULL OR a.expires>?) AND a.delivery='active'
        AND (CASE WHEN c.calls=0 THEN 2 ELSE 3 END)=(SELECT count(DISTINCT d.action) FROM assignment_authority d WHERE d.assignment=o.assignment AND d.revision=?
            AND (d.action IN ('execute','inference') OR (c.calls>0 AND d.action='tool')) AND d.actor=o.actor AND d.permitted
            AND (d.expires IS NULL OR d.expires>?))",
        params![parent,revision,crate::governance::now()?,revision,crate::governance::now()?],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)))?;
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
    let now = Moment::now()?;
    let existing: Option<(String, String, i64, Option<i64>)> = db
        .query_row(
            "SELECT fingerprint,outcome,start_us,deadline_us FROM exchanges WHERE id=?",
            [operation],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let is_new = existing.is_none();
    let start_us = if let Some((pin, state, start, end)) = existing {
        ensure!(
            state == "waiting" && pin == fingerprint && call.same_wait(start, end, now),
            "invalid_coordination_replay"
        );
        start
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
        match (call.wait_until_us, timeout) {
            (Some(end), Some(ms)) => end - ms * 1000,
            (None, None) => now.tick,
            _ => anyhow::bail!("invalid wait deadline"),
        }
    };
    let available:bool=db.query_row(
        "SELECT x.state IN ('pending','running') AND (a.state IS NULL OR
         (a.state IN ('issued','active') AND a.reason IS NULL)) FROM executions x JOIN seats s ON s.run=x.id
         LEFT JOIN operations o ON o.id=s.parent LEFT JOIN assignments a ON a.id=o.assignment
         WHERE x.id=? AND s.departed IS NULL",[dest],|r|r.get(0))?;
    let mut source = None;
    let mut sha = None;
    let (state, result) = if call.wait_until_us.is_some_and(|end| end <= now.tick) {
        ("timeout", None)
    } else if let Some(text) = payload {
        ensure!(!db.query_row(
            "SELECT EXISTS(SELECT 1 FROM exchanges WHERE sender=? AND recipient=? AND label=? AND action='send' AND outcome='sent')",
            params![run,dest,key], |r| r.get::<_,bool>(0))?, "duplicate_team_key");
        let late: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM exchanges WHERE sender=? AND recipient=? AND label=? AND action='wait'
                AND (outcome<>'waiting' OR deadline_us<=?))",
            params![dest,run,key,now.tick], |r|r.get(0))?;
        if available && !late {
            sha = Some(wire::hash(text.as_bytes()));
            ("sent", Some(json!({"key":key,"sha256":sha})))
        } else if late {
            ("late_reply", None)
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
        } else if db.query_row(
            "SELECT EXISTS(SELECT 1 FROM exchanges WHERE sender=? AND recipient=? AND label=?
                AND action='wait' AND outcome='received')",
            params![run, dest, key],
            |r| r.get::<_, bool>(0),
        )? {
            ("key_consumed", None)
        } else if !available {
            ("peer_terminated", None)
        } else if would_cycle(&db, &run, dest, now.tick)? {
            ("cycle", None)
        } else {
            ("waiting", None)
        }
    };
    if !is_new && state == "waiting" {
        return Ok(None);
    }
    let decision_us = i64::try_from(started.elapsed().as_micros())?;
    let decision = store.history.next_revision();
    if is_new {
        let wall_start = now.wall - (now.tick - start_us) / 1000;
        db.execute(
            "INSERT INTO exchanges(id,parent,seq,revision,authority,sender,recipient,action,label,
                fingerprint,started,deadline,outcome,payload,decision_us,start_us,deadline_us,start_authority,start_decision)
             VALUES(?,?,?,?,?,?,?,?,?,?,?,?,'waiting',?,?,?,?,?,?)",
            params![operation,parent,seq,version,revision,run,dest,action,key,fingerprint,
                wall_start,timeout.map(|t|wall_start+t),payload.filter(|_|state=="sent"),decision_us,start_us,call.wait_until_us,authority,decision],
        )?;
    }
    if state != "waiting" {
        db.execute(
            "UPDATE exchanges SET outcome=?,ended=?,sha256=?,source=?,decision_us=decision_us+?,
                end_us=?,terminal_revision=?,terminal_authority=?,terminal_decision=? WHERE id=? AND outcome='waiting'",
            params![state,now.wall,sha,source,if is_new {0} else {decision_us},now.tick,version,authority,decision,operation],
        )?;
    }
    // A slow database operation cannot turn a stale pipe request into an effect.
    ensure!(
        call.may_commit(Moment::now()?, expiry) && std::time::Instant::now() < deadline,
        supervision::Deadline
    );
    store
        .history
        .commit(db, &format!("team.{action} {operation} {state}"))?;
    ensure!(state == "waiting" || result.is_some(), "team_{state}");
    Ok(result.map(|v| v.to_string()))
}

#[test]
fn team_wait_clock_changes_never_reset_elapsed_or_extend_grants() -> Result<()> {
    // Simulate wall discontinuities using independent wall and elapsed values.
    // Do not change the system clock or install runtime overrides.
    let call: TeamCall = serde_json::from_value(json!({"operation":crate::id(),"seq":1,
        "request":{"action":"wait","peer":"beta","key":"answer","timeout_ms":1},
        "until_us":1500,"wait_until_us":2000}))?;
    let backward = Moment {
        wall: 1000,
        tick: 1499,
    };
    let forward = Moment {
        wall: 100_000,
        tick: 1499,
    };
    for at in [backward, forward] {
        assert!(call.same_wait(1000, Some(2000), at));
        assert!(!call.same_wait(1000, Some(2001), at));
        assert!(!call.same_wait(1500, Some(2000), at));
        assert!(call.may_commit(at, 101));
        assert!(!call.may_commit(Moment { tick: 1500, ..at }, 101));
    }
    assert!(!call.may_commit(forward, 100));

    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE teams(organization,revision);
         CREATE TABLE seats(organization,run);
         CREATE TABLE operations(id,assignment);
         CREATE TABLE assignment_authority(assignment,revision);
         CREATE TABLE history(seq);
         CREATE TABLE exchanges(id,parent,sender,deadline_us,outcome,ended,end_us,
            terminal_revision,terminal_authority,terminal_decision);
         INSERT INTO teams VALUES('duo',5);
         INSERT INTO seats VALUES('duo','alpha');
         INSERT INTO operations VALUES('p','a');
         INSERT INTO assignment_authority VALUES('a',6);
         INSERT INTO history VALUES(7);
         INSERT INTO exchanges VALUES
           ('x','p','alpha',2000,'waiting',NULL,NULL,NULL,NULL,NULL),
           ('y','p','alpha',2000,'waiting',NULL,NULL,NULL,NULL,NULL);",
    )?;
    assert_eq!(terminate(&db, Some("x"), "route_removed", forward)?, 1);
    assert_eq!(
        terminate(
            &db,
            Some("y"),
            "route_removed",
            Moment {
                tick: 2000,
                ..backward
            }
        )?,
        1
    );
    assert_eq!(terminate(&db, Some("x"), "interrupted", backward)?, 0);
    assert_eq!(db.query_row(
        "SELECT count(*) FROM exchanges WHERE terminal_revision=5 AND terminal_authority=6 AND terminal_decision=8
            AND ((id='x' AND outcome='route_removed' AND ended=100000 AND end_us=1499)
              OR (id='y' AND outcome='timeout' AND ended=1000 AND end_us=2000))",
        [], |r|r.get::<_,i64>(0))?, 2);
    Ok(())
}

#[test]
fn team_wait_graph_ignores_a_matching_queued_reply_before_poll() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE exchanges(id,sender,recipient,label,action,outcome,deadline_us,source);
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

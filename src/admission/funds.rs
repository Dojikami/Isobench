//! One rule for every named unit, from experiment to delegated call.
//! The caller owns the immediate transaction, including all dimensions.
use super::*;
use policy::{Amounts, Parts};

pub fn initialize(db: &Connection, e: &str, pins: &Pins, admissions: Option<u32>) -> Result<()> {
    let policy = pins.admission.as_ref();
    for (unit, default, destination) in [
        ("admissions", Some(u32::MAX), None),
        (
            "requests",
            pins.inference.as_ref().map(|x| x.requests),
            pins.inference.as_ref().map(|x| &x.destination),
        ),
        (
            "calls",
            pins.tool.as_ref().map(|x| x.calls),
            pins.tool.as_ref().map(|x| &x.destination),
        ),
        ("tokens", None, None),
        ("service_ms", None, None),
        ("usd_micros", None, None),
    ] {
        let limit = policy.and_then(|p| p.limits.get(unit));
        let Some(total) = limit.map(|l| l.total).or(default.map(i64::from)) else {
            continue;
        };
        ensure!(
            default.is_none_or(|n| total <= i64::from(n)),
            "budget exceeds installation"
        );
        // A frozen run can further restrict, never extend, the installation.
        let total = match (unit, admissions) {
            ("admissions", Some(bound)) => total.min(i64::from(bound)),
            _ => total,
        };
        db.execute("INSERT INTO balances(scope,unit,experiment,level,allocated,destination) VALUES(?1,?2,?1,'experiment',?3,?4)",params![e,unit,total,destination])?;
    }
    if let Some(policy) = policy {
        for (actor, limits) in &policy.actors {
            for (unit, n) in limits {
                db.execute("INSERT INTO balances(scope,unit,experiment,level,allocated) VALUES(?,?,?,'actor',?)",
                    params![actor_scope(e,actor),unit,e,n])?;
            }
        }
    }
    Ok(())
}
fn actor_scope(e: &str, actor: &str) -> String {
    format!("{e}:{actor}")
}

fn reserve(db: &Connection, scope: &str, unit: &str, n: i64) -> Result<()> {
    ensure!(
        db.execute(
            "UPDATE balances SET committed=committed+?1 WHERE scope=?2 AND unit=?3
        AND ?1>0 AND settled=0 AND frozen IS NULL AND ?1<=allocated-returned-consumed-committed",
            params![n, scope, unit]
        )? == 1,
        "budget_exhausted {unit}"
    );
    Ok(())
}
fn allocate(
    db: &Connection,
    parent: &str,
    scope: &str,
    level: &str,
    ceiling: Option<&str>,
    unit: &str,
    n: i64,
) -> Result<()> {
    reserve(db, parent, unit, n)?;
    if let Some(actor) = ceiling {
        reserve(db, actor, unit, n)?;
    }
    db.execute(
        "INSERT INTO balances(scope,unit,experiment,level,parent,actor_limit,allocated)
        SELECT ?,unit,experiment,?,scope,?,? FROM balances WHERE scope=? AND unit=?",
        params![scope, level, ceiling, n, parent, unit],
    )?;
    Ok(())
}
fn available(db: &Connection, scope: &str, unit: &str) -> Result<Option<i64>> {
    Ok(db
        .query_row(
            "SELECT allocated-returned-consumed-committed FROM balances
        WHERE scope=? AND unit=? AND settled=0 AND frozen IS NULL",
            params![scope, unit],
            |r| r.get(0),
        )
        .optional()?)
}

impl Admission<'_> {
    // Workload and evaluation are separate activities. The latter can fund
    // the assessor and checker under distinct represented actors.
    pub(super) fn shares(&self, db: &Connection, commit: bool) -> Result<Amounts> {
        let session = !self.evaluation && self.pins.session_sha.is_some();
        let collective = if session {
            crate::organization::available(db, self.activity, self.actor)?
        } else {
            None
        };
        let tools = self.pins.tool.is_some()
            && (!session || crate::organization::activity_tools(db, self.activity)?);
        let mut amounts = Amounts::new();
        let mut wanted = Amounts::from([("admissions".into(), 1)]);
        if let Some(tariff) = &self.tariff {
            for tool in [false, true].into_iter().filter(|t| !*t || tools) {
                for (u, n) in tariff.maximum(tool)? {
                    wanted
                        .entry(u)
                        .and_modify(|m| *m = (*m).max(n))
                        .or_insert(n);
                }
            }
        }
        let policy = self.pins.admission.as_ref();
        let actor = actor_scope(self.experiment, self.actor);
        // Each unit covers its worst case over the same shared call budget.
        // The supervisor enforces that aggregate bound across both services.
        let calls = if self.evaluation || self.pins.tool.is_none() {
            1
        } else if let Some(pin) = &self.pins.session_sha {
            let runtime = self.session.context("missing session for admission")?;
            ensure!(&runtime.pin()? == pin, "installation_changed");
            runtime.max_calls() as i64
        } else {
            64
        };
        for (unit, min) in wanted {
            let limit = policy.and_then(|p| p.limits.get(&unit));
            let count = if unit == "admissions" { 1 } else { calls };
            let max = min.saturating_mul(count);
            let cap = limit.map_or(if self.evaluation { 2 } else { max }, |l| l.activity);
            let assignment = limit.map_or(max, |l| l.assignment).min(max);
            let existing = available(db, self.activity, &unit)?;
            let remaining = available(db, self.experiment, &unit)?.context("budget_frozen")?;
            let activity = existing.unwrap_or(cap.min(remaining));
            let ceiling = policy
                .and_then(|p| p.actors.get(self.actor))
                .filter(|units| units.contains_key(&unit))
                .map(|_| actor.as_str());
            let mut n = assignment.min(activity);
            if let Some(scope) = ceiling {
                n = n.min(available(db, scope, &unit)?.context("budget_frozen")?);
            }
            if let Some(shared) = &collective {
                let free = *shared.get(&unit).context("unfunded organization unit")?;
                ensure!(free >= min, "budget_exhausted organization {unit}");
                n = n.min(free);
            }
            if n < min {
                match unit.as_str() {
                    "requests" => anyhow::bail!("inference_budget_exhausted"),
                    "calls" => anyhow::bail!("tool_budget_exhausted"),
                    _ => anyhow::bail!("budget_exhausted {unit}"),
                }
            }
            if commit {
                if existing.is_none() {
                    allocate(
                        db,
                        self.experiment,
                        self.activity,
                        "activity",
                        None,
                        &unit,
                        activity,
                    )?;
                }
                allocate(
                    db,
                    self.activity,
                    self.assignment,
                    "assignment",
                    ceiling,
                    &unit,
                    n,
                )?;
            }
            amounts.insert(unit, n);
        }
        // An explicit milestone needs room for those tool turns and the
        // generation required by the existing supervised submission protocol.
        if let (Some(tariff), Some(policy)) = (&self.tariff, &self.pins.preservation)
            && policy.required_tools() > 0
        {
            let minimum = tariff.submission_minimum(policy.required_tools())?;
            ensure!(
                minimum
                    .iter()
                    .all(|(u, n)| amounts.get(u).copied().unwrap_or_default() >= *n),
                "attempt coverage unavailable"
            );
        }
        Ok(amounts)
    }
}

pub(super) fn charge(db: &Connection, op: &str, assignment: &str, items: Parts) -> Result<()> {
    for ((unit, part), max) in items {
        if max == 0 {
            continue;
        }
        reserve(db, assignment, &unit, max)?;
        db.execute(
            "INSERT INTO charges(operation,unit,part,maximum) VALUES(?,?,?,?)",
            params![op, unit, part, max],
        )?;
    }
    Ok(())
}

pub(super) fn delegate(
    db: &Connection,
    parent: &str,
    child: &str,
    assignment: &str,
    items: Parts,
) -> Result<()> {
    let from: String = db.query_row(
        "SELECT assignment FROM operations WHERE id=?",
        [parent],
        |r| r.get(0),
    )?;
    for (unit, n) in policy::totals(&items)? {
        allocate(db, &from, assignment, "assignment", None, &unit, n)?;
    }
    charge(db, child, assignment, items)
}

// Final billing items are cumulative totals, never additive deltas. Move
// just the verified increase from committed to consumed along this path.
fn post(db: &Connection, assignment: &str, unit: &str, delta: i64) -> Result<()> {
    let mut cursor = Some(assignment.to_owned());
    while let Some(scope) = cursor {
        let (parent,actor):(Option<String>,Option<String>)=db.query_row(
            "UPDATE balances SET consumed=consumed+?1,committed=committed-?1
             WHERE scope=?2 AND unit=?3 AND committed>=?1 AND settled=0 RETURNING parent,actor_limit",
            params![delta,scope,unit],|r|Ok((r.get(0)?,r.get(1)?)))?;
        if let Some(actor) = actor {
            post(db, &actor, unit, delta)?;
        }
        cursor = parent;
    }
    Ok(())
}
pub(super) fn report(
    db: &Connection,
    op: &str,
    items: &Parts,
    prevention: bool,
    provisional: bool,
    source: &str,
) -> Result<()> {
    let assignment: String =
        db.query_row("SELECT assignment FROM operations WHERE id=?", [op], |r| {
            r.get(0)
        })?;
    let mut stmt =
        db.prepare("SELECT unit,part,maximum,verified,final FROM charges WHERE operation=?")?;
    let mut rows = stmt.query([op])?;
    while let Some(row) = rows.next()? {
        let key = (row.get::<_, String>(0)?, row.get::<_, String>(1)?);
        let Some(n) = (if prevention && key.0 != "admissions" {
            Some(0)
        } else {
            items.get(&key).copied()
        }) else {
            continue;
        };
        let max: i64 = row.get(2)?;
        let prior: i64 = row.get(3)?;
        ensure!((prior..=max).contains(&n), "charge_exceeds_reservation");
        if row.get::<_, Option<String>>(4)?.is_some() {
            ensure!(n == prior, "charge_conflict");
            continue;
        }
        if n > prior {
            post(db, &assignment, &key.0, n - prior)?;
        }
        if provisional && key.0 != "service_ms" {
            db.execute("UPDATE charges SET verified=? WHERE operation=? AND unit=? AND part=? AND final IS NULL",params![n,op,key.0,key.1])?;
            continue;
        }
        ensure!(db.execute("UPDATE charges SET verified=?,final=? WHERE operation=? AND unit=? AND part=? AND final IS NULL",
            params![n,source,op,key.0,key.1])?==1,"duplicate charge");
        release(db, &assignment, &key.0, max - n)?;
    }
    Ok(())
}

fn release(db: &Connection, scope: &str, unit: &str, n: i64) -> Result<()> {
    ensure!(db.execute("UPDATE balances SET committed=committed-?1 WHERE scope=?2 AND unit=?3 AND committed>=?1 AND settled=0",
        params![n,scope,unit])?==1,"unbalanced return");
    Ok(())
}

// A fenced assignment returns free funds immediately. Unknown effects keep
// their exact maxima. Final settlement is per scope and unit, and waits for
// terminal activity state, independently of cleanup or held resources.
fn close(db: &Connection, scope: &str) -> Result<Option<String>> {
    let mut parent = None;
    let mut stmt = db.prepare(
        "SELECT unit,parent,actor_limit,allocated-consumed-committed-returned,committed
        FROM balances WHERE scope=? AND settled=0 AND parent IS NOT NULL",
    )?;
    let mut rows = stmt.query([scope])?;
    while let Some(row) = rows.next()? {
        let unit: String = row.get(0)?;
        let from: String = row.get(1)?;
        let actor: Option<String> = row.get(2)?;
        let unused: i64 = row.get(3)?;
        let settled = row.get::<_, i64>(4)? == 0
            && !db.query_row(
                "SELECT EXISTS(SELECT 1 FROM balances WHERE parent=?1 AND unit=?2 AND NOT settled
                UNION ALL SELECT 1 FROM charges c JOIN operations o ON o.id=c.operation
                WHERE o.assignment=?1 AND c.unit=?2 AND final IS NULL)",
                params![scope, unit],
                |r| r.get::<_, bool>(0),
            )?;
        if unused > 0 {
            release(db, &from, &unit, unused)?;
            if let Some(actor) = actor {
                release(db, &actor, &unit, unused)?;
            }
        }
        ensure!(db.execute("UPDATE balances SET returned=returned+?,settled=? WHERE scope=? AND unit=? AND settled=0",
            params![unused,settled,scope,unit])?==1,"stale allocation");
        parent = Some(from);
    }
    Ok(parent)
}

pub fn finish(db: &Connection, op: &str) -> Result<()> {
    let (mut assignment, activity): (String, String) = db.query_row(
        "SELECT assignment,activity FROM operations WHERE id=?",
        [op],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    while let Some(parent) = close(db, &assignment)? {
        if parent == activity {
            break;
        }
        if db.query_row(
            "SELECT state='running' FROM operations WHERE assignment=?",
            [&parent],
            |r| r.get::<_, bool>(0),
        )? {
            // A child returned its unused share to the still-live supervisor.
            return Ok(());
        }
        assignment = parent;
    }
    activity_end(db, &activity)
}
pub fn activity_end(db: &Connection, activity: &str) -> Result<()> {
    let terminal: bool = db.query_row(
        "SELECT state NOT IN ('pending','running','finalizing') FROM activities WHERE id=?",
        [activity],
        |r| r.get(0),
    )?;
    if terminal {
        close(db, activity)?;
    }
    Ok(())
}
pub fn shares(db: &Connection, op: &str) -> Result<Amounts> {
    let mut sql=db.prepare("SELECT unit,allocated FROM balances JOIN operations ON scope=assignment WHERE id=? AND unit<>'admissions'")?;
    Ok(sql
        .query_map([op], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Store;

    fn totals_at(db: &Connection, scope: &str) -> Result<(i64, i64, i64)> {
        Ok(db.query_row("SELECT allocated-consumed-committed-returned,committed,consumed FROM balances WHERE scope=? AND unit='tokens'",
            [scope],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?)
    }
    fn fixture() -> Result<(tempfile::TempDir, Store)> {
        let tmp = tempfile::tempdir()?;
        let mut store = Store::open(tmp.path(), true)?;
        let tx = store
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch("INSERT INTO experiments VALUES('fund','active',1,'test',NULL);
            INSERT INTO balances(scope,unit,experiment,level,allocated) VALUES
            ('fund','tokens','fund','experiment',1000),('fund','service_ms','fund','experiment',5);")?;
        store.history.commit(tx, "fixture.budgets")?;
        Ok((tmp, store))
    }

    #[test]
    fn competing_activity_and_late_dimension_failure_leave_no_partial_share() -> Result<()> {
        let (_tmp, mut store) = fixture()?;
        let tx = store
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        allocate(&tx, "fund", "one", "activity", None, "tokens", 600)?;
        store.history.commit(tx, "fixture.first")?;
        for (unit, n) in [("tokens", 401), ("service_ms", 6)] {
            let tx = store
                .db
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if unit == "service_ms" {
                allocate(&tx, "fund", "two", "activity", None, "tokens", 400)?;
            }
            assert!(allocate(&tx, "fund", "two", "activity", None, unit, n).is_err());
            tx.rollback()?;
            assert_eq!(totals_at(&store.db, "fund")?, (400, 600, 0));
            assert_eq!(available(&store.db, "fund", "service_ms")?, Some(5));
            assert_eq!(available(&store.db, "two", "tokens")?, None);
        }
        Ok(())
    }
    #[test]
    fn two_assignments_return_to_activity_before_its_settlement() -> Result<()> {
        let (_tmp, mut store) = fixture()?;
        let tx = store
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        allocate(&tx, "fund", "work", "activity", None, "tokens", 600)?;
        for id in ["a", "b"] {
            allocate(&tx, "work", id, "assignment", None, "tokens", 200)?;
            reserve(&tx, id, "tokens", 200)?;
        }
        assert_eq!(totals_at(&tx, "work")?, (200, 400, 0));
        post(&tx, "a", "tokens", 125)?;
        assert_eq!(totals_at(&tx, "fund")?, (400, 475, 125));
        post(&tx, "b", "tokens", 100)?;
        for (id, unused, free) in [("a", 75, 275), ("b", 100, 375)] {
            release(&tx, id, "tokens", unused)?;
            close(&tx, id)?;
            assert!(close(&tx, id)?.is_none());
            assert_eq!(available(&tx, "work", "tokens")?, Some(free));
            assert_eq!(totals_at(&tx, "fund")?, (400, 375, 225));
        }
        close(&tx, "work")?;
        assert!(close(&tx, "work")?.is_none());
        assert_eq!(totals_at(&tx, "fund")?, (775, 0, 225));
        Ok(())
    }
}

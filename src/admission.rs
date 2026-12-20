//! Admission shares the controller's transaction with assignment issue.
//! No dispatch, separate writer or second service budget lives here.
mod funds;
mod policy;
use crate::{installation::Pins, record::Definition};
use anyhow::{Context, Result, ensure};
pub use funds::{activity_end, initialize, shares};
pub use policy::{Amounts, Policy, Tariff, totals};
use rusqlite::{Connection, OptionalExtension, params};

struct Admission<'a> {
    experiment: &'a str,
    activity: &'a str,
    actor: &'a str,
    assignment: &'a str,
    evaluation: bool,
    pins: &'a Pins,
    session: Option<&'a crate::harness::Runtime>,
    tariff: Option<Tariff>,
}

pub fn tariff(d: &Definition) -> Result<Tariff> {
    Ok(Tariff::new(
        &d.pins,
        d.plan.config["limit"]["value"]
            .as_u64()
            .context("missing generation limit")?
            .try_into()?,
    ))
}

pub const LOCAL_POSITIONS: u32 = 8;

struct Resource<'a> {
    kind: &'static str,
    name: &'a str,
    physical: Option<&'a str>,
    capacity: u32,
    sharing: Option<String>,
}
impl<'a> Resource<'a> {
    fn guest(d: &'a Definition) -> Result<Self> {
        let pins = &d.pins;
        let policy = pins.admission.as_ref();
        let pool = policy.and_then(|p| p.guest.as_ref());
        Ok(Self {
            kind: "guest",
            name: pool.map_or("active-vm", |p| p.physical.as_str()),
            physical: pool.map(|p| p.physical.as_str()),
            capacity: pool.map_or(1, |p| p.positions),
            sharing: if let Some(p) = pool {
                let envelope = wire::digest(&(
                    "guest-pool/1",
                    &d.controller,
                    &pins.workload_sha,
                    &pins.observer_sha,
                    &pins.environment_sha,
                    policy.and_then(|p| p.location.as_ref()),
                ))?;
                Some(format!("{}:{envelope}", p.sharing))
            } else {
                None
            },
        })
    }

    fn position(&self, db: &Connection, requested: Option<u32>) -> Result<u32> {
        // A deployment has one guest inventory. A renamed or resized pool
        // must still reconcile outstanding guests, including legacy holds.
        let mut held = db.prepare(
            "SELECT position,capacity,sharing,kind,physical FROM reservations
            WHERE released_by IS NULL AND (
                (kind=?1 AND (?1='guest' OR resource IS NULL OR resource=?2))
                OR (?3 IS NOT NULL AND kind IN ('inference','tool','guest') AND
                    (physical IN (?2,?3) OR resource IN (?2,?3) OR (kind<>'guest' AND physical IS NULL))))
            ORDER BY position",
        )?;
        let mut rows = held.query(params![self.kind, self.name, self.physical])?;
        let mut next = 1;
        while let Some(row) = rows.next()? {
            let position = row.get::<_, u32>(0)?;
            ensure!(
                Some(position) != requested
                    && self.sharing.is_some()
                    && row.get::<_, String>(3)? == self.kind
                    && row.get::<_, Option<String>>(4)?.as_deref() == self.physical
                    && row.get::<_, Option<String>>(2)? == self.sharing
                    && row.get::<_, u32>(1)? == self.capacity,
                "{}_capacity_unavailable",
                self.kind
            );
            if position == next {
                next += 1;
            }
        }
        let selected = requested.unwrap_or(next);
        ensure!(
            (1..=self.capacity).contains(&selected),
            "{}_capacity_unavailable",
            self.kind
        );
        Ok(selected)
    }
}

/// Reconstruct the selected physical position from authoritative reservations
/// for both dispatch and journal import. Legacy launchers receive no new args.
pub fn guest_position(db: &Connection, d: &Definition, op: &str) -> Result<Option<u32>> {
    let guest = Resource::guest(d)?;
    let Some(physical) = guest.physical else {
        return Ok(None);
    };
    db.query_row(
        "SELECT r.position FROM reservations r JOIN admissions a USING(operation)
         WHERE r.operation=? AND r.kind='guest' AND r.resource=? AND r.physical=?
         AND r.capacity=? AND r.sharing=? AND r.released_by IS NULL AND a.instance_sha IS NOT NULL",
        params![op, guest.name, physical, guest.capacity, guest.sharing],
        |r| r.get(0),
    )
    .map(Some)
    .context("environment_instance_mismatch")
}

impl Admission<'_> {
    fn resources(
        &self,
        db: &Connection,
        d: &Definition,
        op: Option<&str>,
        guest_position: Option<u32>,
    ) -> Result<()> {
        let mut resources = vec![Resource {
            kind: "method",
            name: "local",
            physical: None,
            capacity: LOCAL_POSITIONS,
            sharing: Some("restricted-wasm/1".into()),
        }];
        if !self.evaluation {
            if let Some(selection) = &d.selection
                && let Some(load) = selection.load()?
            {
                let held: u32 = db.query_row(
                    "SELECT count(*) FROM reservations r JOIN inference_details i ON i.operation=r.operation
                    WHERE i.experiment=? AND r.kind='inference' AND r.released_by IS NULL",
                    [self.experiment], |r| r.get(0))?;
                ensure!(held < load.concurrency, "inference_capacity_unavailable");
            }
            if self.pins.workload_sha.is_some() {
                let guest = Resource::guest(d)?;
                ensure!(
                    guest.physical.is_some() == guest_position.is_some(),
                    "environment_instance_mismatch"
                );
                resources.push(guest);
            }
            let policy = self.pins.admission.as_ref();
            let target = if let Some(p) = policy
                && p.guest.is_some()
            {
                // Reviewed guest profiles may differ in actor instructions.
                // They must still agree on the complete service bindings.
                wire::digest(&(
                    "guest-services/1",
                    &d.controller,
                    &p.location,
                    &self.pins.inference,
                    &self.pins.tool,
                ))?
            } else {
                crate::provision::Description::for_installation(self.pins, &d.controller)?.target
            };
            for (kind, name, pool) in [
                (
                    "inference",
                    self.pins.inference.as_ref().map(|i| &i.destination),
                    policy.and_then(|p| p.inference.as_ref()),
                ),
                (
                    "tool",
                    self.pins.tool.as_ref().map(|t| &t.destination),
                    policy.and_then(|p| p.tool.as_ref()),
                ),
            ] {
                if kind == "tool"
                    && name.is_some()
                    && !crate::organization::activity_tools(db, self.activity)?
                {
                    continue;
                }
                if let Some(name) = name {
                    resources.push(Resource {
                        kind,
                        name,
                        physical: Some(policy.and_then(|p| p.resources.get(name)).unwrap_or(name)),
                        capacity: pool.map_or(1, |p| p.positions),
                        sharing: pool.map(|p| format!("{}:{}", p.sharing, target)),
                    });
                }
            }
        }
        for resource in resources {
            let requested = if resource.kind == "guest" {
                guest_position
            } else {
                None
            };
            let position = resource.position(db, requested)?;
            if let Some(op) = op {
                db.execute(
                    "INSERT INTO reservations VALUES(?,?,?,?,?,?,NULL,?)",
                    params![
                        op,
                        resource.kind,
                        resource.name,
                        position,
                        resource.capacity,
                        resource.sharing,
                        resource.physical
                    ],
                )?;
            }
        }
        Ok(())
    }
}

pub fn precheck(
    db: &Connection,
    d: &Definition,
    experiment: &str,
    activity: &str,
    actor: &str,
    evaluation: bool,
    installation: Option<&crate::installation::Installation>,
) -> Result<()> {
    crate::experiment::measurement::available(db, experiment)?;
    let admission = Admission {
        experiment,
        activity,
        actor,
        assignment: "",
        evaluation,
        session: installation.and_then(|i| i.session.as_ref()),
        pins: &d.pins,
        tariff: (!evaluation && d.pins.inference.is_some())
            .then(|| tariff(d))
            .transpose()?,
    };
    admission.shares(db, false)?;
    admission.resources(db, d, None, installation.and_then(|i| i.guest_position()))
}

pub fn issue(
    db: &Connection,
    record: &crate::record::Record,
    op: &str,
    instance: Option<&str>,
    installation: Option<&crate::installation::Installation>,
) -> Result<()> {
    let d = &record.definition;
    let (e,a,actor,id,eval,revision,plan):(String,String,String,String,bool,i64,i64)=db.query_row(
        "SELECT a.experiment,a.id,o.actor,o.assignment,a.kind='evaluation',a.revision,p.revision
         FROM operations o JOIN activities a ON o.activity=a.id JOIN executions x ON x.id=o.run
         JOIN planned_runs p ON p.id=x.planned WHERE o.id=? AND p.experiment=a.experiment AND p.revision=1",
        [op],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?)))?;
    crate::experiment::measurement::available(db, &e)?;
    let admission = Admission {
        experiment: &e,
        activity: &a,
        actor: &actor,
        assignment: &id,
        evaluation: eval,
        session: installation.and_then(|i| i.session.as_ref()),
        pins: &d.pins,
        tariff: (!eval && d.pins.inference.is_some())
            .then(|| tariff(d))
            .transpose()?,
    };
    let (configuration, contract, expires) = if eval && let Some(p) = record.policy() {
        let input: String = db.query_row(
            "SELECT input_sha FROM evaluations WHERE activity=?",
            [&a],
            |r| r.get(0),
        )?;
        let (configuration, contract, mut until) = p.contract(
            &input,
            record
                .review
                .as_ref()
                .map_or(d.controller.as_str(), |r| r.controller.as_str()),
        )?;
        if record.review.is_none()
            && let Some(s) = &d.selection
        {
            until = until.into_iter().chain(s.contract(d)?.2).min();
        }
        (configuration, contract, until)
    } else if let Some(s) = &d.selection {
        s.contract(d)?
    } else {
        (
            wire::digest(d)?,
            wire::digest(&("enforcement/1", &d.controller, &d.pins))?,
            None,
        )
    };
    let now = crate::governance::now()?;
    ensure!(
        expires.is_none_or(|end| now < end),
        "capability_unverified expired qualification"
    );
    db.execute(
        "INSERT INTO admissions VALUES(?,?,?,?,?,?,'pending',?)",
        params![
            op,
            configuration,
            contract,
            expires,
            revision,
            plan,
            instance
        ],
    )?;
    admission.resources(
        db,
        d,
        Some(op),
        installation.and_then(|i| i.guest_position()),
    )?;
    admission.shares(db, true)?;
    // This unit counts issued role assignments, including failed attempts.
    let items = policy::Parts::from([(("admissions".into(), "issue".into()), 1)]);
    funds::charge(db, op, &id, items.clone())?;
    funds::report(db, op, &items, false, false, &contract)?;
    if let Some(t) = admission.tariff
        && d.pins.tool.is_none()
    {
        funds::charge(db, op, &id, t.bounds(false)?)?;
    }
    Ok(())
}

pub fn activate(db: &Connection, op: &str) -> Result<Option<i64>> {
    ensure!(!db.query_row("SELECT EXISTS(SELECT 1 FROM collection_profiles c JOIN activities a ON a.experiment=c.experiment JOIN operations o ON o.activity=a.id WHERE o.id=? AND c.blocked IS NOT NULL)",[op],|row|row.get::<_,bool>(0))?,"essential_capture_unavailable");
    let expires=db.query_row("UPDATE admissions SET delivery='active' WHERE operation=?1 AND delivery='pending'
        AND (expires IS NULL OR expires>?2) AND EXISTS(SELECT 1 FROM operations o JOIN activities a ON a.id=o.activity
        WHERE o.id=?1 AND a.revision=admissions.activity_revision)
        AND NOT EXISTS(SELECT 1 FROM reservations WHERE operation=?1 AND released_by IS NOT NULL)
        RETURNING expires",params![op,crate::governance::now()?],|r|r.get(0)).context("inactive or expired reservation")?;
    crate::experiment::measurement::activated(db, op)?;
    Ok(expires)
}

pub fn child(
    db: &Connection,
    parent: &str,
    op: &str,
    id: &str,
    tool: bool,
    t: &Tariff,
    released_by: Option<&str>,
) -> Result<()> {
    funds::delegate(db, parent, op, id, t.bounds(tool)?)?;
    let kind = if tool { "tool" } else { "inference" };
    // A serial trajectory lends its position to each child. A lost
    // effect inherits that position atomically when the journal is fenced.
    if released_by.is_none() {
        release(db, parent, kind, op)?;
    }
    ensure!(
        db.execute(
            "INSERT INTO reservations SELECT ?,kind,resource,position,capacity,sharing,?,physical
        FROM reservations WHERE operation=? AND kind=? AND (released_by IS NULL OR released_by=?1)",
            params![op, released_by, parent, kind]
        )? == 1,
        "missing parent position"
    );
    Ok(())
}
pub fn release(db: &Connection, op: &str, kind: &str, evidence: &str) -> Result<()> {
    ensure!(db.execute("UPDATE reservations SET released_by=? WHERE operation=? AND kind=? AND released_by IS NULL",
        params![evidence,op,kind])?==1,"availability_conflict");
    Ok(())
}

// A parent may have both positions, or a historical release already on file.
// Its cessation never establishes the availability of a child service.
pub fn release_execution(
    db: &Connection,
    op: &str,
    evidence: &str,
    permit: Option<&str>,
) -> Result<()> {
    ensure!(
        !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM admissions d JOIN operations o ON o.id=d.operation
         WHERE d.operation=?1 AND d.instance_sha IS NOT NULL AND NOT EXISTS(
            SELECT 1 FROM retirement_authorizations t JOIN effect_evidence e USING(operation)
            WHERE t.operation=?1 AND t.run=o.run AND t.instance_sha=d.instance_sha
            AND t.authorization=?2 AND e.report_sha=?3 AND e.slot_available=1))",
            params![op, permit, evidence],
            |row| row.get::<_, bool>(0)
        )?,
        "retirement_mismatch"
    );
    db.execute(
        "UPDATE reservations SET released_by=? WHERE operation=? AND released_by IS NULL
         AND kind IN ('method','guest')",
        params![evidence, op],
    )?;
    Ok(())
}

pub fn finish(db: &Connection, op: &str, execution_available: bool, delegated: bool) -> Result<()> {
    ensure!(
        db.execute(
            "UPDATE admissions SET delivery='finished' WHERE operation=? AND delivery<>'finished'",
            [op]
        )? == 1,
        "duplicate close"
    );
    if execution_available {
        release_execution(db, op, op, None)?;
    }
    if delegated {
        // Outstanding service positions have already moved to their children.
        db.execute(
            "UPDATE reservations SET released_by=?1 WHERE operation=?1 AND released_by IS NULL
             AND kind IN ('inference','tool')",
            [op],
        )?;
    }
    funds::finish(db, op)
}

pub struct Evidence<'a> {
    pub tool: bool,
    pub settlement: Option<&'a str>,
    pub usage: Option<(u32, u32)>,
    pub elapsed: Option<i64>,
    pub available: bool,
    pub source: &'a str,
}
pub fn settle(db: &Connection, op: &str, t: &Tariff, fact: Evidence<'_>) -> Result<()> {
    let mut items = t.parts(fact.tool, fact.usage, fact.elapsed)?;
    let provisional = fact.settlement.is_none() && fact.usage.is_some();
    if fact.settlement.is_none() {
        items.retain(|(unit, part), _| {
            unit == "service_ms"
                || (provisional && matches!(part.as_str(), "input" | "output" | "completion"))
        });
    }
    funds::report(
        db,
        op,
        &items,
        fact.settlement == Some("returned"),
        provisional,
        fact.source,
    )?;
    if fact.available {
        db.execute("UPDATE reservations SET released_by=? WHERE operation=? AND kind=? AND released_by IS NULL",
            params![fact.source,op,if fact.tool{"tool"}else{"inference"}])?;
    }
    funds::finish(db, op)
}

#[test]
fn disposable_release_requires_both_matched_facts() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE operations(id,run);
        CREATE TABLE admissions(operation,instance_sha);
        CREATE TABLE retirement_authorizations(operation,run,instance_sha,authorization);
        CREATE TABLE effect_evidence(operation,report_sha,slot_available);
        CREATE TABLE reservations(operation,kind,released_by);
        INSERT INTO operations VALUES('op','run');
        INSERT INTO admissions VALUES('op','guest');
        INSERT INTO reservations VALUES('op','method',NULL),('op','guest',NULL);",
    )?;
    let release = || release_execution(&db, "op", "report", Some("permit"));
    assert!(release().is_err());
    db.execute("INSERT INTO effect_evidence VALUES('op','report',1)", [])?;
    assert!(release().is_err());
    for bad in [
        ["wrong", "run", "guest", "permit"],
        ["op", "wrong", "guest", "permit"],
        ["op", "run", "wrong", "permit"],
        ["op", "run", "guest", "wrong"],
    ] {
        db.execute("INSERT INTO retirement_authorizations VALUES(?,?,?,?)", bad)?;
        assert!(release().is_err());
        db.execute("DELETE FROM retirement_authorizations", [])?;
    }
    db.execute(
        "INSERT INTO retirement_authorizations VALUES('op','run','guest','permit')",
        [],
    )?;
    assert!(release_execution(&db, "op", "other", Some("permit")).is_err());
    assert!(release_execution(&db, "op", "report", None).is_err());
    let held = || {
        db.query_row(
            "SELECT count(*) FROM reservations WHERE released_by IS NULL",
            [],
            |r| r.get::<_, i64>(0),
        )
    };
    assert_eq!(held()?, 2);
    release()?;
    assert_eq!(held()?, 0);
    Ok(())
}

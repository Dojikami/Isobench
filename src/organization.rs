//! Team revisions share the authenticated writer, fences and recovery log.
use crate::{harness::Coordination, integrity::History, storage::Store};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, time::SystemTime};

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Cooperative,
    Authenticated,
    Isolated,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Member {
    name: String,
    role: String,
    actor: String,
    run: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Team {
    organization: String,
    previous: i64,
    mode: Mode,
    members: Vec<Member>,
    routes: Vec<(String, String)>,
}

fn current(db: &Connection, org: &str) -> Result<Option<(i64, Team)>> {
    let row:Option<(i64,Vec<u8>)>=db.query_row(
        "SELECT revision,definition FROM teams WHERE organization=? ORDER BY revision DESC LIMIT 1",
        [org], |r| Ok((r.get(0)?,r.get(1)?))).optional()?;
    row.map(|(rev, data)| Ok((rev, wire::decode(&data)?)))
        .transpose()
}

impl Team {
    fn principal<'a>(&'a self, m: &'a Member) -> &'a str {
        if self.mode == Mode::Cooperative {
            &self.organization
        } else {
            &m.actor
        }
    }
    fn validate(&self, db: &Connection, old: Option<&Team>) -> Result<()> {
        let n = self.members.len();
        ensure!(
            n <= crate::admission::LOCAL_POSITIONS as usize
                && (n > 0 || old.is_some())
                && db.query_row(
                    "SELECT kind='organization' FROM actors WHERE id=?",
                    [&self.organization],
                    |r| r.get::<_, bool>(0)
                )?,
            "invalid_organization"
        );
        let mut names = BTreeSet::new();
        let mut actors = BTreeSet::new();
        let mut common = None;
        for m in &self.members {
            ensure!(
                wire::id(&m.name)
                    && wire::id(&m.role)
                    && names.insert(&m.name)
                    && actors.insert(&m.actor)
                    && db.query_row(
                        "SELECT kind='agent' FROM actors WHERE id=?",
                        [&m.actor],
                        |r| r.get::<_, bool>(0)
                    )?,
                "invalid_member"
            );
            let (pending,data,c,r):(bool,Vec<u8>,u16,u16)=db.query_row(
                "SELECT x.state='pending',p.frozen,b.combination,b.repetition FROM executions x JOIN planned_runs b ON b.id=x.planned
                 JOIN plans p ON p.experiment=x.experiment AND p.revision=b.revision WHERE x.id=?",
                [&m.run],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
            ensure!(
                old.is_some_and(|o| o.members.contains(m)) || pending,
                "member_already_started"
            );
            let d = wire::decode::<crate::record::Definition>(&data)?.at(c.into(), r.into())?;
            let p = &d.pins;
            let policy = p.admission.as_ref().context("missing_team_capacity")?;
            let guest = policy.guest.as_ref().context("missing_team_capacity")?;
            ensure!(
                p.session_sha.is_some()
                    && p.environment_sha.is_some()
                    && p.observer_sha.is_some()
                    && p.inference.is_some()
                    && p.tool.is_some()
                    && guest.positions as usize >= n
                    && policy.inference.as_ref().map_or(1, |v| v.positions) as usize >= n
                    && policy.tool.as_ref().map_or(1, |v| v.positions) as usize >= n,
                "insufficient_team_capacity"
            );
            if self.mode == Mode::Isolated {
                ensure!(
                    d.selection
                        .as_ref()
                        .context("missing_selection")?
                        .reviewed_isolation()?,
                    "isolation_unverified"
                );
            }
            let pools = wire::digest(&(
                &d.controller,
                &p.workload_sha,
                &p.environment_sha,
                &p.observer_sha,
                &policy.location,
                guest,
                &policy.inference,
                &policy.tool,
                &policy.resources,
                &p.inference,
                &p.tool,
            ))?;
            ensure!(
                common.get_or_insert_with(|| pools.clone()) == &pools,
                "incompatible_team_capacity"
            );
        }
        let mut distinct = BTreeSet::new();
        for route in &self.routes {
            ensure!(
                route.0 != route.1
                    && names.contains(&route.0)
                    && names.contains(&route.1)
                    && distinct.insert(route),
                "invalid_team_route"
            );
        }
        Ok(())
    }

    pub fn apply(&self, db: &Connection, h: &History) -> Result<String> {
        let org = &self.organization;
        let prior = current(db, org)?;
        ensure!(
            self.previous == prior.as_ref().map_or(0, |p| p.0),
            "stale_team_revision"
        );
        let old = prior.as_ref().map(|p| &p.1);
        self.validate(db, old)?;
        let rev = h.next_revision();
        db.execute(
            "INSERT INTO teams VALUES(?,?,?,?,?)",
            params![
                rev,
                org,
                self.previous,
                serde_json::to_vec(self)?,
                h.actor()
            ],
        )?;
        if let Some(before) = old {
            for member in &before.members {
                if self.members.contains(member) {
                    // A live endpoint cannot gain a different peer under an old
                    // name, a wider route, a new role or a different principal.
                    ensure!(self.mode == before.mode, "new_assignment_required");
                    let running: bool = db.query_row(
                        "SELECT parent IS NOT NULL FROM seats WHERE run=?",
                        [&member.run],
                        |r| r.get(0),
                    )?;
                    if running {
                        for route in &self.routes {
                            if route.0 == member.name || route.1 == member.name {
                                let peer = if route.0 == member.name {
                                    &route.1
                                } else {
                                    &route.0
                                };
                                let other = self
                                    .members
                                    .iter()
                                    .find(|m| &m.name == peer)
                                    .context("invalid route")?;
                                ensure!(
                                    before.routes.contains(route) && before.members.contains(other),
                                    "new_assignment_required"
                                );
                            }
                        }
                    }
                } else {
                    db.execute(
                        "UPDATE seats SET departed=? WHERE run=? AND departed IS NULL",
                        params![rev, member.run],
                    )?;
                }
            }
        }
        for m in &self.members {
            if !old.is_some_and(|o| o.members.contains(m)) {
                db.execute(
                    "INSERT INTO seats(run,organization,name,principal,joined) VALUES(?,?,?,?,?)",
                    params![m.run, org, m.name, self.principal(m), rev],
                )?;
            }
        }
        // Restrict only after all fallible definition checks and inserts.
        let mut stmt=db.prepare("SELECT a.id FROM seats s JOIN operations o ON s.parent=o.id
          JOIN assignments a ON a.id=o.assignment WHERE s.departed=? AND a.state IN ('issued','active')")?;
        for row in stmt.query_map([rev], |r| r.get::<_, String>(0))? {
            crate::governance::fence(db, h, &row?)?;
        }
        Ok(org.clone())
    }
}

pub fn precheck(store: &Store, activity: &str) -> Result<()> {
    let actor = store.history.actor();
    let seat:Option<bool>=store.db.query_row(
        "SELECT s.departed IS NULL AND s.principal=? FROM seats s JOIN executions x ON x.id=s.run WHERE x.activity=?",
        params![actor,activity],|r|r.get(0)).optional()?;
    if let Some(permitted) = seat {
        ensure!(permitted, "team_member_denied");
        ensure!(store.runtime.is_some(), "team_requires_resident_controller");
    } else {
        ensure!(
            store
                .db
                .query_row("SELECT kind='agent' FROM actors WHERE id=?", [actor], |r| r
                    .get::<_, bool>(0))?,
            "agent_actor_required"
        );
    }
    Ok(())
}

pub fn bind(db: &Connection, run: &str, parent: &str, actor: &str) -> Result<()> {
    let seat: Option<(String, bool)> = db
        .query_row(
            "SELECT principal,departed IS NULL FROM seats WHERE run=?",
            [run],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((principal, active)) = seat {
        ensure!(
            active
                && actor == principal
                && db.execute(
                    "UPDATE seats SET parent=? WHERE run=? AND parent IS NULL",
                    params![parent, run]
                )? == 1,
            "team_member_denied"
        );
    }
    Ok(())
}

pub fn assigned(db: &Connection, parent: &str) -> Result<bool> {
    if !crate::storage::current(db)? {
        return Ok(false);
    }
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM seats WHERE parent=?)",
        [parent],
        |r| r.get(0),
    )?)
}

fn millis() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

pub fn finish(db: &Connection, parent: &str, reason: &str) -> Result<()> {
    db.execute(
        "UPDATE exchanges SET outcome=CASE WHEN deadline<=? THEN 'timeout' ELSE ? END,ended=?
        WHERE parent=? AND outcome='waiting'",
        params![millis()?, reason, millis()?, parent],
    )?;
    Ok(())
}

mod exchange;
pub use exchange::coordinate;

pub fn show(db: &Connection, org: &str) -> Result<Value> {
    let (rev, team) = current(db, org)?.context("unknown_organization")?;
    let mut output = json!({"organization":org,"revision":rev,"requested":team.mode,"members":team.members,
        "routes":team.routes,"independently_verified":false});
    for (field,sql) in [
        ("history","SELECT json_object('revision',revision,'issuer',issuer,'definition',json(CAST(definition AS TEXT))) FROM teams WHERE organization=? ORDER BY revision"),
        ("assignments","SELECT json_object('run',s.run,'name',s.name,'principal',s.principal,'joined',s.joined,'departed',s.departed,'parent',s.parent,
        'assignment',o.assignment,'instance_sha',a.instance_sha,'position',r.position,'held',r.operation IS NOT NULL AND r.released_by IS NULL,
        'state',CASE WHEN x.state NOT IN ('running','pending') THEN 'terminal' WHEN x.state='pending' THEN 'pending'
         WHEN EXISTS(SELECT 1 FROM exchanges e WHERE e.parent=s.parent AND e.outcome='waiting') THEN 'waiting' ELSE 'runnable' END,
        'execution',x.state,'reconciliation',o.reconciliation)
        FROM seats s JOIN executions x ON x.id=s.run LEFT JOIN operations o ON o.id=s.parent LEFT JOIN admissions a ON a.operation=s.parent
        LEFT JOIN reservations r ON r.operation=s.parent AND r.kind='guest' WHERE s.organization=? ORDER BY s.rowid"),
        ("authority","SELECT json_object('parent',s.parent,'caller',local.principal,'actor',d.actor,
        'action',d.action,'target',d.target,'revision',d.revision,'decision',d.decision,'permitted',d.permitted,
        'grants',json((SELECT json_group_array(json_object('grant',g.id,'revision',g.revision,'issuer',g.issuer,
            'parent',g.parent,'subject',g.subject,'represented',g.represented))
          FROM assignment_grants ag JOIN grants g ON g.id=ag.grant_id WHERE ag.decision=d.decision)),
        'policies',json((SELECT json_group_array(revision) FROM assignment_policies WHERE decision=d.decision)))
        FROM seats s JOIN operations o ON o.id=s.parent JOIN assignment_authority d ON d.assignment=o.assignment
        JOIN actors local ON local.id='local' WHERE s.organization=? ORDER BY d.rowid"),
        ("exchanges","SELECT json_object('id',e.id,'parent',e.parent,'seq',seq,'revision',revision,'authority',authority,'actor',s.principal,
        'run',s.run,'peer_run',recipient,'action',action,'key',label,'sha256',sha256,'source',source,'started_ms',started,
        'ended_ms',ended,'outcome',outcome,'deadline_ms',deadline,'decision_us',decision_us) FROM exchanges e JOIN seats s ON s.run=e.sender WHERE s.organization=? ORDER BY e.rowid")
    ]{
        let mut stmt=db.prepare(sql)?;
        let items=stmt.query_map([org],|r|r.get::<_,String>(0))?
            .map(|v|Ok(serde_json::from_str::<Value>(&v?)?)).collect::<Result<Vec<_>>>()?;
        output[field]=json!(items);
    }
    // Only report applied controls after every current seat was activated.
    // External qualification and actual privacy remain separate evidence.
    let applied: i64 = db.query_row("SELECT count(*) FROM seats s JOIN supervisor_checkpoints c
        ON c.operation=s.parent WHERE s.organization=? AND s.departed IS NULL AND c.revision IS NOT NULL",
        [org], |r|r.get(0))?;
    output["effective"] =
        json!((applied > 0 && applied as usize == team.members.len()).then_some(team.mode));
    Ok(output)
}

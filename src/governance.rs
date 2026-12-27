//! Local actor management and policy resolution. Grants are immutable
//! revisions. A decision authorizes one controller action, never a service call.
mod assignment;
mod management;
use crate::{
    integrity::History,
    storage::{Store, id},
};
use anyhow::{Context, Result, bail, ensure};
pub use assignment::{fence, index, issue};
pub use management::Cli;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path};

const ACTIONS: &[&str] = &[
    "administer",
    "analyze",
    "catalog_read",
    "catalog_write",
    "collect",
    "qualify",
    "start",
    "resume",
    "execute",
    "evaluate",
    "read",
    "retry",
    "cancel",
    "conclude",
    "account",
    "export",
    "backup",
    "integrity",
    "inference",
    "tool",
];

pub fn bootstrap(db: &Connection, principal: &str) -> Result<()> {
    db.execute("INSERT INTO actors VALUES('local','human',?)", [principal])?;
    for role in ["administrator", "researcher", "evaluator"] {
        db.execute("INSERT INTO actor_roles VALUES('local',?)", [role])?;
    }
    for action in ACTIONS {
        db.execute(
            "INSERT INTO grants VALUES(?,1,'local','local',?,'*',NULL,0,NULL,NULL)",
            params![id(), action],
        )?;
    }
    Ok(())
}

pub fn now() -> Result<i64> {
    Ok(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs()
        .try_into()?)
}

fn eligible(db: &Connection, actor: &str, action: &str) -> Result<bool> {
    let roles: &[&str] = match action {
        "administer" | "backup" | "account" | "integrity" => &["administrator"],
        "evaluate" | "qualify" => &["evaluator"],
        "analyze" => &["researcher", "administrator", "evaluator"],
        "resume" | "read" | "catalog_read" | "export" => {
            &["researcher", "evaluator", "administrator"]
        }
        "collect" | "start" | "retry" | "conclude" | "execute" | "cancel" | "catalog_write"
        | "inference" | "tool" => &["researcher"],
        _ => return Ok(false),
    };
    for role in roles {
        if db.query_row(
            "SELECT EXISTS(SELECT 1 FROM actor_roles WHERE actor=? AND role=?)",
            params![actor, role],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Debug, Serialize)]
struct Grant {
    id: String,
    revision: i64,
    issuer: String,
    subject: String,
    action: String,
    target: String,
    expires: Option<i64>,
    delegable: bool,
    parent: Option<String>,
    represented: Option<String>,
    revoked: bool,
}
fn grant(db: &Connection, key: &str) -> Result<Grant> {
    db.query_row("SELECT g.*,v.grant_id IS NOT NULL FROM grants g LEFT JOIN revocations v ON g.id=v.grant_id WHERE g.id=?",[key],|r|
        Ok(Grant{id:r.get(0)?,revision:r.get(1)?,issuer:r.get(2)?,subject:r.get(3)?,action:r.get(4)?,
            target:r.get(5)?,expires:r.get(6)?,delegable:r.get(7)?,parent:r.get(8)?,represented:r.get(9)?,revoked:r.get(10)?})
    ).optional()?.context("unknown_grant")
}
fn covers(scope: &str, target: &str) -> bool {
    scope == "*" || scope == target
}

pub(crate) fn protected_trial(db: &Connection, target: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM search_trials WHERE challenger=?1 OR reference=?1)",
        [target],
        |r| r.get(0),
    )?)
}

struct Scope<'a> {
    actor: &'a str,
    action: &'a str,
    target: &'a str,
    at: i64,
}
#[derive(Default, Clone, PartialEq, Serialize)]
struct PathEvidence {
    grants: Vec<(String, i64)>,
    policies: BTreeSet<i64>,
    expires: Option<i64>,
}

fn restrictions(
    db: &Connection,
    actor: &str,
    s: &Scope<'_>,
    p: &mut PathEvidence,
) -> Result<Option<&'static str>> {
    let mut stmt=db.prepare_cached("SELECT revision,rule FROM policies WHERE revision IN
        (SELECT MAX(revision) FROM policies WHERE actor IN ('*',?) AND action=? AND target IN ('*',?) GROUP BY actor,action,target) ORDER BY revision")?;
    let mut rows = stmt.query(params![actor, s.action, s.target])?;
    let mut reason = None;
    while let Some(row) = rows.next()? {
        p.policies.insert(row.get(0)?);
        match row.get::<_, String>(1)?.as_str() {
            "allow" => {}
            "deny" => reason = Some("policy_denied"),
            "live_revocation" => reason = Some("live_revocation_unavailable"),
            "retention_limit" => reason = Some("retention_enforcement_unavailable"),
            "managed_key" => reason = Some("managed_key_unavailable"),
            _ => bail!("unknown policy"),
        }
    }
    Ok(reason)
}

fn path(db: &Connection, s: &Scope<'_>, leaf: &str, p: &mut PathEvidence) -> Result<bool> {
    let mut key = leaf.to_string();
    let mut subject = s.actor.to_owned();
    let mut seen = BTreeSet::new();
    loop {
        if !seen.insert(subject.clone()) || seen.len() > 16 {
            return Ok(false);
        }
        let g = grant(db, &key)?;
        if g.subject != subject
            || g.action != s.action
            || !covers(&g.target, s.target)
            || g.represented.is_some()
            || g.revoked
            || g.expires.is_some_and(|t| t <= s.at)
            || (key != leaf && !g.delegable)
            || !eligible(db, &subject, s.action)?
            || restrictions(db, &subject, s, p)?.is_some()
        {
            return Ok(false);
        }
        p.expires = p.expires.into_iter().chain(g.expires).min();
        p.grants.push((key, g.revision));
        match g.parent {
            None => return Ok(g.issuer == "local"),
            Some(parent) => {
                key = parent;
                subject = g.issuer;
            }
        }
    }
}

fn resolve(
    db: &Connection,
    h: &History,
    s: &Scope<'_>,
    p: &mut PathEvidence,
    preferred: Option<&str>,
) -> Result<Option<&'static str>> {
    let local: String = db.query_row(
        "SELECT id FROM actors WHERE principal=?",
        [h.owner()],
        |r| r.get(0),
    )?;
    ensure!(local == "local", "unrecognized principal");
    if let Some(why) = restrictions(db, &local, s, p)? {
        return Ok(Some(why));
    }
    if s.actor != local {
        let rep:Option<(String,i64,i64)>=db.query_row(
            "SELECT id,revision,expires FROM grants WHERE subject=? AND issuer='local' AND represented=?
             AND action IN ('*',?) AND target IN ('*',?) AND expires>? AND NOT EXISTS(SELECT 1 FROM revocations WHERE grant_id=grants.id)
             ORDER BY EXISTS(SELECT 1 FROM assignment_grants WHERE decision=? AND grant_id=grants.id) DESC,
             expires DESC,id LIMIT 1",
             params![local,s.actor,s.action,s.target,s.at,preferred],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        let Some((key, rev, until)) = rep else {
            return Ok(Some("representation_denied"));
        };
        p.grants.push((key, rev));
        p.expires = Some(until);
        if let Some(why) = restrictions(db, s.actor, s, p)? {
            return Ok(Some(why));
        }
    }
    if !eligible(db, s.actor, s.action)? {
        return Ok(Some("role_denied"));
    }
    // Protect the trial itself. A grant for ordinary work or the catalog
    // confers no authority to read a trial arm or its answers.
    let mut trial_execution = false;
    if s.actor != local && s.target != "*" && protected_trial(db, s.target)? {
        trial_execution = matches!(s.action, "resume" | "execute")
            && db.query_row(
                "SELECT kind='agent' FROM actors WHERE id=?",
                [s.actor],
                |r| r.get(0),
            )?;
        if !trial_execution {
            return Ok(Some("protected_search"));
        }
    }
    let mut stmt=db.prepare_cached("SELECT id FROM grants WHERE subject=? AND represented IS NULL AND action=? AND target IN ('*',?)
         AND (?5=0 OR (target=?3 AND issuer='local' AND parent IS NULL))
         ORDER BY EXISTS(SELECT 1 FROM assignment_grants WHERE decision=?4 AND grant_id=grants.id) DESC,
                  revision DESC,id")?;
    let mut rows = stmt.query(params![
        s.actor,
        s.action,
        s.target,
        preferred,
        trial_execution
    ])?;
    while let Some(row) = rows.next()? {
        let mut candidate = p.clone();
        if path(db, s, &row.get::<_, String>(0)?, &mut candidate)? {
            *p = candidate;
            return Ok(None);
        }
    }
    Ok(Some(if trial_execution {
        "protected_search"
    } else {
        "grant_denied"
    }))
}

pub struct Decision {
    pub digest: String,
    pub actor: String,
    pub action: String,
    pub target: String,
    path: PathEvidence,
    denied: Option<&'static str>,
}
impl Decision {
    pub fn expires(&self) -> Option<i64> {
        self.path.expires
    }
    pub(super) fn require(self) -> Result<Self> {
        if let Some(reason) = self.denied {
            bail!("{reason}")
        }
        Ok(self)
    }
}
pub(super) fn decide(
    db: &Connection,
    h: &History,
    actor: &str,
    action: &str,
    target: &str,
    context: Value,
) -> Result<Decision> {
    decide_with_path(db, h, actor, action, target, context, None)
}

// Preserve the selected chain on reassessment only if it still satisfies
// every identity, scope, policy, expiry and revocation check.
fn decide_with_path(
    db: &Connection,
    h: &History,
    actor: &str,
    action: &str,
    target: &str,
    context: Value,
    preferred: Option<&str>,
) -> Result<Decision> {
    let s = Scope {
        actor,
        action,
        target,
        at: now()?,
    };
    let mut p = PathEvidence::default();
    let denied = resolve(db, h, &s, &mut p, preferred)?;
    let digest = h.access(
        &json!({"actor":actor,"action":action,"target":target,"time":s.at,
        "allowed":denied.is_none(),"reason":denied,"authority":p,"context":context}),
    )?;
    Ok(Decision {
        digest,
        actor: actor.into(),
        action: action.into(),
        target: target.into(),
        path: p,
        denied,
    })
}
pub fn authorize(db: &Connection, h: &History, action: &str, target: &str) -> Result<Decision> {
    // Distinguish metadata/preflight checks from older represented reads
    // that may have delivered unrecorded workload contents.
    let context = match (h.actor(), action) {
        ("local", _) => Value::Null,
        (_, "catalog_read" | "catalog_write") => json!({"schema":"catalog.check/1"}),
        (_, "read") => json!({"schema":"evidence.check/1"}),
        _ => Value::Null,
    };
    decide(db, h, h.actor(), action, target, context)?.require()
}

// Only the custodian's search checks share a publication. Other decisions
// (including delegated work and material disclosures) have individual receipts.
// A group never spans a snapshot, command, actor or verification pass.
pub(crate) fn search_checks<'a>(
    db: &Connection,
    h: &History,
    targets: impl IntoIterator<Item = &'a str>,
    actions: &[&str],
) -> Result<()> {
    let actor = h.actor();
    ensure!(actor == "local", "operator_required");
    let mut paths = Vec::new();
    let mut checks = Vec::new();
    let mut denied = None;
    'targets: for target in targets {
        for &action in actions {
            let scope = Scope {
                actor,
                action,
                target,
                at: now()?,
            };
            let mut path = PathEvidence::default();
            denied = resolve(db, h, &scope, &mut path, None)?;
            // Compress equal evidence only after resolving this exact target.
            let index = paths.iter().position(|p| p == &path).unwrap_or_else(|| {
                paths.push(path);
                paths.len() - 1
            });
            checks.push(json!({"target":target,"action":action,"time":scope.at,
                "authority":index,"allowed":denied.is_none(),"reason":denied}));
            if denied.is_some() {
                break 'targets;
            }
        }
    }
    if checks.is_empty() {
        return Ok(());
    }
    h.access(
        &json!({"actor":actor,"action":"search.checks","allowed":denied.is_none(),
        "time":now()?,"reason":denied,"context":{"schema":"search.checks/1",
        "paths":paths,"checks":checks}}),
    )?;
    h.check_live_session(db)?;
    if let Some(reason) = denied {
        bail!("{reason}");
    }
    if let Some(expiry) = paths.iter().filter_map(|p| p.expires).min()
        && now()? >= expiry
    {
        denial(h, "search.checks", "expired_grant")?;
        bail!("expired_grant");
    }
    Ok(())
}

pub(crate) fn pin(value: &Value) -> Result<String> {
    Ok(wire::hash(&wire::commands::canonical(value)?))
}

pub(crate) fn case_pins(tasks: &[wire::Task]) -> Result<BTreeSet<String>> {
    tasks.iter().map(|t| pin(&t.input)).collect()
}

// A disclosed document can contain a whole Task input at any depth,
// including an object key when the Task input is a string.
pub(crate) fn material_pins(view: &Value) -> Result<BTreeSet<String>> {
    let mut pending = vec![view];
    let mut pins = BTreeSet::new();
    while let Some(v) = pending.pop() {
        // The canonical domain bounds numbers and nesting. A surrounding
        // record outside it cannot be a Task input, but its children still can.
        if let Ok(digest) = pin(v) {
            pins.insert(digest);
        }
        match v {
            Value::Array(a) => pending.extend(a),
            Value::Object(o) => {
                for k in o.keys() {
                    pins.insert(pin(&json!(k))?);
                }
                pending.extend(o.values());
            }
            _ => {}
        }
    }
    Ok(pins)
}

// Artifact bytes are transported as integer arrays. The corresponding
// output can also be a whole text value or a structured JSON document.
pub(crate) fn output_pins(bytes: &[u8]) -> Result<BTreeSet<String>> {
    let mut pins = BTreeSet::new();
    if let Ok(text) = std::str::from_utf8(bytes) {
        pins.insert(pin(&json!(text))?);
        if let Ok(value) = wire::decode::<Value>(bytes) {
            pins.extend(material_pins(&value)?);
        } else if bytes.contains(&b'\n') {
            // Treat a JSON Lines batch as records only when every line parses.
            let mut batch = BTreeSet::new();
            for line in bytes.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
                let Ok(value) = wire::decode::<Value>(line) else {
                    return Ok(pins);
                };
                batch.extend(material_pins(&value)?);
            }
            pins.extend(batch);
        }
    }
    Ok(pins)
}

pub(crate) fn record_pins(record: &crate::record::Record) -> Result<BTreeSet<String>> {
    let mut pins = material_pins(&serde_json::to_value(record)?)?;
    for event in &record.log {
        if let crate::record::Event::Seal { submission, .. } = event {
            for artifact in submission.items.iter().flat_map(|i| &i.artifacts) {
                pins.extend(output_pins(&artifact.bytes)?);
            }
            for observation in &submission.events {
                if let Some(result) = observation.data["tool_result"].as_str() {
                    pins.extend(output_pins(result.as_bytes())?);
                }
            }
        }
    }
    if let Some(manifest) = crate::preservation::manifest(record)? {
        pins.extend(material_pins(&manifest)?);
    }
    Ok(pins)
}

pub(crate) fn material_context(view: &str, revision: &str, members: &BTreeSet<String>) -> Value {
    json!({"schema":"material.view/3","view":view,"revision":revision,
        "members":members,"disclosure":"possibly_delivered"})
}

// Record what a represented caller supplied separately from the resolved
// plan. A start grant does not authorize a read of the resulting experiment.
pub(crate) fn authorize_start(
    db: &Connection,
    h: &History,
    view: &str,
    revision: &str,
    input: &impl Serialize,
) -> Result<()> {
    if h.actor() == "local" {
        authorize(db, h, "start", "*")?;
    } else {
        let members = material_pins(&serde_json::to_value(input)?)?;
        material_view(db, h, view, "*", revision, &members)?;
    }
    Ok(())
}

// The checkpoint binds the access proof before a represented view can leave
// the controller. The custodian's private preparation is not a public view.
pub(crate) fn material_view(
    db: &Connection,
    h: &History,
    view: &str,
    target: &str,
    revision: &str,
    members: &BTreeSet<String>,
) -> Result<()> {
    let action = match view {
        "start.input" | "start.plan" => "start",
        "catalog.register" => "catalog_write",
        "catalog.inspect" | "catalog.list" | "plan" => "catalog_read",
        _ => "read",
    };
    decide(
        db,
        h,
        h.actor(),
        action,
        target,
        material_context(view, revision, members),
    )?
    .require()?;
    Ok(())
}
pub fn denial(h: &History, action: &str, reason: &str) -> Result<()> {
    h.access(
        &json!({"actor":h.actor(),"action":action,"allowed":false,"time":now()?,"reason":reason}),
    )?;
    Ok(())
}
impl Store {
    pub(crate) fn disclose(
        &mut self,
        view: &str,
        target: &str,
        revision: &str,
        members: &BTreeSet<String>,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        material_view(&tx, &self.history, view, target, revision, members)?;
        self.history.commit(tx, "material.disclose")
    }

    pub(crate) fn evidence_view(
        &mut self,
        view: &str,
        target: &str,
        value: Value,
    ) -> Result<Value> {
        if self.history.actor() != "local" {
            let mut members = material_pins(&value)?;
            self.add_view_cases(view, target, &value, &mut members)?;
            self.disclose(view, target, &pin(&value)?, &members)?;
        }
        Ok(value)
    }

    pub fn acting(mut self, actor: Option<&str>) -> Result<Self> {
        if let Some(name) = actor {
            self.history.represent(name)?;
        }
        Ok(self)
    }
    pub fn permit(&self, action: &str, target: &str) -> Result<Decision> {
        authorize(&self.db, &self.history, action, target)
    }
    pub fn run_scope(&self, run: &str) -> Result<String> {
        ensure!(crate::record::valid_id(run), "invalid run id");
        Ok(self
            .db
            .query_row("SELECT experiment FROM executions WHERE id=?", [run], |r| {
                r.get(0)
            })
            .optional()?
            .unwrap_or_else(|| run.into()))
    }
    pub fn permit_copy(&self, action: &str, target: &str, dest: &Path) -> Result<()> {
        self.check_copy(action, target, dest, None)?;
        Ok(())
    }

    // A pending comparison needs a private retirement copy before it can
    // release the guest and score the arm. Keep every ordinary export closed.
    pub(crate) fn permit_retirement_copy(
        &self,
        target: &str,
        dest: &Path,
        run: &str,
    ) -> Result<bool> {
        self.check_copy("export", target, dest, Some(run))
    }

    fn check_copy(
        &self,
        action: &str,
        target: &str,
        dest: &Path,
        retirement: Option<&str>,
    ) -> Result<bool> {
        let parent = std::path::absolute(dest)?
            .parent()
            .context("missing copy parent")?
            .canonicalize()?;
        if Some(parent.as_path()) != self.root.parent() || dest.file_name().is_none() {
            denial(&self.history, action, "copy_destination_denied")?;
            bail!("copy_destination_denied")
        }
        decide(&self.db,&self.history,self.history.actor(),action,target,
            json!({"destination_sha":wire::hash(std::path::absolute(dest)?.to_str().context("invalid destination")?.as_bytes()),
                "retention":"operator_managed","key":"private_local_volume"}))?.require()?;
        let pending = action == "export"
            && crate::storage::current(&self.db)?
            && self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM search_trials t JOIN comparisons c ON c.id=t.comparison
                 WHERE t.phase='confirm' AND c.decision IS NULL AND ? IN (t.challenger,t.reference))",
                [target],
                |r| r.get::<_, bool>(0),
            )?;
        if pending {
            if self.history.actor() == "local"
                && retirement.is_some_and(|run| {
                    dest.file_name() == Some(std::ffi::OsStr::new(&format!("retirement-{run}")))
                })
            {
                return Ok(true);
            }
            denial(&self.history, action, "confirmation_pending")?;
            bail!("confirmation_pending")
        }
        Ok(false)
    }
}

// Logical definitions may carry a credential reference, never a provider
// binding. Opaque user text still requires review by the data owner.
pub fn validate_definition(value: &Value) -> Result<()> {
    match value {
        Value::Object(fields) => {
            for (key, v) in fields {
                let k = key.to_ascii_lowercase().replace(['-', '_'], "");
                ensure!(
                    !matches!(
                        k.as_str(),
                        "credential"
                            | "credentials"
                            | "apikey"
                            | "accesstoken"
                            | "authtoken"
                            | "authorization"
                            | "password"
                            | "bearertoken"
                            | "clientsecret"
                            | "privatekey"
                            | "secret"
                            | "token"
                    ),
                    "credential_field_forbidden"
                );
                if k == "credentialref" {
                    ensure!(
                        v.as_str().is_some_and(wire::id),
                        "invalid_credential_reference"
                    );
                }
                validate_definition(v)?;
            }
        }
        Value::Array(items) => {
            for v in items {
                validate_definition(v)?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expiry_is_exclusive_across_the_whole_chain() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path(), true).unwrap();
        let db = &store.db;
        db.execute_batch(
            "INSERT INTO actors VALUES('a','human',NULL),('b','human',NULL);
            INSERT INTO actor_roles VALUES('a','researcher'),('b','researcher');
            INSERT INTO grants VALUES('r',2,'local','local','read','*',130,0,NULL,'b'),
            ('p',3,'local','a','read','*',100,1,NULL,NULL),
            ('c',4,'a','b','read','*',100,0,'p',NULL);",
        )
        .unwrap();
        let check = |at| {
            resolve(
                db,
                &store.history,
                &Scope {
                    actor: "b",
                    action: "read",
                    target: "*",
                    at,
                },
                &mut PathEvidence::default(),
                None,
            )
            .unwrap()
        };
        assert_eq!(check(99), None);
        assert_eq!(check(100), Some("grant_denied"));
        assert_eq!(check(130), Some("representation_denied"));
        db.execute("UPDATE grants SET expires=110 WHERE id='c'", [])
            .unwrap();
        assert_eq!(check(100), Some("grant_denied"));
        db.execute("UPDATE grants SET issuer='b',parent='c' WHERE id='p'", [])
            .unwrap();
        assert_eq!(check(99), Some("grant_denied"));
    }
}

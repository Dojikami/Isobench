use super::*;
use std::path::PathBuf;

#[derive(clap::Subcommand, serde::Serialize, serde::Deserialize)]
pub enum Cli {
    /// Initialize the private installation and show the authenticated actor.
    Init,
    /// Apply one versioned change. Issuer identity comes from the channel.
    Apply {
        file: PathBuf,
        #[arg(long)]
        command_id: Option<String>,
    },
    List,
    /// Inspect organization revisions, assignments and coordination receipts.
    Team {
        organization: String,
    },
    /// Restricted collaboration status, including interrupted assignments without a seal.
    Provenance {
        run: String,
    },
    Audit {
        #[arg(long)]
        actor: Option<String>,
    },
    Affected {
        #[arg(long, conflicts_with = "policy", required_unless_present = "policy")]
        grant: Option<String>,
        #[arg(long)]
        revision: Option<i64>,
        #[arg(long)]
        policy: Option<i64>,
    },
    /// Evaluate a prospective external request. No adapter is invoked.
    Check {
        file: PathBuf,
    },
}
#[derive(Deserialize)]
#[serde(tag = "schema", deny_unknown_fields)]
enum Change {
    #[serde(rename = "organization.define/1")]
    Team(crate::organization::Team),
    #[serde(rename = "actor.create/1")]
    Actor {
        actor: String,
        kind: String,
        roles: Vec<String>,
    },
    #[serde(rename = "grant.issue/1")]
    Grant {
        subject: String,
        action: String,
        target: String,
        expires: i64,
        #[serde(default)]
        delegable: bool,
        parent: Option<String>,
    },
    #[serde(rename = "representation.issue/1")]
    Represent {
        actor: String,
        action: String,
        target: String,
        expires: i64,
    },
    #[serde(rename = "grant.revoke/1")]
    Revoke { grant: String, revision: i64 },
    #[serde(rename = "restriction.reconcile/1")]
    Reconcile { command: String },
    #[serde(rename = "policy.set/1")]
    Policy {
        actor: String,
        action: String,
        target: String,
        rule: String,
        bound: Option<i64>,
    },
}
fn exists(db: &Connection, actor: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM actors WHERE id=?)",
        [actor],
        |r| r.get(0),
    )?)
}
fn scope(action: &str, target: &str) -> Result<()> {
    ensure!(
        ACTIONS.contains(&action) && action != "administer",
        "invalid_action"
    );
    ensure!(
        target == "*"
            || match action {
                "start" | "catalog_read" | "catalog_write" | "backup" | "integrity" => false,
                "inference" | "tool" => wire::id(target),
                _ => crate::record::valid_id(target),
            },
        "invalid_target"
    );
    Ok(())
}
fn changes(db: &Connection, h: &History, c: Change, cmd: &str) -> Result<Value> {
    let issuer = h.actor();
    let rev = h.next_revision();
    let key = id();
    // A represented actor can only issue a narrower child of its own grant.
    let mut restriction = None;
    match &c {
        Change::Revoke { grant, revision } => {
            restriction = Some((
                Restriction::administer(db, h)?,
                json!({"grant":grant,"revision":revision}),
            ));
        }
        Change::Policy {
            actor,
            action,
            target,
            rule,
            ..
        } if rule == "deny" => {
            restriction = Some((
                Restriction::administer(db, h)?,
                json!({"actor":actor,"action":action,"target":target,"rule":rule}),
            ));
        }
        Change::Grant {
            parent: Some(parent),
            action,
            target,
            ..
        } => {
            let g = grant(db, parent)?;
            ensure!(
                g.subject == issuer && g.delegable && g.represented.is_none(),
                "issuer_denied"
            );
            ensure!(
                action == &g.action && covers(&g.target, target),
                "scope_escalation"
            );
            authorize(db, h, action, target)?;
        }
        _ => {
            authorize(db, h, "administer", "*")?;
        }
    }
    let mut response = json!({"revision":rev});
    match c {
        Change::Reconcile { command } => {
            restriction::reconcile(db, h, &command)?;
            response["reconciled"] = command.into();
        }
        Change::Team(team) => {
            response["organization"] = team.apply(db, h)?.into();
        }
        Change::Actor { actor, kind, roles } => {
            ensure!(
                wire::id(&actor)
                    && matches!(kind.as_str(), "human" | "agent" | "organization")
                    && (1..=3).contains(&roles.len())
                    && !exists(db, &actor)?,
                "invalid_actor"
            );
            db.execute("INSERT INTO actors VALUES(?,?,NULL)", params![actor, kind])?;
            for role in roles {
                ensure!(
                    matches!(role.as_str(), "researcher" | "evaluator" | "administrator"),
                    "invalid_role"
                );
                db.execute("INSERT INTO actor_roles VALUES(?,?)", params![actor, role])?;
            }
            response["actor"] = actor.into();
        }
        Change::Grant {
            subject,
            action,
            target,
            expires,
            delegable,
            parent,
        } => {
            scope(&action, &target)?;
            ensure!(action != "backup", "owner_only_backup");
            ensure!(
                subject != "local" && subject != issuer && eligible(db, &subject, &action)?,
                "role_or_cycle_denied"
            );
            ensure!(expires > now()?, "expired_grant");
            if let Some(ref k) = parent {
                let mut p = PathEvidence::default();
                let s = Scope {
                    actor: issuer,
                    action: &action,
                    target: &target,
                    at: now()?,
                };
                ensure!(
                    path(db, &s, k, &mut p)? && p.grants.len() < 16,
                    "parent_unavailable"
                );
                ensure!(p.expires.is_none_or(|t| expires <= t), "expiry_escalation");
                for (ancestor, _) in &p.grants {
                    ensure!(grant(db, ancestor)?.subject != subject, "delegation_cycle");
                }
                h.access(
                    &json!({"actor":issuer,"action":"delegate","time":s.at,"allowed":true,
                    "subject":subject,"delegated_action":action,"target":target,"parent":k,
                    "authority":p,"expires":expires,"delegable":delegable}),
                )?;
            }
            db.execute(
                "INSERT INTO grants VALUES(?,?,?,?,?,?,?,?,?,NULL)",
                params![
                    key, rev, issuer, subject, action, target, expires, delegable, parent
                ],
            )?;
            response["grant"] = key.into();
        }
        Change::Represent {
            actor,
            action,
            target,
            expires,
        } => {
            ensure!(
                actor != "local" && exists(db, &actor)? && expires > now()?,
                "invalid_representation"
            );
            if action == "*" {
                ensure!(target == "*", "invalid_target");
            } else {
                scope(&action, &target)?;
            }
            db.execute(
                "INSERT INTO grants VALUES(?,?,'local','local',?,?,?,0,NULL,?)",
                params![key, rev, action, target, expires, actor],
            )?;
            response["grant"] = key.into();
        }
        Change::Revoke {
            grant: key,
            revision,
        } => {
            let g = grant(db, &key)?;
            ensure!(
                g.revision == revision && !g.revoked && g.revision != 1,
                "stale_or_protected_grant"
            );
            db.execute(
                "INSERT INTO revocations VALUES(?,?,?)",
                params![key, rev, issuer],
            )?;
            response["revoked"] = key.into();
        }
        Change::Policy {
            actor,
            action,
            target,
            rule,
            bound,
        } => {
            scope(&action, &target)?;
            ensure!(actor == "*" || exists(db, &actor)?, "unknown_actor");
            if rule == "allow" {
                restriction::require_reconciled_policy(db, &actor, &action, &target)?;
            }
            match rule.as_str() {
                "allow" | "deny" => ensure!(bound.is_none(), "unexpected_bound"),
                "live_revocation" => ensure!(
                    bound.is_some_and(|x| (0..=86_400_000).contains(&x)),
                    "invalid_delay_ms"
                ),
                "retention_limit" => ensure!(
                    matches!(action.as_str(), "export" | "backup") && bound.is_some_and(|x| x > 0),
                    "invalid_retention_seconds"
                ),
                "managed_key" => ensure!(
                    matches!(action.as_str(), "export" | "backup") && bound.is_none(),
                    "invalid_key_policy"
                ),
                _ => bail!("invalid_rule"),
            }
            db.execute(
                "INSERT INTO policies VALUES(?,?,?,?,?,?)",
                params![rev, actor, action, target, rule, bound],
            )?;
            response["rule"] = rule.into();
        }
    }
    let review = assignment::reassess(db, h, restriction.is_some())?;
    response["reassessed"] = review.count.into();
    crate::organization::restrict(db)?;
    if let Some((verified, scope)) = restriction {
        let effect = json!({"fenced":review.fenced,"incomplete":review.incomplete});
        response["restriction"] =
            verified.finish(h, cmd, scope, effect, !review.incomplete.is_empty())?;
    }
    Ok(response)
}
fn apply(store: &mut Store, file: &Path, cmd: String) -> Result<Value> {
    ensure!(crate::record::valid_id(&cmd), "invalid command id");
    let input: Value = wire::decode(&crate::evidence::bytes(file)?)?;
    let h = &store.history;
    let sha = wire::hash(&wire::commands::canonical(
        &json!({"actor":h.actor(),"command":cmd,"change":input}),
    )?);
    let tx = store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if let Some((fingerprint, data)) = tx
        .query_row(
            "SELECT fingerprint,response FROM authority_changes WHERE caller=? AND command=?",
            params![h.owner(), cmd],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)),
        )
        .optional()?
    {
        ensure!(fingerprint == sha, "command_conflict");
        let change: Change = serde_json::from_value(input).context("invalid_change")?;
        if let Change::Grant {
            action,
            target,
            parent: Some(_),
            ..
        } = change
        {
            authorize(&tx, h, &action, &target)?;
        } else {
            authorize(&tx, h, "administer", "*")?;
        }
        return Ok(wire::decode(&data)?);
    }
    ensure!(
        !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM receipts WHERE caller=? AND command=?)",
            params![h.owner(), cmd],
            |r| r.get::<_, bool>(0)
        )?,
        "command_conflict"
    );
    let change: Change =
        serde_json::from_value(input).map_err(|_| anyhow::anyhow!("invalid_change"))?;
    let mut response = changes(&tx, h, change, &cmd)?;
    response["command_id"] = cmd.clone().into();
    response["issuer"] = h.actor().into();
    tx.execute(
        "INSERT INTO authority_changes VALUES(?,?,?,?,?,?)",
        params![
            h.next_revision(),
            h.owner(),
            h.actor(),
            cmd,
            sha,
            serde_json::to_vec(&response)?
        ],
    )?;
    store
        .history
        .commit(tx, &format!("governance.apply {cmd} {sha}"))?;
    Ok(response)
}
fn list(db: &Connection) -> Result<Value> {
    let mut result = json!({});
    for (name, sql) in [
        (
            "actors",
            "SELECT json_object('actor',id,'kind',kind,'roles',json((SELECT json_group_array(role) FROM actor_roles WHERE actor=id))) FROM actors ORDER BY id",
        ),
        (
            "grants",
            "SELECT json_object('grant',id,'revision',g.revision,'subject',subject,'issuer',g.issuer,'action',action,'target',target,'represented',represented,'delegable',delegable,'expires',expires,'parent',parent,'revoked_at_revision',v.revision) FROM grants g LEFT JOIN revocations v ON grant_id=id ORDER BY g.rowid",
        ),
        (
            "policies",
            "SELECT json_object('revision',revision,'actor',actor,'action',action,'target',target,'rule',rule,'bound',bound) FROM policies ORDER BY revision",
        ),
    ] {
        let mut stmt = db.prepare(sql)?;
        let mut rows = stmt.query([])?;
        let mut values = vec![];
        while let Some(row) = rows.next()? {
            values.push(serde_json::from_str::<Value>(&row.get::<_, String>(0)?)?);
        }
        result[name] = values.into();
    }
    Ok(result)
}
impl Cli {
    pub fn run(
        self,
        home: &Path,
        actor: Option<&str>,
        session: &mut crate::storage::Session,
    ) -> Result<Value> {
        let store = session.open(actor, || match self {
            Self::Init => Store::for_write(home, actor.is_none()),
            Self::Apply { .. } | Self::Check { .. } => Store::for_write(home, false),
            _ => Store::catalog(home),
        })?;
        if let Self::Apply { file, command_id } = self {
            let cmd = command_id.unwrap_or_else(id);
            if store.runtime.is_none() {
                eprintln!("command_id {cmd}");
            }
            let outcome = apply(store, &file, cmd);
            if let Err(error) = &outcome
                && !error.to_string().starts_with("outcome_unknown")
            {
                denial(&store.history, "governance.apply", "change_rejected")?;
            }
            return outcome;
        }
        if let Self::Check { file } = self {
            return assignment::check(store, &file);
        }
        store.permit("administer", "*")?;
        match self {
            Self::Init => Ok(
                json!({"actor":"local","principal":store.history.owner(),"checkpoint":store.history.status()}),
            ),
            Self::List => list(&store.db),
            Self::Team { organization } => crate::organization::show(&store.db, &organization),
            Self::Provenance { run } => {
                store.permit("read", &store.run_scope(&run)?)?;
                crate::organization::proof::report(store, &run)
            }
            Self::Audit { actor } => {
                let mut entries = vec![];
                // Link checks only to effects recorded by the corresponding
                // transaction. A read, replay or rollback creates no such link.
                let mut links = std::collections::BTreeMap::new();
                let mut stmt=store.db.prepare("SELECT h.seq, j.value,json_extract(CAST(h.entry AS TEXT),'$.decision') FROM history h,json_each(CAST(h.entry AS TEXT),'$.checks') j")?;
                let mut rows = stmt.query([])?;
                while let Some(row) = rows.next()? {
                    let sequence = row.get::<_, i64>(0)?.to_string();
                    let decision: String = row.get(2)?;
                    links.insert(
                        row.get::<_, String>(1)?,
                        json!({"sequence":sequence,"decision":decision}),
                    );
                }
                for sha in store.history.access_ids()? {
                    let log = store.history.read_access(&sha)?;
                    if actor
                        .as_ref()
                        .is_none_or(|a| log["decision"]["actor"] == *a)
                    {
                        entries
                            .push(json!({"digest":sha,"record":log,"transaction":links.get(&sha)}));
                    }
                }
                let pending = restriction::outstanding(&store.db, actor.as_deref())?;
                Ok(json!({"access":entries,"pending_restrictions":pending}))
            }
            Self::Affected {
                grant,
                revision,
                policy,
            } => assignment::affected(store, grant, revision, policy),
            _ => unreachable!(),
        }
    }
}

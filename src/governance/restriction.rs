//! Only verified reductions of authority may outlive a failed access write.
//! Keep the effect in the original, history-bound command receipt. A later
//! reconciliation has its own receipt and cannot edit or replay the original.
use super::*;

// Only the controller can attribute a stop. Use the committed command,
// never the actor currently polling the supervisor or a later policy.
// Search only post-activation history. Cancellation decisions have the
// form "<schema> <32-character command ID> <fingerprint>", so both
// receipt lookups can use their primary keys.
pub(crate) fn stop_evidence(
    db: &Connection,
    operation: &str,
    activated: i64,
) -> Result<Option<Value>> {
    let raw: Option<String> = db.query_row(
        "WITH subject AS (
            SELECT o.assignment,a.experiment,v.id AS evaluation
            FROM operations o JOIN activities a ON a.id=o.activity
            LEFT JOIN evaluations v ON v.activity=a.id WHERE o.id=?1
        ), commands AS (
            SELECT seq,json_extract(CAST(entry AS TEXT),'$.caller') AS caller,
                json_extract(CAST(entry AS TEXT),'$.decision') AS decision
            FROM history WHERE seq>?2
        ), effects AS (
            SELECT json_extract(CAST(c.response AS TEXT),'$.restriction') AS detail
            FROM authority_changes c, subject s
            WHERE c.revision>?2 AND EXISTS (
                SELECT 1 FROM json_each(CAST(c.response AS TEXT),'$.restriction.enforcement.fenced')
                WHERE value=s.assignment)
            UNION ALL
            SELECT json_extract(CAST(r.response AS TEXT),'$.restriction')
            FROM commands h CROSS JOIN receipts r CROSS JOIN subject s
            WHERE (h.decision GLOB 'experiment.cancel/1 *' OR h.decision GLOB 'evaluation.cancel/1 *')
              AND r.caller=h.caller AND r.command=substr(h.decision,instr(h.decision,' ')+1,32)
              AND json_extract(CAST(r.response AS TEXT),'$.restriction.revision')=h.seq
              AND json_extract(CAST(r.response AS TEXT),'$.restriction.scope.experiment')=s.experiment
              AND (json_extract(CAST(r.response AS TEXT),'$.restriction.scope.evaluation') IS NULL
                OR json_extract(CAST(r.response AS TEXT),'$.restriction.scope.evaluation')=s.evaluation)
        )
        SELECT detail FROM effects WHERE json_extract(detail,'$.revision')>?2
        ORDER BY json_extract(detail,'$.revision') LIMIT 1",
        params![operation,activated], |r| r.get(0)).optional()?;
    raw.map(|raw| {
        let r: Value = wire::decode(raw.as_bytes())?;
        Ok(
            json!({"command_id":r["command_id"],"initiator":r["initiator"],
            "scope":r["scope"],"revision":r["revision"]}),
        )
    })
    .transpose()
}

pub(crate) struct Restriction<'a>(Check<'a>);

impl<'a> Restriction<'a> {
    pub(crate) fn cancel(db: &Connection, h: &'a History, experiment: &'a str) -> Result<Self> {
        Self::verify(db, h, "cancel", experiment)
    }

    pub(super) fn administer(db: &Connection, h: &'a History) -> Result<Self> {
        Self::verify(db, h, "administer", "*")
    }

    fn verify(db: &Connection, h: &'a History, action: &'a str, target: &'a str) -> Result<Self> {
        h.check_session(db)?;
        let check = evaluate(db, h, h.actor(), action, target, Value::Null, None)?;
        if let Some(reason) = check.denied {
            check.record(h)?.context("access_audit_unavailable")?;
            bail!(reason)
        }
        Ok(Self(check))
    }

    pub(crate) fn finish(
        mut self,
        h: &History,
        command: &str,
        scope: Value,
        effect: Value,
        incomplete: bool,
    ) -> Result<Value> {
        let mut result = json!({"command_id":command,"initiator":h.actor(),"revision":h.next_revision(),
            "scope":scope,"enforcement":effect,"stop_verified":false});
        self.0.context = result.clone();
        let recorded = self.0.record(h)?.is_some();
        result["recording"] = json!(if recorded && !incomplete {
            "recorded"
        } else {
            "pending"
        });
        Ok(result)
    }
}

// An outstanding revocation covers the original subject and any narrower
// delegations, including representations. Check this on fresh admission,
// even if a replacement grant would now satisfy the ordinary resolver.
pub(super) fn pending(db: &Connection, s: &Scope<'_>) -> Result<bool> {
    // Bootstrap grants cannot be revoked. The custodian must still be
    // able to inspect, contain and reconcile under its own permissions.
    if s.actor == "local" {
        return Ok(false);
    }
    // A requested wildcard delegation also covers every narrower target.
    Ok(db
        .prepare_cached(
            "WITH RECURSIVE pending AS (
            SELECT grant_id FROM revocations JOIN authority_changes c USING(revision)
            WHERE json_extract(CAST(response AS TEXT),'$.restriction.recording')='pending'
            AND NOT EXISTS (SELECT 1 FROM authority_changes r WHERE r.revision>c.revision
                AND json_extract(CAST(r.response AS TEXT),'$.reconciled')=c.command)
        ), suspended(id) AS (
            SELECT grant_id FROM pending
            UNION SELECT g.id FROM grants g JOIN suspended s ON g.parent=s.id
        )
        SELECT EXISTS(
            SELECT 1 FROM grants JOIN suspended USING(id) WHERE coalesce(represented,subject)=?1
                AND (?2='*' OR action IN ('*',?2))
                AND (?3='*' OR target IN ('*',?3)))",
        )?
        .query_row(params![s.actor, s.action, s.target], |r| r.get(0))?)
}

// A later allow must not silently discharge a pending deny. Keeping the
// deny in force also protects represented subjects and delegated paths.
pub(super) fn require_reconciled_policy(
    db: &Connection,
    actor: &str,
    action: &str,
    target: &str,
) -> Result<()> {
    let pending: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM policies p JOIN authority_changes c USING(revision)
         WHERE p.actor=? AND p.action=? AND p.target=? AND p.rule='deny'
         AND json_extract(CAST(response AS TEXT),'$.restriction.recording')='pending'
         AND NOT EXISTS(SELECT 1 FROM authority_changes r
             WHERE json_extract(CAST(r.response AS TEXT),'$.reconciled')=c.command))",
        params![actor, action, target],
        |r| r.get(0),
    )?;
    ensure!(!pending, "restriction_pending");
    Ok(())
}

pub(super) fn outstanding(db: &Connection, actor: Option<&str>) -> Result<Vec<Value>> {
    let mut stmt = db.prepare(
        "SELECT json_extract(CAST(response AS TEXT),'$.restriction') AS detail FROM (
            SELECT response, command FROM authority_changes
            UNION ALL SELECT response, command FROM receipts) c
         WHERE json_extract(CAST(response AS TEXT),'$.restriction.recording')='pending'
         AND (?1 IS NULL OR json_extract(detail,'$.initiator')=?1)
         AND NOT EXISTS(SELECT 1 FROM authority_changes r
             WHERE json_extract(CAST(r.response AS TEXT),'$.reconciled')=c.command)
         ORDER BY json_extract(detail,'$.revision')",
    )?;
    stmt.query_map([actor], |r| r.get::<_, String>(0))?
        .map(|row| Ok(wire::decode(row?.as_bytes())?))
        .collect()
}

pub(super) fn reconcile(db: &Connection, h: &History, command: &str) -> Result<()> {
    let original = outstanding(db, None)?
        .into_iter()
        .find(|r| r["command_id"] == command)
        .context("restriction_not_pending")?;
    let scope = &original["scope"];
    let revision = original["revision"]
        .as_i64()
        .context("restriction revision")?;
    let retained: bool = if let Some(grant) = scope["grant"].as_str() {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM revocations WHERE grant_id=? AND revision=?)",
            params![grant, revision],
            |r| r.get(0),
        )?
    } else if let Some(e) = scope["experiment"].as_str() {
        if let Some(v) = scope["evaluation"].as_str() {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM evaluations v JOIN activities a ON a.id=v.activity
                WHERE v.experiment=? AND v.id=? AND a.state IN ('cancelled','failed','timed_out'))",
                params![e, v],
                |r| r.get(0),
            )?
        } else {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM experiments WHERE id=? AND state='cancelled')",
                [e],
                |r| r.get(0),
            )?
        }
    } else {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM policies WHERE revision=? AND rule='deny')",
            [revision],
            |r| r.get(0),
        )?
    };
    ensure!(retained, "restriction_mismatch");
    if let Some(fenced) = original["enforcement"]["fenced"].as_array() {
        for assignment in fenced {
            ensure!(db.query_row(
                "SELECT state IN ('closing','closed') OR (state='issued' AND reason='authority_lost')
                 FROM assignments WHERE id=?", [assignment.as_str().context("assignment")?],
                |r| r.get::<_,bool>(0))?, "restriction_mismatch");
        }
    }
    h.access(
        &json!({"actor":h.actor(),"action":"restriction.reconcile","time":now()?,
        "allowed":true,"context":original}),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply_as(store: &mut Store, actor: Option<&str>, change: Value) -> Result<Value> {
        let root = store.root.clone();
        let file = root.join("change.json");
        std::fs::write(&file, serde_json::to_vec(&change)?)?;
        Cli::Apply {
            file,
            command_id: None,
        }
        .run(
            &root,
            actor,
            &mut crate::storage::Session {
                resident: Some(store),
                local: None,
            },
        )
    }

    fn apply(store: &mut Store, change: Value) -> Result<Value> {
        apply_as(store, None, change)
    }

    fn revoke_pending(store: &mut Store, grant: &Value) -> Result<Value> {
        let access = store.history.guard().join("access");
        let saved = store.root.join("saved");
        std::fs::rename(&access, &saved)?;
        let receipt = apply(
            store,
            json!({"schema":"grant.revoke/1","grant":grant["grant"],
            "revision":grant["revision"]}),
        )?;
        std::fs::rename(saved, access)?;
        assert_eq!(receipt["restriction"]["recording"], "pending");
        Ok(json!({"schema":"restriction.reconcile/1","command":receipt["command_id"]}))
    }

    #[test]
    fn pending_read_blocks_overlapping_delegation_only() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path(), true)?;
        let expires = now()? + 3600;
        for actor in ["lead", "member"] {
            apply(
                &mut store,
                json!({"schema":"actor.create/1","actor":actor,
                "kind":"human","roles":["researcher"]}),
            )?;
            apply(
                &mut store,
                json!({"schema":"representation.issue/1","actor":actor,
                "action":"*","target":"*","expires":expires}),
            )?;
        }
        let (affected, other) = (id(), id());
        let grant = |target: &str| {
            json!({"schema":"grant.issue/1","subject":"lead",
            "action":"read","target":target,"delegable":true,"expires":expires})
        };
        let original = apply(&mut store, grant(&affected))?;
        apply(
            &mut store,
            json!({"schema":"grant.issue/1","subject":"lead",
            "action":"cancel","target":affected,"expires":expires}),
        )?;
        let reconcile = revoke_pending(&mut store, &original)?;
        let replacement = apply(&mut store, grant("*"))?;
        let delegate = |target: &str| {
            json!({"schema":"grant.issue/1","subject":"member",
            "action":"read","target":target,"parent":replacement["grant"],"expires":expires})
        };
        drop(store);
        let mut store = Store::open(dir.path(), true)?.acting(Some("lead"))?;
        assert_eq!(
            store.permit("read", &affected).err().unwrap().to_string(),
            "restriction_pending"
        );
        store.permit("read", &other)?;
        Restriction::cancel(&store.db, &store.history, &affected)?;
        for scope in [&affected[..], "*"] {
            assert_eq!(
                apply_as(&mut store, Some("lead"), delegate(scope))
                    .unwrap_err()
                    .to_string(),
                "restriction_pending"
            );
        }
        apply_as(&mut store, Some("lead"), delegate(&other))?;
        store.history.represent("member")?;
        store.permit("read", &other)?;
        assert!(store.permit("read", &affected).is_err());
        apply(&mut store, reconcile)?;
        apply_as(&mut store, Some("lead"), delegate("*"))?;
        store.history.represent("member")?;
        store.permit("read", &affected)?;
        Ok(())
    }

    #[test]
    fn pending_representation_blocks_fresh_actions_but_not_custodian_recovery() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path(), true)?;
        let expires = now()? + 3600;
        apply(
            &mut store,
            json!({"schema":"actor.create/1","actor":"worker",
            "kind":"human","roles":["researcher"]}),
        )?;
        let representation = json!({"schema":"representation.issue/1","actor":"worker",
            "action":"*","target":"*","expires":expires});
        let original = apply(&mut store, representation.clone())?;
        for action in ["start", "cancel"] {
            apply(
                &mut store,
                json!({"schema":"grant.issue/1","subject":"worker",
                "action":action,"target":"*","expires":expires}),
            )?;
        }
        let reconcile = revoke_pending(&mut store, &original)?;
        apply(&mut store, representation)?;
        let experiment = id();
        store.history.represent("worker")?;
        assert_eq!(
            store.permit("start", "*").err().unwrap().to_string(),
            "restriction_pending"
        );
        assert_eq!(
            Restriction::cancel(&store.db, &store.history, &experiment)
                .err()
                .unwrap()
                .to_string(),
            "restriction_pending"
        );
        store.history.represent("local")?;
        store.permit("integrity", "*")?;
        Restriction::cancel(&store.db, &store.history, &experiment)?;
        apply(&mut store, reconcile)?;
        store.history.represent("worker")?;
        store.permit("start", "*")?;
        Restriction::cancel(&store.db, &store.history, &experiment)?;
        Ok(())
    }

    #[test]
    fn a_pending_deny_survives_reopen_and_cannot_be_relaxed() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path(), true)?;
        let policy = |rule: &str| json!({"schema":"policy.set/1","actor":"local","action":"execute","target":"*","rule":rule});
        let access = store.history.guard().join("access");
        let saved = dir.path().join("saved");
        std::fs::rename(&access, &saved)?;
        let receipt = apply(&mut store, policy("deny"))?;
        assert_eq!(receipt["restriction"]["recording"], "pending");
        std::fs::rename(saved, access)?;
        drop(store);
        let mut store = Store::open(dir.path(), true)?;
        assert_eq!(
            apply(&mut store, policy("allow")).unwrap_err().to_string(),
            "restriction_pending"
        );
        apply(
            &mut store,
            json!({"schema":"restriction.reconcile/1","command":receipt["command_id"]}),
        )?;
        assert!(store.permit("execute", "*").is_err());
        apply(&mut store, policy("allow"))?;
        store.permit("execute", "*")?;
        Ok(())
    }
}

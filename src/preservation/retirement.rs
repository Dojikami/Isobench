//! Human-attended retirement gate. Grants no VM or service authority.
use super::*;
use crate::governance;
use std::path::PathBuf;

fn rejection(state: &str, reason: Option<&str>) -> Result<&'static str> {
    Ok(match (state, reason) {
        ("cancelled", _) => "cancelled",
        ("failed", Some("publication_failed")) => "publication_conflict",
        ("failed", Some("restricted")) => "restricted",
        ("failed" | "timed_out", _) => "execution_failed",
        _ => anyhow::bail!("disposal requires a rejected handoff"),
    })
}

// Called under the experiment writer before applying a cessation report.
// A later assessment may have appended events to the authorized record.
pub(crate) fn disposition(
    store: &Store,
    r: &Record,
    op: &str,
    instance: &str,
) -> Result<Option<String>> {
    ensure!(
        r.definition.controller == crate::build()?,
        "original_controller_required"
    );
    let (start_op, _, bound) = start(r)?;
    ensure!(
        start_op == op && bound == Some(instance),
        "environment_instance_mismatch"
    );
    let Some(mut permit) = crate::experiment::query::rows(
        &store.db,
        "SELECT 'retirement/1' AS schema,t.* FROM retirement_authorizations t WHERE run=?",
        &r.run,
    )?
    .pop() else {
        return Ok(None);
    };
    let authorization = permit
        .as_object_mut()
        .unwrap()
        .remove("authorization")
        .unwrap();
    ensure!(
        permit["operation"] == op
            && permit["instance_sha"] == instance
            && permit["run"] == r.run
            && authorization == digest(&permit)?,
        "retirement_mismatch"
    );
    let (state, reason): (String, Option<String>) = store.db.query_row(
        "SELECT a.state,a.reason FROM activities a JOIN operations o ON a.id=o.activity
         WHERE o.id=? AND o.run=? AND o.action='execute'",
        params![op, r.run],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if permit["decision"] == "verified_export" {
        let (capture, _) = sealed(r)?.context("missing publication")?;
        ensure!(
            state == "completed"
                && permit["receipt"] == capture.receipt()?
                && permit["destination_sha"]
                    .as_str()
                    .is_some_and(crate::catalog::sha),
            "retirement_mismatch"
        );
        verify(store, r)?;
    } else {
        ensure!(
            permit["decision"] == "rejected_disposal"
                && permit["reason"] == rejection(&state, reason.as_deref())?,
            "retirement_mismatch"
        );
    }
    let mut prefix = r.clone();
    while prefix.log.len() >= 2 {
        if permit["record_sha"] == digest(&prefix)? && !prefix.verify()?.running() {
            return Ok(Some(digest(&permit)?));
        }
        prefix.log.pop();
    }
    anyhow::bail!("retirement_mismatch")
}

#[derive(clap::Args, Serialize, Deserialize)]
pub struct Retirement {
    run: String,
    #[arg(long)]
    instance_sha: String,
    /// Verify a protected sibling copy. For pending workspace confirmation,
    /// the local custodian uses retirement-<run> to create and verify it here.
    #[arg(long, required_unless_present = "reject", conflicts_with = "reject")]
    pub export: Option<PathBuf>,
    /// Document disposal of a failed, cancelled or rejected handoff.
    #[arg(long,value_parser=["execution_failed","cancelled","restricted","publication_conflict"])]
    reject: Option<String>,
}
impl Retirement {
    pub fn authorize(self, store: &mut Store) -> Result<Value> {
        let target = store.run_scope(&self.run)?;
        store.permit("read", &target)?;
        store.permit("administer", &target)?;
        let r = store.load(&self.run)?;
        ensure!(
            !r.verify()?.running() && !store.running(&r.run),
            "execution active"
        );
        let (op, _, instance) = start(&r)?;
        ensure!(
            instance == Some(self.instance_sha.as_str()),
            "environment_instance_mismatch"
        );
        ensure!(
            r.definition.controller == crate::build()?,
            "original_controller_required"
        );
        ensure!(!store.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM effect_evidence WHERE operation=? AND slot_available=0)",
            [op], |row| row.get::<_,bool>(0))?, "cessation_without_authorization");
        let (state, reason): (String, Option<String>) = store.db.query_row(
            "SELECT a.state,a.reason FROM operations o JOIN activities a ON a.id=o.activity
             JOIN admissions d ON d.operation=o.id WHERE o.id=? AND o.run=? AND d.instance_sha=?
             AND o.action='execute' AND d.delivery='finished'",
            params![op, r.run, self.instance_sha],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let record = digest(&r)?;
        let (decision, receipt, destination) = match (self.export, self.reject.as_deref()) {
            (Some(dir), None) => {
                ensure!(state == "completed", "verified publication required");
                let pending = store.permit_retirement_copy(&target, &dir, &r.run)?;
                let (c, b) = sealed(&r)?.context("missing publication")?;
                verify(store, &r)?;
                if pending {
                    ensure!(
                        r.definition.pins.session_sha.is_some(),
                        "confirmation_pending"
                    );
                    permit_record(store, &r)?;
                    crate::experiment::execution::exportable(store, &r.run)?;
                    // Replays must verify the original evidence, never repair it.
                    let authorized = store.db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM retirement_authorizations WHERE run=?)",
                        [&r.run],
                        |row| row.get::<_, bool>(0),
                    )?;
                    if !authorized && !dir.try_exists()? {
                        parents(&dir)?;
                        directory(&std::path::absolute(&dir)?, true)?;
                        export(&dir, &r)?;
                    }
                }
                files::verify(&dir, c, &b, &r, true).context("unverified export")?;
                (
                    "verified_export",
                    Some(c.receipt()?),
                    Some(hash(
                        std::path::absolute(dir)?
                            .to_str()
                            .context("invalid export")?
                            .as_bytes(),
                    )),
                )
            }
            (None, Some(reject)) => {
                let expected = rejection(&state, reason.as_deref())?;
                ensure!(reject == expected, "incorrect rejection reason");
                ("rejected_disposal", None, None)
            }
            _ => anyhow::bail!("missing retirement evidence"),
        };
        let mut result = json!({"schema":"retirement/1","run":r.run,"operation":op,"instance_sha":self.instance_sha,
            "actor":store.history.actor(),"decision":decision,"reason":self.reject,"record_sha":record,
            "receipt":receipt,"destination_sha":destination});
        let authorization = digest(&result)?;
        result["authorization"] = json!(authorization);
        let tx = store
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let inserted = tx.execute(
            "INSERT INTO retirement_authorizations VALUES(?,?,?,?,?,?,?,?,?,?)
            ON CONFLICT(run) DO NOTHING",
            params![
                r.run,
                op,
                self.instance_sha,
                store.history.actor(),
                decision,
                self.reject,
                record,
                receipt,
                destination,
                authorization
            ],
        )?;
        if inserted == 0 {
            ensure!(
                tx.query_row(
                    "SELECT authorization=? FROM retirement_authorizations WHERE run=?",
                    params![authorization, r.run],
                    |row| row.get::<_, bool>(0)
                )?,
                "retirement decision changed"
            );
        } else {
            governance::decide(
                &tx,
                &store.history,
                store.history.actor(),
                "administer",
                &target,
                json!({"retirement":authorization}),
            )?
            .require()?;
            store.history.commit(tx, "retirement.authorized")?;
        }
        Ok(result)
    }
}

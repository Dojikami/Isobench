//! Human-attended retirement gate. Grants no VM or service authority.
use super::*;
use crate::governance;
use std::path::PathBuf;

#[derive(clap::Args, Serialize, Deserialize)]
pub struct Retirement {
    run: String,
    #[arg(long)]
    instance_sha: String,
    /// Reverify this protected sibling copy against the current controller record.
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
            instance == Some(self.instance_sha.as_str())
                && r.definition.controller == crate::build()?,
            "environment_instance_mismatch"
        );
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
                store.permit_copy("export", &target, &dir)?;
                let (c, b) = sealed(&r)?.context("missing publication")?;
                verify(store, &r)?;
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
                let expected = match (state.as_str(), reason.as_deref()) {
                    ("cancelled", _) => "cancelled",
                    ("failed", Some("publication_failed")) => "publication_conflict",
                    ("failed", Some("restricted")) => "restricted",
                    ("failed" | "timed_out", _) => "execution_failed",
                    _ => anyhow::bail!("disposal requires a rejected handoff"),
                };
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

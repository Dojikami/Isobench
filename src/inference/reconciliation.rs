//! Status is an observation by the pinned adapter. Command callers cannot
//! provide a status, a replacement adapter or a release decision.
use super::*;
use rusqlite::OptionalExtension;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Usage {
    prompt_tokens: u32,
    completion_tokens: u32,
    response_sha: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    schema: String,
    operation: String,
    offer_sha: String,
    parameters_sha: String,
    model: String,
    source_sha: String,
    provider_id: Option<String>,
    terminal: String,
    slot_available: bool,
    usage: Option<Usage>,
}

pub struct Evidence {
    report: Report,
    digest: String,
    revision: i64,
    finish: Option<String>,
    elapsed_us: Option<i64>,
}

pub fn reconcile(store: &Store, e: &str, op: &str, install: &Installation) -> Result<Evidence> {
    // The writer excludes new launches. A concurrent supervisor awaiting
    // its cancelled client must finish cleanup before we inspect status.
    let _guard = supervisor_lock(store)?;
    let (run, offer, parameters, revision, adapter, limit) = store
        .db
        .query_row(
            "SELECT o.run,c.offer_sha,c.parameters_sha,a.revision,c.adapter_sha,c.max_tokens
             FROM inference_calls c JOIN operations o ON c.operation=o.id
             JOIN assignments a ON a.id=o.assignment JOIN activities t ON t.id=a.activity
             WHERE c.experiment=? AND t.experiment=c.experiment AND o.id=?
             AND a.state='closing' AND a.ownership=1 AND o.reconciliation='unresolved'
             AND c.offer_sha IS NOT NULL AND c.allocation<>'reserved'",
            params![e, op],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, u32>(5)?,
                ))
            },
        )
        .optional()?
        .context("reconciliation_unavailable")?;
    let record = store.load(&run)?;
    let pin = record
        .definition
        .pins
        .inference
        .as_ref()
        .context("missing binding")?;
    ensure!(
        record.definition.pins == install.pins && adapter == pin.adapter_sha,
        "installation_changed"
    );
    let value = status(install, pin, op, &offer)?;
    ensure!(
        value != json!({"schema":"chat.unknown/1","offer_sha":offer}),
        "inference_evidence_unavailable"
    );
    let digest = digest(&value)?;
    if value["schema"] == "chat.effect/1" {
        let r: Report = serde_json::from_value(value)?;
        let valid = match r.terminal.as_str() {
            "prevented" => r.provider_id.is_none() && r.usage.is_none(),
            "completed" | "failed" | "cancelled" => r.provider_id.as_deref().is_some_and(wire::id),
            _ => false,
        };
        ensure!(
            valid
                && r.schema == "chat.effect/1"
                && r.operation == op
                && r.offer_sha == offer
                && r.parameters_sha == parameters
                && r.model == pin.model
                && crate::catalog::sha(&r.source_sha)
                && r.usage.as_ref().is_none_or(
                    |u| u.completion_tokens <= limit && crate::catalog::sha(&u.response_sha)
                ),
            "invalid adapter evidence"
        );
        return Ok(Evidence {
            report: r,
            digest,
            revision,
            finish: None,
            elapsed_us: None,
        });
    }
    // A complete synchronous reply proves the end of this single call
    // and its usage. Do not attach the late text as a method submission.
    let o = checked_reply(&record, op, &offer, &parameters, value)?.observation;
    Ok(Evidence {
        digest,
        revision,
        finish: Some(o.finish),
        elapsed_us: Some(o.elapsed_us.try_into()?),
        report: Report {
            schema: o.schema,
            operation: o.operation,
            offer_sha: o.offer_sha,
            parameters_sha: o.parameters_sha,
            model: o.model,
            provider_id: Some(o.provider_id),
            source_sha: o.response_sha.clone(),
            terminal: "completed".into(),
            slot_available: true,
            usage: Some(Usage {
                prompt_tokens: o.prompt_tokens,
                completion_tokens: o.completion_tokens,
                response_sha: o.response_sha,
            }),
        },
    })
}

impl Evidence {
    pub fn apply(self, tx: &Connection, e: &str, op: &str, command: &str) -> Result<(Value, bool)> {
        let r = self.report;
        let same = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM inference_evidence WHERE operation=? AND report_sha=?)",
            params![op, self.digest],
            |row| row.get::<_, bool>(0),
        )?;
        let state = if r.terminal == "prevented" {
            "cancelled"
        } else {
            r.terminal.as_str()
        };
        let settlement = match (&r.usage, r.terminal.as_str()) {
            (Some(_), _) => Some("consumed"),
            (None, "prevented") => Some("returned"),
            _ => None,
        };
        // A later observation can add a missing fact, never retract or
        // replace an established outcome, provider identity or charge.
        if !same {
            let u = r.usage.as_ref();
            ensure!(tx.execute(
                "UPDATE inference_calls SET
                 provider_id=?1, slot=CASE WHEN ?2 THEN 'released' ELSE slot END,
                 allocation=coalesce(?3,allocation), response_sha=coalesce(?4,response_sha),
                 prompt_tokens=coalesce(?5,prompt_tokens), completion_tokens=coalesce(?6,completion_tokens),
                 finish=coalesce(?7,finish),elapsed_us=coalesce(?8,elapsed_us)
                 WHERE operation=?9 AND experiment=?10 AND offer_sha=?11 AND parameters_sha=?12 AND model=?13
                 AND (provider_id IS NULL OR provider_id=?1)
                 AND (?3 IS NULL OR allocation='unresolved' OR
                    (allocation=?3 AND response_sha IS ?4 AND prompt_tokens IS ?5 AND completion_tokens IS ?6))
                 AND NOT EXISTS(SELECT 1 FROM inference_evidence
                    WHERE (source_sha=?14 AND operation<>?9) OR (operation=?9 AND terminal<>?15))
                 AND NOT EXISTS(SELECT 1 FROM inference_calls c WHERE c.operation<>?9
                    AND c.destination=inference_calls.destination AND c.model=?13
                    AND (c.provider_id=?1 OR c.response_sha=?4))",
                params![r.provider_id,r.slot_available,settlement,u.map(|v|&v.response_sha),
                    u.map(|v|v.prompt_tokens),u.map(|v|v.completion_tokens),self.finish,self.elapsed_us,
                    op,e,r.offer_sha,r.parameters_sha,r.model,r.source_sha,r.terminal])?==1,"inference_evidence_conflict");
            tx.execute(
                "INSERT INTO inference_evidence VALUES(?,?,?,?,?,?,?,?,unixepoch())",
                params![
                    op,
                    self.revision + 1,
                    command,
                    r.terminal,
                    r.source_sha,
                    self.digest,
                    r.slot_available,
                    settlement
                ],
            )?;
        }
        let (slot, allocation): (String, String) = tx.query_row(
            "SELECT slot,allocation FROM inference_calls WHERE experiment=? AND operation=?",
            params![e, op],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let closed = slot == "released" && allocation != "unresolved";
        let resolution = if closed { "resolved" } else { "unresolved" };
        if !same {
            ensure!(tx.execute("UPDATE operations SET state=?,reconciliation=? WHERE id=? AND reconciliation='unresolved'
                AND state IN ('unconfirmed',?)",params![state,resolution,op,state])?==1,"inference_evidence_conflict");
            ensure!(tx.execute("UPDATE assignments SET state=?,revision=revision+1
                WHERE id=(SELECT assignment FROM operations WHERE id=?) AND state='closing' AND revision=?",
                params![if closed {"closed"} else {"closing"},op,self.revision])?==1,"stale assignment");
        }
        Ok((
            json!({"experiment":e,"operation":op,"terminal":r.terminal,"slot":slot,
            "allocation":allocation,"reconciliation":resolution,"report_sha":self.digest}),
            !same,
        ))
    }
}

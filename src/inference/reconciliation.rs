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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolReport {
    schema: String,
    operation: String,
    offer_sha: String,
    parameters_sha: String,
    destination: String,
    source_sha: String,
    terminal: String,
    slot_available: bool,
    settlement: Option<String>,
    result_sha: Option<String>,
    elapsed_us: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Availability {
    schema: String,
    operation: String,
    offer_sha: String,
    parameters_sha: String,
    destination: String,
    source_sha: String,
    available: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cessation {
    schema: String,
    operation: String,
    assignment: String,
    ownership: u32,
    request_sha: String,
    run: String,
    source_sha: String,
    terminal: String,
}
enum Effect {
    Execution(Cessation),
    Available(Availability, bool),
    Chat(Report),
    Tool(ToolReport),
}

pub struct Evidence {
    report: Effect,
    digest: String,
    revision: i64,
    finish: Option<String>,
    elapsed_us: Option<i64>,
}

pub fn reconcile(store: &Store, e: &str, op: &str, profile: &std::path::Path) -> Result<Evidence> {
    // The writer excludes new launches. A concurrent supervisor awaiting
    // its cancelled client must finish cleanup before we inspect status.
    let _guard = supervisor_lock(store)?;
    let parent = store
        .db
        .query_row(
            "SELECT o.run,o.assignment,o.request_sha,a.revision,o.state FROM operations o
        JOIN assignments a ON a.id=o.assignment JOIN activities t ON t.id=a.activity
        JOIN supervisor_checkpoints s ON s.operation=o.id
        WHERE t.experiment=? AND o.id=? AND o.action='execute' AND o.reconciliation='unresolved'
        AND a.state='closing' AND a.ownership=1 AND s.revision IS NOT NULL",
            params![e, op],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?;
    if let Some((run, assignment, request, revision, state)) = parent {
        let record = store.load(&run)?;
        let pins = &record.definition.pins;
        ensure!(
            pins.tool.is_some() && pins.observer_sha.is_some(),
            "execution_evidence_unavailable"
        );
        let mut observer = Installation::status_channel(profile, pins, false)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        observer.send(
            &json!({"schema":"execution.status/1","operation":op,"assignment":assignment,
            "request_sha":request,"run":run,"ownership":1}),
            deadline,
        )?;
        let value = observer.receive(deadline, || Ok(()))?;
        let digest = digest(&value)?;
        let fact: Cessation = serde_json::from_value(value)?;
        ensure!(
            fact.schema == "execution.ceased/1"
                && fact.run == run
                && fact.operation == op
                && fact.assignment == assignment
                && fact.request_sha == request
                && fact.ownership == 1
                && crate::catalog::sha(&fact.source_sha)
                && match state.as_str() {
                    "completed" => fact.terminal == "completed",
                    "unconfirmed" => matches!(fact.terminal.as_str(), "failed" | "cancelled"),
                    _ => false,
                },
            "invalid execution evidence"
        );
        return Ok(Evidence {
            report: Effect::Execution(fact),
            digest,
            revision,
            finish: None,
            elapsed_us: None,
        });
    }
    let (run, offer, parameters, revision, adapter, limit, tool) = store
        .db
        .query_row(
            "SELECT o.run,c.offer_sha,c.parameters_sha,a.revision,c.adapter_sha,c.max_tokens,0
             FROM inference_calls c JOIN operations o ON c.operation=o.id
             JOIN assignments a ON a.id=o.assignment JOIN activities t ON t.id=a.activity
             WHERE c.experiment=? AND t.experiment=c.experiment AND o.id=?
             AND a.state='closing' AND a.ownership=1 AND o.reconciliation='unresolved'
             AND c.offer_sha IS NOT NULL AND c.allocation<>'reserved'
             UNION ALL
             SELECT o.run,c.offer_sha,c.parameters_sha,a.revision,b.destination,0,1
             FROM agent_calls c JOIN operations o ON c.operation=o.id
             JOIN assignments a ON a.id=o.assignment JOIN activities t ON t.id=a.activity
             JOIN tool_budgets b ON b.experiment=c.experiment
             WHERE c.experiment=?1 AND t.experiment=c.experiment AND o.id=?2 AND o.action='tool'
             AND a.state='closing' AND a.ownership=1 AND o.reconciliation='unresolved'
             AND a.supervisor='local-restricted' AND o.request_sha=c.parameters_sha
             AND c.offer_sha IS NOT NULL AND c.activated_revision IS NOT NULL AND c.tool_allocation<>'reserved'",
            params![e, op],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, u32>(5)?,r.get::<_,bool>(6)?,
                ))
            },
        )
        .optional()?
        .context("reconciliation_unavailable")?;
    let record = store.load(&run)?;
    let pins = &record.definition.pins;
    let channel = || Installation::status_channel(profile, pins, tool);
    if tool {
        let pin = pins.tool.as_ref().context("missing tool binding")?;
        ensure!(adapter == pin.destination, "installation_changed");
        let value = status(channel()?, "tool", op, &offer)?;
        ensure!(
            value != json!({"schema":"tool.unknown/1","offer_sha":offer}),
            "tool_evidence_unavailable"
        );
        if value["schema"] == "resource.available/1" {
            return Evidence::available(
                value,
                revision,
                op,
                &offer,
                &parameters,
                &pin.destination,
                true,
            );
        }
        let digest = digest(&value)?;
        let r: ToolReport = serde_json::from_value(value)?;
        let valid = match r.terminal.as_str() {
            "prevented" => r.settlement.as_deref() == Some("returned"),
            "completed" | "failed" | "cancelled" => {
                matches!(r.settlement.as_deref(), None | Some("consumed"))
            }
            _ => false,
        };
        ensure!(
            valid
                && r.schema == "tool.effect/1"
                && r.operation == op
                && r.offer_sha == offer
                && r.parameters_sha == parameters
                && r.destination == pin.destination
                && crate::catalog::sha(&r.source_sha)
                && r.result_sha
                    .as_deref()
                    .is_none_or(|sha| r.terminal == "completed" && crate::catalog::sha(sha))
                && r.elapsed_us.is_none_or(|n| r.terminal != "prevented"
                    && (0..=1000 * i64::from(pin.timeout_ms)).contains(&n)),
            "invalid tool evidence"
        );
        return Ok(Evidence {
            report: Effect::Tool(r),
            digest,
            revision,
            finish: None,
            elapsed_us: None,
        });
    }
    let pin = record
        .definition
        .pins
        .inference
        .as_ref()
        .context("missing binding")?;
    ensure!(adapter == pin.adapter_sha, "installation_changed");
    let value = status(channel()?, "chat", op, &offer)?;
    ensure!(
        value != json!({"schema":"chat.unknown/1","offer_sha":offer}),
        "inference_evidence_unavailable"
    );
    if value["schema"] == "resource.available/1" {
        return Evidence::available(
            value,
            revision,
            op,
            &offer,
            &parameters,
            &pin.destination,
            false,
        );
    }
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
            report: Effect::Chat(r),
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
        report: Effect::Chat(Report {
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
        }),
    })
}

impl Evidence {
    fn available(
        value: Value,
        revision: i64,
        op: &str,
        offer: &str,
        parameters: &str,
        destination: &str,
        tool: bool,
    ) -> Result<Self> {
        let digest = digest(&value)?;
        let r: Availability = serde_json::from_value(value)?;
        ensure!(
            r.schema == "resource.available/1"
                && r.available
                && r.operation == op
                && r.offer_sha == offer
                && r.parameters_sha == parameters
                && r.destination == destination
                && crate::catalog::sha(&r.source_sha),
            "invalid availability evidence"
        );
        Ok(Self {
            report: Effect::Available(r, tool),
            revision,
            digest,
            finish: None,
            elapsed_us: None,
        })
    }

    pub fn apply(self, tx: &Connection, e: &str, op: &str, command: &str) -> Result<(Value, bool)> {
        let tool = matches!(self.report, Effect::Tool(_) | Effect::Available(_, true));
        let lookup =
            "SELECT EXISTS(SELECT 1 FROM effect_evidence WHERE operation=? AND report_sha=?)";
        let insert = "INSERT INTO effect_evidence VALUES(?,?,?,?,?,?,?,?,unixepoch())";
        let balance = if tool {
            "SELECT tool_slot,tool_allocation FROM agent_calls WHERE experiment=? AND operation=?"
        } else {
            "SELECT slot,allocation FROM inference_calls WHERE experiment=? AND operation=?"
        };
        let same = tx.query_row(lookup, params![op, self.digest], |row| {
            row.get::<_, bool>(0)
        })?;
        let (terminal, source, available, settlement) = match &self.report {
            Effect::Execution(r) => {
                ensure!(!same && r.operation==op && tx.execute(
                    "INSERT INTO effect_evidence SELECT ?,?,?,?, ?,?,0,NULL,unixepoch()
                     WHERE NOT EXISTS(SELECT 1 FROM effect_evidence WHERE source_sha=?5 OR operation=?1)",
                    params![op,self.revision+1,command,r.terminal,r.source_sha,self.digest])?==1,
                    "execution_evidence_conflict");
                ensure!(tx.execute("UPDATE operations SET state=?,reconciliation='resolved'
                    WHERE id=? AND assignment=? AND reconciliation='unresolved' AND action='execute'",
                    params![r.terminal,op,r.assignment])?==1,"stale execution");
                ensure!(
                    tx.execute(
                        "UPDATE assignments SET state='closed',revision=revision+1
                    WHERE id=? AND revision=? AND state='closing' AND ownership=1",
                        params![r.assignment, self.revision]
                    )? == 1,
                    "stale assignment"
                );
                return Ok((
                    json!({"experiment":e,"operation":op,"terminal":r.terminal,
                    "reconciliation":"resolved","report_sha":self.digest}),
                    true,
                ));
            }
            Effect::Available(r, _) => {
                if !same {
                    let update = if tool {
                        "UPDATE agent_calls SET tool_slot='released' WHERE operation=? AND experiment=? AND coalesce(tool_resource, (SELECT destination FROM tool_budgets WHERE experiment=?2))=?3
                            AND offer_sha=?4 AND parameters_sha=?5 AND tool_slot='held'"
                    } else {
                        "UPDATE inference_calls SET slot='released' WHERE operation=? AND experiment=? AND coalesce(resource,destination)=?3 AND destination=?3
                            AND offer_sha=?4 AND parameters_sha=?5 AND slot='held'"
                    };
                    ensure!(
                        tx.execute(
                            update,
                            params![op, e, r.destination, r.offer_sha, r.parameters_sha]
                        )? == 1
                            && !tx.query_row(
                                "SELECT EXISTS(SELECT 1 FROM effect_evidence WHERE source_sha=?)",
                                [&r.source_sha],
                                |r| r.get::<_, bool>(0)
                            )?,
                        "availability_conflict"
                    );
                }
                (None, &r.source_sha, true, None)
            }
            Effect::Tool(r) => {
                if !same {
                    ensure!(tx.execute(
                        "UPDATE agent_calls SET tool_slot=CASE WHEN ?1 THEN 'released' ELSE tool_slot END,
                         tool_allocation=coalesce(?2,tool_allocation),result_sha=coalesce(?3,result_sha),
                         elapsed_us=coalesce(?4,elapsed_us)
                         WHERE operation=?5 AND experiment=?6 AND offer_sha=?7 AND parameters_sha=?8
                         AND (?2 IS NULL OR tool_allocation IN ('unresolved',?2))
                         AND (?3 IS NULL OR result_sha IS NULL OR result_sha=?3)
                         AND (?4 IS NULL OR elapsed_us IS NULL OR elapsed_us=?4)
                         AND NOT EXISTS(SELECT 1 FROM effect_evidence
                             WHERE source_sha=?9 OR (operation=?5 AND terminal<>?10))",
                         params![r.slot_available,r.settlement,r.result_sha,r.elapsed_us,op,e,r.offer_sha,
                             r.parameters_sha,r.source_sha,r.terminal])?==1,"tool_evidence_conflict");
                }
                (
                    Some(r.terminal.as_str()),
                    &r.source_sha,
                    r.slot_available,
                    r.settlement.as_deref(),
                )
            }
            Effect::Chat(r) => {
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
                 AND NOT EXISTS(SELECT 1 FROM effect_evidence
                    WHERE (source_sha=?14 AND operation<>?9) OR (operation=?9 AND terminal<>?15))
                 AND NOT EXISTS(SELECT 1 FROM inference_calls c WHERE c.operation<>?9
                    AND c.destination=inference_calls.destination AND c.model=?13
                    AND (c.provider_id=?1 OR c.response_sha=?4))",
                params![r.provider_id,r.slot_available,settlement,u.map(|v|&v.response_sha),
                    u.map(|v|v.prompt_tokens),u.map(|v|v.completion_tokens),self.finish,self.elapsed_us,
                    op,e,r.offer_sha,r.parameters_sha,r.model,r.source_sha,r.terminal])?==1,"inference_evidence_conflict");
                }
                (
                    Some(r.terminal.as_str()),
                    &r.source_sha,
                    r.slot_available,
                    settlement,
                )
            }
        };
        if !same {
            tx.execute(
                insert,
                params![
                    op,
                    self.revision + 1,
                    command,
                    terminal,
                    source,
                    self.digest,
                    available,
                    settlement
                ],
            )?;
        }
        let state = terminal.map(|t| if t == "prevented" { "cancelled" } else { t });
        let (slot, allocation): (String, String) =
            tx.query_row(balance, params![e, op], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
        let closed = slot == "released" && allocation != "unresolved";
        let resolution = if closed { "resolved" } else { "unresolved" };
        if !same {
            ensure!(tx.execute("UPDATE operations SET state=coalesce(?,state),reconciliation=? WHERE id=? AND reconciliation='unresolved'
                AND (?1 IS NULL OR state IN ('unconfirmed',?))",params![state,resolution,op,state])?==1,"conflicting terminal state");
            ensure!(tx.execute("UPDATE assignments SET state=?,revision=revision+1
                WHERE id=(SELECT assignment FROM operations WHERE id=?) AND state='closing' AND revision=?",
                params![if closed {"closed"} else {"closing"},op,self.revision])?==1,"stale assignment");
        }
        Ok((
            json!({"experiment":e,"operation":op,"terminal":terminal,"slot":slot,
            "allocation":allocation,"reconciliation":resolution,"report_sha":self.digest}),
            !same,
        ))
    }
}

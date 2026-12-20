//! Status is an observation by the pinned adapter. Command callers cannot
//! provide a status, a replacement adapter or a release decision.
use super::*;
use rusqlite::OptionalExtension;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Usage {
    #[serde(default)]
    provisional: bool,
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
    elapsed_us: Option<i64>,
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
    instance_sha: Option<String>,
    operation: String,
    assignment: String,
    ownership: u32,
    request_sha: String,
    run: String,
    source_sha: String,
    terminal: String,
    retirement: Option<Box<RetirementProof>>,
}

// A disposition authorizes teardown. Only the independently pinned observer
// can establish that it happened under that decision, with evidence intact.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RetirementProof {
    authorization: String,
    environment_sha: String,
    session_sha: String,
    inventory_sha: String,
    disposed: bool,
    credentials_retired: bool,
}
enum Effect {
    Execution(Cessation, Option<String>),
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

pub enum Resolution {
    Ready(Box<Evidence>),
    Observing(std::thread::JoinHandle<Result<Value>>),
}

pub fn reconcile(
    store: &Store,
    e: &str,
    op: &str,
    profile: &std::path::Path,
    observed: Option<Result<Value>>,
) -> Result<Resolution> {
    // Offline reconciliation excludes launches. The resident controller
    // checks the specific run before and after a concurrent observation.
    let _guard = supervisor_lock(store)?;
    ensure!(
        !store.runtime.as_ref().is_some_and(|rt| rt.observing),
        "controller_busy"
    );
    let busy = store.runtime.as_ref().is_some_and(|rt| !rt.live.is_empty());
    let parent = store
        .db
        .query_row(
            "SELECT o.run,o.assignment,o.request_sha,a.revision,o.state,d.instance_sha FROM operations o
        LEFT JOIN admissions d ON d.operation=o.id
        JOIN assignments a ON a.id=o.assignment JOIN activities t ON t.id=a.activity
        LEFT JOIN supervisor_checkpoints s ON s.operation=o.id
        WHERE t.experiment=? AND o.id=? AND o.action IN ('execute','assess','check')
        AND NOT EXISTS(SELECT 1 FROM inference_details i WHERE i.operation=o.id AND i.offer_sha IS NOT NULL)
        AND a.ownership=1 AND a.supervisor='local-restricted'
        AND ((o.reconciliation='unresolved' AND a.state='closing')
            OR (o.reconciliation='resolved' AND a.state='closed' AND EXISTS(
                SELECT 1 FROM inference_details i WHERE i.operation=o.id
                AND i.parameters_sha IS NULL AND i.offer_sha IS NULL)))
        AND (s.revision IS NOT NULL OR EXISTS(SELECT 1 FROM reservations r
            WHERE r.operation=o.id AND r.kind IN ('method','guest') AND r.released_by IS NULL))",
            params![e, op],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            },
        )
        .optional()?;
    if let Some((run, assignment, request, revision, state, instance)) = parent {
        ensure!(!store.running(&run), "inference_in_progress");
        let record = store.load(&run)?;
        let pins = &record.definition.pins;
        ensure!(
            pins.observer_sha.is_some(),
            "execution_evidence_unavailable"
        );
        // Assessor/checker assignments have no guest, even on a workspace run.
        let workspace = instance.is_some() && pins.session_sha.is_some();
        let (status, ceased) = if workspace {
            ("execution.status/2", "execution.ceased/2")
        } else {
            ("execution.status/1", "execution.ceased/1")
        };
        let mut query = json!({"schema":status,"operation":op,"assignment":assignment,
            "request_sha":request,"run":run,"ownership":1});
        if let Some(id) = &instance {
            query["instance_sha"] = json!(id);
        }
        // The pinned observer can spend seconds reading retirement evidence.
        // Give it only immutable inputs. Keep all checks, including the
        // second ownership and authority check, on the same controller.
        let value = if let Some(result) = observed {
            result?
        } else {
            let profile = profile.to_owned();
            let deployed = pins.clone();
            let observer = move || {
                let mut channel = Installation::status_channel(&profile, &deployed, false)?;
                let deadline = Instant::now() + Duration::from_secs(10);
                channel.send(&query, deadline)?;
                channel.receive(deadline, || Ok(()))
            };
            if busy {
                ensure!(workspace, "inference_in_progress");
                return Ok(Resolution::Observing(
                    std::thread::Builder::new().spawn(observer)?,
                ));
            }
            observer()?
        };
        ensure!(
            value["schema"] != "execution.unknown/1" && value["schema"] != "execution.unknown/2",
            "execution_evidence_unavailable"
        );
        ensure!(
            workspace || value.get("retirement").is_none(),
            "invalid execution evidence"
        );
        let digest = digest(&value)?;
        let fact: Cessation =
            serde_json::from_value(value).context("invalid execution evidence")?;
        ensure!(
            fact.schema == ceased
                && fact.run == run
                && fact.operation == op
                && fact.assignment == assignment
                && fact.request_sha == request
                && fact.ownership == 1
                && fact.instance_sha == instance
                && crate::catalog::sha(&fact.source_sha)
                && match state.as_str() {
                    "completed" => fact.terminal == "completed",
                    "unconfirmed" | "failed" | "cancelled" =>
                        matches!(fact.terminal.as_str(), "completed" | "failed" | "cancelled"),
                    _ => false,
                },
            "invalid execution evidence"
        );
        let permit = match instance {
            Some(id) => crate::preservation::disposition(store, &record, op, &id)?,
            None => None,
        };
        if workspace {
            match (&permit, &fact.retirement) {
                // Actual cessation without a decision is recorded but cannot
                // release capacity or be authorized retroactively.
                (None, None) => {}
                (Some(authorization), Some(proof)) => ensure!(
                    proof.authorization == *authorization
                        && Some(&proof.session_sha) == pins.session_sha.as_ref()
                        && Some(&proof.environment_sha) == pins.environment_sha.as_ref()
                        && crate::catalog::sha(&proof.inventory_sha)
                        && proof.disposed
                        && proof.credentials_retired,
                    "retirement_mismatch"
                ),
                _ => anyhow::bail!("retirement_mismatch"),
            }
        }
        return Ok(Resolution::Ready(Box::new(Evidence {
            report: Effect::Execution(fact, permit),
            digest,
            revision,
            finish: None,
            elapsed_us: None,
        })));
    }
    ensure!(observed.is_none(), "reconciliation_unavailable");
    ensure!(!busy, "inference_in_progress");
    service(store, e, op, profile)
        .map(Box::new)
        .map(Resolution::Ready)
}

fn service(store: &Store, e: &str, op: &str, profile: &std::path::Path) -> Result<Evidence> {
    let (run, offer, parameters, revision, adapter, tool) = store
        .db
        .query_row(
            "SELECT o.run,c.offer_sha,c.parameters_sha,a.revision,c.adapter_sha,0
             FROM inference_calls c JOIN operations o ON c.operation=o.id
             JOIN assignments a ON a.id=o.assignment JOIN activities t ON t.id=a.activity
             WHERE c.experiment=? AND t.experiment=c.experiment AND o.id=?
             AND a.state='closing' AND a.ownership=1 AND o.reconciliation='unresolved'
             AND c.offer_sha IS NOT NULL AND c.allocation<>'reserved'
             UNION ALL
             SELECT o.run,c.offer_sha,c.parameters_sha,a.revision,b.destination,1
             FROM agent_calls c JOIN operations o ON c.operation=o.id
             JOIN assignments a ON a.id=o.assignment JOIN activities t ON t.id=a.activity
             JOIN balances b ON b.scope=c.experiment AND b.unit='calls'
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
                    r.get::<_,bool>(5)?,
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
    // Resolve the original session before interpreting any late reply.
    // A rejected payload can have the same finish code as ordinary text.
    let native = Installation::native_status(profile, pins)?;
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
                && r.elapsed_us.is_none_or(|us| r.terminal != "prevented"
                    && (0..=i64::from(pin.timeout_ms) * 1000).contains(&us))
                && r.model == pin.model
                && crate::catalog::sha(&r.source_sha)
                && r.usage
                    .as_ref()
                    .is_none_or(|u| crate::catalog::sha(&u.response_sha)),
            "invalid adapter evidence"
        );
        return Ok(Evidence {
            elapsed_us: r.elapsed_us,
            report: Effect::Chat(r),
            digest,
            revision,
            finish: None,
        });
    }
    // A complete synchronous reply proves the end of this single call
    // and its usage. Do not attach the late text as a method submission.
    let o = checked_reply(&record, native, op, &offer, &parameters, value)?.observation;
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
            elapsed_us: Some(o.elapsed_us.try_into()?),
            usage: Some(Usage {
                provisional: false,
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
        let balance = "SELECT slot,allocation FROM call_status WHERE operation=?";
        let same = tx.query_row(lookup, params![op, self.digest], |row| {
            row.get::<_, bool>(0)
        })?;
        let (data, limit): (Vec<u8>, u32) = tx.query_row(
            "SELECT p.frozen,coalesce(c.max_tokens,0) FROM plans p
            LEFT JOIN inference_details c ON c.operation=? WHERE p.experiment=? AND p.revision=1",
            params![op, e],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let d: crate::record::Definition = wire::decode(&data)?;
        let tariff = crate::admission::Tariff::new(&d.pins, limit);
        if !same {
            let elapsed = match &self.report {
                Effect::Tool(r) => r.elapsed_us,
                Effect::Chat(r) => r.elapsed_us,
                _ => None,
            };
            if let Some(us) = elapsed {
                let prior:Option<i64>=tx.query_row(if tool{
                    "SELECT elapsed_us FROM agent_details WHERE operation=? AND experiment=?"
                }else{"SELECT elapsed_us FROM inference_details WHERE operation=? AND experiment=?"},
                params![op,e],|row|row.get(0))?;
                if prior.is_some_and(|known| known != us) {
                    return Err(Conflict {
                        operation: op.into(),
                        digest: self.digest.clone(),
                        time: true,
                        reason: if tool {
                            "tool_evidence_conflict"
                        } else {
                            "inference_evidence_conflict"
                        },
                    }
                    .into());
                }
            }
        }
        let (terminal, source, available, settlement) = match &self.report {
            Effect::Execution(r, permit) => {
                let available = r.instance_sha.is_none() || permit.is_some();
                ensure!(!same && r.operation==op && tx.execute(
                    "INSERT INTO effect_evidence SELECT ?,?,?,?, ?,?,?,NULL,unixepoch()
                     WHERE NOT EXISTS(SELECT 1 FROM effect_evidence WHERE source_sha=?5 OR operation=?1)",
                    params![op,self.revision+1,command,r.terminal,r.source_sha,self.digest,available])?==1,
                    "execution_evidence_conflict");
                if !available {
                    return Ok((
                        json!({"experiment":e,"operation":op,"terminal":r.terminal,
                        "reconciliation":"unresolved","reason":"cessation_without_authorization",
                        "report_sha":self.digest}),
                        true,
                    ));
                }
                // Schema 1100 could close a pre-offer assignment with a method
                // still held. Preserve that prior disposition and only append
                // the new availability evidence in this case.
                if tx.query_row(
                    "SELECT state='closing' FROM assignments WHERE id=?",
                    [&r.assignment],
                    |row| row.get::<_, bool>(0),
                )? {
                    crate::experiment::execution::close_execution(
                        tx,
                        op,
                        &r.assignment,
                        self.revision,
                        &r.terminal,
                    )?;
                }
                crate::admission::release_execution(tx, op, &self.digest, permit.as_deref())?;
                let mut result = json!({"experiment":e,"operation":op,"terminal":r.terminal,
                    "reconciliation":"resolved","report_sha":self.digest});
                if let Some(proof) = &r.retirement {
                    result["retirement"] = json!(proof);
                }
                return Ok((result, true));
            }
            Effect::Available(r, _) => {
                if !same {
                    ensure!(r.operation==op && tx.query_row(
                        if tool {
                            "SELECT offer_sha=?3 AND parameters_sha=?4 AND coalesce(tool_resource,b.destination)=?5
                             FROM agent_calls c JOIN balances b ON b.scope=c.experiment AND b.unit='calls'
                             WHERE c.operation=?1 AND c.experiment=?2"
                        }else{
                            "SELECT offer_sha=?3 AND parameters_sha=?4 AND coalesce(resource,destination)=?5 AND destination=?5
                             FROM inference_calls WHERE operation=?1 AND experiment=?2"
                        },params![op,e,r.offer_sha,r.parameters_sha,r.destination],|row|row.get::<_,bool>(0))?,
                        "availability_conflict");
                    crate::admission::release(
                        tx,
                        op,
                        if tool { "tool" } else { "inference" },
                        &self.digest,
                    )?;
                    ensure!(
                        !tx.query_row(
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
                        "UPDATE agent_details SET result_sha=coalesce(?3,result_sha),
                         elapsed_us=coalesce(?4,elapsed_us)
                         WHERE operation=?5 AND experiment=?6 AND offer_sha=?7 AND parameters_sha=?8
                         AND (?2 IS NULL OR EXISTS(SELECT 1 FROM call_status WHERE operation=?5 AND allocation IN ('unresolved',?2)))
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
                    (Some(u), _) if !u.provisional => Some("consumed"),
                    (None, "prevented") => Some("returned"),
                    _ => None,
                };
                // A later observation can add a missing fact, never retract or
                // replace an established outcome, provider identity or charge.
                if !same {
                    let u = r.usage.as_ref();
                    if let Some(u) = u {
                        let (limit,prompt,output,final_sha,provider):(u32,Option<u32>,Option<u32>,Option<String>,Option<String>)=
                            tx.query_row("SELECT max_tokens,prompt_tokens,completion_tokens,response_sha,provider_id FROM inference_details
                            WHERE operation=? AND experiment=? AND offer_sha=? AND parameters_sha=? AND model=?",
                            params![op,e,r.offer_sha,r.parameters_sha,r.model],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?)))?;
                        ensure!(
                            provider.is_none() || provider == r.provider_id,
                            "inference_evidence_conflict"
                        );
                        let over = u.completion_tokens > limit
                            || tariff
                                .prices
                                .as_ref()
                                .is_some_and(|p| u.prompt_tokens > p.max_prompt_tokens);
                        let regression = prompt.is_some_and(|n| n > u.prompt_tokens)
                            || output.is_some_and(|n| n > u.completion_tokens);
                        let replaced = final_sha.is_some_and(|sha| {
                            u.provisional
                                || u.response_sha != sha
                                || prompt != Some(u.prompt_tokens)
                                || output != Some(u.completion_tokens)
                        });
                        if over || regression || replaced {
                            return Err(Conflict {
                                operation: op.into(),
                                time: false,
                                digest: self.digest.clone(),
                                reason: if over {
                                    "invalid adapter evidence"
                                } else {
                                    "inference_evidence_conflict"
                                },
                            }
                            .into());
                        }
                    }
                    ensure!(tx.execute(
                "UPDATE inference_details SET provider_id=?1,response_sha=coalesce(?4,response_sha),
                 prompt_tokens=coalesce(?5,prompt_tokens), completion_tokens=coalesce(?6,completion_tokens),
                 finish=coalesce(?7,finish),elapsed_us=coalesce(?8,elapsed_us)
                 WHERE operation=?9 AND experiment=?10 AND offer_sha=?11 AND parameters_sha=?12 AND model=?13
                 AND (provider_id IS NULL OR provider_id=?1)
                 AND (?8 IS NULL OR elapsed_us IS NULL OR elapsed_us=?8)
                 AND (?3 IS NULL OR EXISTS(SELECT 1 FROM call_status WHERE operation=?9 AND (allocation='unresolved' OR
                    (allocation=?3 AND response_sha IS ?4 AND prompt_tokens IS ?5 AND completion_tokens IS ?6))))
                 AND NOT EXISTS(SELECT 1 FROM effect_evidence
                    WHERE (source_sha=?14 AND operation<>?9) OR (operation=?9 AND terminal<>?15))
                 AND NOT EXISTS(SELECT 1 FROM inference_calls c WHERE c.operation<>?9
                    AND c.destination=inference_details.destination AND c.model=?13
                    AND (c.provider_id=?1 OR c.response_sha=?4))",
                params![r.provider_id,r.slot_available,settlement,u.filter(|v|!v.provisional).map(|v|&v.response_sha),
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
            let (usage, elapsed) = match &self.report {
                Effect::Chat(r) => (
                    r.usage
                        .as_ref()
                        .map(|u| (u.prompt_tokens, u.completion_tokens)),
                    self.elapsed_us,
                ),
                Effect::Tool(r) => (None, r.elapsed_us),
                _ => (None, None),
            };
            crate::admission::settle(
                tx,
                op,
                &tariff,
                crate::admission::Evidence {
                    tool,
                    settlement,
                    usage,
                    elapsed,
                    available,
                    source: &self.digest,
                },
            )?;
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
            tx.query_row(balance, [op], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let closed = slot == "released"
            && allocation != "unresolved"
            && !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM charges WHERE operation=? AND final IS NULL)",
                [op],
                |r| r.get::<_, bool>(0),
            )?;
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

// A contradictory, operation-bound billing report cannot replace verified
// facts. Attach its digest to the rejection and fence further spending.
#[derive(Debug)]
pub struct Conflict {
    operation: String,
    digest: String,
    time: bool,
    reason: &'static str,
}
impl std::fmt::Display for Conflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.reason)
    }
}
impl std::error::Error for Conflict {}
impl Conflict {
    pub fn freeze(&self, db: &Connection) -> Result<()> {
        let experiment:String=db.query_row("SELECT a.experiment FROM operations o JOIN activities a ON o.activity=a.id WHERE o.id=?",[&self.operation],|r|r.get(0))?;
        if db.execute(
            "UPDATE balances SET frozen=?1 WHERE frozen IS NULL AND level='experiment'
             AND scope=?2 AND ((?3 AND unit='service_ms') OR (NOT ?3 AND unit IN ('requests','tokens','usd_micros')))",
            params![format!("{}:{}", self.operation, self.digest),experiment,self.time])?>0 {
            db.execute("UPDATE experiments SET revision=revision+1 WHERE id=?",[experiment])?;
        }
        Ok(())
    }
}

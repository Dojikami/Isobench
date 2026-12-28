//! One durable decision per local command. Redelivery returns the original
//! references. An accepted resume is never a second request for execution.
pub(crate) mod analysis;
pub(crate) mod assessment;
mod decision;
pub mod execution;
pub(crate) mod measurement;
pub(crate) mod optimization;
pub mod query;
mod replication;
use crate::{
    Inputs, Installation, evidence, planning,
    record::Definition,
    storage::{Store, id},
};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior::Immediate, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use wire::commands::{
    self, Action, Command, CommandId, EvaluationId, ExperimentId, LoadStep, ObligationId,
    OperationId, RunId,
};

fn fresh<T: TryFrom<String, Error = &'static str>>() -> T {
    T::try_from(id()).expect("random ID")
}

pub(crate) fn case_pins(
    db: &Connection,
    experiment: &str,
) -> Result<std::collections::BTreeSet<String>> {
    let id = experiment.parse().map_err(anyhow::Error::msg)?;
    let d = execution::frozen(db, &id)?;
    crate::governance::case_pins(&d.plan.tasks)
}

#[derive(clap::Subcommand, serde::Serialize, serde::Deserialize)]
pub enum Cli {
    /// Freeze all included coordinates and create pending work. No dispatch.
    Start {
        #[command(flatten)]
        inputs: Inputs,
        #[arg(long)]
        expect: Option<String>,
        #[arg(long, default_value = "local-work")]
        work_funding: String,
        #[arg(long, default_value = "local-evaluation")]
        evaluation_funding: String,
    },
    /// Start a fresh experiment from a pinned local plan. No dispatch.
    Replicate {
        source: ExperimentId,
        #[arg(long)]
        expect: String,
        #[arg(long)]
        work_funding: String,
        #[arg(long)]
        evaluation_funding: String,
    },
    /// Trace a replication to its source plan and original run identities.
    Lineage {
        experiment: ExperimentId,
    },
    /// Apply one collection, source, qualification or metric document.
    Measure {
        experiment: ExperimentId,
        file: PathBuf,
    },
    /// Apply a governed search, trial or baseline command.
    Optimize {
        file: PathBuf,
    },
    /// Import only a strategy reply. No other command is accepted here.
    Propose {
        file: PathBuf,
    },
    /// Inspect the protected audit history and distinct charge ledger.
    Search {
        search: String,
    },
    /// Record a revision from a complete plan and one or two measurement cuts.
    Analyze {
        experiment: ExperimentId,
        file: PathBuf,
    },
    /// Inspect a finding and optionally follow its references or replay the calculation.
    Analysis {
        experiment: ExperimentId,
        id: String,
        #[arg(long)]
        detail: bool,
        #[arg(long)]
        replay: bool,
    },
    /// Trace a dependency to its measurements, analyses and baseline references.
    Impact {
        experiment: ExperimentId,
        kind: String,
        reference: String,
    },
    /// Deliver one bounded newline-delimited observation batch.
    Ingest {
        experiment: ExperimentId,
        source: String,
        file: PathBuf,
    },
    /// List registered sources, metrics and measurement identities.
    Measurements {
        experiment: ExperimentId,
        /// Include observation coverage, storage use and collection failures.
        #[arg(long)]
        #[serde(default)]
        detail: bool,
    },
    /// Read the pinned schedule for a direct load.
    Load {
        experiment: ExperimentId,
    },
    /// Check one exact request point against a retained qualification.
    Range {
        experiment: ExperimentId,
        id: String,
        #[arg(long)]
        configuration: String,
        #[arg(long)]
        context_tokens: u32,
        #[arg(long)]
        max_tokens: u32,
        #[arg(long)]
        concurrency: u32,
    },
    /// Verify a retained calculation, optionally repeating the reduction.
    Measurement {
        experiment: ExperimentId,
        id: String,
        #[arg(long)]
        replay: bool,
    },
    List,
    Show {
        experiment: ExperimentId,
    },
    Obligations {
        experiment: ExperimentId,
    },
    Resume {
        experiment: ExperimentId,
        #[arg(long, default_value_t = 32)]
        steps: u16,
    },
    /// Resume one original load coordinate on its resident writer.
    LoadStep {
        experiment: ExperimentId,
        /// Offer a single pending request and publish its sealed submission.
        #[arg(
            long,
            conflicts_with = "finish_load",
            required_unless_present = "finish_load"
        )]
        offer_load: Option<RunId>,
        /// Publish and assess an executed request without starting another.
        #[arg(long)]
        finish_load: Option<RunId>,
    },
    /// Commission a new evaluation against a sealed source and its last evaluation.
    Reassess {
        experiment: ExperimentId,
        run: RunId,
        #[arg(long)]
        previous: EvaluationId,
        #[arg(long)]
        target: String,
        #[arg(long)]
        kind: String,
        #[arg(long)]
        reason: String,
        #[arg(long)]
        funding: String,
    },
    /// Continue an approved reassessment. Never starts a workload.
    Evaluate {
        experiment: ExperimentId,
        evaluation: EvaluationId,
        #[arg(long, default_value_t = 2)]
        steps: u16,
    },
    /// Stop one open evaluation of a published handoff, even after conclusion.
    CancelEvaluation {
        experiment: ExperimentId,
        evaluation: EvaluationId,
    },
    /// Read a verified private report with evaluator authority.
    EvaluationReport {
        experiment: ExperimentId,
        evaluation: EvaluationId,
    },
    Cancel {
        experiment: ExperimentId,
    },
    /// Check late status with the original trusted adapter. Never redispatch.
    Reconcile {
        experiment: ExperimentId,
        operation: OperationId,
    },
    Retry {
        experiment: ExperimentId,
        run: RunId,
    },
    Conclude {
        experiment: ExperimentId,
        #[arg(long)]
        findings: String,
    },
    /// Record a reported, outstanding charge without authorizing payment.
    Charge {
        experiment: ExperimentId,
        operation: OperationId,
        #[arg(long)]
        unit: String,
        #[arg(long)]
        amount: String,
        /// Globally unique charge report identifier.
        #[arg(long = "report-id", alias = "source")]
        source: String,
    },
    /// Record the digest of an external reconciliation receipt.
    Settle {
        experiment: ExperimentId,
        obligation: ObligationId,
        #[arg(long)]
        evidence: String,
    },
}
#[derive(clap::Subcommand, serde::Serialize, serde::Deserialize)]
pub enum Receipt {
    Get {
        command_id: CommandId,
    },
    /// One length-prefixed command on stdin. One framed response on stdout.
    Submit,
}
impl Cli {
    pub fn execute(
        self,
        home: &Path,
        profile: Option<&Path>,
        command_id: Option<CommandId>,
        actor: Option<&str>,
        session: &mut crate::storage::Session,
    ) -> Result<Value> {
        // Only reads that can return Results need the represented writer.
        let inventory = matches!(
            self,
            Self::List
                | Self::Lineage { .. }
                | Self::Load { .. }
                | Self::Measurements { detail: false, .. }
        );
        let mut view = |name: &str, target: &str, read: &dyn Fn(&Store) -> Result<Value>| {
            let s = session.open(actor, || match actor {
                Some(a) if a != "local" && !inventory => Store::for_write(home, false),
                _ => Store::inspect(home),
            })?;
            s.permit("read", target)?;
            let value = read(s)?;
            if inventory {
                s.recheck_read("read", target)?;
                Ok(value)
            } else {
                s.evidence_view(name, target, value)
            }
        };
        let request = match self {
            Self::List => {
                return view("experiment.list", "*", &|store| {
                    let v = query::list(&store.db)?;
                    for row in v["experiments"].as_array().context("invalid list")? {
                        store.permit("read", row["id"].as_str().context("invalid experiment")?)?;
                    }
                    Ok(v)
                });
            }
            Self::Replicate {
                source,
                expect,
                work_funding,
                evaluation_funding,
            } => Action::Replicate {
                source,
                expect,
                work_funding,
                evaluation_funding,
            },
            Self::Lineage { experiment } => {
                return view("experiment.lineage", experiment.as_str(), &|s| {
                    replication::lineage(s, &experiment)
                });
            }
            Self::Measure { experiment, file } => Action::Measure {
                experiment,
                change: wire::decode(&evidence::bytes(&file)?)?,
            },
            Self::Search { search } => {
                let s = session.open(actor, || Store::inspect(home))?;
                return optimization::history(s, &search);
            }
            Self::Optimize { file } => Action::Optimize {
                change: wire::decode(&evidence::bytes(&file)?)?,
            },
            Self::Propose { file } => {
                let change: Value = wire::decode(&evidence::bytes(&file)?)?;
                ensure!(
                    change["schema"] == "search.propose/1",
                    "expected strategy proposal"
                );
                Action::Optimize { change }
            }
            Self::Analyze { experiment, file } => Action::Analyze {
                experiment,
                specification: wire::decode(&evidence::bytes(&file)?)?,
            },
            Self::Analysis {
                experiment,
                id,
                detail,
                replay,
            } => {
                return view("experiment.analysis", experiment.as_str(), &|s| {
                    analysis::read(s, &experiment, &id, detail, replay, profile)
                });
            }
            Self::Impact {
                experiment,
                kind,
                reference,
            } => {
                return view("experiment.impact", experiment.as_str(), &|s| {
                    analysis::impact(s, &experiment, &kind, &reference)
                });
            }
            Self::Ingest {
                experiment,
                source,
                file,
            } => {
                let data =
                    String::from_utf8(evidence::read_file(&file, measurement::BATCH, false)?)?;
                Action::Measure {
                    experiment,
                    change: json!({"schema":"batch/1","source":source,"data":data}),
                }
            }
            Self::Measurements { experiment, detail } => {
                return view("experiment.measurements", experiment.as_str(), &|s| {
                    measurement::summary(s, &experiment, detail)
                });
            }
            Self::Load { experiment } => {
                return view("experiment.load", experiment.as_str(), &|s| {
                    measurement::schedule(s, &experiment)
                });
            }
            Self::Range {
                experiment,
                id,
                configuration,
                context_tokens,
                max_tokens,
                concurrency,
            } => {
                return view("experiment.range", experiment.as_str(), &|s| {
                    measurement::range(
                        s,
                        &experiment,
                        &id,
                        &configuration,
                        context_tokens,
                        max_tokens,
                        concurrency,
                    )
                });
            }
            Self::Measurement {
                experiment,
                id,
                replay,
            } => {
                return view("experiment.measurement", experiment.as_str(), &|s| {
                    measurement::read(s, &experiment, &id, replay, profile)
                });
            }
            Self::Show { experiment } => {
                return view("experiment.show", experiment.as_str(), &|s| {
                    query::inspect(s, &experiment, false)
                });
            }
            Self::Obligations { experiment } => {
                return view("experiment.obligations", experiment.as_str(), &|s| {
                    query::inspect(s, &experiment, true)
                });
            }
            Self::Start {
                inputs,
                expect,
                work_funding,
                evaluation_funding,
            } => {
                let input = wire::decode(&evidence::bytes(&inputs.file)?)?;
                let key = if let Some(f) = inputs.key {
                    wire::decode(&evidence::bytes(&f)?)?
                } else {
                    Value::Null
                };
                Action::Start {
                    input,
                    key,
                    expect,
                    work_funding,
                    evaluation_funding,
                }
            }
            Self::EvaluationReport {
                experiment,
                evaluation,
            } => {
                return view("experiment.evaluation-report", experiment.as_str(), &|s| {
                    s.permit("evaluate", experiment.as_str())?;
                    assessment::read(s, &experiment, evaluation.as_str())
                });
            }
            Self::Reassess {
                experiment,
                run,
                previous,
                target,
                kind,
                reason,
                funding,
            } => Action::Reassess {
                experiment,
                run,
                previous,
                target,
                kind,
                reason,
                funding,
            },
            Self::Evaluate {
                experiment,
                evaluation,
                steps,
            } => Action::Evaluate {
                experiment,
                evaluation,
                steps,
            },
            Self::Resume { experiment, steps } => Action::Resume {
                experiment,
                steps,
                load: None,
            },
            Self::LoadStep {
                experiment,
                offer_load,
                finish_load,
            } => {
                let load = match (offer_load, finish_load) {
                    (Some(id), None) => LoadStep::Offer(id),
                    (None, Some(id)) => LoadStep::Finish(id),
                    _ => bail!("select one load step"),
                };
                Action::Resume {
                    experiment,
                    steps: load.steps(),
                    load: Some(load),
                }
            }
            Self::Retry { experiment, run } => Action::Retry { experiment, run },
            Self::Conclude {
                experiment,
                findings,
            } => Action::Conclude {
                experiment,
                findings,
            },
            Self::CancelEvaluation {
                experiment,
                evaluation,
            } => Action::CancelEvaluation {
                experiment,
                evaluation,
            },
            Self::Cancel { experiment } => Action::Cancel { experiment },
            Self::Reconcile {
                experiment,
                operation,
            } => Action::Reconcile {
                experiment,
                operation,
            },
            Self::Charge {
                experiment,
                operation,
                unit,
                amount,
                source,
            } => Action::Charge {
                experiment,
                operation,
                unit,
                amount,
                source,
            },
            Self::Settle {
                experiment,
                obligation,
                evidence,
            } => Action::Settle {
                experiment,
                obligation,
                evidence,
            },
        };
        let generated = command_id.is_none();
        let cmd = Command {
            command_id: command_id.unwrap_or_else(fresh),
            on_behalf_of: actor.map(str::to_owned),
            request,
        };
        let (cmd, sha) = commands::decode(&serde_json::to_vec(&cmd)?)?;
        if session.resident.is_none() {
            eprintln!("command_id {}", cmd.command_id.as_str());
        }
        deliver(home, profile, cmd, &sha, generated, session)
    }
}

pub(super) fn receipt(
    db: &Connection,
    h: &crate::integrity::History,
    cmd: &CommandId,
    sha: Option<&str>,
) -> Result<Option<Value>> {
    let owner = h.owner();
    ensure!(
        !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM authority_changes WHERE caller=? AND command=?)",
            params![owner, cmd.as_str()],
            |r| r.get::<_, bool>(0)
        )?,
        "command_conflict"
    );
    let found: Option<(String, Vec<u8>)> = db
        .query_row(
            "SELECT fingerprint,response FROM receipts WHERE caller=? AND command=?",
            params![owner, cmd.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((fingerprint, body)) = found {
        if sha.is_some_and(|s| s != fingerprint) {
            crate::governance::denial(h, "receipt.read", "command_conflict")?;
            bail!("command_conflict")
        }
        let (actor, target): (String, String) = db.query_row(
            "SELECT actor,target FROM receipt_access WHERE caller=? AND command=?",
            params![owner, cmd.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if actor != h.actor() {
            crate::governance::denial(h, "receipt.read", "receipt_actor_mismatch")?;
            bail!("receipt_actor_mismatch");
        }
        let value: Value = wire::decode(&body)?;
        let refs = &value["references"];
        let action = if h.actor() != "local"
            && refs.as_object().is_some_and(|fields| fields.len() == 2)
            && refs["experiment"] == target
            && refs["accepted_steps"] == 1
            && crate::governance::protected_trial(db, &target)?
        {
            "resume"
        } else {
            "read"
        };
        crate::governance::decide(
            db,
            h,
            h.actor(),
            action,
            &target,
            json!({"receipt":cmd,"replay":sha.is_some()}),
        )?
        .require()?;
        if let Some(search) = value["references"]["search"].as_str() {
            optimization::access(db, h)?;
            optimization::authorize_family(db, h, search)?;
        }
        if let Some(id) = value["references"]["analysis"].as_str() {
            analysis::authorize_revision(db, h, &target, id)?;
        }
        return Ok(Some(value));
    }
    Ok(None)
}
pub fn get(
    home: &Path,
    cmd: &CommandId,
    actor: Option<&str>,
    session: &mut crate::storage::Session,
) -> Result<Value> {
    let store = session.open(actor, || Store::inspect(home))?;
    if let Some(result) = receipt(&store.db, &store.history, cmd, None)? {
        return Ok(result);
    }
    crate::governance::denial(&store.history, "receipt.read", "receipt_missing")?;
    bail!("receipt_missing")
}

enum Acceptance {
    Done(Value, bool),
    Observing(std::thread::JoinHandle<Result<Value>>),
}

fn accept(
    store: &mut Store,
    profile: Option<&Path>,
    cmd: &Command,
    sha: &str,
    observed: Option<Result<Value>>,
) -> Result<Acceptance> {
    let owner = store.history.owner().to_owned();
    if let Some(v) = receipt(&store.db, &store.history, &cmd.command_id, Some(sha))? {
        return Ok(Acceptance::Done(v, false));
    }
    let (action, scope) = match &cmd.request {
        Action::Optimize { .. } => ("administer", "*"),
        Action::Analyze { experiment, .. } => ("analyze", experiment.as_str()),
        Action::Measure { experiment, change } => {
            (measurement::authority(change), experiment.as_str())
        }
        Action::Start { .. } | Action::Replicate { .. } => ("start", "*"),
        Action::Reassess { experiment, .. } => ("administer", experiment.as_str()),
        Action::Evaluate { experiment, .. } => ("evaluate", experiment.as_str()),
        Action::Resume { experiment, .. } => ("resume", experiment.as_str()),
        Action::CancelEvaluation { experiment, .. } | Action::Cancel { experiment } => {
            ("cancel", experiment.as_str())
        }
        Action::Retry { experiment, .. } => ("retry", experiment.as_str()),
        Action::Conclude { experiment, .. } => ("conclude", experiment.as_str()),
        Action::Charge { experiment, .. }
        | Action::Settle { experiment, .. }
        | Action::Reconcile { experiment, .. } => ("account", experiment.as_str()),
    };
    if action == "cancel" {
        crate::governance::Restriction::cancel(&store.db, &store.history, scope)?;
    } else {
        store.permit(action, scope)?;
    }
    let mut cancellation = Vec::new();
    let mut effect = None;
    let load = || Installation::load(profile.context("installation_required")?);
    let mut commission = None;
    let mut measurement = None;
    let mut analysis = None;
    let mut optimization = None;
    let prepared = match &cmd.request {
        Action::Optimize { change } => {
            optimization = Some(optimization::prepare(store, change, profile)?);
            None
        }
        Action::Analyze {
            experiment,
            specification,
        } => {
            analysis = Some(analysis::prepare(store, experiment, specification)?);
            None
        }
        Action::Measure { experiment, change } => {
            store.permit("read", scope)?;
            measurement = Some((
                experiment,
                measurement::prepare(store, experiment, change, profile)?,
            ));
            None
        }
        Action::Reassess { run, .. } => {
            store.permit("read", scope)?;
            store.permit("evaluate", scope)?;
            let install = load()?;
            ensure!(
                store.run_scope(run.as_str())? == scope,
                "wrong review source"
            );
            let r = store.load(run.as_str())?;
            commission = Some((r, install));
            None
        }
        Action::Evaluate {
            experiment,
            evaluation,
            ..
        } => {
            store.permit("resume", scope)?;
            assessment::permit(store, experiment, evaluation.as_str(), &load()?)?;
            None
        }
        Action::Replicate { source, expect, .. } => {
            Some(replication::prepare(store, source, expect, &load()?)?)
        }
        Action::Start { input, key, .. } => Some(planning::prepare_input(
            input.clone(),
            key.clone(),
            None,
            Some(store),
            &load()?,
            None,
        )?),
        Action::Resume {
            experiment,
            steps,
            load: target,
        } => {
            if store.history.actor() != "local"
                && crate::governance::protected_trial(&store.db, scope)?
            {
                ensure!(*steps == 1 && target.is_none(), "protected_search");
            }
            decision::active(&store.db, experiment)?;
            execution::permit_next(store, experiment, load, target.as_ref())?;
            None
        }
        Action::Reconcile {
            experiment,
            operation,
        } => {
            store.permit("read", scope)?;
            match crate::inference::reconcile(
                store,
                experiment.as_str(),
                operation.as_str(),
                profile.context("installation_required")?,
                observed,
            )? {
                crate::inference::Resolution::Ready(evidence) => effect = Some(*evidence),
                crate::inference::Resolution::Observing(job) => {
                    return Ok(Acceptance::Observing(job));
                }
            }
            None
        }
        Action::CancelEvaluation {
            experiment,
            evaluation,
        } => {
            // Cancellation needs no method installation or live approval. Recover
            // any already staged reply in the same transaction as the receipt.
            if let Some(mut record) = assessment::cancellable(store, experiment, evaluation)? {
                let event = store
                    .staged_result(&record)?
                    .unwrap_or(crate::Event::Failure {
                        reason: crate::Failure::Cancelled,
                    });
                let prepared = store.prepare_event(&mut record, event)?;
                cancellation.push((record, prepared));
            }
            None
        }
        Action::Cancel { experiment } => {
            decision::active(&store.db, experiment)?;
            for mut record in execution::outstanding(store, experiment)? {
                // A recovered pure role has no live owner. Preserve interruption
                // evidence even when cancellation is the next command.
                if (store.running(&record.run)
                    || (record.definition.pins.inference.is_some()
                        && record.verify()? == crate::record::Stage::Executing))
                    && store.staged_result(&record)?.is_none()
                {
                    let event = store.prepare_event(
                        &mut record,
                        crate::Event::Failure {
                            reason: crate::Failure::Cancelled,
                        },
                    )?;
                    cancellation.push((record, event));
                } else {
                    store.recover(&mut record)?;
                }
            }
            None
        }
        _ => None,
    };
    // Read sealed local run records through Store while the transaction
    // pins their current evidence, grants and baseline head.
    let tx = rusqlite::Transaction::new_unchecked(&store.db, Immediate)?;
    ensure!(
        receipt(&tx, &store.history, &cmd.command_id, Some(sha))?.is_none(),
        "concurrent_delivery"
    );
    let restriction = if action == "cancel" {
        Some(crate::governance::Restriction::cancel(
            &tx,
            &store.history,
            scope,
        )?)
    } else {
        crate::governance::authorize(&tx, &store.history, action, scope)?;
        None
    };
    if let Action::Replicate { source, .. } = &cmd.request {
        replication::authorize(&tx, &store.history, source)?;
        if prepared
            .as_ref()
            .is_some_and(|p| p.definition.selection.is_some())
        {
            crate::governance::authorize(&tx, &store.history, "catalog_read", "*")?;
        }
    }
    if effect.is_some() {
        crate::governance::authorize(&tx, &store.history, "read", scope)?;
    }
    for (record, event) in cancellation {
        Store::stage(&tx, &store.history, &record, event, None)?;
    }
    if let Action::Retry { experiment, .. } | Action::Reassess { experiment, .. } = &cmd.request {
        optimization::ordinary(&tx, experiment.as_str())?;
    }
    let references = if let Some(change) = optimization {
        optimization::apply(store, &tx, change, &cmd.command_id)?
    } else if let Some(prepared) = analysis {
        prepared.commit(&tx, &store.history)?
    } else if let Some((e, prepared)) = measurement {
        crate::governance::authorize(&tx, &store.history, "read", scope)?;
        measurement::apply(&tx, &store.history, e, prepared)?
    } else if let Some((r, install)) = commission {
        for action in ["read", "evaluate"] {
            crate::governance::authorize(&tx, &store.history, action, scope)?;
        }
        assessment::commission(&tx, &cmd.request, &r, &install, store.history.actor())?
    } else {
        decision::apply(
            &tx,
            &cmd.request,
            prepared.as_ref(),
            effect,
            (&owner, &cmd.command_id),
        )?
    };
    let mut result = json!({"schema":"receipt/1","command_id":cmd.command_id,"fingerprint":sha,"references":references});
    if let Some(restriction) = restriction {
        let mut target = json!({"experiment":scope});
        if let Action::CancelEvaluation { evaluation, .. } = &cmd.request {
            target["evaluation"] = json!(evaluation);
        }
        result["restriction"] = restriction.finish(
            &store.history,
            cmd.command_id.as_str(),
            target,
            references["state"].clone(),
            false,
        )?;
    }
    let bytes = commands::canonical(&result)?;
    ensure!(bytes.len() <= commands::FRAME, "receipt_too_large");
    tx.execute(
        "INSERT INTO receipts VALUES(?,?,?,?)",
        params![owner, cmd.command_id.as_str(), sha, bytes],
    )?;
    let target = if matches!(cmd.request, Action::Optimize { .. }) {
        "*"
    } else {
        result["references"]["experiment"]
            .as_str()
            .context("missing experiment reference")?
    };
    tx.execute(
        "INSERT INTO receipt_access VALUES(?,?,?,?)",
        params![
            owner,
            cmd.command_id.as_str(),
            store.history.actor(),
            target
        ],
    )?;
    // Most receipts carry only references. These two decisions can also
    // return a terminal diagnostic. Bind it once for the original actor,
    // since replay requires that actor and returns the identical receipt.
    if store.history.actor() != "local"
        && matches!(
            cmd.request,
            Action::Reconcile { .. } | Action::CancelEvaluation { .. }
        )
        && let Some((revision, members)) =
            store.result_view("experiment.receipt", target, &result["references"])?
    {
        crate::governance::decide(
            &tx,
            &store.history,
            store.history.actor(),
            action,
            target,
            crate::governance::material_context("experiment.receipt", &revision, &members),
        )?
        .require()?;
    }
    let action = serde_json::to_value(&cmd.request)?;
    store.history.commit(
        tx,
        &format!(
            "{} {} {sha}",
            action["schema"].as_str().context("missing schema")?,
            cmd.command_id.as_str()
        ),
    )?;
    Ok(Acceptance::Done(result, true))
}

fn deliver(
    home: &Path,
    profile: Option<&Path>,
    cmd: Command,
    sha: &str,
    generated: bool,
    session: &mut crate::storage::Session,
) -> Result<Value> {
    let create = matches!(cmd.request, Action::Start { .. }) && cmd.on_behalf_of.is_none();
    let store = session.open(cmd.on_behalf_of.as_deref(), || {
        Store::for_write(home, create)
    })?;
    if generated {
        // This client-side hint is neither a receipt nor proof of acceptance.
        let path = store
            .root
            .join("requests")
            .join(format!("{}.json", cmd.command_id.as_str()));
        evidence::save(
            &path,
            &json!({"command_id":cmd.command_id,"fingerprint":sha}),
        )?;
    }
    decide(store, profile, cmd, sha, None)
}

pub(crate) struct Observation {
    job: std::thread::JoinHandle<Result<Value>>,
    profile: PathBuf,
    command: Command,
    sha: String,
}

impl Observation {
    pub async fn finish(self, writer: &crate::runtime::Writer<'_>) -> Result<Value> {
        let result = crate::runtime::wait(self.job, || Ok(())).await;
        let mut store = writer.borrow_mut();
        store
            .runtime
            .as_mut()
            .context("missing controller")?
            .observing = false;
        // A restriction or a concurrent receipt can supersede the request.
        // Re-evaluate before accepting the result or committing any release.
        decide(
            &mut store,
            Some(&self.profile),
            self.command,
            &self.sha,
            Some(result),
        )
    }
}

fn decide(
    store: &mut Store,
    profile: Option<&Path>,
    cmd: Command,
    sha: &str,
    observed: Option<Result<Value>>,
) -> Result<Value> {
    let (result, new) = match accept(store, profile, &cmd, sha, observed) {
        Ok(Acceptance::Done(result, new)) => (result, new),
        Ok(Acceptance::Observing(job)) => {
            let rt = store.runtime.as_mut().context("missing controller")?;
            ensure!(rt.launch.is_none() && !rt.observing, "controller_busy");
            rt.launch = Some(crate::runtime::Launch::Observe(
                store.history.actor().into(),
                Box::new(Observation {
                    job,
                    profile: profile.context("installation_required")?.to_owned(),
                    command: cmd,
                    sha: sha.to_owned(),
                }),
            ));
            rt.observing = true;
            return Ok(Value::Null);
        }
        Err(err) => {
            if !err.to_string().starts_with("outcome_unknown") {
                crate::governance::denial(
                    &store.history,
                    "experiment.command",
                    "command_rejected",
                )?;
                let tx = store.db.transaction_with_behavior(Immediate)?;
                if let Some(conflict) = err.downcast_ref::<crate::inference::Conflict>() {
                    conflict.freeze(&tx)?;
                }
                store
                    .history
                    .commit(tx, &format!("denied {} {sha}", cmd.command_id.as_str()))?;
            }
            return Err(err);
        }
    };
    let resume = match cmd.request {
        Action::Resume {
            experiment,
            steps,
            load,
        } => Some((experiment, steps, None, load)),
        Action::Evaluate {
            experiment,
            evaluation,
            steps,
        } => Some((experiment, steps, Some(evaluation), None)),
        _ => None,
    };
    if new && let Some((experiment, steps, evaluation, load)) = resume {
        let launch = crate::runtime::Resume {
            evaluation,
            load,
            actor: store.history.actor().into(),
            experiment,
            steps,
            installation: Installation::load(profile.context("installation_required")?)?,
        };
        if let Some(rt) = &mut store.runtime {
            ensure!(rt.launch.is_none(), "resume in progress");
            rt.launch = Some(crate::runtime::Launch::Resume(Box::new(launch)));
        } else {
            crate::runtime::offline(launch.run(&std::cell::RefCell::new(store)))?;
        }
    }
    Ok(result)
}
pub fn resume_error(err: anyhow::Error) -> anyhow::Error {
    let code = err.to_string();
    if code.ends_with("_capacity_unavailable")
        || code.ends_with("_budget_exhausted")
        || code.starts_with("budget_exhausted ")
        || code == "budget_frozen"
        || code == "essential_capture_unavailable"
        || code.starts_with("capability_unverified ")
    {
        return anyhow::anyhow!("resume_accepted: {err}");
    }
    if matches!(
        err.to_string().as_str(),
        "grant_denied"
            | "restriction_pending"
            | "role_denied"
            | "policy_denied"
            | "representation_denied"
            | "live_revocation_unavailable"
    ) {
        return anyhow::anyhow!("resume_accepted_action_denied");
    }
    err.context("outcome_unknown: resume accepted, inspect the receipt and experiment")
}
pub fn submit(home: &Path, profile: Option<&Path>) -> Result<()> {
    let result = commands::read(std::io::stdin().lock());
    commands::write(
        std::io::stdout().lock(),
        &framed(
            home,
            profile,
            result,
            &mut crate::storage::Session::default(),
        ),
    )
}
pub fn framed(
    home: &Path,
    profile: Option<&Path>,
    input: Result<(Command, String)>,
    session: &mut crate::storage::Session,
) -> Value {
    let result = input.and_then(|(cmd, sha)| deliver(home, profile, cmd, &sha, false, session));
    result.unwrap_or_else(public_error)
}
pub fn public_error(e: anyhow::Error) -> Value {
    let code = e.to_string();
    if let Some(head) = code
        .strip_prefix("baseline_changed ")
        .filter(|s| crate::record::valid_id(s))
    {
        return json!({"schema":"error/1","code":"baseline_changed","current":head});
    }
    let public = if code.starts_with("outcome_unknown") {
        "outcome_unknown"
    } else if code.starts_with("capability_unverified ") {
        "capability_unverified"
    } else if code.starts_with("isolation_unverified ") {
        "isolation_unverified"
    } else if code.starts_with("budget_exhausted ") {
        "budget_exhausted"
    } else if matches!(
        code.as_str(),
        "command_conflict"
            | "plan_changed"
            | "previously_exposed_material"
            | "independence_unknown"
            | "experiment_not_active"
            | "required_activity_open"
            | "retry_unavailable"
            | "findings_required"
            | "resume_accepted_action_denied"
            | "representation_denied"
            | "grant_denied"
            | "restriction_pending"
            | "policy_denied"
            | "role_denied"
            | "receipt_actor_mismatch"
            | "live_revocation_unavailable"
            | "inference_budget_exhausted"
            | "inference_capacity_unavailable"
            | "tool_capacity_unavailable"
            | "guest_capacity_unavailable"
            | "method_capacity_unavailable"
            | "tool_budget_exhausted"
            | "budget_frozen"
            | "essential_capture_unavailable"
            | "inference_in_progress"
            | "execution_evidence_unavailable"
            | "execution_evidence_conflict"
            | "original_controller_required"
            | "retirement_mismatch"
            | "environment_instance_required"
            | "environment_instance_mismatch"
            | "environment_instance_used"
            | "inference_evidence_unavailable"
            | "inference_evidence_conflict"
            | "reconciliation_unavailable"
    ) {
        &code
    } else {
        "command_rejected"
    };
    json!({"schema":"error/1","code":public})
}

#[cfg(test)]
mod publication_tests;
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        installation::Pins,
        record::{Event, Record, Stage},
    };
    use wire::{Plan, ROLES, Role, digest};
    pub(crate) fn pending() -> (tempfile::TempDir, Store, ExperimentId, Record) {
        with_tasks(Vec::new())
    }
    pub(super) fn with_tasks(
        tasks: Vec<wire::Task>,
    ) -> (tempfile::TempDir, Store, ExperimentId, Record) {
        let temp = tempfile::tempdir().unwrap();
        let mut store = Store::open(temp.path(), true).unwrap();
        let cmd: CommandId = fresh();
        let owner = store.history.owner().to_owned();
        let plan = Plan {
            schema: "workload/2".into(),
            method: "synthetic.1".into(),
            objective: "handoff".into(),
            config: json!({}),
            tasks,
        };
        let d = Definition {
            pins: Pins {
                evaluation: None,
                preservation: None,
                admission: None,
                inference: None,
                tool: None,
                session_sha: None,
                workload_sha: None,
                environment_sha: None,
                observer_sha: None,
                contract: "method/1".into(),
                mechanism: crate::installation::Mechanism::RestrictedWasm,
                method: plan.method.clone(),
                roles: ROLES
                    .into_iter()
                    .map(|role| (role, "a".repeat(64)))
                    .collect(),
                checker_key: false,
            },
            controller: "b".repeat(64),
            plan,
            key: Value::Null,
            selection: None,
        };
        let p = planning::Prepared {
            fingerprint: digest(&d).unwrap(),
            preview: Value::Null,
            definition: d.clone(),
        };
        let action = Action::Start {
            input: serde_json::to_value(&d.plan).unwrap(),
            key: Value::Null,
            expect: None,
            work_funding: "work".into(),
            evaluation_funding: "eval".into(),
        };
        // The deferred receipt foreign key also prevents an incomplete start.
        let tx = store.db.transaction_with_behavior(Immediate).unwrap();
        decision::apply(&tx, &action, Some(&p), None, (&owner, &cmd)).unwrap();
        assert!(tx.commit().is_err());
        for table in [
            "experiments",
            "planned_runs",
            "executions",
            "plans",
            "activities",
            "evaluations",
            "receipts",
        ] {
            assert_eq!(
                store
                    .db
                    .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r
                        .get::<_, i64>(0))
                    .unwrap(),
                0
            );
        }
        let tx = store.db.transaction_with_behavior(Immediate).unwrap();
        let refs = decision::apply(&tx, &action, Some(&p), None, (&owner, &cmd)).unwrap();
        tx.execute(
            "INSERT INTO receipts VALUES(?,?,?,?)",
            params![
                owner,
                cmd.as_str(),
                "d".repeat(64),
                serde_json::to_vec(&refs).unwrap()
            ],
        )
        .unwrap();
        store.history.commit(tx, "fixture.start").unwrap();
        let e = serde_json::from_value(refs["experiment"].clone()).unwrap();
        let r = Record {
            review: None,
            schema: "record/3".into(),
            run: refs["runs"][0].as_str().unwrap().into(),
            command: cmd.as_str().into(),
            definition: d,
            fingerprint: p.fingerprint,
            log: vec![],
        };
        store.create(&r).unwrap();
        (temp, store, e, r)
    }
    #[test]
    fn result_views_link_an_outcome_to_only_its_task_inputs() -> Result<()> {
        use crate::governance::{pin, result_pins};
        let case = json!({"prompt":{"x":"private text"}});
        let (_dir, mut store, e, mut r) = with_tasks(vec![wire::Task {
            id: "first".into(),
            input: case.clone(),
            needs: vec![],
            outputs: vec!["answer".into()],
        }]);
        let scope = e.as_str();
        let mut cancelled = r.clone();
        cancelled.log.push(Event::Cancelled);
        assert!(result_pins(&cancelled)?.is_empty());
        for view in ["show", "report", "run"] {
            let summary = query::summary(&store, &r.run)?;
            assert!(store.result_view(view, scope, &summary)?.is_none());
        }
        let pending = query::inspect(&store, &e, false)?;
        assert!(
            store
                .result_view("experiment.show", scope, &pending)?
                .is_none()
        );
        crate::tests::start(&mut store, &mut r);
        assert!(result_pins(&r)?.is_empty());
        for (view, only_open) in [("experiment.show", false), ("experiment.obligations", true)] {
            let running = query::inspect(&store, &e, only_open)?;
            assert_eq!(
                running["unresolved_operations"][0]["reconciliation"],
                "pending"
            );
            assert!(store.result_view(view, scope, &running)?.is_none());
        }
        store.advance(
            &mut r,
            Event::Failure {
                reason: crate::Failure::Deadline,
            },
        )?;

        let summary = query::summary(&store, &r.run)?;
        let (revision, members) = store.result_view("show", scope, &summary)?.unwrap();
        assert_eq!(revision, digest(&r)?);
        assert_eq!(members, std::collections::BTreeSet::from([pin(&case)?]));
        assert!(store.result_view("show", &r.run, &summary).is_err());
        for (view, only_open) in [("experiment.show", false), ("experiment.obligations", true)] {
            let failed = query::inspect(&store, &e, only_open)?;
            assert_eq!(store.result_view(view, scope, &failed)?.unwrap().1, members);
        }
        // Replaying references to a completed Run still returns no Result.
        let receipt = json!({"experiment":e,"runs":[r.run]});
        assert!(
            store
                .result_view("experiment.receipt", scope, &receipt)?
                .is_none()
        );
        let diagnostic = json!({"experiment":e,"terminal":"timed_out"});
        assert_eq!(
            store
                .result_view("experiment.receipt", scope, &diagnostic)?
                .unwrap()
                .1,
            members
        );
        Ok(())
    }
    #[test]
    fn revocation_rechecks_an_issued_assignment_without_claiming_a_stop() {
        issued_revocation(false);
    }

    #[test]
    fn a_fenced_offer_cannot_use_an_unrecorded_replacement_path() {
        issued_revocation(true);
    }

    fn issued_revocation(outage: bool) {
        let (temp, store, e, mut record) = pending();
        drop(store);
        let apply = |change: Value| {
            let file = temp.path().join("admin.json");
            std::fs::write(&file, serde_json::to_vec(&change).unwrap()).unwrap();
            crate::governance::Cli::Apply {
                file,
                command_id: None,
            }
            .run(temp.path(), None, &mut crate::storage::Session::default())
            .unwrap()
        };
        apply(
            json!({"schema":"actor.create/1","actor":"worker","kind":"human","roles":["researcher"]}),
        );
        let expires = 2_000_000_000_i64
            + std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64;
        apply(
            json!({"schema":"representation.issue/1","actor":"worker","action":"execute","target":e,"expires":expires}),
        );
        let grant = json!({"schema":"grant.issue/1","subject":"worker","action":"execute","target":e,"expires":expires});
        let fallback = apply(grant.clone());
        let first = apply(grant);
        let mut store = Store::open(temp.path(), true)
            .unwrap()
            .acting(Some("worker"))
            .unwrap();
        let operation = id();
        let role = Role::Executor;
        let request = record.request(role, &operation).unwrap();
        store
            .advance(
                &mut record,
                Event::Start {
                    instance_sha: None,
                    role,
                    operation: operation.clone(),
                    request_sha: digest(&request).unwrap(),
                },
            )
            .unwrap();
        drop(store);
        let revoke = |key: &Value| {
            apply(
                json!({"schema":"grant.revoke/1","grant":key["grant"],"revision":key["revision"]}),
            )
        };
        let affected = |key: &Value| {
            crate::governance::Cli::Affected {
                grant: Some(key["grant"].as_str().unwrap().into()),
                revision: key["revision"].as_i64(),
                policy: None,
            }
            .run(temp.path(), None, &mut crate::storage::Session::default())
            .unwrap()
        };
        if outage {
            let mut store = Store::open(temp.path(), true).unwrap();
            let access = store.history.guard().join("access");
            let saved = temp.path().join("saved");
            std::fs::rename(&access, &saved).unwrap();
            let file = temp.path().join("admin.json");
            let change = json!({"schema":"grant.revoke/1","grant":first["grant"],"revision":first["revision"]});
            std::fs::write(&file, serde_json::to_vec(&change).unwrap()).unwrap();
            let result = crate::governance::Cli::Apply {
                file,
                command_id: None,
            }
            .run(
                temp.path(),
                None,
                &mut crate::storage::Session {
                    resident: Some(&mut store),
                    local: None,
                },
            )
            .unwrap();
            std::fs::rename(saved, access).unwrap();
            drop(store);
            assert_eq!(result["restriction"]["recording"], "pending");
            assert_eq!(affected(&first)["decisions"][0]["reason"], "authority_lost");
            apply(json!({"schema":"restriction.reconcile/1","command":result["command_id"]}));
            let store = Store::open(temp.path(), true)
                .unwrap()
                .acting(Some("worker"))
                .unwrap();
            store.permit("execute", e.as_str()).unwrap();
            assert!(store.exchange(&request, &"a".repeat(64)).is_err());
            return;
        }
        assert_eq!(revoke(&first)["reassessed"], 1);
        assert_eq!(
            affected(&first)["decisions"][0]["last_decision_permitted"],
            true
        );
        assert_eq!(affected(&fallback)["decisions"][0]["operation"], operation);
        assert_eq!(revoke(&fallback)["reassessed"], 1);
        let after = affected(&first);
        assert_eq!(after["decisions"][0]["last_decision_permitted"], false);
        assert_eq!(after["decisions"][0]["reconciliation"], "pending");
        assert_eq!(after["stop_verified"], false);
        let store = Store::open(temp.path(), true)
            .unwrap()
            .acting(Some("worker"))
            .unwrap();
        assert!(store.exchange(&request, &"a".repeat(64)).is_err());
    }

    #[test]
    fn readers_hold_a_permitted_snapshot_while_one_writer_advances() {
        let (tmp, mut writer, e, mut r) = pending();
        let reader = Store::inspect(tmp.path()).unwrap();
        reader.permit("read", e.as_str()).unwrap();
        let before = query::inspect(&reader, &e, false).unwrap();
        assert!(Store::open(tmp.path(), true).is_err());
        let op = id();
        let request_sha = digest(&r.request(Role::Executor, &op).unwrap()).unwrap();
        writer
            .advance(
                &mut r,
                Event::Start {
                    instance_sha: None,
                    role: Role::Executor,
                    operation: op,
                    request_sha,
                },
            )
            .unwrap();
        assert_eq!(query::inspect(&reader, &e, false).unwrap(), before);
        let later = Store::inspect(tmp.path()).unwrap();
        later.permit("read", e.as_str()).unwrap();
        let during = query::inspect(&later, &e, false).unwrap();
        assert_eq!(during["runs"][0]["state"], "running");
        assert_eq!(during["unresolved_operations"].as_array().unwrap().len(), 1);
        execution::reconcile(&mut writer, &e, None).unwrap();
        assert_eq!(query::inspect(&later, &e, false).unwrap(), during);
        let after = Store::open(tmp.path(), false).unwrap();
        assert_eq!(
            query::inspect(&after, &e, false).unwrap()["runs"][0]["state"],
            "failed"
        );
    }

    #[test]
    fn restart_after_issue_keeps_identity_and_closes_unknown_work_once() {
        let (temp, mut store, e, mut r) = pending();
        let op = id();
        let req = r.request(Role::Executor, &op).unwrap();
        store
            .advance(
                &mut r,
                Event::Start {
                    instance_sha: None,
                    role: Role::Executor,
                    operation: op.clone(),
                    request_sha: digest(&req).unwrap(),
                },
            )
            .unwrap();
        drop(store);
        let mut store = Store::open(temp.path(), true).unwrap();
        let before = query::inspect(&store, &e, false).unwrap();
        assert_eq!(before["unresolved_operations"][0]["id"], op);
        execution::reconcile(&mut store, &e, None).unwrap();
        execution::reconcile(&mut store, &e, None).unwrap();
        let after = query::inspect(&store, &e, false).unwrap();
        assert_eq!(store.load(&r.run).unwrap().verify().unwrap(), Stage::Failed);
        assert_eq!(after["operations"].as_array().unwrap().len(), 1);
        assert_eq!(after["operations"][0]["id"], op);
        assert_eq!(after["activities"][0]["reason"], "interrupted");
        assert_eq!(after["assignments"][0]["state"], "closed");
        assert_eq!(after["runs"][0]["state"], "failed");
    }
}

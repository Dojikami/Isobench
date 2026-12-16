//! One durable decision per local command. Redelivery returns the original
//! references. An accepted resume is never a second request for execution.
mod decision;
pub mod execution;
mod query;
use crate::{
    Inputs, Installation, evidence, planning,
    record::Definition,
    storage::{Store, id},
};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior::Immediate, params};
use serde_json::{Value, json};
use std::path::Path;
use wire::commands::{
    self, Action, Command, CommandId, ExperimentId, ObligationId, OperationId, RunId,
};

fn fresh<T: TryFrom<String, Error = &'static str>>() -> T {
    T::try_from(id()).expect("random ID")
}
#[derive(clap::Subcommand)]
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
    Cancel {
        experiment: ExperimentId,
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
        #[arg(long)]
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
#[derive(clap::Subcommand)]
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
    ) -> Result<Value> {
        let request = match self {
            Self::List => return query::list(&Store::open(home, false)?.db),
            Self::Show { experiment } => {
                return query::inspect(&Store::open(home, false)?, &experiment, false);
            }
            Self::Obligations { experiment } => {
                return query::inspect(&Store::open(home, false)?, &experiment, true);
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
            Self::Resume { experiment, steps } => Action::Resume { experiment, steps },
            Self::Retry { experiment, run } => Action::Retry { experiment, run },
            Self::Conclude {
                experiment,
                findings,
            } => Action::Conclude {
                experiment,
                findings,
            },
            Self::Cancel { experiment } => Action::Cancel { experiment },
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
        let cmd = Command {
            command_id: command_id.unwrap_or_else(fresh),
            on_behalf_of: None,
            request,
        };
        let (cmd, sha) = commands::decode(&serde_json::to_vec(&cmd)?)?;
        eprintln!("command_id {}", cmd.command_id.as_str());
        deliver(home, profile, cmd, &sha)
    }
}

fn receipt(
    db: &Connection,
    owner: &str,
    cmd: &CommandId,
    sha: Option<&str>,
) -> Result<Option<Value>> {
    let found: Option<(String, Vec<u8>)> = db
        .query_row(
            "SELECT fingerprint,response FROM receipts WHERE caller=? AND command=?",
            params![owner, cmd.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((fingerprint, body)) = found {
        ensure!(sha.is_none_or(|s| s == fingerprint), "command_conflict");
        return Ok(Some(wire::decode(&body)?));
    }
    Ok(None)
}
pub fn get(home: &Path, cmd: &CommandId) -> Result<Value> {
    let store = Store::open(home, false)?;
    receipt(&store.db, store.history.owner(), cmd, None)?.context("receipt_missing")
}

fn accept(
    store: &mut Store,
    profile: Option<&Path>,
    cmd: &Command,
    sha: &str,
) -> Result<(Value, bool)> {
    let owner = store.history.owner().to_owned();
    if let Some(v) = receipt(&store.db, &owner, &cmd.command_id, Some(sha))? {
        return Ok((v, false));
    }
    ensure!(cmd.on_behalf_of.is_none(), "delegation_unavailable");
    let load = || Installation::load(profile.context("installation_required")?);
    let prepared = match &cmd.request {
        Action::Start { input, key, .. } => Some(planning::prepare_input(
            input.clone(),
            key.clone(),
            None,
            Some(store),
            &load()?,
            None,
        )?),
        Action::Resume { experiment, .. } => {
            decision::active(&store.db, experiment)?;
            execution::validate(store, experiment, &load()?)?;
            None
        }
        Action::Cancel { experiment } => {
            decision::active(&store.db, experiment)?;
            execution::reconcile(store, experiment)?;
            None
        }
        _ => None,
    };
    let tx = store.db.transaction_with_behavior(Immediate)?;
    ensure!(
        receipt(&tx, &owner, &cmd.command_id, Some(sha))?.is_none(),
        "concurrent_delivery"
    );
    let references = decision::apply(&tx, &cmd.request, prepared.as_ref())?;
    let result = json!({"schema":"receipt/1","command_id":cmd.command_id,"fingerprint":sha,"references":references});
    let bytes = commands::canonical(&result)?;
    ensure!(bytes.len() <= commands::FRAME, "receipt_too_large");
    tx.execute(
        "INSERT INTO receipts VALUES(?,?,?,?)",
        params![owner, cmd.command_id.as_str(), sha, bytes],
    )?;
    let action = serde_json::to_value(&cmd.request)?;
    store.history.commit(
        tx,
        &format!(
            "{} {} {sha}",
            action["schema"].as_str().context("missing schema")?,
            cmd.command_id.as_str()
        ),
    )?;
    Ok((result, true))
}

fn deliver(home: &Path, profile: Option<&Path>, cmd: Command, sha: &str) -> Result<Value> {
    let mut store = Store::open(home, true)?;
    let (result, new) = match accept(&mut store, profile, &cmd, sha) {
        Ok(v) => v,
        Err(err) => {
            if !err.to_string().starts_with("outcome_unknown") {
                let tx = store.db.transaction_with_behavior(Immediate)?;
                store
                    .history
                    .commit(tx, &format!("denied {} {sha}", cmd.command_id.as_str()))?;
            }
            return Err(err);
        }
    };
    if new && let Action::Resume { experiment, steps } = cmd.request {
        let i = Installation::load(profile.context("installation_required")?)?;
        execution::drive(&mut store, &experiment, &i, steps)?;
    }
    Ok(result)
}
pub fn submit(home: &Path, profile: Option<&Path>) -> Result<()> {
    let result = commands::read(std::io::stdin().lock())
        .and_then(|(cmd, sha)| deliver(home, profile, cmd, &sha));
    let response = result.unwrap_or_else(|e| {
        let code = e.to_string();
        let public = if code.starts_with("outcome_unknown") {
            "outcome_unknown"
        } else if matches!(
            code.as_str(),
            "command_conflict"
                | "plan_changed"
                | "experiment_not_active"
                | "required_activity_open"
                | "retry_unavailable"
                | "findings_required"
                | "delegation_unavailable"
        ) {
            &code
        } else {
            "command_rejected"
        };
        json!({"schema":"error/1","code":public})
    });
    commands::write(std::io::stdout().lock(), &response)
}

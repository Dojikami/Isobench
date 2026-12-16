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
        let generated = command_id.is_none();
        let cmd = Command {
            command_id: command_id.unwrap_or_else(fresh),
            on_behalf_of: None,
            request,
        };
        let (cmd, sha) = commands::decode(&serde_json::to_vec(&cmd)?)?;
        eprintln!("command_id {}", cmd.command_id.as_str());
        deliver(home, profile, cmd, &sha, generated)
    }
}

pub(super) fn receipt(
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
    let references = decision::apply(
        &tx,
        &cmd.request,
        prepared.as_ref(),
        (&owner, &cmd.command_id),
    )?;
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

fn deliver(
    home: &Path,
    profile: Option<&Path>,
    cmd: Command,
    sha: &str,
    generated: bool,
) -> Result<Value> {
    let mut store = Store::open(home, true)?;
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
        let mut run = || -> Result<()> {
            let i = Installation::load(profile.context("installation_required")?)?;
            execution::drive(&mut store, &experiment, &i, steps)
        };
        run().context("outcome_unknown: resume accepted, inspect the receipt and experiment")?;
    }
    Ok(result)
}
pub fn submit(home: &Path, profile: Option<&Path>) -> Result<()> {
    let result = commands::read(std::io::stdin().lock())
        .and_then(|(cmd, sha)| deliver(home, profile, cmd, &sha, false));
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

#[cfg(test)]
mod publication_tests;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        installation::Pins,
        record::{Event, Record, Stage},
    };
    use wire::{Plan, ROLES, Role, digest};
    pub(super) fn pending() -> (tempfile::TempDir, Store, ExperimentId, Record) {
        let temp = tempfile::tempdir().unwrap();
        let mut store = Store::open(temp.path(), true).unwrap();
        let cmd: CommandId = fresh();
        let owner = store.history.owner().to_owned();
        let plan = Plan {
            schema: "workload/2".into(),
            method: "synthetic.1".into(),
            objective: "handoff".into(),
            config: json!({}),
            tasks: vec![],
        };
        let d = Definition {
            pins: Pins {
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
        decision::apply(&tx, &action, Some(&p), (&owner, &cmd)).unwrap();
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
        let refs = decision::apply(&tx, &action, Some(&p), (&owner, &cmd)).unwrap();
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
    fn restart_after_issue_keeps_identity_and_closes_unknown_work_once() {
        let (temp, mut store, e, mut r) = pending();
        let op = id();
        let req = r.request(Role::Executor, &op).unwrap();
        store
            .advance(
                &mut r,
                Event::Start {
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
        execution::reconcile(&mut store, &e).unwrap();
        execution::reconcile(&mut store, &e).unwrap();
        let after = query::inspect(&store, &e, false).unwrap();
        assert_eq!(store.load(&r.run).unwrap().verify().unwrap(), Stage::Failed);
        assert_eq!(after["operations"].as_array().unwrap().len(), 1);
        assert_eq!(after["operations"][0]["id"], op);
        assert_eq!(after["activities"][0]["reason"], "interrupted");
        assert_eq!(after["assignments"][0]["state"], "closed");
        assert_eq!(after["runs"][0]["state"], "failed");
    }
}

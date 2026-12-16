mod catalog;
mod evidence;
mod experiment;
mod identity;
mod installation;
mod integrity;
mod planning;
mod provision;
mod record;
mod storage;
#[cfg(test)]
mod tests;
use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};
use installation::Installation;
#[cfg(test)]
use record::Definition;
use record::{Event, Failure, Record, valid_id};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};
use storage::{Store, id};
#[cfg(test)]
use wire::Plan;
use wire::{Output, ROLES, Role, digest, hash};

#[derive(Parser)]
#[command(
    version,
    about = "Run isolated workload methods and verify sealed handoffs"
)]
struct Cli {
    /// Private controller directory. Use a fresh directory for this release.
    #[arg(long, global = true, env = "ISOBENCH_HOME")]
    home: Option<PathBuf>,
    /// Operator-controlled method bindings, never sourced from a plan or record.
    #[arg(long, global = true)]
    profile: Option<PathBuf>,
    #[command(subcommand)]
    action: Command,
}
#[derive(clap::Args)]
struct Inputs {
    file: PathBuf,
    /// Separate file of protected assessment inputs. Never sent to work.
    #[arg(long)]
    key: Option<PathBuf>,
}
#[derive(Subcommand)]
enum Command {
    /// Manage a frozen investigation and its activities.
    Experiment {
        #[arg(long, global = true)]
        command_id: Option<wire::commands::CommandId>,
        #[command(subcommand)]
        action: experiment::Cli,
    },
    /// Retrieve a command receipt or submit one locally framed command.
    #[command(name = "command")]
    Receipt {
        #[command(subcommand)]
        action: experiment::Receipt,
    },
    /// Verify every recovery entry, checkpoint and database row. Optionally save a new SQLite snapshot.
    Integrity {
        #[arg(long)]
        snapshot: Option<PathBuf>,
        /// Finish only a verified pending publication under the installation writer lock.
        #[arg(long, conflicts_with = "snapshot")]
        finish_publication: bool,
    },
    /// Show static operation declarations without testing health.
    Describe,
    /// Refresh the local preflight observation or check an existing reading.
    Probe {
        #[arg(long)]
        check: Option<PathBuf>,
    },
    /// Register and inspect immutable logical definitions.
    Catalog {
        #[command(subcommand)]
        action: catalog::CatalogCommand,
    },
    /// Print an installation for a reviewed module. Edit individual role bindings as needed.
    Bind {
        method: String,
        module: PathBuf,
        #[arg(long)]
        checker_key: bool,
    },
    /// Validate a definition and display the execution fingerprint.
    Plan(Inputs),
    /// Commit a run. A repeated command returns the current record without advancing it.
    Run {
        #[command(flatten)]
        inputs: Inputs,
        #[arg(long)]
        command_id: Option<String>,
        /// One-based matrix coordinate, as shown by plan.
        #[arg(long)]
        combination: Option<usize>,
        #[arg(long)]
        repetition: Option<usize>,
        #[arg(long)]
        expect: Option<String>,
        #[arg(long)]
        steps: Option<u8>,
    },
    Resume {
        run: String,
        #[arg(long)]
        steps: Option<u8>,
    },
    Cancel {
        run: String,
    },
    List,
    Show {
        run: String,
    },
    /// Render a non-authoritative view from states and verdicts only.
    Report {
        run: String,
    },
    /// Create a private data-only record, including all protected inputs.
    Export {
        run: String,
        dir: PathBuf,
        #[arg(long)]
        include_protected: bool,
    },
    /// Verify a trusted external digest. Optionally supply an installation for replay.
    Check {
        dir: PathBuf,
        #[arg(long)]
        expect: String,
    },
    #[command(hide = true, name = "__role")]
    Role,
}

fn build() -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut sha = Sha256::new();
    std::io::copy(&mut fs::File::open(std::env::current_exe()?)?, &mut sha)?;
    Ok(format!("{:x}", sha.finalize()))
}
fn finish(r: &Record, op: &str, output: Output) -> Result<Event> {
    Ok(match output {
        Output::Submission(submission) => {
            submission.validate(&r.definition.plan)?;
            Event::Seal {
                seal: r.seal(op, &submission)?,
                submission,
            }
        }
        Output::Assessment(assessment) => {
            let (s, seal) = r.submission().context("missing handoff")?;
            assessment.validate(s, seal)?;
            Event::Assessed { assessment }
        }
        Output::Checked(agrees) => Event::Checked {
            agrees,
            independence: record::Independence::NotEstablished,
        },
        Output::Rejected => Event::Failure {
            reason: Failure::Rejected,
        },
        _ => bail!("invalid response"),
    })
}
fn drive(
    db: &mut Store,
    mut r: Record,
    installation: &Installation,
    steps: Option<u8>,
) -> Result<Value> {
    ensure!(
        r.definition.pins == installation.pins && r.definition.controller == build()?,
        "installation changed"
    );
    if let Some(selection) = &r.definition.selection {
        selection.current(installation, &r.definition)?;
    }
    db.recover(&mut r)?;
    for _ in 0..steps.unwrap_or(3) {
        let Some(role) = r.verify()?.next() else {
            break;
        };
        let operation = id();
        let req = r.request(role, &operation)?;
        db.advance(
            &mut r,
            Event::Start {
                role,
                operation: operation.clone(),
                request_sha: digest(&req)?,
            },
        )?;
        let event = match installation.invoke(&req) {
            Ok(output) => finish(&r, &operation, output).unwrap_or(Event::Failure {
                reason: Failure::InvalidReply,
            }),
            Err(err) if err.is::<supervision::Deadline>() => Event::Failure {
                reason: Failure::Deadline,
            },
            Err(_) => Event::Failure {
                reason: Failure::Unavailable,
            },
        };
        db.advance(&mut r, event)?;
    }
    db.load(&r.run)?.summary(r.verify()?)
}

fn check(dir: &Path, expect: &str, profile: Option<&Path>) -> Result<Value> {
    ensure!(fs::symlink_metadata(dir)?.is_dir(), "invalid export");
    let record: Record = evidence::checked(&dir.join("record.json"), expect)?;
    ensure!(digest(&record)? == expect, "noncanonical record");
    let stage = record.verify()?;
    ensure!(!stage.running(), "unsettled operation");
    let mut result = record.summary(stage)?;
    result["integrity"] = json!("verified");
    result["semantic_recheck"] = json!("unverified");
    if let Some(p) = profile {
        let install = Installation::load(p)?;
        ensure!(record.recheck(&install)?, "method verification disagreed");
        result["semantic_recheck"] = json!("agreed");
    }
    Ok(result)
}
fn run(cli: Cli) -> Result<Value> {
    let install = || Installation::load(cli.profile.as_deref().context("supply --profile")?);
    let store = |write| Store::open(cli.home.as_deref().context("supply --home")?, write);
    match cli.action {
        Command::Experiment { action, command_id } => action.execute(
            cli.home.as_deref().context("supply --home")?,
            cli.profile.as_deref(),
            command_id,
        ),
        Command::Receipt {
            action: experiment::Receipt::Get { command_id },
        } => experiment::get(cli.home.as_deref().context("supply --home")?, &command_id),
        Command::Receipt {
            action: experiment::Receipt::Submit,
        } => unreachable!(),
        Command::Integrity {
            snapshot,
            finish_publication,
        } => {
            if finish_publication {
                return Store::finish_publication(cli.home.as_deref().context("supply --home")?);
            }
            let db = store(false)?;
            if let Some(dest) = snapshot {
                db.snapshot(&dest)
            } else {
                Ok(db.history.status())
            }
        }
        Command::Describe => Ok(serde_json::to_value(
            provision::Description::for_installation(&install()?.pins, &build()?)?,
        )?),
        Command::Probe { check } => Ok(serde_json::to_value(provision::Probe::query(
            &install()?,
            check.as_deref(),
        )?)?),
        Command::Catalog { action } => action.run(cli.home.as_deref().context("supply --home")?),
        Command::Bind {
            method,
            module,
            checker_key,
        } => {
            ensure!(wire::id(&method), "bad method revision");
            let path = module.canonicalize()?;
            let sha = hash(&evidence::bytes(&path)?);
            let roles: std::collections::BTreeMap<_, _> = ROLES
                .into_iter()
                .map(|r| (r, json!({"file":path,"sha256":sha})))
                .collect();
            Ok(
                json!({"schema":"installation/2","contract":"method/1","mechanism":installation::Mechanism::RestrictedWasm,"method":method,"roles":roles,"checker_key":checker_key}),
            )
        }
        Command::Plan(inputs) => {
            Ok(planning::prepare(inputs, cli.home.as_deref(), &install()?, None)?.preview)
        }
        Command::Run {
            inputs,
            command_id,
            combination,
            repetition,
            expect,
            steps,
        } => {
            let command = command_id.unwrap_or_else(id);
            ensure!(valid_id(&command), "invalid command id");
            let key = if let Some(f) = inputs.key {
                wire::decode(&evidence::bytes(&f)?)?
            } else {
                Value::Null
            };
            let input: Value = wire::decode(&evidence::bytes(&inputs.file)?)?;
            let sha = hash(&wire::commands::canonical(
                &json!({"schema":"run.start/1","command_id":command,
                "input":input,"key":key,"combination":combination,"repetition":repetition,"expect":expect,"steps":steps}),
            )?);
            let replay = |db: &Store| -> Result<Option<Value>> {
                let cmd = command.parse().map_err(anyhow::Error::msg)?;
                if let Some(v) = experiment::receipt(&db.db, db.history.owner(), &cmd, Some(&sha))?
                {
                    let run = v["references"]["run"]
                        .as_str()
                        .context("command_conflict")?;
                    let r = db.load(run)?;
                    return Ok(Some(r.summary(r.verify()?)?));
                }
                Ok(None)
            };
            let home = cli.home.as_deref().context("supply --home")?;
            if home.join("controller.sqlite").try_exists()?
                && let Some(v) = replay(&store(false)?)?
            {
                return Ok(v);
            }
            let install = install()?;
            let prepared = planning::prepare_input(
                input,
                key,
                Some(home),
                None,
                &install,
                Some((combination, repetition)),
            )?;
            ensure!(
                expect.is_none_or(|s| prepared.fingerprint == s),
                "plan_changed: changed fingerprint"
            );
            let definition = prepared.definition;
            let fingerprint = digest(&definition)?;
            let mut db = store(true)?;
            if let Some(v) = replay(&db)? {
                return Ok(v);
            }
            let r = Record {
                schema: "record/3".into(),
                run: id(),
                command,
                definition,
                fingerprint,
                log: vec![],
            };
            db.create_with_receipt(&r, Some(&sha))?;
            drive(&mut db, r, &install, steps)
        }
        Command::Resume { run, steps } => {
            let mut db = store(true)?;
            experiment::execution::standalone(&db.db, &run)?;
            let r = db.load(&run)?;
            drive(&mut db, r, &install()?, steps)
        }
        Command::Cancel { run } => {
            let mut db = store(true)?;
            experiment::execution::standalone(&db.db, &run)?;
            let mut r = db.load(&run)?;
            db.recover(&mut r)?;
            ensure!(r.verify()?.next().is_some(), "no pending action");
            db.advance(&mut r, Event::Cancelled)?;
            r.summary(r.verify()?)
        }
        Command::List => Ok(json!({"runs":store(false)?.list()?})),
        Command::Show { run } => {
            let r = store(false)?.load(&run)?;
            r.summary(r.verify()?)
        }
        Command::Report { run } => {
            let r = store(false)?.load(&run)?;
            let i = install()?;
            ensure!(i.pins == r.definition.pins, "report reader changed");
            let mut result = r.summary(r.verify()?)?;
            result["view"] = match i.invoke(&r.request(Role::Reader, "view")?) {
                Ok(Output::View(view)) => json!({"available":true,"data":view}),
                _ => json!({"available":false}),
            };
            Ok(result)
        }
        Command::Export {
            run,
            dir,
            include_protected,
        } => {
            ensure!(include_protected, "export requires --include-protected");
            let db = store(false)?;
            experiment::execution::exportable(&db, &run)?;
            let r = db.load(&run)?;
            ensure!(!r.verify()?.running(), "operation unresolved");
            let mut b = fs::DirBuilder::new();
            b.recursive(false);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                b.mode(0o700);
            }
            b.create(&dir)?;
            let sha = evidence::save(&dir.join("record.json"), &r)?;
            check(&dir, &sha, None)
        }
        Command::Check { dir, expect } => check(&dir, &expect, cli.profile.as_deref()),
        Command::Role => unreachable!(),
    }
}
fn main() -> Result<()> {
    let cli = Cli::parse();
    if matches!(
        cli.action,
        Command::Receipt {
            action: experiment::Receipt::Submit
        }
    ) {
        return experiment::submit(
            cli.home.as_deref().context("supply --home")?,
            cli.profile.as_deref(),
        );
    }
    if matches!(cli.action, Command::Role) {
        return supervision::child();
    }
    println!("{}", serde_json::to_string(&run(cli)?)?);
    Ok(())
}

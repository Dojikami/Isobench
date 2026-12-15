mod analysis;
mod bundle;
mod controller;
mod evidence;
mod storage;
mod study;
mod supervisor;
mod worker;
use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use contracts::{Plan, digest, read, valid_id};
use serde_json::{Value, json};
use std::{env, fs::File, path::PathBuf};
use storage::{Store, id};

#[derive(Parser)]
#[command(version, about = "Run reproducible AI experiments")]
struct Cli {
    /// Private controller directory (defaults to ~/.isobench).
    #[arg(long, global = true, env = "ISOBENCH_HOME")]
    home: Option<PathBuf>,
    /// Explicitly trusted executable profile. Never loaded from the experiment.
    #[arg(long, global = true)]
    adapter: Option<PathBuf>,
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Run a prospective optimization study on fresh cases.
    #[command(subcommand)]
    Study(study::Command),
    /// Validate the plan and display its digest and maximum requested budget.
    Plan { file: PathBuf },
    /// Admit the matrix, then execute sequentially.
    Run {
        file: PathBuf,
        #[arg(long)]
        command_id: Option<String>,
        #[arg(long)]
        expect: Option<String>,
        #[arg(long)]
        expect_backend: Option<String>,
        #[arg(long)]
        steps: Option<u32>,
    },
    /// Reconcile a pending operation and continue its original experiment.
    Resume {
        id: String,
        #[arg(long)]
        steps: Option<u32>,
    },
    /// Cancel pending activities between assignments.
    Cancel { id: String },
    /// Start a fresh linked experiment with the original sealed plan.
    Reproduce {
        id: String,
        #[arg(long)]
        command_id: Option<String>,
    },
    /// List experiments and recover command IDs.
    List,
    /// Inspect the plan, activity states, digests and verified receipts.
    Show { id: String },
    /// Check all settled artifacts and independently recompute verdicts.
    Verify { id: String },
    /// Compare complete, compatible experiments.
    Compare { left: String, right: String },
    /// Write a new private, self-contained record for offline assessment.
    Export { id: String, destination: PathBuf },
    /// Recompute assessments from a portable record without a controller database.
    Check {
        directory: PathBuf,
        #[arg(long)]
        expect: Option<String>,
    },
    /// Reconstruct one program trajectory and optionally apply the submission to new rows.
    Trace {
        directory: PathBuf,
        #[arg(long)]
        expect: String,
        #[arg(long)]
        variant: String,
        #[arg(long)]
        repetition: u32,
        #[arg(long)]
        task: String,
        /// JSON array of integer rows. Never included in the sealed grade.
        #[arg(long)]
        rows: Option<PathBuf>,
    },
    /// Select on search cases and check for held-out improvement.
    Select { id: String },
    /// Test the predeclared quality, latency and call limits on validation cases.
    Qualify { id: String },
    #[command(hide = true)]
    Supervise {
        folder: PathBuf,
        backend: String,
        request_sha: String,
        #[arg(long)]
        reconcile: bool,
    },
    #[command(hide = true)]
    Worker,
}
fn load(file: PathBuf) -> Result<Plan> {
    read::<Plan>(File::open(file)?)?.expand()
}
fn main() -> Result<()> {
    let cli = Cli::parse();
    let profile = cli.adapter.as_deref();
    let external = profile.is_some();
    let write = matches!(
        cli.action,
        Action::Run { .. }
            | Action::Reproduce { .. }
            | Action::Resume { .. }
            | Action::Cancel { .. }
    );
    let action = match cli.action {
        Action::Trace {
            directory,
            expect,
            variant,
            repetition,
            task,
            rows,
        } => {
            let (r, _) = bundle::read_record(&directory, Some(&expect))?;
            let extra = rows.map(|p| read(File::open(p)?)).transpose()?;
            return print_json(analysis::trace(&r, &variant, repetition, &task, extra)?);
        }
        Action::Check { directory, expect } => {
            return print_json(bundle::check(&directory, expect.as_deref())?);
        }
        Action::Worker => return worker::run(),
        Action::Supervise {
            folder,
            backend,
            request_sha,
            reconcile,
        } => return supervisor::supervise(&folder, profile, &backend, &request_sha, reconcile),
        Action::Plan { file } => {
            let p = load(file)?;
            ensure!(
                p.schema != "confirmation/1",
                "confirmation plans require a frozen study"
            );
            let budget = p.validate(external)?;
            let backend = supervisor::identity(profile)?;
            let mut preview =
                json!({"plan_sha":digest(&p)?,"backend":backend,"budget":budget,"plan":p});
            if p.is_ablation() || p.is_program() {
                preview["order"] = json!(
                    (1..=p.repetitions)
                        .map(|rep| {
                            (0..p.variants.len())
                                .map(|slot| &p.variants[p.scheduled(rep, slot)].name)
                                .collect::<Vec<_>>()
                        })
                        .collect::<Vec<_>>()
                );
            }
            return print_json(preview);
        }
        a => a,
    };
    let home = match cli.home {
        Some(p) => p,
        None => env::home_dir().context("set --home")?.join(".isobench"),
    };
    if let Action::Study(cmd) = action {
        return print_json(cmd.execute(&home, profile)?);
    }
    let mut db = Store::open(&home, write)?;
    match &action {
        Action::Export { id, .. }
        | Action::Show { id }
        | Action::Select { id }
        | Action::Qualify { id }
        | Action::Verify { id }
        | Action::Cancel { id }
        | Action::Resume { id, .. }
        | Action::Reproduce { id, .. } => {
            ensure!(
                !db.managed(id)?,
                "active study owns experiment; use study commands"
            );
        }
        Action::Compare { left, right } => ensure!(
            !db.managed(left)? && !db.managed(right)?,
            "active study owns experiment"
        ),
        _ => {}
    }
    let result = match action {
        Action::Export { id, destination } => bundle::export(&db, &id, &destination)?,
        Action::List => json!(db.list()?),
        Action::Show { id } => {
            let r = controller::verify(&db, &id)?;
            json!({"experiment":r.experiment,"plan":r.plan,"receipts":r.receipts,"summary":analysis::summary(&r)})
        }
        Action::Verify { id } => {
            let r = controller::verify(&db, &id)?;
            ensure!(
                db.outstanding()?.as_deref() != Some(&id),
                "unsettled operation"
            );
            json!({"integrity":"verified","summary":analysis::summary(&r)})
        }
        Action::Compare { left, right } => analysis::compare(
            &controller::verify(&db, &left)?,
            &controller::verify(&db, &right)?,
        )?,
        Action::Select { id } => analysis::select(&controller::verify(&db, &id)?)?,
        Action::Qualify { id } => analysis::qualify(&controller::verify(&db, &id)?)?,
        Action::Cancel { id } => {
            controller::verify(&db, &id)?;
            db.close(&id, true)?;
            analysis::summary(&controller::verify(&db, &id)?)
        }
        Action::Resume { id, steps } => {
            analysis::summary(&controller::drive(&mut db, &id, profile, steps)?)
        }
        Action::Run { .. } | Action::Reproduce { .. } => {
            let backend = supervisor::identity(profile)?;
            let (p, parent, cmd, steps) = match action {
                Action::Run {
                    file,
                    command_id,
                    expect,
                    expect_backend,
                    steps,
                } => {
                    let p = load(file)?;
                    if let Some(sha) = expect {
                        ensure!(digest(&p)? == sha, "plan_changed");
                    }
                    if let Some(sha) = expect_backend {
                        ensure!(sha == backend, "backend_changed");
                    }
                    (p, None, command_id, steps)
                }
                Action::Reproduce { id, command_id } => {
                    let record = controller::verify(&db, &id)?;
                    ensure!(record.experiment.backend == backend, "backend drift");
                    ensure!(
                        record.experiment.state != "active",
                        "source is still active"
                    );
                    (record.plan, Some(id), command_id, None)
                }
                _ => unreachable!(),
            };
            let command = cmd.unwrap_or_else(id);
            ensure!(
                valid_id(&command),
                "command ID must be 32 lowercase hex digits"
            );
            eprintln!("command {command}");
            let (key, created) = db.start(&p, &backend, external, &command, parent.as_deref())?;
            eprintln!("experiment {key}");
            if created {
                analysis::summary(&controller::drive(&mut db, &key, profile, steps)?)
            } else {
                analysis::summary(&controller::verify(&db, &key)?)
            }
        }
        _ => unreachable!(),
    };
    print_json(result)
}
fn print_json(value: Value) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}

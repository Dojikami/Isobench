mod admission;
mod catalog;
mod evaluation;
mod evidence;
mod experiment;
mod governance;
mod harness;
mod identity;
mod inference;
mod installation;
mod integrity;
mod organization;
mod planning;
mod portable;
mod preservation;
mod provision;
mod record;
mod recovery;
mod runtime;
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

#[derive(Parser, serde::Serialize, serde::Deserialize)]
#[command(
    version,
    about = "Run isolated workload methods and verify sealed handoffs"
)]
struct Cli {
    /// Private controller directory. Use a fresh directory for this release.
    #[arg(long, global = true, env = "ISOBENCH_HOME")]
    home: Option<PathBuf>,
    /// Send a command to the resident writer for this installation.
    #[arg(long, global = true, env = "ISOBENCH_CONNECT")]
    connect: bool,
    /// Request representation. This field cannot select the authenticated caller.
    #[arg(long, global = true)]
    on_behalf_of: Option<String>,
    /// Operator-controlled method bindings, never sourced from a plan or record.
    #[arg(long, global = true)]
    profile: Option<PathBuf>,
    #[command(subcommand)]
    action: Command,
}
#[derive(clap::Args, serde::Serialize, serde::Deserialize)]
struct Inputs {
    file: PathBuf,
    /// Separate file of protected assessment inputs. Never sent to work.
    #[arg(long)]
    key: Option<PathBuf>,
}
// Build these arguments separately to keep Clap's debug stack frames
// within the Windows main-thread stack when adding experiment commands.
#[derive(clap::Args, serde::Serialize, serde::Deserialize)]
struct RunArgs {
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
}
#[derive(Subcommand, serde::Serialize, serde::Deserialize)]
enum Command {
    /// Exchange sealed data without transferring authority.
    Portable {
        #[command(subcommand)]
        action: portable::Action,
    },
    /// Protect, stage and recover the original installation offline.
    Recovery {
        #[command(subcommand)]
        action: recovery::Action,
    },
    /// Hold the installation lock and serve authenticated local commands.
    Serve,
    /// Stop an idle local controller.
    Shutdown,
    /// Manage local actors, grants and policies or inspect authority.
    Governance {
        #[command(subcommand)]
        action: governance::Cli,
    },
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
        /// Upgrade a verified, idle installation through schema 2001 to 2100 in place.
        #[arg(long, conflicts_with_all=["snapshot","finish_publication"])]
        upgrade: bool,
        /// Close one verified uncommitted intent by its independently checked digest.
        #[arg(long, conflicts_with_all=["snapshot","finish_publication","upgrade"])]
        abandon_intent: Option<String>,
        /// Acknowledge verified, committed supervisor journals offline.
        #[arg(long, conflicts_with_all=["snapshot","finish_publication","upgrade","abandon_intent"])]
        acknowledge_journals: bool,
        /// Back up processed journals and acknowledge their verified coverage offline.
        #[arg(long, conflicts_with_all=["snapshot","finish_publication","upgrade","abandon_intent","acknowledge_journals"])]
        journal_backup: Option<PathBuf>,
        /// Transition an idle schema 1401 installation to external locks, offline as its owner.
        #[arg(long, conflicts_with_all=["snapshot","finish_publication","upgrade","abandon_intent","acknowledge_journals","journal_backup"])]
        migrate_locks: bool,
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
    Run(RunArgs),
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
    /// Authorize attended retirement after rechecking preservation or recording rejection.
    AuthorizeRetirement(preservation::Retirement),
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
    #[command(hide = true, name = "__supervisor")]
    Supervisor,
    #[command(hide = true, name = "__harness")]
    Harness,
    #[command(hide = true, name = "__role")]
    Role {
        #[arg(hide = true)]
        _envelope: Option<String>,
    },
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
            if !preservation::allowed(&submission, preservation::limit(&r.definition.pins)) {
                return Ok(Event::Failure {
                    reason: Failure::Restricted,
                });
            }
            Event::Seal {
                capture: None,
                seal: r.seal(op, &submission)?,
                submission,
            }
        }
        Output::Assessment(assessment) => {
            r.validate_assessment(&assessment)?;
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
async fn drive(
    writer: &runtime::Writer<'_>,
    mut r: Record,
    installation: &Installation,
    steps: Option<u8>,
) -> Result<Value> {
    if let Some(review) = &r.review {
        ensure!(
            review.controller == build()?
                && installation.pins.evaluation.as_ref() == Some(&review.policy)
                && r.definition.plan.method == installation.pins.method,
            "review installation changed"
        );
    } else {
        ensure!(
            r.definition.pins == installation.pins && r.definition.controller == build()?,
            "installation changed"
        );
        if let Some(selection) = &r.definition.selection {
            selection.current(installation, &r.definition)?;
        }
    }
    if let Some(p) = r.policy() {
        p.current()?;
    }
    writer.borrow_mut().recover(&mut r)?;
    for _ in 0..steps.unwrap_or(3) {
        let Some(role) = r.verify()?.next() else {
            break;
        };
        let operation = id();
        let req = r.request(role, &operation)?;
        let instance_sha = if role == Role::Executor {
            installation.instance(&writer.borrow().db, &r.run)?
        } else {
            None
        };
        writer.borrow_mut().advance_bound(
            &mut r,
            Event::Start {
                instance_sha,
                role,
                operation: operation.clone(),
                request_sha: digest(&req)?,
            },
            Some(installation),
            None,
        )?;
        let exchange = writer
            .borrow()
            .exchange(&req, &installation.pins.roles[&role])?;
        if exchange.assignment.is_some() {
            let store = &mut **writer.borrow_mut();
            let tx = store
                .db
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            store
                .history
                .commit(tx, &format!("assignment.prepare {operation}"))?;
        }
        if role == Role::Executor && installation.pins.tool.is_some() {
            let Some(event) =
                inference::agent::run(writer, installation, &r, &req, exchange).await?
            else {
                return experiment::query::summary(&writer.borrow(), &r.run);
            };
            writer.borrow_mut().advance(&mut r, event)?;
            continue;
        }
        if exchange.assignment.is_some()
            && (role != Role::Executor || installation.pins.inference.is_none())
        {
            inference::supervisor::role::execute(writer, installation, &mut r, &req, &exchange)
                .await?;
            if steps == Some(1) {
                return experiment::query::summary(&writer.borrow(), &r.run);
            }
            continue;
        }
        let output = if exchange.assignment.is_some() {
            // This import-free computation prepares the request only. It
            // has no service channel, allocation or activation authority.
            let code = installation.code(role)?;
            let scope = exchange.clone();
            let (sender, check) = std::sync::mpsc::channel::<()>();
            let mut stop = Some(sender);
            let worker = std::thread::Builder::new().spawn(move || {
                Ok(supervision::launch_checked(&code, &req, &scope, || {
                    ensure!(
                        matches!(check.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty))
                            && governance::now()? < scope.expires,
                        supervision::Deadline
                    );
                    Ok(())
                }))
            })?;
            let output = runtime::wait(worker, || {
                if !inference::allowed(&writer.borrow(), &operation, false)? {
                    stop.take();
                }
                Ok(())
            })
            .await?;
            // A cancelled run can finish before its preparation worker. Only
            // a joined worker with a confirmed stop can return that position.
            let uncertain = output
                .as_ref()
                .is_err_and(|e| e.is::<supervision::Unconfirmed>());
            if !writer.borrow().load(&r.run)?.verify()?.running() {
                let store = &mut **writer.borrow_mut();
                if !uncertain {
                    experiment::execution::preparation_ceased(store, &operation)?;
                }
                return experiment::query::summary(store, &r.run);
            }
            if uncertain {
                writer.borrow_mut().advance(
                    &mut r,
                    Event::Failure {
                        reason: Failure::Unconfirmed,
                    },
                )?;
                continue;
            }
            if !inference::allowed(&writer.borrow(), &operation, false)? {
                writer.borrow_mut().advance(
                    &mut r,
                    Event::Failure {
                        reason: Failure::Revoked,
                    },
                )?;
                continue;
            }
            output
        } else {
            installation.invoke_bound(&req, &exchange)
        };
        let event = match output {
            Ok(Output::Generate(g)) if installation.pins.inference.is_some() => {
                let Some(event) =
                    inference::execute(writer, installation, &r, &operation, &exchange, g).await?
                else {
                    return experiment::query::summary(&writer.borrow(), &r.run);
                };
                event
            }
            Ok(Output::Submission(_)) if installation.pins.inference.is_some() => Event::Failure {
                reason: Failure::InvalidReply,
            },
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
        writer.borrow_mut().advance(&mut r, event)?;
    }
    writer.borrow().load(&r.run)?.summary(r.verify()?)
}

fn check(dir: &Path, expect: &str, profile: Option<&Path>) -> Result<Value> {
    ensure!(fs::symlink_metadata(dir)?.is_dir(), "invalid export");
    let record: Record = evidence::checked(&dir.join("record.json"), expect)?;
    ensure!(record.review.is_none(), "unexpected review stream");
    ensure!(digest(&record)? == expect, "noncanonical record");
    let stage = record.verify()?;
    ensure!(!stage.running(), "unsettled operation");
    preservation::check(dir, &record)?;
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
    execute(cli, &mut storage::Session::default())
}
fn execute(cli: Cli, session: &mut storage::Session<'_>) -> Result<Value> {
    let install = || Installation::load(cli.profile.as_deref().context("supply --profile")?);
    let actor = cli.on_behalf_of.as_deref();
    let store = || Store::catalog(cli.home.as_deref().context("supply --home")?)?.acting(actor);
    let view_store = || match actor {
        None | Some("local") => store(),
        Some(_) => Store::for_write(cli.home.as_deref().context("supply --home")?, false),
    };
    if actor.is_some()
        && matches!(
            cli.action,
            Command::Check { .. }
                | Command::Bind { .. }
                | Command::Probe { .. }
                | Command::Describe
                | Command::Integrity {
                    abandon_intent: Some(_),
                    ..
                }
                | Command::Integrity { upgrade: true, .. }
                | Command::Integrity {
                    migrate_locks: true,
                    ..
                }
                | Command::Integrity {
                    finish_publication: true,
                    ..
                }
        )
    {
        bail!("local_operator_only")
    }
    match cli.action {
        Command::Portable { action } => {
            ensure!(session.resident.is_none(), "requires offline controller");
            action.run(cli.home.as_deref(), actor)
        }
        Command::Recovery { action } => {
            ensure!(
                actor.is_none() && session.resident.is_none(),
                "requires offline owner"
            );
            action.run(cli.home.as_deref().context("supply --home")?)
        }
        Command::Serve | Command::Shutdown => bail!("controller command required"),
        Command::Governance { action } => action.run(
            cli.home.as_deref().context("supply --home")?,
            actor,
            session,
        ),
        Command::Experiment { action, command_id } => action.execute(
            cli.home.as_deref().context("supply --home")?,
            cli.profile.as_deref(),
            command_id,
            actor,
            session,
        ),
        Command::Receipt {
            action: experiment::Receipt::Get { command_id },
        } => experiment::get(
            cli.home.as_deref().context("supply --home")?,
            &command_id,
            actor,
            session,
        ),
        Command::Receipt {
            action: experiment::Receipt::Submit,
        } => unreachable!(),
        Command::Integrity {
            snapshot,
            finish_publication,
            upgrade,
            abandon_intent,
            acknowledge_journals,
            journal_backup,
            migrate_locks,
        } => {
            if acknowledge_journals || journal_backup.is_some() {
                ensure!(
                    actor.is_none() && session.resident.is_none(),
                    "requires offline owner"
                );
                let mut store =
                    Store::for_write(cli.home.as_deref().context("supply --home")?, false)?;
                return inference::supervisor::acknowledge(&mut store, journal_backup.as_deref());
            }
            if let Some(digest) = abandon_intent {
                return Store::abandon(cli.home.as_deref().context("supply --home")?, &digest);
            }
            if upgrade || migrate_locks {
                ensure!(session.resident.is_none(), "requires offline owner");
                let home = cli.home.as_deref().context("supply --home")?;
                return if upgrade {
                    Store::upgrade(home)
                } else {
                    Store::migrate_locks(home)
                };
            }
            if finish_publication {
                return Store::finish_publication(cli.home.as_deref().context("supply --home")?);
            }
            let db = store()?;
            if let Some(dest) = snapshot {
                db.snapshot(&dest)
            } else {
                db.permit("integrity", "*")?;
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
        Command::Catalog { action } => action.run(
            cli.home.as_deref().context("supply --home")?,
            actor,
            session,
        ),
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
        Command::Plan(inputs) => Ok(planning::prepare(
            inputs,
            cli.home.as_deref(),
            actor,
            &install()?,
            None,
            session,
        )?
        .preview),
        Command::Run(RunArgs {
            inputs,
            command_id,
            combination,
            repetition,
            expect,
            steps,
        }) => {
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
                "actor":actor,"input":input,"key":key,"combination":combination,"repetition":repetition,"expect":expect,"steps":steps}),
            )?);
            let replay = |db: &mut Store| -> Result<Option<Value>> {
                let cmd = command.parse().map_err(anyhow::Error::msg)?;
                if let Some(v) = experiment::receipt(&db.db, &db.history, &cmd, Some(&sha))? {
                    let run = v["references"]["run"]
                        .as_str()
                        .context("command_conflict")?;
                    let r = db.load(run)?;
                    return Ok(Some(db.evidence_view(
                        "run",
                        run,
                        r.summary(r.verify()?)?,
                    )?));
                }
                Ok(None)
            };
            let home = cli.home.as_deref().context("supply --home")?;
            let existing = if home.join("controller.sqlite").try_exists()? {
                let db = session.open(actor, view_store)?;
                if let Some(v) = replay(db)? {
                    return Ok(v);
                }
                db.permit("start", "*")?;
                Some(db)
            } else {
                ensure!(actor.is_none(), "representation_denied");
                None
            };
            let install = install()?;
            let prepared = planning::prepare_input(
                input,
                key,
                Some(home),
                existing.as_deref(),
                &install,
                Some((combination, repetition)),
            )?;
            ensure!(
                expect.is_none_or(|s| prepared.fingerprint == s),
                "plan_changed: changed fingerprint"
            );
            session.local.take();
            let definition = prepared.definition;
            ensure!(
                definition.pins.inference.is_none()
                    && definition.pins.admission.is_none()
                    && definition.pins.preservation.is_none()
                    && definition.pins.evaluation.is_none(),
                "use experiment start for inference or admission policy or attempt preservation or evaluation approval"
            );
            let fingerprint = digest(&definition)?;
            let db = session.open(actor, || Store::for_write(home, actor.is_none()))?;
            if let Some(v) = replay(db)? {
                return Ok(v);
            }
            db.permit("start", "*")?;
            if definition.selection.is_some() {
                db.permit("catalog_read", "*")?;
            }
            let r = Record {
                review: None,
                schema: "record/3".into(),
                run: id(),
                command,
                definition,
                fingerprint,
                log: vec![],
            };
            db.permit("read", &r.run)?;
            db.create_with_receipt(&r, Some(&sha))?;
            let run = r.run.clone();
            let summary = runtime::offline(drive(
                &std::cell::RefCell::new(&mut *db),
                r,
                &install,
                steps,
            ))?;
            db.evidence_view("run", &run, summary)
        }
        Command::Resume { run, steps } => {
            let db = session.open(actor, || {
                Store::for_write(cli.home.as_deref().context("supply --home")?, false)
            })?;
            db.permit("resume", &db.run_scope(&run)?)?;
            db.permit("read", &db.run_scope(&run)?)?;
            experiment::execution::standalone(&db.db, &run)?;
            let r = db.load(&run)?;
            let summary = runtime::offline(drive(
                &std::cell::RefCell::new(&mut *db),
                r,
                &install()?,
                steps,
            ))?;
            db.evidence_view("resume", &run, summary)
        }
        Command::Cancel { run } => {
            let db = session.open(actor, || {
                Store::for_write(cli.home.as_deref().context("supply --home")?, false)
            })?;
            db.permit("read", &db.run_scope(&run)?)?;
            db.permit("cancel", &db.run_scope(&run)?)?;
            experiment::execution::standalone(&db.db, &run)?;
            let mut r = db.load(&run)?;
            db.recover(&mut r)?;
            ensure!(r.verify()?.next().is_some(), "no pending action");
            db.advance(&mut r, Event::Cancelled)?;
            db.evidence_view("cancel", &run, r.summary(r.verify()?)?)
        }
        Command::List => {
            let db = session.open(actor, store)?;
            db.permit("read", "*")?;
            let rows = db.list()?;
            for row in &rows {
                db.permit(
                    "read",
                    &db.run_scope(row["run"].as_str().context("bad run")?)?,
                )?;
            }
            db.recheck_read("read", "*")?;
            Ok(json!({"runs":rows}))
        }
        Command::Show { run } => {
            let db = session.open(actor, view_store)?;
            let target = db.run_scope(&run)?;
            db.permit("read", &target)?;
            db.evidence_view("show", &target, experiment::query::summary(db, &run)?)
        }
        Command::Report { run } => {
            let db = session.open(actor, view_store)?;
            let target = db.run_scope(&run)?;
            db.permit("read", &target)?;
            let r = db.load(&run)?;
            let i = install()?;
            ensure!(i.pins == r.definition.pins, "report reader changed");
            let mut result = experiment::query::summary(db, &run)?;
            result["view"] = match i.invoke(&r.request(Role::Reader, "view")?) {
                Ok(Output::View(view)) => json!({"available":true,"data":view}),
                _ => json!({"available":false}),
            };
            db.evidence_view("report", &target, result)
        }
        Command::AuthorizeRetirement(request) => {
            let db = session.open(actor, || {
                Store::for_write(cli.home.as_deref().context("supply --home")?, false)
            })?;
            request.authorize(db)
        }
        Command::Export {
            run,
            dir,
            include_protected,
        } => {
            ensure!(include_protected, "export requires --include-protected");
            let db = session.open(actor, view_store)?;
            let target = db.run_scope(&run)?;
            db.permit("read", &target)?;
            db.permit_copy("export", &target, &dir)?;
            ensure!(!db.running(&run), "inference_in_progress");
            experiment::execution::exportable(db, &run)?;
            let r = db.load(&run)?;
            ensure!(!r.verify()?.running(), "operation unresolved");
            preservation::permit_record(db, &r)?;
            if db.history.actor() != "local" {
                let members = governance::result_pins(&r)?;
                if !members.is_empty() {
                    db.disclose("export", &target, &digest(&r)?, &members)?;
                } else {
                    db.permit("read", &target)?;
                }
            }
            let mut b = fs::DirBuilder::new();
            b.recursive(false);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                b.mode(0o700);
            }
            preservation::parents(&dir)?;
            b.create(&dir)?;
            #[cfg(unix)]
            fs::File::open(
                std::path::absolute(&dir)?
                    .parent()
                    .context("missing parent")?,
            )?
            .sync_all()?;
            let sha = preservation::export(&dir, &r)?;
            let mut result = check(&dir, &sha, None)?;
            experiment::query::project(db, &run, &mut result)?;
            Ok(result)
        }
        Command::Check { dir, expect } => check(&dir, &expect, cli.profile.as_deref()),
        Command::Role { .. } | Command::Harness | Command::Supervisor => {
            bail!("internal execution role")
        }
    }
}
fn main() -> Result<()> {
    let cli = Cli::parse();
    if matches!(cli.action, Command::Supervisor) {
        return inference::supervisor::run();
    }
    if matches!(cli.action, Command::Harness) {
        return supervision::harness::run();
    }
    if matches!(cli.action, Command::Role { .. }) {
        return supervision::child();
    }
    if matches!(cli.action, Command::Serve) {
        ensure!(
            cli.on_behalf_of.is_none() && cli.profile.is_none(),
            "local_operator_only"
        );
        return runtime::serve(cli.home.as_deref().context("supply --home")?);
    }
    if (cli.connect || matches!(cli.action, Command::Shutdown))
        && !matches!(
            cli.action,
            Command::Bind { .. }
                | Command::Check { .. }
                | Command::Probe { .. }
                | Command::Describe
        )
    {
        // A retained resident may deserialize an unfamiliar migration flag
        // as an ordinary integrity read and report a misleading success.
        ensure!(
            !matches!(
                cli.action,
                Command::Integrity {
                    migrate_locks: true,
                    ..
                }
            ),
            "requires offline owner"
        );
        return runtime::client(cli);
    }
    if matches!(
        cli.action,
        Command::Receipt {
            action: experiment::Receipt::Submit
        }
    ) {
        ensure!(
            cli.on_behalf_of.is_none(),
            "use the framed representation field"
        );
        return experiment::submit(
            cli.home.as_deref().context("supply --home")?,
            cli.profile.as_deref(),
        );
    }
    println!("{}", serde_json::to_string(&run(cli)?)?);
    Ok(())
}

//! One resident writer. Only the controller thread touches the connection.
//! Transport threads can disappear after delivery without cancelling work.
mod channel;
use crate::{Cli, Command, Store, experiment, governance, storage};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    future::{Future, poll_fn},
    io::{Read, Write},
    path::{Path, PathBuf},
    pin::Pin,
    sync::mpsc::{self, Receiver, SyncSender},
    task::{Context as TaskContext, Poll, Waker},
    thread,
    time::Duration,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    cli: Cli,
    frame: Option<Value>,
}
type Reply = std::result::Result<Value, String>;
struct Job {
    request: Request,
    send: SyncSender<Reply>,
    drained: Receiver<()>,
}
pub struct Runtime {
    queue: Receiver<Job>,
    pub supervisors: Vec<supervision::adapter::Session>,
    pub live: BTreeSet<String>,
    pub launch: Option<Launch>,
    pub observing: bool,
    pending: Option<(Launch, Value, SyncSender<Reply>, bool)>,
}

pub enum Launch {
    Resume(Box<Resume>),
    Observe(String, Box<experiment::Observation>),
}
impl Launch {
    fn actor(&self) -> String {
        match self {
            Self::Resume(r) => r.actor.clone(),
            Self::Observe(actor, _) => actor.clone(),
        }
    }
    async fn run(self, writer: &Writer<'_>, receipt: Value) -> Result<Value> {
        match self {
            Self::Resume(r) => {
                r.run(writer).await?;
                Ok(receipt)
            }
            Self::Observe(_, pending) => pending.finish(writer).await,
        }
    }
}

// A task borrows the writer only for a synchronous decision. There is no
// connection or transaction on any transport, pipe or workload thread.
pub type Writer<'a> = RefCell<&'a mut Store>;
pub struct Resume {
    pub evaluation: Option<wire::commands::EvaluationId>,
    pub load: Option<wire::commands::LoadStep>,
    pub actor: String,
    pub experiment: wire::commands::ExperimentId,
    pub installation: crate::Installation,
    pub steps: u16,
}
impl Resume {
    pub async fn run(self, writer: &Writer<'_>) -> Result<()> {
        // Disposable interface checks never run on the resident writer.
        let installation = self.installation;
        let review = self.evaluation.is_some();
        let install = thread::Builder::new().spawn(move || {
            if review {
                for role in [wire::Role::Assessor, wire::Role::Checker] {
                    supervision::inspect(&installation.code(role)?, &installation.pins.method)?;
                }
            } else {
                installation.preflight()?;
            }
            Ok(installation)
        })?;
        let install = wait(install, || Ok(()))
            .await
            .map_err(experiment::resume_error)?;
        experiment::execution::drive(
            writer,
            &self.experiment,
            &install,
            self.steps,
            self.evaluation.as_ref().map(|id| id.as_str()),
            self.load.as_ref(),
        )
        .await
        .map_err(experiment::resume_error)
    }
}
struct Task<'a> {
    actor: String,
    future: Pin<Box<dyn Future<Output = Result<Value>> + 'a>>,
    send: SyncSender<Reply>,
    framed: bool,
}
const TICK: Duration = Duration::from_millis(4);
// Polled by the single writer at bounded intervals even without a new client.
pub async fn turn() {
    let mut yielded = false;
    poll_fn(move |_| {
        if std::mem::replace(&mut yielded, true) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await
}
// Only immutable inputs leave the controller thread. No database access.
pub async fn wait<T>(
    handle: thread::JoinHandle<Result<T>>,
    mut check: impl FnMut() -> Result<()>,
) -> Result<T> {
    while !handle.is_finished() {
        check()?;
        turn().await;
    }
    handle
        .join()
        .map_err(|_| anyhow::anyhow!("preparation failed"))?
}
pub fn offline<T>(f: impl Future<Output = T>) -> T {
    let mut f = std::pin::pin!(f);
    loop {
        if let Poll::Ready(t) = f.as_mut().poll(&mut TaskContext::from_waker(Waker::noop())) {
            return t;
        }
        thread::sleep(TICK)
    }
}
fn read(input: &mut impl Read, limit: usize) -> Result<Vec<u8>> {
    let mut size = [0; 4];
    input.read_exact(&mut size)?;
    let size = u32::from_be_bytes(size) as usize;
    ensure!((1..=limit).contains(&size), "invalid controller frame");
    let mut bytes = vec![0; size];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}
fn write(output: &mut impl Write, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    output.write_all(&u32::try_from(bytes.len())?.to_be_bytes())?;
    output.write_all(&bytes)?;
    output.flush()?;
    Ok(())
}
impl Cli {
    fn absolute(&mut self) -> Result<()> {
        fn qualify(p: &mut PathBuf) -> Result<()> {
            *p = std::path::absolute(&*p)?;
            Ok(())
        }
        if let Some(p) = &mut self.profile {
            qualify(p)?;
        }
        match &mut self.action {
            Command::Experiment {
                action: experiment::Cli::Start { inputs, .. },
                ..
            }
            | Command::Plan(inputs)
            | Command::Run(crate::RunArgs { inputs, .. }) => {
                qualify(&mut inputs.file)?;
                if let Some(key) = &mut inputs.key {
                    qualify(key)?;
                }
            }
            Command::Experiment {
                action:
                    experiment::Cli::Measure { file, .. }
                    | experiment::Cli::Optimize { file }
                    | experiment::Cli::Propose { file }
                    | experiment::Cli::Ingest { file, .. }
                    | experiment::Cli::Analyze { file, .. },
                ..
            }
            | Command::Catalog {
                action: crate::catalog::CatalogCommand::Register { file },
            }
            | Command::Governance {
                action: governance::Cli::Apply { file, .. } | governance::Cli::Check { file },
            }
            | Command::Integrity {
                snapshot: Some(file),
                ..
            }
            | Command::Export { dir: file, .. } => qualify(file)?,
            Command::AuthorizeRetirement(request) => {
                if let Some(path) = &mut request.export {
                    qualify(path)?
                }
            }
            _ => (),
        }
        Ok(())
    }
}
pub fn client(mut cli: Cli) -> Result<()> {
    cli.absolute()?;
    let home = cli.home.take().context("supply --home")?;
    let framed = matches!(
        cli.action,
        Command::Receipt {
            action: experiment::Receipt::Submit
        }
    );
    let frame = if framed {
        ensure!(
            cli.on_behalf_of.is_none(),
            "use the framed representation field"
        );
        let value = read(&mut std::io::stdin().lock(), wire::commands::FRAME)
            .and_then(|v| Ok(wire::decode(&v)?));
        if let Ok(v) = value {
            Some(v)
        } else {
            return wire::commands::write(
                std::io::stdout().lock(),
                &json!({"schema":"error/1","code":"command_rejected"}),
            );
        }
    } else {
        None
    };
    if let Command::Experiment { action, command_id } = &mut cli.action
        && !matches!(
            action,
            experiment::Cli::Measurements { .. }
                | experiment::Cli::Load { .. }
                | experiment::Cli::Range { .. }
                | experiment::Cli::Lineage { .. }
                | experiment::Cli::Search { .. }
                | experiment::Cli::Analysis { .. }
                | experiment::Cli::Impact { .. }
                | experiment::Cli::Measurement { .. }
                | experiment::Cli::Show { .. }
                | experiment::Cli::Obligations { .. }
                | experiment::Cli::List
        )
    {
        let id = command_id.get_or_insert(storage::id().parse().map_err(anyhow::Error::msg)?);
        eprintln!("command_id {}", id.as_str());
    }
    if let Command::Governance {
        action: governance::Cli::Apply { command_id, .. },
    } = &mut cli.action
    {
        eprintln!("command_id {}", command_id.get_or_insert_with(storage::id));
    }
    let mut stream = channel::connect(&home).context("controller unavailable")?;
    write(&mut stream, &Request { cli, frame }).context("outcome_unknown: write failed")?;
    let bytes =
        read(&mut stream, 64 * 1024 * 1024).context("outcome_unknown: check command receipt")?;
    let result = serde_json::from_slice::<Reply>(&bytes)?.map_err(anyhow::Error::msg)?;
    if framed {
        wire::commands::write(std::io::stdout().lock(), &result)
    } else {
        println!("{}", serde_json::to_string(&result)?);
        Ok(())
    }
}

fn receive(mut stream: channel::Stream, queue: SyncSender<Job>) -> Result<()> {
    let request = serde_json::from_slice(&read(&mut stream, 2 * wire::commands::FRAME)?)?;
    let (send, rx) = mpsc::sync_channel(1);
    let (ack, drained) = mpsc::channel();
    if queue
        .try_send(Job {
            request,
            send,
            drained,
        })
        .is_err()
    {
        return write(&mut stream, &Reply::Err("controller_busy".into()));
    }
    write(&mut stream, &rx.recv()?)?;
    let _ = ack.send(());
    Ok(())
}
impl Job {
    fn read_only(&self) -> bool {
        matches!(
            self.request.cli.action,
            Command::Experiment {
                action: experiment::Cli::Measurements { .. }
                    | experiment::Cli::Search { .. }
                    | experiment::Cli::Show { .. }
                    | experiment::Cli::Obligations { .. }
                    | experiment::Cli::List,
                ..
            } | Command::Show { .. }
                | Command::List
        )
    }
}
impl Store {
    // Never wait out a competing SQLite transaction in a service poll.
    // A probe is not a reservation. Every decision still uses its own
    // immediate transaction and full session checks.
    fn writable(&self) -> Result<bool> {
        match self.db.execute_batch("BEGIN IMMEDIATE; ROLLBACK") {
            Ok(()) => Ok(true),
            Err(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
    pub fn check_session(&mut self) -> Result<()> {
        if self.runtime.is_some() {
            ensure!(
                self.db.is_autocommit(),
                "outcome_unknown: external database change"
            );
            self.history.check_session(&self.db)?;
        }
        Ok(())
    }
    fn handle(&mut self, job: Job, busy: bool) -> Result<bool> {
        self.check_session()?;
        let read_only = job.read_only();
        let Request { mut cli, frame } = job.request;
        cli.home = Some(self.root.clone());
        let framed = matches!(
            cli.action,
            Command::Receipt {
                action: experiment::Receipt::Submit
            }
        );
        let shutdown = matches!(cli.action, Command::Shutdown);
        let actor = self.history.actor().to_owned();
        let process = || -> Result<Value> {
            if busy
                && !read_only
                && !matches!(
                    cli.action,
                    Command::Experiment {
                        action: experiment::Cli::Resume { .. }
                            | experiment::Cli::Reconcile { .. }
                            | experiment::Cli::LoadStep { .. }
                            | experiment::Cli::Evaluate { .. }
                            | experiment::Cli::Ingest { .. }
                            | experiment::Cli::CancelEvaluation { .. }
                            | experiment::Cli::Cancel { .. },
                        ..
                    } | Command::Governance { .. }
                        | Command::Export { .. }
                        | Command::AuthorizeRetirement(_)
                        | Command::Receipt { .. }
                )
            {
                bail!("inference_in_progress")
            }
            if shutdown {
                ensure!(cli.on_behalf_of.is_none(), "local_operator_only");
                self.history.represent("local")?;
                self.permit("administer", "*")?;
                return Ok(json!({"shutdown":true}));
            }
            ensure!(
                !matches!(
                    cli.action,
                    Command::Role { .. }
                        | Command::Serve
                        | Command::Integrity { upgrade: true, .. }
                        | Command::Integrity {
                            acknowledge_journals: true,
                            ..
                        }
                        | Command::Integrity {
                            journal_backup: Some(_),
                            ..
                        }
                        | Command::Integrity {
                            finish_publication: true,
                            ..
                        }
                        | Command::Integrity {
                            abandon_intent: Some(_),
                            ..
                        }
                ),
                "requires offline controller"
            );
            let home = self.root.clone();
            let mut session = storage::Session {
                resident: Some(self),
                local: None,
            };
            if matches!(
                cli.action,
                Command::Receipt {
                    action: experiment::Receipt::Submit
                }
            ) {
                ensure!(cli.on_behalf_of.is_none(), "use framed representation");
                let input =
                    wire::commands::decode(&serde_json::to_vec(&frame.context("missing frame")?)?);
                if busy
                    && !matches!(
                        &input,
                        Ok((
                            wire::commands::Command {
                                request: wire::commands::Action::Cancel { .. }
                                    | wire::commands::Action::Reconcile { .. }
                                    | wire::commands::Action::CancelEvaluation { .. }
                                    | wire::commands::Action::Resume { .. }
                                    | wire::commands::Action::Evaluate { .. },
                                ..
                            },
                            _
                        ))
                    )
                    && !matches!(&input,Ok((wire::commands::Command{
                        request:wire::commands::Action::Measure{change,..},..
                    },_)) if matches!(change["schema"].as_str(),Some("batch/1"|"gap/1"|"close/1"))
                      || (change["schema"]=="source/1" && (change["registration"]["previous"].is_string()
                        || change["registration"]["continues"].is_string())))
                {
                    bail!("inference_in_progress")
                }
                return Ok(experiment::framed(
                    &home,
                    cli.profile.as_deref(),
                    input,
                    &mut session,
                ));
            }
            crate::execute(cli, &mut session)
        };
        let result = process();
        self.history.represent(&actor)?;
        if let Err(integrity) = self.check_session() {
            return Err(match result {
                Ok(_) => integrity,
                Err(command) => integrity.context(format!("command failed: {command:#}")),
            });
        }
        let rt = self.runtime.as_mut().context("missing runtime")?;
        if let Some(launch) = rt.launch.take() {
            ensure!(rt.pending.is_none(), "undelivered resume");
            rt.pending = Some((launch, result?, job.send, framed));
            return Ok(false);
        }
        let stop = shutdown && result.is_ok();
        let _ = job.send.send(result.map_err(|err| format!("{err:#}")));
        if stop {
            let _ = job.drained.recv_timeout(std::time::Duration::from_secs(1));
        }
        Ok(stop)
    }
    pub fn running(&self, run: &str) -> bool {
        self.runtime
            .as_ref()
            .is_some_and(|rt| rt.live.contains(run))
    }
}
pub fn serve(root: &Path) -> Result<()> {
    let mut store = Store::resident(root)?;
    store.history.check_session(&store.db)?;
    store.permit("administer", "*")?;
    crate::organization::interrupt_waits(&mut store)?;
    let mut listener = channel::Listener::bind(&store.root)?;
    let (send, queue) = mpsc::sync_channel(32);
    store.runtime = Some(Runtime {
        queue,
        supervisors: vec![],
        live: BTreeSet::new(),
        launch: None,
        observing: false,
        pending: None,
    });
    thread::spawn(move || {
        let mut clients = Vec::<thread::JoinHandle<()>>::new();
        loop {
            let Ok(pipe) = listener.accept() else {
                continue;
            };
            clients.retain(|handle| !handle.is_finished());
            if clients.len() < 32 {
                let queue = send.clone();
                clients.push(thread::spawn(move || {
                    let _ = receive(pipe, queue);
                }));
            }
        }
    });
    println!(
        "{}",
        json!({"ready":true,"checkpoint":store.history.status()})
    );
    std::io::stdout().flush()?;
    store.db.busy_timeout(Duration::from_millis(12))?;
    let writer = RefCell::new(&mut store);
    let mut deferred: Option<Job> = None;
    let mut blocked = None;
    let mut tasks: Vec<Task<'_>> = vec![];
    loop {
        let busy = !tasks.is_empty();
        let incoming = if deferred.is_none() || blocked.is_some() {
            let db = writer.borrow();
            let queue = &db.runtime.as_ref().context("missing runtime")?.queue;
            if busy {
                queue.recv_timeout(TICK).ok()
            } else {
                Some(queue.recv()?)
            }
        } else {
            None
        };
        let writable = !busy || writer.borrow().writable()?;
        if writable {
            blocked = None;
        } else {
            let since = blocked.get_or_insert_with(std::time::Instant::now);
            ensure!(
                since.elapsed() < Duration::from_secs(3),
                "outcome_unknown: prolonged storage contention"
            );
        }
        let job = if writable && deferred.is_some() {
            std::mem::replace(&mut deferred, incoming)
        } else {
            incoming
        };
        if let Some(job) = job {
            // A represented outcome can require a disclosure publication.
            // Inventories carry only references and need no write.
            let disclosure = matches!(job.request.cli.on_behalf_of.as_deref(), Some(a) if a != "local")
                && matches!(
                    job.request.cli.action,
                    Command::Show { .. }
                        | Command::Experiment {
                            action: experiment::Cli::Show { .. }
                                | experiment::Cli::Obligations { .. },
                            ..
                        }
                );
            if !writable && (!job.read_only() || disclosure) {
                if deferred.is_none() {
                    deferred = Some(job);
                } else {
                    let _ = job.send.send(Err("controller_busy".into()));
                }
                continue;
            }
            let mut db = writer.borrow_mut();
            if db.handle(job, busy)? {
                return Ok(());
            }
            if let Some((launch, receipt, send, framed)) =
                db.runtime.as_mut().unwrap().pending.take()
            {
                tasks.push(Task {
                    actor: launch.actor(),
                    future: Box::pin(launch.run(&writer, receipt)),
                    send,
                    framed,
                });
            }
        }
        if tasks.is_empty() || !writable {
            continue;
        }
        writer.borrow_mut().check_session()?;
        let mut index = 0;
        while index < tasks.len() {
            let task = &mut tasks[index];
            writer.borrow_mut().history.represent(&task.actor)?;
            let ready = task
                .future
                .as_mut()
                .poll(&mut TaskContext::from_waker(Waker::noop()));
            let mut db = writer.borrow_mut();
            db.history.represent("local")?;
            db.check_session()?;
            if let Poll::Ready(result) = ready {
                let task = tasks.swap_remove(index);
                let reply = match result {
                    Ok(value) => Ok(value),
                    Err(err) if task.framed => Ok(experiment::public_error(err)),
                    Err(err) => Err(format!("{err:#}")),
                };
                let _ = task.send.send(reply);
            } else {
                index += 1
            }
        }
    }
}

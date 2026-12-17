//! One resident writer. Only the controller thread touches the connection.
//! Transport threads can disappear after delivery without cancelling work.
mod channel;
use crate::{Cli, Command, Store, experiment, governance, storage};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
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
    pub supervisor: Option<supervision::adapter::Session>,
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
            | Command::Run { inputs, .. } => {
                qualify(&mut inputs.file)?;
                if let Some(key) = &mut inputs.key {
                    qualify(key)?;
                }
            }
            Command::Catalog {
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
            experiment::Cli::Show { .. }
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
impl Store {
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
        let Request { mut cli, frame } = job.request;
        cli.home = Some(self.root.clone());
        let shutdown = matches!(cli.action, Command::Shutdown);
        let actor = self.history.actor().to_owned();
        let process = || -> Result<Value> {
            if busy
                && !matches!(
                    cli.action,
                    Command::Experiment {
                        action: experiment::Cli::Cancel { .. }
                            | experiment::Cli::Show { .. }
                            | experiment::Cli::Obligations { .. }
                            | experiment::Cli::List,
                        ..
                    } | Command::Governance { .. }
                        | Command::Receipt { .. }
                        | Command::Show { .. }
                        | Command::List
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
                                request: wire::commands::Action::Cancel { .. },
                                ..
                            },
                            _
                        ))
                    )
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
        self.check_session()?;
        let stop = shutdown && result.is_ok();
        let _ = job.send.send(result.map_err(|err| format!("{err:#}")));
        if stop {
            let _ = job.drained.recv_timeout(std::time::Duration::from_secs(1));
        }
        Ok(stop)
    }
    // The resident writer is the only source of committed control
    // changes. An empty queue needs no database query. The offline CLI
    // must still check for a second writer during the unlocked wait.
    pub fn poll_controls(&mut self) -> Result<bool> {
        let mut processed = false;
        for _ in 0..8 {
            let Some(runtime) = &self.runtime else {
                return Ok(true);
            };
            let Ok(job) = runtime.queue.try_recv() else {
                break;
            };
            self.handle(job, true)?;
            processed = true;
        }
        Ok(processed)
    }
}
pub fn serve(root: &Path) -> Result<()> {
    let mut store = Store::resident(root)?;
    store.history.check_session(&store.db)?;
    store.permit("administer", "*")?;
    let mut listener = channel::Listener::bind(&store.root)?;
    let (send, queue) = mpsc::sync_channel(32);
    store.runtime = Some(Runtime {
        queue,
        supervisor: None,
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
    loop {
        let job = store
            .runtime
            .as_ref()
            .context("missing runtime")?
            .queue
            .recv()?;
        if store.handle(job, false)? {
            return Ok(());
        }
    }
}

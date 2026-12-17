//! A pinned trusted command on private pipes. No guest-supplied arguments.
//! The supervisor bounds both directions, including blocked writes and
//! connections that never close. Killing a client says nothing about a server.
use crate::Deadline;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};
use wire::MESSAGE;

pub struct Session {
    child: Child,
    input: Option<ChildStdin>,
    replies: Receiver<Vec<u8>>,
    cooperative_stop: bool,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.stop_and_wait();
    }
}
impl Session {
    /// Confirms only the directly owned OS process. A transport client
    /// cannot establish cessation of a remote workload or worker.
    pub fn stop_and_wait(&mut self) -> bool {
        self.input.take();
        if self.child.try_wait().is_ok_and(|s| s.is_some()) {
            return true;
        }
        if self.cooperative_stop {
            // Give a worker-owning adapter time to observe EOF and reap its
            // child. Client exit is never evidence of target termination.
            let until = Instant::now() + Duration::from_millis(500);
            while Instant::now() < until {
                if let Ok(Some(_)) = self.child.try_wait() {
                    return true;
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        let _ = self.child.kill();
        self.child.wait().is_ok()
    }
}

impl Session {
    pub fn start(program: &Path, args: &[String]) -> Result<Self> {
        Self::spawn(program, args, None)
    }
    pub fn private(role: &str, dir: &Path) -> Result<Self> {
        Self::spawn(&std::env::current_exe()?, &[role.into()], Some(dir))
    }
    fn spawn(program: &Path, args: &[String], private: Option<&Path>) -> Result<Self> {
        let mut command = Command::new(program);
        if let Some(dir) = private {
            command.current_dir(dir);
        }
        command
            .args(args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        for name in ["SystemRoot", "ProgramData", "USERPROFILE", "PATH"] {
            if (private.is_none() || args == ["__supervisor"] || name == "SystemRoot")
                && let Some(value) = std::env::var_os(name)
            {
                command.env(name, value);
            }
        }
        let mut child = command.spawn()?;
        let input = child.stdin.take();
        let stdout = child.stdout.take().context("missing adapter pipe")?;
        let (send, replies) = mpsc::sync_channel(2);
        thread::spawn(move || {
            let mut src = BufReader::new(stdout);
            loop {
                let mut data = vec![];
                if src
                    .by_ref()
                    .take(MESSAGE as u64 + 1)
                    .read_until(b'\n', &mut data)
                    .is_err()
                    || data.len() > MESSAGE
                    || data.pop() != Some(b'\n')
                    || send.send(data).is_err()
                {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            input,
            replies,
            cooperative_stop: false,
        })
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }
    pub fn enable_cooperative_stop(&mut self) {
        self.cooperative_stop = true;
    }

    pub fn send(&mut self, message: &Value, deadline: Instant) -> Result<()> {
        let mut bytes = serde_json::to_vec(message)?;
        ensure!(bytes.len() < MESSAGE, "adapter frame too large");
        bytes.push(b'\n');
        let mut input = self.input.take().context("missing adapter input")?;
        let (sent, done) = mpsc::channel();
        thread::spawn(move || {
            if input.write_all(&bytes).is_ok() && input.flush().is_ok() {
                let _ = sent.send(input);
            }
        });
        self.input = Some(
            done.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .context("adapter write failed")?,
        );
        Ok(())
    }

    pub fn receive(
        &self,
        deadline: Instant,
        mut check: impl FnMut() -> Result<()>,
    ) -> Result<Value> {
        loop {
            check()?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(!remaining.is_zero(), Deadline);
            match self
                .replies
                .recv_timeout(remaining.min(Duration::from_millis(20)))
            {
                Ok(bytes) => return Ok(wire::decode(&bytes)?),
                Err(RecvTimeoutError::Timeout) => {}
                Err(e) => return Err(e).context("adapter disconnected"),
            }
        }
    }
}

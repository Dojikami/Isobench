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
    tree: Option<crate::tree::Tree>,
    stopped: Option<bool>,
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
    /// Confirm the owned local tree independently of the state of its pipes.
    pub fn stop_and_wait(&mut self) -> bool {
        if let Some(b) = self.stopped {
            return b;
        }
        self.input.take();
        if self.cooperative_stop {
            let until = Instant::now() + Duration::from_millis(160);
            while Instant::now() < until {
                if self.child.try_wait().is_ok_and(|s| s.is_some()) {
                    break;
                }
                thread::sleep(Duration::from_millis(4));
            }
        }
        let stopped = if let Some(tree) = &self.tree {
            tree.stop(&mut self.child)
        } else {
            let _ = self.child.kill();
            self.child.wait().is_ok()
        };
        self.stopped = Some(stopped);
        stopped
    }
    pub fn idle(&mut self) -> bool {
        self.child.try_wait().is_ok_and(|s| s.is_none())
            && self.tree.as_ref().is_none_or(crate::tree::Tree::reusable)
            && matches!(self.replies.try_recv(), Err(mpsc::TryRecvError::Empty))
    }
    /// A successful reply can race a descendant which closed or redirected
    /// its output. Verify membership before caching even the last request.
    pub fn retain(&mut self, persistent: bool) -> Result<bool> {
        if persistent && self.idle() {
            return Ok(true);
        }
        // One-use workers also own transports. Close their input first
        // and retain the bounded grace selected by the trusted launcher.
        ensure!(self.stop_and_wait(), "unconfirmed adapter tree termination");
        Ok(false)
    }
    pub fn poll(&self) -> Result<Option<Value>> {
        match self.replies.try_recv() {
            Ok(bytes) => Ok(Some(wire::decode(&bytes)?)),
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(e) => Err(e).context("adapter disconnected"),
        }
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
        // The independent supervisor must observe controller EOF and can
        // journal a stop. It owns the kill-on-close jobs for its children.
        let (mut child, tree) = if private.is_some() && args == ["__supervisor"] {
            #[cfg(windows)]
            command
                .env("TMP", std::env::temp_dir())
                .env("TEMP", std::env::temp_dir());
            (command.spawn()?, None)
        } else {
            let (child, tree) = crate::tree::Tree::spawn(&mut command)?;
            (child, Some(tree))
        };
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
            tree,
            stopped: None,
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
        self.send_checked(message, deadline, || Ok(()))
    }
    pub fn send_checked(
        &mut self,
        message: &Value,
        deadline: Instant,
        mut check: impl FnMut() -> Result<()>,
    ) -> Result<()> {
        check()?;
        ensure!(Instant::now() < deadline, Deadline);
        let mut bytes = serde_json::to_vec(message)?;
        ensure!(bytes.len() < MESSAGE, "adapter frame too large");
        bytes.push(b'\n');
        check()?;
        ensure!(Instant::now() < deadline, Deadline);
        let mut input = self.input.take().context("missing adapter input")?;
        let (sent, done) = mpsc::channel();
        thread::spawn(move || {
            if input.write_all(&bytes).is_ok() && input.flush().is_ok() {
                let _ = sent.send(input);
            }
        });
        // Never relinquish the admission fence with a writer still able
        // to complete a delayed activation.
        let result = (|| -> Result<()> {
            loop {
                check()?;
                let left = deadline.saturating_duration_since(Instant::now());
                ensure!(!left.is_zero(), Deadline);
                match done.recv_timeout(left.min(Duration::from_millis(8))) {
                    Ok(input) => {
                        self.input = Some(input);
                        break;
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(e) => return Err(e).context("adapter write failed"),
                }
            }
            Ok(())
        })();
        if result.is_err() {
            self.cooperative_stop = false;
            self.stop_and_wait();
        }
        result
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

#[cfg(all(test, unix))]
#[test]
fn unix_adapter_never_reuses_a_process_group() -> Result<()> {
    // The background worker inherits neither the reply pipe nor stdin.
    // Even an apparently idle, responsive leader cannot prove it is alone.
    for script in [
        "sleep 30 </dev/null >/dev/null 2>&1 & echo $!; read -r line",
        "echo 0; read -r line",
    ] {
        let mut session = Session::start(Path::new("/bin/sh"), &["-c".into(), script.into()])?;
        let pid = session.receive(Instant::now() + Duration::from_secs(5), || Ok(()))?;
        if script.starts_with("sleep") {
            let child = i32::try_from(pid.as_i64().unwrap())?;
            assert!(child > 1);
            // SAFETY: read the process group without signalling the child.
            assert_eq!(unsafe { libc::getpgid(child) }, session.id() as i32);
        } else {
            assert_eq!(pid, 0);
        }
        assert!(!session.retain(true)?);
        assert!(session.stop_and_wait());
    }
    Ok(())
}

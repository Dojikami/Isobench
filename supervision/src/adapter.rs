//! A pinned trusted command on private pipes. No guest-supplied arguments.
//! The supervisor bounds both directions, including blocked writes and
//! connections that never close. Killing a client says nothing about a server.
use crate::Deadline;
pub use crate::tree::{Observation, StopFailure};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};
use wire::MESSAGE;

enum Transport {
    Ordinary,
    Bound(u32),
    Invalid,
}

// Include bytes buffered behind a complete reply, even a partial next
// frame that will never reach the receiver's message queue.
struct Replies {
    stdout: ChildStdout,
    unread: Arc<AtomicUsize>,
}
impl Read for Replies {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.stdout.read(buf)?;
        self.unread.fetch_add(n, Ordering::Relaxed);
        Ok(n)
    }
}

pub struct Session {
    child: Child,
    tree: Option<crate::tree::Tree>,
    stopping: Option<crate::tree::StopWindow>,
    stopped: Option<std::result::Result<(), StopFailure>>,
    input: Option<ChildStdin>,
    replies: Receiver<Vec<u8>>,
    unread: Arc<AtomicUsize>,
    transport: Transport,
    cooperative_stop: Duration,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.stop_and_wait();
    }
}
impl Session {
    /// Start independent service and workload stops before collecting any
    /// result. Do not short-circuit on an unconfirmed tree or a lost worker.
    pub fn stop_all(sessions: impl IntoIterator<Item = Self>) -> bool {
        Self::stop_failures(sessions.into_iter().enumerate()).is_empty()
    }
    /// Join every owner, retaining which local stops could not be confirmed.
    pub fn stop_failures<K: Ord>(
        sessions: impl IntoIterator<Item = (K, Self)>,
    ) -> std::collections::BTreeMap<K, StopFailure> {
        thread::scope(|scope| {
            let jobs: Vec<_> = sessions
                .into_iter()
                .map(|(key, mut s)| (key, scope.spawn(move || s.stop_result())))
                .collect();
            jobs.into_iter()
                .filter_map(|(key, job)| {
                    job.join()
                        .unwrap_or(Err(StopFailure {
                            request_failed: false,
                            observation: Observation::WorkerLost,
                        }))
                        .err()
                        .map(|failure| (key, failure))
                })
                .collect()
        })
    }
    /// Confirm the owned local tree independently of the state of its pipes.
    pub fn stop_and_wait(&mut self) -> bool {
        self.stop_result().is_ok()
    }
    pub fn stop_result(&mut self) -> std::result::Result<(), StopFailure> {
        self.close(|| Ok(()))
            .expect("unconditional close cannot lose its lease")
    }
    /// During a trajectory, poll the lease throughout cooperative close and
    /// tree confirmation. An interrupted close keeps ownership for teardown.
    pub fn stop_checked(&mut self, check: impl FnMut() -> Result<()>) -> Result<bool> {
        Ok(self.close(check)?.is_ok())
    }
    fn close(
        &mut self,
        mut check: impl FnMut() -> Result<()>,
    ) -> Result<std::result::Result<(), StopFailure>> {
        if let Some(b) = self.stopped {
            return Ok(b);
        }
        self.input.take();
        if !self.cooperative_stop.is_zero() {
            let until = Instant::now() + self.cooperative_stop;
            self.cooperative_stop = Duration::ZERO;
            while Instant::now() < until {
                check()?;
                if self.child.try_wait().is_ok_and(|s| s.is_some()) {
                    break;
                }
                thread::sleep(Duration::from_millis(4));
            }
        }
        let stopped = if let Some(tree) = &self.tree {
            tree.stop_checked(&mut self.child, &mut self.stopping, check)?
        } else {
            let request_failed = self.child.kill().is_err();
            self.child.wait().map(|_| ()).map_err(|_| StopFailure {
                request_failed,
                observation: Observation::Unavailable,
            })
        };
        self.stopped = Some(stopped);
        Ok(stopped)
    }
    pub fn idle(&mut self) -> bool {
        matches!(self.transport, Transport::Ordinary)
            && self.child.try_wait().is_ok_and(|s| s.is_none())
            && self.tree.as_ref().is_none_or(crate::tree::Tree::reusable)
            && matches!(self.replies.try_recv(), Err(mpsc::TryRecvError::Empty))
    }
    /// Bind once, immediately after authenticating the transport handshake.
    /// Ordinary reusable service adapters retain their single-process rule.
    pub fn bind_transport(&mut self) -> Result<()> {
        ensure!(
            matches!(self.transport, Transport::Ordinary),
            "already bound"
        );
        self.transport = Transport::Invalid;
        let count = self
            .tree
            .as_ref()
            .context("missing transport job")?
            .bind_transport()?;
        self.transport = Transport::Bound(count);
        ensure!(self.transport_idle(), "transport not idle");
        Ok(())
    }
    /// A failed check is terminal even if a later read drains the pipe.
    pub fn transport_idle(&mut self) -> bool {
        let Transport::Bound(count) = self.transport else {
            return false;
        };
        if self.input.is_some()
            && self.child.try_wait().is_ok_and(|s| s.is_none())
            && self
                .tree
                .as_ref()
                .is_some_and(|job| job.same_transport(count))
            && self.unread.load(Ordering::Relaxed) == 0
            && matches!(self.replies.try_recv(), Err(mpsc::TryRecvError::Empty))
        {
            return true;
        }
        self.transport = Transport::Invalid;
        false
    }
    /// A successful reply can race a descendant which closed or redirected
    /// its output. Verify membership before caching even the last request.
    pub fn retain(&mut self, persistent: bool) -> Result<bool> {
        self.retain_checked(persistent, || Ok(()))
    }
    pub fn retain_checked(
        &mut self,
        persistent: bool,
        check: impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        if persistent && self.idle() {
            return Ok(true);
        }
        // One-use workers also own transports. Close their input first
        // and retain the bounded grace selected by the trusted launcher.
        ensure!(
            self.stop_checked(check)?,
            "unconfirmed adapter tree termination"
        );
        Ok(false)
    }
    pub fn poll(&self) -> Result<Option<Value>> {
        match self.replies.try_recv() {
            Ok(bytes) => self.decode(&bytes).map(Some),
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(e) => Err(e).context("adapter disconnected"),
        }
    }
    fn decode(&self, bytes: &[u8]) -> Result<Value> {
        self.unread.fetch_sub(bytes.len() + 1, Ordering::Relaxed);
        Ok(wire::decode(bytes)?)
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
        let unread = Arc::new(AtomicUsize::new(0));
        let stdout = Replies {
            stdout: child.stdout.take().context("missing adapter pipe")?,
            unread: unread.clone(),
        };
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
            stopping: None,
            stopped: None,
            input,
            replies,
            unread,
            transport: Transport::Ordinary,
            cooperative_stop: Duration::ZERO,
        })
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }
    pub fn enable_cooperative_stop(&mut self) {
        self.cooperative_stop = Duration::from_millis(160);
    }

    /// Only for the terminated workload launcher to report exit timing.
    pub fn allow_launcher_exit(&mut self) {
        self.cooperative_stop = Duration::from_millis(850);
    }

    pub fn send(&mut self, message: &Value, deadline: Instant) -> Result<()> {
        self.send_checked(message, deadline, || Ok(()))
    }
    pub fn send_checked(
        &mut self,
        message: &Value,
        deadline: Instant,
        check: impl FnMut() -> Result<()>,
    ) -> Result<()> {
        self.send_fenced(message, deadline, check, || {})
    }
    pub fn send_fenced(
        &mut self,
        message: &Value,
        deadline: Instant,
        mut check: impl FnMut() -> Result<()>,
        abort: impl FnOnce(),
    ) -> Result<()> {
        ensure!(
            !matches!(self.transport, Transport::Invalid),
            "invalid transport"
        );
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
            self.cooperative_stop = Duration::ZERO;
            // Revoke the receiving tree before granting any cleanup grace.
            // Keep the admission guard until the stop result is recorded.
            if let Some(tree) = &self.tree {
                tree.terminate();
            }
            abort();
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
                Ok(bytes) => return self.decode(&bytes),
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

#[cfg(all(test, unix))]
#[test]
fn unix_transport_cannot_bind() -> Result<()> {
    let mut s = Session::start(Path::new("/bin/sh"), &["-c".into(), "read -r line".into()])?;
    assert!(s.bind_transport().is_err());
    assert!(!s.transport_idle());
    Ok(())
}

#[cfg(all(test, windows))]
mod transport_tests {
    use super::*;
    use serde_json::json;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::{env, io};
    use windows_sys::Win32::{
        Foundation::WAIT_TIMEOUT,
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };

    const FIXTURE: &str = "adapter::transport_tests::launcher";

    // Use the test executable as both launcher and inert children. Commands
    // synchronize changes with the parent so no sleep races the accounting.
    #[test]
    fn launcher() -> Result<()> {
        match env::args().next_back().as_deref() {
            Some("transport_child") => {
                thread::sleep(Duration::from_secs(30));
                return Ok(());
            }
            Some("transport_launcher") => {}
            _ => return Ok(()),
        }
        let mut children: Vec<Child> = Vec::new();
        let mut output = io::stdout().lock();
        writeln!(output, "\n\"ready\"")?;
        output.flush()?;
        for line in io::stdin().lock().lines() {
            let action = serde_json::from_str::<String>(&line?)?;
            if action == "exit" {
                let mut child = children.pop().context("no child")?;
                child.kill()?;
                child.wait()?;
            }
            if matches!(action.as_str(), "spawn" | "replace") {
                let launched = Command::new(env::current_exe()?)
                    .args(["--exact", FIXTURE, "--skip", "transport_child"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
                if action == "replace" {
                    let reply = match launched {
                        Ok(child) => {
                            let pid = child.id();
                            children.push(child);
                            json!({"count": children.len(), "pid": pid})
                        }
                        Err(err) => json!({"spawn_error": err.to_string()}),
                    };
                    writeln!(output, "{reply}")?;
                    output.flush()?;
                    continue;
                }
                if let Ok(child) = launched {
                    children.push(child);
                }
            }
            writeln!(output, "{}", children.len())?;
            if action == "extra" {
                write!(output, "{{")?;
            }
            output.flush()?;
        }
        Ok(())
    }

    fn request(s: &mut Session, action: &str) -> Result<Value> {
        let deadline = Instant::now() + Duration::from_secs(5);
        s.send(&json!(action), deadline)?;
        s.receive(deadline, || Ok(()))
    }

    fn launch(children: usize) -> Result<Session> {
        let args = ["--exact", FIXTURE, "--skip", "transport_launcher"].map(String::from);
        let mut s = Session::start(&env::current_exe()?, &args)?;
        let deadline = Instant::now() + Duration::from_secs(5);
        // Skip libtest's banner, which precedes the fixture protocol.
        loop {
            match s.receive(deadline, || Ok(())) {
                Err(err) if err.is::<serde_json::Error>() => continue,
                ready => {
                    assert_eq!(ready?, "ready");
                    break;
                }
            }
        }
        for n in 1..=children {
            assert_eq!(request(&mut s, "spawn")?, n);
        }
        Ok(s)
    }

    #[test]
    fn stalled_trees_share_grace_and_failed_stop_is_sticky() -> Result<()> {
        // Force an unconfirmed stop after the real containment operation.
        // A repeat observation (including Drop) must never upgrade it.
        let mut failed = launch(0)?;
        assert!(failed.stop_and_wait());
        failed.stopped = Some(Err(StopFailure {
            request_failed: false,
            observation: Observation::Unavailable,
        }));
        assert!(!failed.stop_and_wait());
        let mut sessions = vec![failed];
        let args = ["--exact", FIXTURE, "--skip", "transport_child"].map(String::from);
        for _ in 0..3 {
            let mut stalled = Session::start(&env::current_exe()?, &args)?;
            stalled.cooperative_stop = Duration::from_millis(500);
            sessions.push(stalled);
        }
        let start = Instant::now();
        assert!(!Session::stop_all(sessions));
        let elapsed = start.elapsed();
        assert!(elapsed >= Duration::from_millis(500));
        assert!(elapsed < Duration::from_millis(1300), "{elapsed:?}");
        Ok(())
    }

    #[test]
    fn stable_transport_does_not_relax_adapter_retention() -> Result<()> {
        for children in 0..=2 {
            let mut s = launch(children)?;
            assert_eq!(s.idle(), children == 0);
            assert!(!s.transport_idle());
            s.bind_transport()?;
            assert!(s.transport_idle());
            assert_eq!(request(&mut s, "ping")?, children);
            assert!(s.transport_idle());
            assert!(!s.idle());
            assert!(s.bind_transport().is_err());
            assert!(s.stop_and_wait());
            assert!(!s.transport_idle());
        }
        Ok(())
    }

    #[test]
    fn prior_exit_and_oversize_job_cannot_bind() -> Result<()> {
        let mut exited = launch(1)?;
        assert_eq!(request(&mut exited, "exit")?, 0);
        assert!(exited.bind_transport().is_err());
        assert!(!exited.transport_idle());
        assert!(launch(3)?.bind_transport().is_err());
        Ok(())
    }

    fn spawn_replacement(s: &mut Session, deadline: Instant) -> Result<OwnedHandle> {
        // The launcher has waited for the old child, but the job may still
        // count it against the cap. Do not invalidate the session here.
        let tree = s.tree.as_ref().context("missing launcher job")?;
        while !tree.reusable() {
            ensure!(
                Instant::now() < deadline,
                "job did not release the child slot"
            );
            thread::yield_now();
        }
        s.send(&json!("replace"), deadline)?;
        let reply = s.receive(deadline, || Ok(()))?;
        ensure!(reply["count"] == 1, "replacement failed: {reply}");
        let pid = reply["pid"].as_u64().context("missing replacement PID")?;
        // SAFETY: the launcher retains the child handle. Own the new
        // wait-only handle independently of the transport under test.
        unsafe {
            let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid.try_into()?);
            if handle.is_null() {
                return Err(io::Error::last_os_error()).context("opening replacement process");
            }
            Ok(OwnedHandle::from_raw_handle(handle))
        }
    }

    #[test]
    fn delayed_exit_or_replacement_invalidates_transport() -> Result<()> {
        for replace in [false, true] {
            let mut s = launch(1)?;
            s.bind_transport()?;
            let deadline = Instant::now() + Duration::from_secs(5);
            s.send(&json!("exit"), deadline)?;
            assert_eq!(s.receive(deadline, || Ok(()))?, 0);
            let replacement = replace
                .then(|| spawn_replacement(&mut s, deadline))
                .transpose()?;
            assert!(!s.transport_idle());
            if let Some(child) = replacement {
                // A second exit would also invalidate reuse. Require the
                // replacement to have survived the check above.
                // SAFETY: the owned process handle is live throughout the wait.
                let status = unsafe { WaitForSingleObject(child.as_raw_handle(), 0) };
                assert_eq!(status, WAIT_TIMEOUT, "replacement did not stay alive");
            }
            assert!(s.bind_transport().is_err());
            assert!(request(&mut s, "ping").is_err());
        }
        Ok(())
    }

    #[test]
    fn job_cannot_expand_after_handshake() -> Result<()> {
        let mut s = launch(1)?;
        s.bind_transport()?;
        // Windows rejects creation before the new process joins the job.
        assert_eq!(request(&mut s, "spawn")?, 1);
        assert!(s.stop_and_wait());
        Ok(())
    }

    #[test]
    fn lost_leader_cannot_leave_a_reusable_job() -> Result<()> {
        let mut s = launch(1)?;
        s.bind_transport()?;
        s.child.kill()?;
        s.child.wait()?;
        assert!(!s.transport_idle());
        assert!(s.stop_and_wait());
        Ok(())
    }

    #[test]
    fn partial_unsolicited_frame_invalidates_transport() -> Result<()> {
        let mut s = launch(0)?;
        s.bind_transport()?;
        assert_eq!(request(&mut s, "extra")?, 0);
        let deadline = Instant::now() + Duration::from_secs(2);
        while s.transport_idle() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert!(!s.transport_idle());
        Ok(())
    }
}

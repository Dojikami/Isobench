//! Hold a process tree independently of its pipes. A local exit never
//! proves that an off-host target has stopped.
use anyhow::{Result, ensure};
use std::{
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

pub(crate) use host::Tree;

#[cfg(windows)]
mod host {
    use super::*;
    use std::{
        io,
        os::windows::{
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
            process::CommandExt,
        },
    };
    use windows_sys::Win32::{
        Foundation::*,
        System::{Diagnostics::ToolHelp::*, JobObjects::*, Threading::*},
    };

    const MAX_TRANSPORT_PROCESSES: u32 = 3;
    pub(crate) struct Tree(OwnedHandle);
    fn checked(ok: i32) -> io::Result<()> {
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
    fn own(h: HANDLE) -> io::Result<OwnedHandle> {
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: callers pass only newly created, valid handles.
        Ok(unsafe { OwnedHandle::from_raw_handle(h) })
    }
    impl Tree {
        pub fn spawn(c: &mut Command) -> Result<(Child, Self)> {
            // SAFETY: no inherited job handle. The initialized buffer lives
            // through the call. Set the kill fence before creating a process.
            let job = unsafe {
                let job = own(CreateJobObjectW(std::ptr::null(), std::ptr::null()))?;
                let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                checked(SetInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of_val(&limits) as u32,
                ))?;
                Self(job)
            };
            let mut child = c.creation_flags(CREATE_SUSPENDED).spawn()?;
            if let Err(e) = job.attach(&child) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
            Ok((child, job))
        }
        fn attach(&self, child: &Child) -> Result<()> {
            // SAFETY: this process was just created suspended and has a
            // single initial thread. Check ownership again on its live handle.
            unsafe {
                checked(AssignProcessToJobObject(
                    self.0.as_raw_handle(),
                    child.as_raw_handle(),
                ))?;
                let snapshot = own(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0))?;
                let mut row = THREADENTRY32 {
                    dwSize: size_of::<THREADENTRY32>() as u32,
                    ..Default::default()
                };
                checked(Thread32First(snapshot.as_raw_handle(), &mut row))?;
                while row.th32OwnerProcessID != child.id() {
                    row.dwSize = size_of::<THREADENTRY32>() as u32;
                    checked(Thread32Next(snapshot.as_raw_handle(), &mut row))?;
                }
                let t = own(OpenThread(
                    THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION,
                    0,
                    row.th32ThreadID,
                ))?;
                ensure!(
                    GetProcessIdOfThread(t.as_raw_handle()) == child.id()
                        && ResumeThread(t.as_raw_handle()) == 1,
                    "cannot resume contained child"
                );
            }
            Ok(())
        }
        pub fn terminate(&self) -> bool {
            // SAFETY: the non-inheritable handle belongs to this tree.
            unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) != 0 }
        }
        pub(crate) fn reusable(&self) -> bool {
            self.active(1)
        }
        pub(super) fn empty(&self) -> Option<bool> {
            self.accounting().ok().map(|a| a.ActiveProcesses == 0)
        }
        fn active(&self, count: u32) -> bool {
            self.accounting().is_ok_and(|a| a.ActiveProcesses == count)
        }
        fn accounting(&self) -> io::Result<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION> {
            // SAFETY: the job handle and exact-sized writable output live through the query.
            unsafe {
                let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
                checked(QueryInformationJobObject(
                    self.0.as_raw_handle(),
                    JobObjectBasicAccountingInformation,
                    (&raw mut info).cast(),
                    size_of_val(&info) as u32,
                    std::ptr::null_mut(),
                ))?;
                Ok(info)
            }
        }
        pub(crate) fn bind_transport(&self) -> Result<u32> {
            // Only the trusted launcher, SSH client and optional jump client
            // may be present. An exited helper already invalidates this job.
            let info = self.accounting()?;
            let count = info.ActiveProcesses;
            ensure!(
                (1..=MAX_TRANSPORT_PROCESSES).contains(&count) && info.TotalProcesses == count,
                "unexpected transport process history"
            );
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags =
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
            limits.BasicLimitInformation.ActiveProcessLimit = count;
            // SAFETY: the owned handle and initialized limits live through
            // this call. Preserve the original kill fence while adding the cap.
            unsafe {
                checked(SetInformationJobObject(
                    self.0.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of_val(&limits) as u32,
                ))?;
            }
            // Close the gap between sampling the job and installing the limit.
            ensure!(self.same_transport(count), "transport membership changed");
            Ok(count)
        }
        pub(crate) fn same_transport(&self, count: u32) -> bool {
            self.accounting()
                .is_ok_and(|info| self.matches_transport(count, &info))
        }
        fn matches_transport(
            &self,
            count: u32,
            info: &JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        ) -> bool {
            // A replacement can restore ActiveProcesses, never TotalProcesses.
            info.ActiveProcesses == count
                && info.TotalProcesses == count
                && info.TotalTerminatedProcesses == 0
                && self.check_live_members(count).is_ok()
        }
        fn check_live_members(&self, count: u32) -> Result<()> {
            // Job counters can still include a child whose handle is signaled.
            // JOBOBJECT_BASIC_PROCESS_ID_LIST has a variable-length PID array.
            #[repr(C)]
            #[derive(Default)]
            struct Members {
                assigned: u32,
                returned: u32,
                ids: [usize; MAX_TRANSPORT_PROCESSES as usize],
            }
            let mut members = Members::default();
            // SAFETY: the live job owns the handle. The aligned output buffer
            // includes room for every permitted member and has the stated size.
            unsafe {
                checked(QueryInformationJobObject(
                    self.0.as_raw_handle(),
                    JobObjectBasicProcessIdList,
                    (&raw mut members).cast(),
                    size_of_val(&members) as u32,
                    std::ptr::null_mut(),
                ))?;
            }
            ensure!(
                (1..=MAX_TRANSPORT_PROCESSES).contains(&count)
                    && members.assigned == count
                    && members.returned == count,
                "incomplete transport membership"
            );
            for &pid in &members.ids[..count as usize] {
                // SAFETY: own the new handle through both checks. Verify job
                // membership on that handle in case Windows recycled the PID.
                unsafe {
                    let process = own(OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                        0,
                        pid.try_into()?,
                    ))?;
                    let mut in_job = 0;
                    checked(IsProcessInJob(
                        process.as_raw_handle(),
                        self.0.as_raw_handle(),
                        &mut in_job,
                    ))?;
                    ensure!(
                        in_job != 0
                            && WaitForSingleObject(process.as_raw_handle(), 0) == WAIT_TIMEOUT,
                        "transport member exited or changed"
                    );
                }
            }
            Ok(())
        }
    }

    #[test]
    fn stale_accounting_cannot_justify_transport_reuse() -> Result<()> {
        let (mut child, tree) = super::tests::launch()?;
        // Replay the last live snapshot after a confirmed exit, independent
        // of when Windows updates the job counters.
        let live = tree.accounting()?;
        assert!(tree.matches_transport(1, &live));
        child.kill()?;
        child.wait()?;
        assert!(!tree.matches_transport(1, &live));
        Ok(())
    }
}

#[cfg(unix)]
mod host {
    use super::*;
    use std::os::unix::process::CommandExt;
    pub(crate) struct Tree(libc::pid_t);
    impl Tree {
        pub fn spawn(c: &mut Command) -> Result<(Child, Self)> {
            let child = c.process_group(0).spawn()?;
            let pid = child.id().try_into()?;
            ensure!(pid > 1, "invalid process group");
            Ok((child, Self(pid)))
        }
        pub fn terminate(&self) -> bool {
            // SAFETY: the negative id selects the process group we created.
            unsafe { libc::kill(-self.0, libc::SIGKILL) == 0 }
        }
        pub(crate) fn reusable(&self) -> bool {
            // The process group can confirm emptiness after termination,
            // but cannot establish that the leader is its only member.
            false
        }
        pub(crate) fn bind_transport(&self) -> Result<u32> {
            anyhow::bail!("transport binding requires a Windows job")
        }
        pub(crate) fn same_transport(&self, _: u32) -> bool {
            false
        }
        pub(super) fn empty(&self) -> Option<bool> {
            // SAFETY: signal 0 only checks group existence.
            if unsafe { libc::kill(-self.0, 0) } == 0 {
                return Some(false);
            }
            match std::io::Error::last_os_error().raw_os_error() {
                Some(libc::ESRCH) => Some(true),
                Some(libc::EPERM) => Some(false),
                _ => None,
            }
        }
    }
}

impl Tree {
    pub fn stop(&self, child: &mut Child) -> bool {
        self.stop_checked(child, &mut None, || Ok(()))
            .is_ok_and(|f| f.is_ok())
    }
    pub(crate) fn stop_checked(
        &self,
        child: &mut Child,
        pending: &mut Option<StopWindow>,
        mut check: impl FnMut() -> Result<()>,
    ) -> Result<std::result::Result<(), StopFailure>> {
        // A lease interruption transfers the existing window to cleanup.
        // Never signal an already reaped process group again on resumption.
        let window = pending.get_or_insert_with(|| StopWindow {
            until: Instant::now() + Duration::from_millis(500),
            request_failed: !self.terminate(),
        });
        loop {
            let expired = Instant::now() >= window.until;
            let exited = child.try_wait().ok().map(|s| s.is_some());
            let empty = self.empty();
            let remaining = window.until.saturating_duration_since(Instant::now());
            // A sample straddling the deadline cannot prove either timely
            // cessation or continued activity. Take one final read for diagnosis.
            if !expired && remaining.is_zero() {
                continue;
            }
            if let Some(result) = window.observe(exited, empty, expired) {
                return Ok(result);
            }
            check()?;
            // A job handle still identifies exactly the same owned tree.
            // A failed request can be retried, never a successful one.
            #[cfg(windows)]
            if window.request_failed && Instant::now() < window.until {
                window.request_failed = !self.terminate();
            }
            let left = window.until.saturating_duration_since(Instant::now());
            thread::sleep(Duration::from_millis(4).min(left));
        }
    }
}

pub(crate) struct StopWindow {
    until: Instant,
    request_failed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StopFailure {
    pub request_failed: bool,
    pub observation: Observation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Observation {
    ChildActive,
    TreeOccupied,
    Unavailable,
    LateConfirmation,
    WorkerLost,
}

impl StopWindow {
    // An accepted kill request alone is never evidence of cessation.
    fn observe(
        &self,
        exited: Option<bool>,
        empty: Option<bool>,
        elapsed: bool,
    ) -> Option<std::result::Result<(), StopFailure>> {
        let observation = match (exited, empty) {
            (Some(true), Some(true)) if !elapsed => return Some(Ok(())),
            _ if !elapsed => return None,
            (Some(true), Some(true)) => Observation::LateConfirmation,
            (Some(false), Some(true)) => Observation::Unavailable,
            (Some(false), _) => Observation::ChildActive,
            (_, Some(false)) => Observation::TreeOccupied,
            _ => Observation::Unavailable,
        };
        Some(Err(StopFailure {
            request_failed: self.request_failed,
            observation,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_stop_needs_both_timely_observations() {
        use Observation::*;
        let mut w = StopWindow {
            until: Instant::now(),
            request_failed: false,
        };
        assert_eq!(w.observe(Some(true), Some(true), false), Some(Ok(())));
        assert_eq!(w.observe(Some(true), None, false), None);
        for (child, empty, why) in [
            (Some(false), Some(false), ChildActive),
            (Some(false), Some(true), Unavailable),
            (Some(true), Some(false), TreeOccupied),
            (Some(true), None, Unavailable),
            (None, Some(true), Unavailable),
            (Some(true), Some(true), LateConfirmation),
        ] {
            assert_eq!(
                w.observe(child, empty, true),
                Some(Err(StopFailure {
                    request_failed: false,
                    observation: why
                }))
            );
        }
        w.request_failed = true;
        assert_eq!(
            w.observe(Some(false), None, true),
            Some(Err(StopFailure {
                request_failed: true,
                observation: ChildActive
            }))
        );
        assert_eq!(w.observe(Some(true), Some(true), false), Some(Ok(())));
    }

    #[test]
    fn held_child() {
        if std::env::args().any(|a| a == "hold_for_stop") {
            thread::sleep(Duration::from_secs(10));
        }
    }

    pub(super) fn launch() -> Result<(Child, Tree)> {
        Tree::spawn(
            Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "tree::tests::held_child",
                    "--skip",
                    "hold_for_stop",
                ])
                .stdout(std::process::Stdio::null()),
        )
    }

    #[test]
    fn interrupted_close_distinguishes_live_child_from_late_confirmation() -> Result<()> {
        let (mut child, tree) = launch()?;
        // Inject only the missing request. Observe a real owned child and group.
        let mut pending = Some(StopWindow {
            until: Instant::now() + Duration::from_millis(500),
            request_failed: true,
        });
        assert!(
            tree.stop_checked(&mut child, &mut pending, || anyhow::bail!("lease lost"))
                .is_err()
        );
        let until = pending.as_ref().unwrap().until;
        thread::sleep(until.saturating_duration_since(Instant::now()));
        let active = tree.stop_checked(&mut child, &mut pending, || Ok(()))?;
        let alive = child.try_wait()?.is_none();
        assert!(tree.stop(&mut child));
        assert!(alive);
        assert_eq!(
            active,
            Err(StopFailure {
                request_failed: true,
                observation: Observation::ChildActive
            })
        );
        let late = tree.stop_checked(&mut child, &mut pending, || Ok(()))?;
        assert_eq!(late.unwrap_err().observation, Observation::LateConfirmation);
        assert_eq!(pending.unwrap().until, until);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn failed_job_request_is_retried_within_the_original_window() -> Result<()> {
        let (mut child, tree) = launch()?;
        let until = Instant::now() + Duration::from_millis(500);
        let mut pending = Some(StopWindow {
            until,
            request_failed: true,
        });
        assert_eq!(
            tree.stop_checked(&mut child, &mut pending, || Ok(()))?,
            Ok(())
        );
        let window = pending.unwrap();
        assert!(!window.request_failed);
        assert_eq!(window.until, until);
        assert!(child.try_wait()?.is_some());
        assert_eq!(tree.empty(), Some(true));
        Ok(())
    }
}

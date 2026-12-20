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
        pub fn terminate(&self) {
            // SAFETY: the non-inheritable handle belongs to this tree.
            unsafe {
                TerminateJobObject(self.0.as_raw_handle(), 1);
            }
        }
        pub(crate) fn reusable(&self) -> bool {
            self.active(1)
        }
        pub(super) fn empty(&self) -> bool {
            self.active(0)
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
                (1..=3).contains(&count) && info.TotalProcesses == count,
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
            // A replacement can restore ActiveProcesses, never TotalProcesses.
            self.accounting().is_ok_and(|a| {
                a.ActiveProcesses == count
                    && a.TotalProcesses == count
                    && a.TotalTerminatedProcesses == 0
            })
        }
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
        pub fn terminate(&self) {
            // SAFETY: the negative id selects the process group we created.
            unsafe {
                libc::kill(-self.0, libc::SIGKILL);
            }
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
        pub(super) fn empty(&self) -> bool {
            // SAFETY: signal 0 only checks group existence.
            unsafe {
                libc::kill(-self.0, 0) == -1
                    && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            }
        }
    }
}

impl Tree {
    pub fn stop(&self, child: &mut Child) -> bool {
        self.stop_checked(child, || Ok(())).unwrap_or(false)
    }
    pub(crate) fn stop_checked(
        &self,
        child: &mut Child,
        mut check: impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        self.terminate();
        let until = Instant::now() + Duration::from_millis(500);
        loop {
            if child.try_wait().is_ok_and(|s| s.is_some()) && self.empty() {
                return Ok(true);
            }
            if Instant::now() >= until {
                return Ok(false);
            }
            check()?;
            thread::sleep(Duration::from_millis(4));
        }
    }
}

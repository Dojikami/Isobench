//! OS-authenticated local streams, never a network listener.
use anyhow::{Result, ensure};
use std::path::Path;

#[cfg(windows)]
mod local {
    use super::*;
    use std::{
        fs::File,
        os::windows::{
            fs::OpenOptionsExt,
            io::{AsRawHandle, FromRawHandle},
        },
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::{ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE},
        Storage::FileSystem::*,
        System::Pipes::*,
    };
    pub type Stream = File;
    fn name(root: &Path) -> Result<String> {
        Ok(format!(
            r"\\.\pipe\isobench-{}",
            wire::hash(root.canonicalize()?.as_os_str().as_encoded_bytes())
        ))
    }
    pub fn connect(root: &Path) -> Result<Stream> {
        let path = name(root)?;
        let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            match File::options()
                .read(true)
                .write(true)
                .security_qos_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
                .open(&path)
            {
                Ok(pipe) => {
                    let mut pid = 0;
                    // SAFETY: live pipe and writable process ID.
                    ensure!(
                        unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) } != 0,
                        "missing server"
                    );
                    crate::identity::same_owner(pid)?;
                    return Ok(pipe);
                }
                Err(e)
                    if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                        && std::time::Instant::now() < until =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(3))
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    pub struct Listener {
        name: Vec<u16>,
        next: File,
    }
    fn create(name: &[u16], first: bool) -> Result<File> {
        // SAFETY: the NUL-terminated name lives through the call. A
        // non-inheritable synchronous handle is owned by the returned file.
        let h = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX
                    | if first {
                        FILE_FLAG_FIRST_PIPE_INSTANCE
                    } else {
                        0
                    },
                PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                65536,
                65536,
                1000,
                ptr::null(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(unsafe { File::from_raw_handle(h) })
    }
    impl Listener {
        pub fn bind(root: &Path) -> Result<Self> {
            let name: Vec<_> = name(root)?.encode_utf16().chain([0]).collect();
            let next = create(&name, true)?;
            Ok(Self { name, next })
        }
        pub fn accept(&mut self) -> Result<Stream> {
            // SAFETY: the listener owns this synchronous pipe instance.
            if unsafe { ConnectNamedPipe(self.next.as_raw_handle(), ptr::null_mut()) } == 0 {
                let e = std::io::Error::last_os_error();
                if e.raw_os_error() != Some(ERROR_PIPE_CONNECTED as i32) {
                    return Err(e.into());
                }
            }
            let stream = std::mem::replace(&mut self.next, create(&self.name, false)?);
            let mut pid = 0;
            ensure!(
                unsafe { GetNamedPipeClientProcessId(stream.as_raw_handle(), &mut pid) } != 0,
                "missing client"
            );
            crate::identity::same_owner(pid)?;
            Ok(stream)
        }
    }
}

#[cfg(unix)]
mod local {
    use super::*;
    use std::{
        fs,
        os::unix::{
            fs::{FileTypeExt, MetadataExt, PermissionsExt},
            io::AsRawFd,
            net::{UnixListener, UnixStream},
        },
    };
    pub type Stream = UnixStream;
    fn peer(s: Stream) -> Result<Stream> {
        #[cfg(target_os = "linux")]
        {
            let mut id = libc::ucred {
                pid: 0,
                uid: 0,
                gid: 0,
            };
            let mut size = std::mem::size_of_val(&id) as libc::socklen_t;
            // SAFETY: socket and output buffers live through getsockopt.
            ensure!(
                unsafe {
                    libc::getsockopt(
                        s.as_raw_fd(),
                        libc::SOL_SOCKET,
                        libc::SO_PEERCRED,
                        (&mut id as *mut libc::ucred).cast(),
                        &mut size,
                    ) == 0
                        && id.uid == libc::geteuid()
                },
                "foreign controller peer"
            );
            Ok(s)
        }
        #[cfg(not(target_os = "linux"))]
        anyhow::bail!("controller peer credentials unsupported")
    }
    pub fn connect(root: &Path) -> Result<Stream> {
        peer(UnixStream::connect(root.join("controller.sock"))?)
    }
    pub struct Listener(UnixListener);
    impl Listener {
        pub fn bind(root: &Path) -> Result<Self> {
            let path = root.join("controller.sock");
            if let Ok(meta) = fs::symlink_metadata(&path) {
                ensure!(
                    meta.file_type().is_socket() && meta.uid() == unsafe { libc::geteuid() },
                    "foreign socket"
                );
                fs::remove_file(&path)?;
            }
            let listener = UnixListener::bind(&path)?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
            Ok(Self(listener))
        }
        pub fn accept(&mut self) -> Result<Stream> {
            peer(self.0.accept()?.0)
        }
    }
}
pub use local::*;

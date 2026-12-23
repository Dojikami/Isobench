//! Invalidate the live session on mutation of a published file, directory
//! replacement or lost notifications. Only staged additions are expected.
//! Startup, explicit verification and backup still authenticate every byte.
use anyhow::{Context, Result, ensure};
use std::{fs::File, path::Path};

pub(super) struct Watch {
    directories: Vec<platform::Directory>,
}
impl Watch {
    pub fn new(archive: &Path, guard: &Path) -> Result<Self> {
        let journals = archive
            .parent()
            .context("missing installation")?
            .join("supervisor");
        std::fs::create_dir_all(&journals)?;
        ensure!(
            std::fs::symlink_metadata(&journals)?.is_dir(),
            "invalid supervisor journal directory"
        );
        let directories = [
            archive,
            guard,
            &guard.join("access"),
            &journals,
            &guard.join("allocations"),
        ]
        .into_iter()
        .map(platform::Directory::new)
        .collect::<Result<_>>()?;
        Ok(Self { directories })
    }
    pub fn check(&mut self, seq: i64) -> Result<std::collections::BTreeSet<(String, usize)>> {
        let mut changed = std::collections::BTreeSet::new();
        for (kind, dir) in self.directories.iter_mut().enumerate() {
            dir.drain(|name| {
                if (kind == 1 && matches!(name, "access" | "allocations" | "forward"))
                    || name.strip_prefix(".stage-").is_some_and(|tail| {
                        tail.len() == 16 && tail.bytes().all(|c| c.is_ascii_alphanumeric())
                    })
                    || (kind == 0 && name == "publishing")
                {
                    return Ok(());
                }
                let (key, ext) = name.split_once('.').context("unexpected publication")?;
                if kind >= 3 {
                    ensure!(
                        ext == "log" && crate::valid_id(key),
                        "invalid supervisor journal"
                    );
                } else if kind == 2 {
                    ensure!(
                        ext == "json" && crate::catalog::sha(key),
                        "invalid access file"
                    );
                } else {
                    ensure!(
                        key.len() == 20
                            && key.bytes().all(|c| c.is_ascii_digit())
                            && (ext == "json" || (kind == 1 && ext == "intent"))
                            && (1..=seq).contains(&key.parse()?),
                        "unexpected checkpoint or archive"
                    );
                }
                // An atomic replacement can arrive as a move into this
                // directory without a separate event for the old object.
                // Adjacent notifications for the same sequence can share
                // the verified SQLite entry for this drain only.
                changed.insert((name.to_owned(), kind));
                Ok(())
            })?;
        }
        Ok(changed)
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{
        io,
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::ERROR_IO_INCOMPLETE, Storage::FileSystem::*, System::IO::*,
    };
    pub struct Directory {
        file: File,
        request: Box<OVERLAPPED>,
        buffer: Box<[u32]>,
    }
    impl Directory {
        pub fn new(path: &Path) -> Result<Self> {
            let file = File::options()
                .access_mode(FILE_LIST_DIRECTORY)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(
                    FILE_FLAG_BACKUP_SEMANTICS
                        | FILE_FLAG_OVERLAPPED
                        | FILE_FLAG_OPEN_REPARSE_POINT,
                )
                .open(path)?;
            let mut dir = Self {
                file,
                request: Box::default(),
                buffer: vec![0; 16384].into_boxed_slice(),
            };
            dir.arm()?;
            Ok(dir)
        }
        fn arm(&mut self) -> Result<()> {
            *self.request = OVERLAPPED::default();
            // SAFETY: both boxes remain allocated and untouched until completion.
            // One request per handle. Drop cancels and drains any pending I/O.
            if unsafe {
                ReadDirectoryChangesW(
                    self.file.as_raw_handle(),
                    self.buffer.as_mut_ptr().cast(),
                    (self.buffer.len() * 4) as u32,
                    0,
                    FILE_NOTIFY_CHANGE_FILE_NAME
                        | FILE_NOTIFY_CHANGE_DIR_NAME
                        | FILE_NOTIFY_CHANGE_ATTRIBUTES
                        | FILE_NOTIFY_CHANGE_SIZE
                        | FILE_NOTIFY_CHANGE_LAST_WRITE
                        | FILE_NOTIFY_CHANGE_SECURITY,
                    ptr::null_mut(),
                    &mut *self.request,
                    None,
                )
            } == 0
            {
                return Err(io::Error::last_os_error().into());
            }
            Ok(())
        }
        pub fn drain(&mut self, mut change: impl FnMut(&str) -> Result<()>) -> Result<()> {
            loop {
                let mut count = 0;
                // SAFETY: outstanding request is owned by this handle. An
                // incomplete operation never exposes its output buffer.
                if unsafe {
                    GetOverlappedResult(self.file.as_raw_handle(), &*self.request, &mut count, 0)
                } == 0
                {
                    let err = io::Error::last_os_error();
                    if err.raw_os_error() == Some(ERROR_IO_INCOMPLETE as i32) {
                        return Ok(());
                    }
                    return Err(err.into());
                }
                ensure!(count > 0, "integrity watch overflow");
                let mut offset = 0;
                loop {
                    ensure!(offset + 12 <= count as usize, "short change record");
                    let fields = &self.buffer[offset / 4..];
                    let len = fields[2] as usize;
                    ensure!(
                        len.is_multiple_of(2) && offset + 12 + len <= count as usize,
                        "invalid filename"
                    );
                    // SAFETY: aligned DWORD buffer, name length checked above.
                    let name = unsafe {
                        std::slice::from_raw_parts(fields.as_ptr().add(3).cast::<u16>(), len / 2)
                    };
                    change(&String::from_utf16(name)?)?;
                    if fields[0] == 0 {
                        break;
                    }
                    ensure!(
                        fields[0] >= 12 && fields[0].is_multiple_of(4),
                        "invalid record offset"
                    );
                    offset += fields[0] as usize;
                }
                self.arm()?;
            }
        }
    }
    impl Drop for Directory {
        fn drop(&mut self) {
            // SAFETY: keep storage alive through the completion of cancellation.
            unsafe {
                let h = self.file.as_raw_handle();
                CancelIoEx(h, &*self.request);
                GetOverlappedResult(h, &*self.request, &mut 0, 1);
            }
        }
    }

    #[test]
    fn lost_directory_events_invalidate_the_session() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut dir = Directory::new(root.path())?;
        // Withhold draining until the 64 KiB notification queue overflows.
        for i in 0..2048 {
            let path = root.path().join(format!(".stage-{i:016x}"));
            File::create_new(&path)?;
            std::fs::remove_file(path)?;
        }
        for _ in 0..100 {
            if let Err(e) = dir.drain(|_| Ok(())) {
                ensure!(e.to_string().contains("watch overflow"), "{e}");
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        anyhow::bail!("overflow was not detected")
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::{
        ffi::CString,
        io::{ErrorKind, Read},
        os::{fd::FromRawFd, unix::ffi::OsStrExt},
    };
    pub struct Directory(File);
    impl Directory {
        pub fn new(path: &Path) -> Result<Self> {
            let path = CString::new(path.as_os_str().as_bytes())?;
            // SAFETY: take ownership of the new fd, valid NUL-terminated path.
            unsafe {
                let fd = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
                ensure!(fd >= 0, "inotify unavailable");
                let file = File::from_raw_fd(fd);
                ensure!(
                    libc::inotify_add_watch(
                        fd,
                        path.as_ptr(),
                        libc::IN_ONLYDIR
                            | libc::IN_DONT_FOLLOW
                            | libc::IN_MODIFY
                            | libc::IN_ATTRIB
                            | libc::IN_DELETE
                            | libc::IN_CREATE
                            | libc::IN_MOVE
                            | libc::IN_DELETE_SELF
                            | libc::IN_MOVE_SELF
                    ) >= 0,
                    "cannot watch integrity directory"
                );
                Ok(Self(file))
            }
        }
        pub fn drain(&mut self, mut change: impl FnMut(&str) -> Result<()>) -> Result<()> {
            let mut buffer = [0; 16384];
            loop {
                let n = match self.0.read(&mut buffer) {
                    Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(()),
                    r => r?,
                };
                ensure!(n > 0, "lost watch");
                let mut bytes = &buffer[..n];
                while !bytes.is_empty() {
                    ensure!(bytes.len() >= 16, "truncated change record");
                    let len = u32::from_ne_bytes(bytes[12..16].try_into()?) as usize;
                    ensure!(
                        len > 0 && 16 + len <= bytes.len(),
                        "integrity directory changed"
                    );
                    let name =
                        std::ffi::CStr::from_bytes_until_nul(&bytes[16..16 + len])?.to_str()?;
                    change(name)?;
                    bytes = &bytes[16 + len..];
                }
            }
        }
    }
}
#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    use super::*;
    pub struct Directory;
    impl Directory {
        pub fn new(_: &Path) -> Result<Self> {
            anyhow::bail!("unsupported controller host")
        }
        pub fn drain(&mut self, _: impl FnMut(&str) -> Result<()>) -> Result<()> {
            unreachable!()
        }
    }
}

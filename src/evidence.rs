use anyhow::{Context, Result, ensure};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
};
use wire::{LIMIT, hash};

// Stage on the destination volume. Existing evidence is never replaced.
pub fn publish(path: &Path, data: &[u8]) -> Result<String> {
    ensure!(data.len() as u64 <= LIMIT, "oversized evidence");
    publish_large(path, data)?;
    ensure!(
        read_file(path, LIMIT, false)? == data,
        "publication readback failed"
    );
    Ok(hash(data))
}
pub(super) fn publish_large(path: &Path, data: &[u8]) -> Result<()> {
    let parent = path.parent().context("no evidence directory")?;
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".stage-")
        .rand_bytes(16)
        .tempfile_in(parent)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path)?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}
// Temporary names never confer authority. A process exit before the
// no-replace operation may leave a regular staging file for offline cleanup.
pub fn staging(item: &fs::DirEntry) -> Result<bool> {
    let reserved = item
        .file_name()
        .to_str()
        .and_then(|s| s.strip_prefix(".stage-"))
        .is_some_and(|tail| tail.len() == 16 && tail.bytes().all(|b| b.is_ascii_alphanumeric()));
    if reserved {
        ensure!(item.file_type()?.is_file(), "invalid staging entry");
        let (file, _) = open_file(&item.path(), u64::MAX, false)?;
        crate::preservation::single(&file)?;
    }
    Ok(reserved)
}

pub fn protected(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().context("missing checkpoint directory")?;
    publish_from(dir, path, data, true)
}

pub(super) fn publish_from(dir: &Path, path: &Path, data: &[u8], readonly: bool) -> Result<()> {
    let tmp = dir.join(format!(".stage-{}", &crate::storage::id()[..16]));
    let mut options = File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.write(true).create_new(true).open(&tmp)?;
    file.write_all(data)?;
    if readonly {
        let mut permissions = file.metadata()?.permissions();
        permissions.set_readonly(true);
        file.set_permissions(permissions)?;
    }
    file.sync_all()?;
    drop(file);
    #[cfg(test)]
    if path.extension().is_some_and(|ext| ext == "intent") {
        crate::integrity::interrupt("staged_intent");
    } else if path.file_stem().is_some_and(|s| s.len() == 20) {
        crate::integrity::interrupt("staged_checkpoint");
    }
    move_new(&tmp, path)
}

/// Publish a synced file or a verified directory without replacing a survivor.
pub(super) fn move_new(tmp: &Path, path: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
        let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
        let (from, to) = (wide(tmp), wide(path));
        // SAFETY: both NUL-terminated buffers remain live through the call.
        // No REPLACE_EXISTING flag. tempfile persist resets Windows readonly.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    #[cfg(unix)]
    {
        #[cfg(target_os = "linux")]
        {
            // A link/unlink pair can strand two names for protected evidence.
            use std::{ffi::CString, os::unix::ffi::OsStrExt};
            let from = CString::new(tmp.as_os_str().as_bytes())?;
            let to = CString::new(path.as_os_str().as_bytes())?;
            // Some Linux C libraries do not export a renameat2 wrapper.
            // SAFETY: both path buffers remain valid until the syscall returns.
            if unsafe {
                libc::syscall(
                    libc::SYS_renameat2,
                    libc::AT_FDCWD,
                    from.as_ptr(),
                    libc::AT_FDCWD,
                    to.as_ptr(),
                    libc::RENAME_NOREPLACE,
                )
            } != 0
            {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            ensure!(!tmp.is_dir(), "atomic directory publication unavailable");
            fs::hard_link(tmp, path)?;
            fs::remove_file(tmp)?;
        }
        let parent = path.parent().context("no publication directory")?;
        File::open(parent)?.sync_all()?;
        if let Some(src) = tmp.parent()
            && src != parent
        {
            File::open(src)?.sync_all()?;
        }
    }
    Ok(())
}

pub fn save(path: &Path, value: &impl Serialize) -> Result<String> {
    let data = serde_json::to_vec(value)?;
    ensure!(data.len() as u64 <= LIMIT, "oversized evidence");
    publish(path, &data)
}
pub fn bytes(path: &Path) -> Result<Vec<u8>> {
    read_file(path, LIMIT, false)
}

// Inspect the same open object we read. Avoid repeated pathname lookups
// for each protected object during replay. Never follow a final symlink.
pub(super) fn open_file(path: &Path, limit: u64, protected: bool) -> Result<(File, u64)> {
    open_existing(path, limit, protected, None)
}

// Recovery must retain the original lock handle while persisting a fence.
pub(super) fn open_writer_lock(path: &Path) -> Result<File> {
    lock_file(path, true)
}

pub(super) fn lock_file(path: &Path, writable: bool) -> Result<File> {
    let file = open_existing(path, 4096, false, Some(writable))?.0;
    crate::preservation::single(&file)?;
    Ok(file)
}

fn open_existing(
    path: &Path,
    limit: u64,
    protected: bool,
    lock: Option<bool>,
) -> Result<(File, u64)> {
    let mut options = File::options();
    options.read(true).write(lock.unwrap_or(false));
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        if lock.is_some() {
            options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
        }
    }
    let file = options
        .open(path)
        .with_context(|| format!("missing {}", path.display()))?;
    let m = file.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        ensure!(
            m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "invalid evidence link"
        );
    }
    ensure!(
        m.is_file() && m.len() <= limit && (!protected || m.permissions().readonly()),
        "invalid evidence file"
    );
    Ok((file, m.len()))
}
pub(super) fn read_file(path: &Path, limit: u64, protected: bool) -> Result<Vec<u8>> {
    let (file, len) = open_file(path, limit, protected)?;
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(len + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == len, "file changed during read");
    Ok(bytes)
}
pub fn checked<T: DeserializeOwned>(path: &Path, sha: &str) -> Result<T> {
    let data = bytes(path)?;
    ensure!(hash(&data) == sha, "digest mismatch for {}", path.display());
    Ok(serde_json::from_slice(&data)?)
}

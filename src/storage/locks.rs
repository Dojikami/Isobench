//! Ownership and publication have separate lifetimes. A protected sibling
//! survives loss of the entire home, even with the default checkpoint path.
//! The independent checkpoint store pins the objects, not just their names.
use super::{History, Write as Mode, publication_lock};
use crate::{evidence, preservation};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
};
use wire::{commands::canonical, hash};

const MISMATCH: &str = "outcome_unknown: installation lock mismatch";
const PENDING: &str = "different recovery pending";
const BUSY: &str = "another writer holds this installation";

pub(crate) fn home_path(root: &Path) -> Result<PathBuf> {
    preservation::parents(root)?;
    let path = std::path::absolute(root)?;
    if present(&path)? {
        preservation::directory(&path, false)?;
        return Ok(path.canonicalize()?);
    }
    let parent = path.parent().context("missing parent")?.canonicalize()?;
    Ok(parent.join(path.file_name().context("missing home name")?))
}

fn present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn sibling(home: &Path) -> Result<PathBuf> {
    let root = home.to_str().context("non UTF-8 home")?;
    #[cfg(windows)]
    let root = root.to_lowercase();
    Ok(home.with_file_name(format!(".isobench-{}", hash(root.as_bytes()))))
}

fn read(mut file: &File) -> Result<Vec<u8>> {
    file.rewind()?;
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 4096, MISMATCH);
    Ok(bytes)
}

fn protected(path: &Path) -> Result<Vec<u8>> {
    let file = evidence::lock_file(path, false)?;
    ensure!(file.metadata()?.permissions().readonly(), MISMATCH);
    read(&file)
}

#[cfg(unix)]
fn identity(file: &File) -> Result<String> {
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata()?;
    // An unlinked inode number can be recycled on the next creation.
    #[cfg(target_os = "linux")]
    let birth = {
        use std::os::fd::AsRawFd;
        // Rust's musl metadata can omit birth time on a supporting volume.
        // Ask the kernel about the already-open file, never its pathname.
        let mut info = std::mem::MaybeUninit::<libc::statx>::zeroed();
        // SAFETY: the fd and empty C string remain valid and the output
        // points to a writable statx. Only inspect fields after success.
        let rc = unsafe {
            libc::syscall(
                libc::SYS_statx,
                file.as_raw_fd(),
                c"".as_ptr(),
                libc::AT_EMPTY_PATH,
                libc::STATX_BTIME,
                info.as_mut_ptr(),
            )
        };
        if rc != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        // SAFETY: statx succeeded and all padding was zero-initialized.
        let info = unsafe { info.assume_init() };
        ensure!(
            info.stx_mask & libc::STATX_BTIME != 0,
            "lock creation time unavailable"
        );
        i128::from(info.stx_btime.tv_sec) * 1_000_000_000 + i128::from(info.stx_btime.tv_nsec)
    };
    #[cfg(not(target_os = "linux"))]
    let birth = m
        .created()?
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    Ok(format!("{}:{}:{birth}", m.dev(), m.ino()))
}

#[cfg(windows)]
fn identity(file: &File) -> Result<String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: the file owns the handle and success initializes the output.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let info = unsafe { info.assume_init() };
    Ok(format!(
        "{}:{}:{}",
        info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
    ))
}

fn database_id(home: &Path) -> Result<String> {
    let path = home.join("controller.sqlite");
    #[cfg(unix)]
    {
        // Closing a second fd for this database would drop SQLite's process locks.
        use std::os::unix::fs::MetadataExt;
        let m = fs::symlink_metadata(path)?;
        ensure!(
            m.is_file() && m.nlink() == 1,
            "invalid installation database"
        );
        Ok(format!("{}:{}", m.dev(), m.ino()))
    }
    #[cfg(windows)]
    {
        let db = evidence::open_file(&path, u64::MAX, false)?.0;
        preservation::single(&db)?;
        identity(&db)
    }
}

struct Control {
    home: PathBuf,
    guard: PathBuf,
    dir: PathBuf,
    binding: Vec<u8>,
    pins: Value,
    normal: Vec<u8>,
}

fn lock_bytes(owner: &[u8], binding: &[u8]) -> Vec<u8> {
    let mut bytes = owner.to_vec();
    bytes.extend_from_slice(b"\ncontrol/1:");
    bytes.extend_from_slice(hash(binding).as_bytes());
    bytes
}

impl Control {
    fn load(home: &Path, guard: &Path, dir: &Path, owner: &[u8]) -> Result<Self> {
        preservation::directory(dir, false)?;
        let binding = protected(&dir.join("binding.json"))?;
        let b: Value = wire::decode(&binding)?;
        let normal = lock_bytes(owner, &binding);
        ensure!(
            b["schema"] == "control/1"
                && b["owner_sha"] == hash(owner)
                && b.as_object().is_some_and(|fields| fields.len() == 5)
                && canonical(&b)? == binding
                && normal.len() + 64 <= 4096,
            MISMATCH
        );
        Ok(Self {
            home: home.into(),
            guard: guard.into(),
            dir: dir.into(),
            binding,
            pins: b,
            normal,
        })
    }

    fn file(&self, name: &str, writable: bool) -> Result<File> {
        let file = evidence::lock_file(&self.dir.join(name), writable)?;
        ensure!(self.pins[name] == identity(&file)?, MISMATCH);
        Ok(file)
    }

    fn session(&self) -> Result<File> {
        let file = self.file("session.lock", false)?;
        file.try_lock().context(BUSY)?;
        Ok(file)
    }

    fn supervisor(&self) -> Result<File> {
        let file = self.file("inference.lock", false)?;
        file.try_lock().context("inference_in_progress")?;
        Ok(file)
    }

    fn validate(&self) -> Result<()> {
        preservation::directory(&self.dir, false)?;
        preservation::directory(&self.guard, false)?;
        ensure!(
            protected(&self.guard.join("control"))? == self.binding
                && self.pins["owner_sha"] == hash(&protected(&self.guard.join("owner.json"))?)
                && protected(&self.dir.join("binding.json"))? == self.binding,
            MISMATCH
        );
        self.file("session.lock", false)?;
        self.file("inference.lock", false)?;
        Ok(())
    }

    fn verify_gate(&self, gate: &File) -> Result<()> {
        self.validate()?;
        ensure!(
            identity(gate)? == identity(&self.file("writer.lock", false)?)?
                && read(gate)? == self.normal
                && read(&evidence::lock_file(&self.home.join("writer.lock"), false)?)?
                    == self.normal,
            MISMATCH
        );
        Ok(())
    }
}

// Create a complete set under a unique name. Atomic publication cannot
// overwrite a previous installation or leave half of a new lock set.
fn prepare(dir: &Path, owner: &[u8]) -> Result<()> {
    let parent = dir.parent().context("missing lock parent")?;
    let stage = tempfile::Builder::new()
        .prefix(".control-")
        .tempdir_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(stage.path(), fs::Permissions::from_mode(0o700))?;
    }
    let mut binding = json!({"schema":"control/1", "owner_sha":hash(owner)});
    for name in ["session.lock", "inference.lock", "writer.lock"] {
        let file = File::create_new(stage.path().join(name))?;
        binding[name] = json!(identity(&file)?);
        file.sync_all()?;
    }
    let bytes = canonical(&binding)?;
    evidence::protected(&stage.path().join("binding.json"), &bytes)?;
    let mut gate = evidence::open_writer_lock(&stage.path().join("writer.lock"))?;
    gate.write_all(&lock_bytes(owner, &bytes))?;
    gate.sync_all()?;
    drop(gate);
    evidence::move_new(stage.path(), dir)?;
    let _ = stage.keep();
    Ok(())
}

// The OS lock itself lives in Store. Keep the verified path identities
// across requests and fail closed before another decision on replacement.
pub(crate) struct Live {
    control: Control,
    database: String,
    _resident: Option<File>,
}

impl Live {
    pub(crate) fn validate(&self, gate: Option<&File>) -> Result<()> {
        let c = &self.control;
        preservation::directory(&c.home, false)?;
        ensure!(
            !present(&c.home.join("recovery.pending"))? && database_id(&c.home)? == self.database,
            "outcome_unknown: installation changed"
        );
        if let Some(file) = gate {
            c.verify_gate(file)
        } else {
            c.verify_gate(&c.file("writer.lock", false)?)
        }
    }

    pub(crate) fn publish(&self) -> Result<File> {
        let gate = self.control.file("writer.lock", true)?;
        publication_lock(&gate, false)?;
        self.validate(Some(&gate))?;
        Ok(gate)
    }

    pub(crate) fn supervisor(&self) -> Result<File> {
        self.validate(None)?;
        self.control.supervisor()
    }
}

pub(super) fn reader(home: &Path) -> Result<File> {
    let dir = sibling(home)?;
    let root = if present(&dir)? {
        preservation::directory(&dir, false)?;
        &dir
    } else {
        home
    };
    let gate = evidence::lock_file(&root.join("writer.lock"), false)?;
    publication_lock(&gate, true)?;
    Ok(gate)
}

pub(crate) fn verify_gate(home: &Path, guard: &Path, owner: &[u8], gate: &File) -> Result<()> {
    let dir = sibling(home)?;
    if present(&dir)? || present(&guard.join("control"))? {
        Control::load(home, guard, &dir, owner)?.verify_gate(gate)
    } else {
        // A read may inspect a pre-transition installation, never migrate it.
        ensure!(read(gate)? == owner, MISMATCH);
        Ok(())
    }
}

fn optional_lock(path: &Path) -> Result<Option<File>> {
    if !present(path)? {
        return Ok(None);
    }
    let file = evidence::lock_file(path, false)?;
    file.try_lock().context(BUSY)?;
    Ok(Some(file))
}

pub(super) struct Activation {
    session: File,
    pub(super) gate: File,
    control: Control,
    resident: Option<File>,
    database: Option<String>,
}

impl Activation {
    pub(super) fn live(self) -> Result<(Live, File)> {
        let database = match self.database {
            Some(id) => id,
            None => database_id(&self.control.home)?,
        };
        let live = Live {
            control: self.control,
            database,
            _resident: self.resident,
        };
        live.validate(Some(&self.gate))?;
        Ok((live, self.session))
    }
}

pub(super) fn writer(
    home: &Path,
    fresh: bool,
    mode: Mode<'_>,
    maintenance: bool,
) -> Result<Activation> {
    let dir = sibling(home)?;
    let guard = History::checkpoints(home);
    let pin = guard.join("control");
    let legacy = home.join("writer.lock");
    let session = home.join("session.lock");
    let database = (!fresh).then(|| database_id(home)).transpose()?;
    if fresh {
        ensure!(
            !present(&dir)? && !present(&guard.join("owner.json"))? && !present(&pin)?,
            "outcome_unknown: existing installation"
        );
        preservation::directory(home, true)?;
        File::create_new(&session)?.sync_all()?;
        File::create_new(&legacy)?.sync_all()?;
    }
    let mut old = evidence::open_writer_lock(&legacy)?;
    if !present(&session)? {
        ensure!(
            maintenance && !present(&dir)? && !present(&pin)?,
            "incompatible schema or missing writer lock, schema 9 requires integrity --upgrade"
        );
        publication_lock(&old, false)?;
        let db = rusqlite::Connection::open_with_flags(
            home.join("controller.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        ensure!(super::version(&db)? == 9, MISMATCH);
        File::create_new(&session)?.sync_all()?;
        old.unlock()?;
    }
    let _legacy_session = optional_lock(&session)?.context(MISMATCH)?;
    ensure!(
        !present(&home.join("recovery.pending"))?,
        "recovery pending"
    );
    let owner = History::owner_bytes(home, &guard, fresh)
        .context("outcome_unknown: installation ownership check failed")?;
    let migration = !present(&pin)? || read(&old)? == owner;
    let _legacy_inference;
    if migration {
        // No retained writer, including one waiting for an offline service,
        // may straddle this transition. Keep both generations of locks until
        // their gates and the independent inventory have been published.
        publication_lock(&old, false)?;
        _legacy_inference = optional_lock(&home.join("inference.lock"))?;
        if fresh {
            old.write_all(&owner)?;
            old.sync_all()?;
        }
        ensure!(read(&old)? == owner, MISMATCH);
        if !fresh {
            // Reject unsupported versions before changing the writer protocol.
            let db = rusqlite::Connection::open_with_flags(
                home.join("controller.sqlite"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            let version = super::version(&db)?;
            ensure!(
                version == super::SCHEMA || maintenance,
                "requires integrity --upgrade"
            );
            if version != super::SCHEMA {
                super::require_idle_for_upgrade(&db)?;
            } else {
                ensure!(mode != Mode::Upgrade, "expected earlier schema");
            }
            if !matches!(mode, Mode::Finish | Mode::Abandon(_))
                && !present(&pin)?
                && !present(&dir)?
            {
                History::open(&db, home, crate::integrity::Access::Verify(&old))?;
            }
        }
        if !present(&dir)? {
            ensure!(!present(&pin)?, MISMATCH);
            prepare(&dir, &owner)?;
            #[cfg(test)]
            crate::integrity::interrupt("after_control_creation");
        }
    }
    let control = Control::load(home, &guard, &dir, &owner)?;
    let session = control.session()?;
    let gate = control.file("writer.lock", true)?;
    if maintenance || migration {
        publication_lock(&gate, false)?;
    }
    ensure!(read(&gate)? == control.normal, MISMATCH);
    if migration {
        if !present(&pin)? {
            evidence::protected(&pin, &control.binding)?;
        }
        control.validate()?;
        #[cfg(test)]
        crate::integrity::interrupt("after_control_pin");
        old.write_all(&control.normal[owner.len()..])?;
        old.sync_all()?;
        #[cfg(test)]
        crate::integrity::interrupt("after_legacy_fence");
        ensure!(read(&old)? == control.normal, MISMATCH);
        old.unlock()?;
    }
    control.verify_gate(&gate)?;
    let resident = (mode == Mode::Resident)
        .then(|| control.supervisor())
        .transpose()?;
    Ok(Activation {
        session,
        gate,
        control,
        resident,
        database,
    })
}

pub(crate) struct RecoveryLocks {
    control: Control,
    _session: File,
    _supervisor: File,
    gate: File,
    legacy_session: Option<File>,
    legacy_gate: Option<File>,
    _legacy_inference: Option<File>,
}

impl RecoveryLocks {
    pub(crate) fn acquire(home: &Path, guard: &Path, owner: &[u8]) -> Result<Self> {
        ensure!(History::owner_bytes(home, guard, false)? == owner, MISMATCH);
        let control = Control::load(home, guard, &sibling(home)?, owner)?;
        let session = control.session()?;
        let supervisor = control.supervisor()?;
        let gate = control.file("writer.lock", true)?;
        publication_lock(&gate, false)?;
        control.validate()?;
        let legacy_session = optional_lock(&home.join("session.lock"))?;
        let legacy_inference = optional_lock(&home.join("inference.lock"))?;
        let path = home.join("writer.lock");
        let legacy_gate = if present(&path)? {
            let file = evidence::open_writer_lock(&path)?;
            publication_lock(&file, false)?;
            Some(file)
        } else {
            None
        };
        Ok(Self {
            control,
            _session: session,
            _supervisor: supervisor,
            gate,
            legacy_session,
            legacy_gate,
            _legacy_inference: legacy_inference,
        })
    }

    pub(crate) fn gate(&self) -> &File {
        &self.gate
    }

    pub(crate) fn check(&self, stamp: Option<&str>) -> Result<()> {
        self.control.validate()?;
        ensure!(
            identity(&self.gate)? == identity(&self.control.file("writer.lock", false)?)?,
            MISMATCH
        );
        let home = &self.control.home;
        if present(home)? {
            preservation::directory(home, false)?;
        }
        for (file, name) in [
            (&self.legacy_session, "session.lock"),
            (&self.legacy_gate, "writer.lock"),
        ] {
            let path = home.join(name);
            if let Some(file) = file {
                ensure!(
                    identity(file)? == identity(&evidence::lock_file(&path, false)?)?,
                    MISMATCH
                );
            } else {
                ensure!(!present(&path)?, MISMATCH);
            }
        }
        for file in self.files() {
            let bytes = read(file)?;
            let suffix = bytes
                .strip_prefix(self.control.normal.as_slice())
                .context(MISMATCH)?;
            ensure!(
                suffix.is_empty() || Some(suffix) == stamp.map(str::as_bytes),
                PENDING
            );
        }
        Ok(())
    }

    fn files(&self) -> impl DoubleEndedIterator<Item = &File> {
        std::iter::once(&self.gate).chain(&self.legacy_gate)
    }

    pub(crate) fn fence(&mut self, stamp: &str) -> Result<()> {
        self.check(Some(stamp))?;
        let append = |mut file: &File| -> Result<()> {
            let bytes = read(file)?;
            if bytes == self.control.normal {
                file.write_all(stamp.as_bytes())?;
            }
            file.sync_all()?;
            ensure!(
                read(file)?.strip_prefix(self.control.normal.as_slice()) == Some(stamp.as_bytes()),
                PENDING
            );
            Ok(())
        };
        append(&self.gate)?;
        #[cfg(test)]
        crate::integrity::interrupt("after_external_fence");
        let home = &self.control.home;
        preservation::directory(home, true)?;
        ensure!(home.canonicalize()? == *home, MISMATCH);
        if self.legacy_session.is_none() {
            let path = home.join("session.lock");
            File::create_new(&path)?.sync_all()?;
            self.legacy_session = Some(optional_lock(&path)?.context(MISMATCH)?);
        }
        if self.legacy_gate.is_none() {
            let path = home.join("writer.lock");
            // Publish only the already-denying bytes, never an empty lock.
            evidence::publish(&path, &self.control.normal)?;
            let file = evidence::open_writer_lock(&path)?;
            publication_lock(&file, false)?;
            self.legacy_gate = Some(file);
        }
        append(self.legacy_gate.as_ref().context(MISMATCH)?)?;
        self.check(Some(stamp))
    }

    pub(crate) fn clear(&mut self, stamp: &str) -> Result<()> {
        self.check(Some(stamp))?;
        ensure!(
            self.legacy_session.is_some() && self.legacy_gate.is_some(),
            MISMATCH
        );
        for file in self.files().rev() {
            ensure!(
                read(file)?.strip_prefix(self.control.normal.as_slice()) == Some(stamp.as_bytes()),
                PENDING
            );
            file.set_len(self.control.normal.len() as u64)?;
            file.sync_all()?;
            #[cfg(test)]
            if std::ptr::eq(file, self.legacy_gate.as_ref().unwrap()) {
                crate::integrity::interrupt("after_local_clear");
            }
            ensure!(read(file)? == self.control.normal, MISMATCH);
        }
        self.check(None)
    }
}

#[cfg(test)]
mod tests;

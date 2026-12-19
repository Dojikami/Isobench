//! Local, operator-private volume. Never join a submitted name to a path.
use super::*;
use crate::evidence;
use std::{fs, io::Read};

pub(crate) fn directory(path: &Path, create: bool) -> Result<()> {
    if create && !path.try_exists()? {
        let builder = &mut fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(path)?;
        #[cfg(unix)]
        fs::File::open(path.parent().context("missing parent")?)?.sync_all()?;
    }
    let m = fs::symlink_metadata(path)?;
    ensure!(m.is_dir() && !m.is_symlink(), "unsafe evidence directory");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        ensure!(
            m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "unsafe evidence directory"
        );
    }
    Ok(())
}
pub(crate) fn parents(path: &Path) -> Result<()> {
    ensure!(
        !path
            .components()
            .any(|c| c == std::path::Component::ParentDir),
        "unsafe evidence path"
    );
    let full = std::path::absolute(path)?;
    for p in full.ancestors().skip(1) {
        directory(p, false)?;
    }
    Ok(())
}
fn exact(path: &Path, bytes: &[u8]) -> Result<()> {
    let (file, len) = evidence::open_file(path, bytes.len() as u64, true)?;
    single(&file)?;
    let mut data = Vec::with_capacity(len as usize);
    file.take(len + 1).read_to_end(&mut data)?;
    ensure!(data == bytes, "publication conflict");
    Ok(())
}
pub(crate) fn single(file: &std::fs::File) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(file.metadata()?.nlink() == 1, "linked evidence");
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        // SAFETY: the file owns the handle and success initializes the output.
        ensure!(
            unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } != 0
                && unsafe { info.assume_init() }.nNumberOfLinks == 1,
            "linked evidence"
        );
    }
    Ok(())
}
fn put(path: &Path, data: &[u8]) -> Result<()> {
    ensure!(data.len() as u64 <= wire::LIMIT, "oversized publication");
    if !path.try_exists()? {
        evidence::protected(path, data)?;
    }
    exact(path, data)
}
// All measurement objects use bounded, content-addressed protected files.
pub(crate) fn measurement_file(root: &Path, sha: &str, create: Option<&[u8]>) -> Result<Vec<u8>> {
    ensure!(crate::catalog::sha(sha), "invalid measurement digest");
    let dir = root.join("measurements");
    parents(&dir)?;
    directory(&dir, create.is_some())?;
    let path = dir.join(sha);
    let bytes = if let Some(data) = create {
        ensure!(wire::hash(data) == sha, "invalid object digest");
        put(&path, data)?;
        data.to_vec()
    } else {
        let (file, len) = evidence::open_file(&path, wire::LIMIT, true)?;
        single(&file)?;
        let mut data = Vec::with_capacity(len as usize);
        file.take(len + 1).read_to_end(&mut data)?;
        ensure!(
            data.len() as u64 == len && wire::hash(&data) == sha,
            "measurement evidence changed"
        );
        data
    };
    Ok(bytes)
}
pub(crate) fn report(root: &Path, id: &str, bytes: &[u8], create: bool) -> Result<()> {
    ensure!(crate::valid_id(id), "bad report id");
    let dir = root.join("reports");
    parents(&dir)?;
    directory(&dir, create)?;
    let path = dir.join(format!("{id}.json"));
    if create {
        put(&path, bytes)
    } else {
        exact(&path, bytes)
    }
}

fn inventory(dir: &Path, names: impl IntoIterator<Item = String>, private: bool) -> Result<()> {
    let mut remaining: BTreeSet<_> = names.into_iter().collect();
    for item in fs::read_dir(dir)? {
        let item = item?;
        if private && evidence::staging(&item)? {
            continue;
        }
        ensure!(
            item.file_name()
                .to_str()
                .is_some_and(|s| remaining.remove(s)),
            "unexpected evidence"
        );
    }
    ensure!(remaining.is_empty(), "incomplete publication");
    Ok(())
}
fn ids<'a>(b: &'a Bundle<'_>) -> impl Iterator<Item = &'a str> {
    b.manifest["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["artifact"].as_str().unwrap())
}

pub(super) fn install(
    dir: &Path,
    c: &Capture,
    b: &Bundle<'_>,
    r: &Record,
    export: bool,
) -> Result<()> {
    if !export {
        let parent = dir.parent().context("missing publication root")?;
        parents(parent)?;
        directory(parent, true)?;
    }
    parents(dir)?;
    directory(dir, !export)?;
    // MoveFileExW needs a verbatim absolute path for long export names.
    #[cfg(windows)]
    let dir = dir.canonicalize()?;
    #[cfg(windows)]
    let dir = dir.as_path();
    let objects = dir.join("objects");
    let manifests = dir.join("manifests");
    let manifest = manifests.join(format!("{}.json", c.manifest_id()?));
    directory(&objects, true)?;
    directory(&manifests, true)?;
    // Once a manifest exists the set must already be complete. Never heal
    // deletion or substitution behind an apparently committed manifest.
    if !manifest.try_exists()? {
        if export {
            put(&dir.join("record.json"), &serde_json::to_vec(r)?)?;
        } else {
            put(
                &dir.join("submission.json"),
                &serde_json::to_vec(r.submission().unwrap().0)?,
            )?;
        }
        for (id, data) in ids(b).zip(&b.files) {
            put(&objects.join(id), data)?;
            #[cfg(test)]
            crate::integrity::interrupt("artifact");
        }
        inventory(&objects, ids(b).map(str::to_owned), !export)?;
        inventory(&manifests, [], !export)?;
        #[cfg(test)]
        crate::integrity::interrupt("before_manifest");
        put(&manifest, &serde_json::to_vec(&b.manifest)?)?;
        #[cfg(test)]
        crate::integrity::interrupt("after_manifest");
    }
    verify(dir, c, b, r, export)
}

pub(super) fn verify(
    dir: &Path,
    c: &Capture,
    b: &Bundle<'_>,
    r: &Record,
    export: bool,
) -> Result<()> {
    parents(dir)?;
    directory(dir, false)?;
    let objects = dir.join("objects");
    let manifests = dir.join("manifests");
    directory(&objects, false)?;
    directory(&manifests, false)?;
    let name = format!("{}.json", c.manifest_id()?);
    let source = if export {
        "record.json"
    } else {
        "submission.json"
    };
    inventory(
        dir,
        [source.into(), "manifests".into(), "objects".into()],
        !export,
    )?;
    inventory(&manifests, [name.clone()], !export)?;
    exact(&manifests.join(name), &serde_json::to_vec(&b.manifest)?)?;
    inventory(&objects, ids(b).map(str::to_owned), !export)?;
    for (id, data) in ids(b).zip(&b.files) {
        exact(&objects.join(id), data)?;
    }
    if export {
        exact(&dir.join(source), &serde_json::to_vec(r)?)
    } else {
        exact(
            &dir.join(source),
            &serde_json::to_vec(r.submission().unwrap().0)?,
        )
    }
}

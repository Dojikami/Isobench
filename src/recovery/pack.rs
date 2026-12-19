//! Pack exact bytes in one ordered stream. The external protected receipt
//! authenticates the manifest, including every relative name, size and digest.
use super::*;
use sha2::{Digest, Sha256};
use std::io::{BufReader, BufWriter, Read, Write};

const LIMIT: u64 = 64 * 1024 * 1024;
const LOCATIONS: [&str; 7] = [
    "recovery",
    "records",
    "published",
    "supervisor",
    "reports",
    "measurements",
    "imports",
];

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Item {
    pub size: u64,
    pub sha: String,
    pub protected: bool,
}
pub(super) type Inventory = BTreeMap<String, Item>;

#[derive(Default)]
pub(super) struct Paths {
    pub files: BTreeMap<String, PathBuf>,
    pub directories: BTreeSet<String>,
}

pub(super) fn walk(base: &Path, rel: &str, paths: &mut Paths) -> Result<()> {
    let dir = base.join(rel);
    preservation::directory(&dir, false)?;
    if !rel.is_empty() {
        paths.directories.insert(rel.to_owned());
    }
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        // Keep abandoned publisher scratch private and untouched. Portable
        // namespaces have exact inventories, including their empty directories.
        if evidence::staging(&entry)? {
            ensure!(
                rel.split('/').next() != Some("imports"),
                "unexpected import entry"
            );
            continue;
        }
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!("invalid recovery name"))?;
        ensure!(
            wire::id(&name) && !name.ends_with('.'),
            "invalid recovery name"
        );
        let path = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        ensure!(path.matches('/').count() < 7, "unexpected recovery depth");
        if path == "forward" {
            preservation::directory(&entry.path(), false)?;
            continue;
        }
        if entry.file_type()?.is_dir() {
            walk(base, &path, paths)?;
        } else {
            ensure!(entry.file_type()?.is_file(), "unexpected recovery link");
            paths.files.insert(path, entry.path());
        }
    }
    Ok(())
}
fn paths(home: &Path, guard: Option<&Path>) -> Result<Paths> {
    let mut paths = Paths::default();
    for name in LOCATIONS {
        if fs::symlink_metadata(home.join(name)).is_ok() || home.join(name).try_exists()? {
            walk(home, name, &mut paths)?;
        }
    }
    if let Some(guard) = guard {
        let mut independent = Paths::default();
        walk(guard, "", &mut independent)?;
        for (name, path) in independent.files {
            paths.files.insert(format!("checkpoints/{name}"), path);
        }
    }
    Ok(paths)
}
pub(super) fn load(path: &Path) -> Result<(Item, Vec<u8>)> {
    let (mut f, size) = evidence::open_file(path, LIMIT, false)?;
    preservation::single(&f)?;
    let protected = f.metadata()?.permissions().readonly();
    let mut data = vec![0; size as usize];
    f.read_exact(&mut data)?;
    ensure!(f.read(&mut [0])? == 0, "file changed");
    Ok((
        Item {
            size,
            sha: hash(&data),
            protected,
        },
        data,
    ))
}
pub(super) fn write(s: &Store, path: &Path) -> Result<(Inventory, BTreeSet<String>)> {
    let mut out = BufWriter::new(File::create_new(path)?);
    let mut inventory = Inventory::new();
    let paths = paths(&s.root, Some(s.history.guard()))?;
    for (name, path) in paths.files {
        let (item, bytes) = load(&path)?;
        out.write_all(&bytes)?;
        inventory.insert(name, item);
    }
    out.flush()?;
    out.get_ref().sync_all()?;
    verify(path, &inventory, None)?;
    Ok((inventory, paths.directories))
}
// A directory can carry format semantics even if it contributes no bytes.
// Parents precede children in the authenticated, sorted directory inventory.
pub(super) fn stage_directories(root: &Path, directories: &BTreeSet<String>) -> Result<()> {
    for name in directories {
        ensure!(
            LOCATIONS.contains(&name.split('/').next().unwrap())
                && name.matches('/').count() < 7
                && name.split('/').all(|k| wire::id(k) && !k.ends_with('.')),
            "invalid recovery directory"
        );
        preservation::directory(&root.join(name), true)?;
    }
    Ok(())
}

pub(super) fn verify(path: &Path, items: &Inventory, stage: Option<(&Path, &Path)>) -> Result<()> {
    let (file, size) = evidence::open_file(path, u64::MAX, false)?;
    preservation::single(&file)?;
    let mut input = BufReader::new(file);
    let mut total = 0u64;
    for (name, item) in items {
        total = total.checked_add(item.size).context("pack overflow")?;
        ensure!(
            item.size <= LIMIT
                && total <= size
                && name.split('/').all(|k| wire::id(k) && !k.ends_with('.')),
            "invalid packed object"
        );
        let mut bytes = vec![0; item.size as usize];
        input.read_exact(&mut bytes)?;
        ensure!(hash(&bytes) == item.sha, "backup object mismatch");
        if let Some((root, guard)) = stage {
            if let Some(key) = name.strip_prefix("checkpoints/") {
                let path = guard.join(key);
                preservation::parents(&path)?;
                ensure!(load(&path)?.0 == *item, "independent checkpoint mismatch");
            } else {
                ensure!(
                    LOCATIONS.contains(&name.split('/').next().unwrap()),
                    "unknown recovery store"
                );
                let dest = root.join(name);
                materialize(&dest, item, &bytes)?;
            }
        }
    }
    ensure!(
        total == size && input.read(&mut [0])? == 0,
        "unexpected recovery suffix"
    );
    Ok(())
}

pub(super) fn materialize(dest: &Path, item: &Item, bytes: &[u8]) -> Result<()> {
    // Private scratch has no authority or durability. Activation reads it
    // back and uses normal durable publication.
    let mut file = File::create_new(dest)?;
    file.write_all(bytes)?;
    if item.protected {
        let mut mode = file.metadata()?.permissions();
        mode.set_readonly(true);
        file.set_permissions(mode)?;
    }
    Ok(())
}

// Some Windows volumes cannot discard a temporary tree with read-only
// files. Clear that flag only on single-link copies in our private stage.
#[cfg(windows)]
pub(super) struct Scratch<'a>(pub &'a Path);
#[cfg(windows)]
impl Drop for Scratch<'_> {
    fn drop(&mut self) {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_WRITE_ATTRIBUTES,
        };
        let Ok(scratch) = paths(self.0, None) else {
            return;
        };
        for path in scratch.files.into_values() {
            if !path.metadata().is_ok_and(|m| m.permissions().readonly()) {
                continue;
            }
            if preservation::parents(&path).is_ok()
                && let Ok(f) = File::options()
                    .access_mode(
                        FILE_WRITE_ATTRIBUTES
                            | windows_sys::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES,
                    )
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(path)
                && let Ok(m) = f.metadata()
                && m.is_file()
                && preservation::single(&f).is_ok()
            {
                let mut mode = m.permissions();
                #[allow(clippy::permissions_set_readonly_false)] // Windows-only private scratch.
                mode.set_readonly(false);
                let _ = f.set_permissions(mode);
            }
        }
    }
}
pub(super) struct Missing {
    pub files: Vec<String>,
    pub directories: Vec<String>,
}

pub(super) fn compare(
    home: &Path,
    guard: &Path,
    items: &Inventory,
    directories: &BTreeSet<String>,
    allow_missing: bool,
) -> Result<Missing> {
    let surviving = paths(home, None)?;
    ensure!(
        surviving.directories.is_subset(directories),
        "intervening recovery directory"
    );
    let mut absent = Missing {
        files: Vec::new(),
        directories: directories
            .difference(&surviving.directories)
            .cloned()
            .collect(),
    };
    ensure!(
        allow_missing || absent.directories.is_empty(),
        "missing restored directory"
    );
    for name in surviving.files.keys() {
        ensure!(items.contains_key(name), "intervening evidence or journal");
    }
    for (name, item) in items {
        if name.starts_with("checkpoints/") {
            continue;
        }
        if let Some(path) = surviving.files.get(name) {
            ensure!(load(path)?.0 == *item, "surviving object changed");
        } else {
            ensure!(allow_missing, "missing restored object");
            absent.files.push(name.clone());
        }
    }
    // Access requests made after the backup remain in the independent
    // store. No intervening allocation witness may be omitted.
    let dir = guard.join("allocations");
    if dir.try_exists()? {
        let mut live = Paths::default();
        walk(&dir, "", &mut live)?;
        for key in live.files.keys() {
            ensure!(
                items.contains_key(&format!("checkpoints/allocations/{key}")),
                "intervening allocation"
            );
        }
    }
    Ok(absent)
}
pub(super) fn fill(stage: &Path, home: &Path, items: &Inventory, absent: &Missing) -> Result<()> {
    for name in &absent.directories {
        preservation::directory(&stage.join(name), false)?;
        preservation::directory(&home.join(name), true)?;
    }
    // The fence covers the entire repair. Copies have disjoint destinations
    // and no file becomes authoritative before complete installed readback.
    let copy = |name: &String| -> Result<()> {
        let (item, bytes) = load(&stage.join(name))?;
        ensure!(item == items[name], "staging changed");
        let dest = home.join(name);
        // A portable directory must never contain even a temporary extra
        // file. Stage those repairs beside the managed trees on this volume.
        let dir = if name.starts_with("imports/") {
            home
        } else {
            dest.parent().context("missing recovery parent")?
        };
        evidence::publish_from(dir, &dest, &bytes, item.protected)
    };
    if absent.files.len() < 128 {
        return absent.files.iter().try_for_each(copy);
    }
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for chunk in absent.files.chunks(absent.files.len().div_ceil(4)) {
            workers.push(scope.spawn(|| chunk.iter().try_for_each(copy)));
        }
        for worker in workers {
            worker
                .join()
                .map_err(|_| anyhow::anyhow!("repair worker interrupted"))??;
        }
        Ok(())
    })
}
pub(super) fn file_sha(path: &Path) -> Result<String> {
    let (mut file, n) = evidence::open_file(path, u64::MAX, false)?;
    preservation::single(&file)?;
    let mut h = Sha256::new();
    ensure!(std::io::copy(&mut file, &mut h)? == n, "changed file");
    Ok(format!("{:x}", h.finalize()))
}
pub(super) fn summary(items: &Inventory) -> Value {
    let mut groups = BTreeMap::<&str, (usize, u64)>::new();
    for (name, item) in items {
        let row = groups.entry(name.split('/').next().unwrap()).or_default();
        row.0 += 1;
        row.1 += item.size;
    }
    json!(groups)
}

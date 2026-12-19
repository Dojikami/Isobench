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
    size: u64,
    sha: String,
    protected: bool,
}
pub(super) type Inventory = BTreeMap<String, Item>;

fn walk(base: &Path, rel: &str, paths: &mut BTreeMap<String, PathBuf>) -> Result<()> {
    let dir = base.join(rel);
    preservation::directory(&dir, false)?;
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        ensure!(!evidence::staging(&entry)?, "pending publication");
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
        if entry.file_type()?.is_dir() {
            walk(base, &path, paths)?;
        } else {
            ensure!(entry.file_type()?.is_file(), "unexpected recovery link");
            paths.insert(path, entry.path());
        }
    }
    Ok(())
}
fn paths(home: &Path, guard: Option<&Path>) -> Result<BTreeMap<String, PathBuf>> {
    let mut paths = BTreeMap::new();
    for name in LOCATIONS {
        if fs::symlink_metadata(home.join(name)).is_ok() || home.join(name).try_exists()? {
            walk(home, name, &mut paths)?;
        }
    }
    if let Some(guard) = guard {
        let mut independent = BTreeMap::new();
        walk(guard, "", &mut independent)?;
        for (name, path) in independent {
            paths.insert(format!("checkpoints/{name}"), path);
        }
    }
    Ok(paths)
}
fn load(path: &Path) -> Result<(Item, Vec<u8>)> {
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
pub(super) fn write(s: &Store, path: &Path) -> Result<Inventory> {
    let mut out = BufWriter::new(File::create_new(path)?);
    let mut inventory = Inventory::new();
    for (name, path) in paths(&s.root, Some(s.history.guard()))? {
        let (item, bytes) = load(&path)?;
        out.write_all(&bytes)?;
        inventory.insert(name, item);
    }
    out.flush()?;
    out.get_ref().sync_all()?;
    verify(path, &inventory, None)?;
    Ok(inventory)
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
                // Private scratch has no authority or durability. Activation
                // reads it back and uses normal durable publication below.
                fs::create_dir_all(dest.parent().context("missing parent")?)?;
                let mut file = File::create_new(&dest)?;
                file.write_all(&bytes)?;
                if item.protected {
                    let mut mode = file.metadata()?.permissions();
                    mode.set_readonly(true);
                    file.set_permissions(mode)?;
                }
            }
        }
    }
    ensure!(
        total == size && input.read(&mut [0])? == 0,
        "unexpected recovery suffix"
    );
    Ok(())
}

// Some Windows volumes cannot discard a temporary tree with read-only
// files. Clear that flag only on single-link copies in our private stage.
#[cfg(windows)]
pub(super) struct Scratch<'a>(pub &'a Path, pub &'a Inventory);
#[cfg(windows)]
impl Drop for Scratch<'_> {
    fn drop(&mut self) {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_WRITE_ATTRIBUTES,
        };
        for (name, item) in self.1 {
            if !item.protected || name.starts_with("checkpoints/") {
                continue;
            }
            let path = self.0.join(name);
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
fn install(path: &Path, bytes: &[u8], protected: bool) -> Result<()> {
    let parent = path.parent().context("no parent")?;
    if !parent.try_exists()? {
        install_dir(parent)?;
    }
    if protected {
        evidence::protected(path, bytes)
    } else {
        evidence::publish_large(path, bytes)
    }
}
fn install_dir(path: &Path) -> Result<()> {
    if !path.try_exists()? {
        install_dir(path.parent().context("no parent")?)?;
    }
    preservation::directory(path, true)
}
pub(super) fn compare(
    home: &Path,
    guard: &Path,
    items: &Inventory,
    missing: bool,
) -> Result<Vec<String>> {
    let mut absent = Vec::new();
    let surviving = paths(home, None)?;
    for name in surviving.keys() {
        ensure!(items.contains_key(name), "intervening evidence or journal");
    }
    for (name, item) in items {
        if name.starts_with("checkpoints/") {
            continue;
        }
        if let Some(path) = surviving.get(name) {
            ensure!(load(path)?.0 == *item, "surviving object changed");
        } else {
            ensure!(missing, "missing restored object");
            absent.push(name.clone());
        }
    }
    // Access requests made after the backup remain in the independent
    // store. No intervening allocation witness may be omitted.
    let dir = guard.join("allocations");
    if dir.try_exists()? {
        let mut live = BTreeMap::new();
        walk(&dir, "", &mut live)?;
        for key in live.keys() {
            ensure!(
                items.contains_key(&format!("checkpoints/allocations/{key}")),
                "intervening allocation"
            );
        }
    }
    Ok(absent)
}
pub(super) fn fill(stage: &Path, home: &Path, items: &Inventory, absent: &[String]) -> Result<()> {
    for name in absent {
        let (item, bytes) = load(&stage.join(name))?;
        ensure!(item == items[name], "staging changed");
        install(&home.join(name), &bytes, item.protected)?;
    }
    Ok(())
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

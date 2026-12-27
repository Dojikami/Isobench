//! One protected copy per committed entry, outside the restoration tree.
//! Checkpoints still decide commit. These copies cannot advance the head.
use super::*;
use pack::{Inventory, Item, Paths};

const LIMIT: u64 = 128 * 1024 * 1024;

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Objects {
    files: Inventory,
    directories: BTreeSet<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Segment {
    digest: String,
    rowids: Vec<i64>,
    evidence: Objects,
}

fn read(path: &Path) -> Result<Vec<u8>> {
    use std::io::Read;
    let (f, len) = evidence::open_file(path, LIMIT, true)?;
    preservation::single(&f)?;
    let mut bytes = Vec::with_capacity(len as usize);
    f.take(len + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == len, "changed recovery copy");
    Ok(bytes)
}

fn retain(path: &Path, data: &[u8]) -> Result<()> {
    ensure!(data.len() as u64 <= LIMIT, "recovery copy too large");
    if !path.try_exists()? {
        evidence::protected(path, data)?;
    }
    ensure!(read(path)? == data, "recovery copy conflict");
    Ok(())
}

fn archive(h: &History, paths: Paths) -> Result<Objects> {
    let mut result = Objects {
        directories: paths.directories,
        ..Default::default()
    };
    let objects = h.guard().join("forward/objects");
    if !paths.files.is_empty() {
        preservation::directory(&objects, true)?;
    }
    for (name, path) in paths.files {
        preservation::parents(&path)?;
        let (item, data) = pack::load(&path)?;
        retain(&objects.join(&item.sha), &data)?;
        let mut parent = name.as_str();
        while let Some((dir, _)) = parent.rsplit_once('/') {
            result.directories.insert(dir.to_owned());
            parent = dir;
        }
        result.files.insert(name, item);
    }
    Ok(result)
}

// Imports are receipted independently of SQLite. Preserve their namespaces,
// including the empty directories of a summary, before returning success.
pub(crate) fn retain_import(h: &History, namespace: &str) -> Result<()> {
    ensure!(crate::valid_id(namespace), "invalid import namespace");
    let mut paths = Paths::default();
    pack::walk(h.root(), &format!("imports/{namespace}"), &mut paths)?;
    let dir = h.guard().join("forward");
    preservation::directory(&dir, false)?;
    let objects = archive(h, paths)?;
    retain(
        &dir.join(format!("import-{namespace}")),
        &serde_json::to_vec(&objects)?,
    )
}

// A selection link depends on this import alone. Whole-home recovery below
// still checks every namespace, including those outside the search.
pub(crate) fn retained_manifest(h: &History, namespace: &str) -> Result<String> {
    ensure!(crate::valid_id(namespace), "invalid import namespace");
    let dir = h.guard().join("forward");
    preservation::directory(&dir, false)?;
    let objects: Objects =
        serde_json::from_slice(&read(&dir.join(format!("import-{namespace}")))?)?;
    let item = objects
        .files
        .get(&format!("imports/{namespace}/export.json"))
        .context("missing import manifest")?;
    Ok(item.sha.clone())
}

fn retained_imports(guard: &Path) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for item in fs::read_dir(guard.join("forward"))? {
        let name = item?.file_name();
        if let Some(namespace) = name.to_str().and_then(|n| n.strip_prefix("import-")) {
            ensure!(crate::valid_id(namespace), "invalid import namespace");
            names.insert(namespace.to_owned());
        }
    }
    Ok(names)
}

// Select only final, referenced evidence. A running assignment and any
// journal without a corresponding cursor still block activation in coverage.
fn references(root: &Path, entry: crate::integrity::Entry) -> Result<Paths> {
    let mut paths = Paths::default();
    for change in entry.changes {
        let Some(row) = change.row else { continue };
        let (table, _): (String, Value) = serde_json::from_str(&change.key)?;
        let field = |k: &str| {
            row[k]
                .as_str()
                .filter(|s| wire::id(s) && !s.ends_with('.'))
                .context("invalid evidence key")
        };
        let mut add = |name: String| {
            paths.files.insert(name.clone(), root.join(name));
        };
        match table.as_str() {
            "revisions" | "evaluation_events" => {
                let stream = field(if table == "revisions" {
                    "run"
                } else {
                    "evaluation"
                })?;
                let n = field("n")?;
                let named = format!("records/{stream}/{n}-{}.json", field("sha")?);
                let plain = format!("records/{stream}/{n}.json");
                if root.join(&named).try_exists()? {
                    add(named)
                } else if n != "0" || root.join(&plain).try_exists()? {
                    add(plain)
                }
            }
            "publications" if row["state"] == "verified" => {
                pack::walk(root, &format!("published/{}", field("run")?), &mut paths)?;
            }
            "evaluations" if row["report_sha"].is_string() => {
                add(format!("reports/{}.json", field("id")?))
            }
            "supervisor_checkpoints" if row["processed"].is_string() => {
                // A delayed stop or observed suffix can postdate cancellation.
                add(format!("supervisor/{}.log", field("operation")?));
            }
            "operations" if row["state"] != "running" => {
                let name = format!("supervisor/{}.log", field("id")?);
                if root.join(&name).try_exists()? {
                    add(name)
                }
            }
            "observation_batches" | "measurements" => {
                let sha = field("artifact")?;
                add(format!("measurements/{sha}"));
                if table == "measurements" {
                    let raw = preservation::measurement_file(root, sha, None)?;
                    measurement::expand(&raw, |sha| {
                        add(format!("measurements/{sha}"));
                        preservation::measurement_file(root, sha, None)
                    })?;
                }
            }
            _ => (),
        }
    }
    Ok(paths)
}

// The guard is the same independently protected, create-only authority as
// the original intent and checkpoint. Checksum the framing for corruption.
// The payload remains the exact canonical recovery/4 entry.
impl History {
    pub(crate) fn save_forward(&self, seq: i64, bytes: &[u8], rows: &[i64]) -> Result<()> {
        let dir = self.guard().join("forward");
        preservation::directory(&dir, false)?;
        let path = dir.join(format!("{seq:020}.pack"));
        if path.try_exists()? {
            let (prior, payload) = segment(self.guard(), seq)?;
            ensure!(
                payload == bytes && prior.rowids == rows,
                "conflicting recovery segment"
            );
            // An interrupted finish must find the same durable objects. A
            // supervisor can already have extended its live journal.
            for item in prior.evidence.files.values() {
                ensure!(crate::catalog::sha(&item.sha), "invalid object key");
                let dir = dir.join("objects");
                preservation::directory(&dir, false)?;
                let data = read(&dir.join(&item.sha))?;
                ensure!(
                    item.sha == hash(&data) && item.size == data.len() as u64,
                    "missing recovery evidence"
                );
            }
            return Ok(());
        }
        let paths = references(self.root(), serde_json::from_slice(bytes)?)?;
        let meta = Segment {
            digest: hash(bytes),
            rowids: rows.to_vec(),
            evidence: archive(self, paths)?,
        };
        let header = serde_json::to_vec(&meta)?;
        let data = [hash(&header).as_bytes(), &header, b"\n", bytes].concat();
        retain(&path, &data)
    }
    pub(crate) fn forward_rows(&self, seq: i64, bytes: &[u8]) -> Result<Vec<i64>> {
        let (meta, entry) = segment(self.guard(), seq)?;
        ensure!(entry == bytes, "recovery payload conflict");
        Ok(meta.rowids)
    }
}

fn segment(guard: &Path, seq: i64) -> Result<(Segment, Vec<u8>)> {
    let dir = guard.join("forward");
    preservation::directory(&dir, false)?;
    let mut data = read(&dir.join(format!("{seq:020}.pack")))
        .with_context(|| format!("missing recovery payload {seq}"))?;
    let end = data
        .iter()
        .position(|&b| b == b'\n')
        .context("invalid recovery copy")?;
    ensure!(
        end > 64 && hash(&data[64..end]).as_bytes() == &data[..64],
        "recovery metadata mismatch"
    );
    let meta: Segment = serde_json::from_slice(&data[64..end])?;
    let entry = data.split_off(end + 1);
    ensure!(hash(&entry) == meta.digest, "recovery payload mismatch");
    Ok((meta, entry))
}

// Consult all three inventories. An unpaired tail is uncertainty, never a
// reason to select an older point. Every intermediate pair is checked by
// History and both surviving and restored trees are compared in full.
pub(super) fn latest(guard: &Path) -> Result<(i64, i64)> {
    let mut confirmed = 0;
    let mut seen = 0;
    for dir in [guard.to_owned(), guard.join("forward")] {
        preservation::directory(&dir, false)?;
        for file in fs::read_dir(&dir)? {
            let file = file?;
            let name = file.file_name();
            let name = name.to_str().context("invalid checkpoint name")?;
            if let Some((stem, suffix)) = name.split_once('.')
                && stem.len() == 20
                && stem.bytes().all(|c| c.is_ascii_digit())
            {
                let n = stem.parse::<i64>()?;
                if dir == guard && suffix == "json" {
                    confirmed = confirmed.max(n);
                }
                seen = seen.max(n);
            }
        }
    }
    Ok((confirmed, seen))
}

fn extend(root: &Path, guard: &Path, set: &mut Set, objects: Objects) -> Result<()> {
    pack::stage_directories(root, &objects.directories)?;
    set.directories.extend(objects.directories);
    for (name, item) in objects.files {
        let (parent, leaf) = name.rsplit_once('/').context("missing object directory")?;
        ensure!(
            set.directories.contains(parent)
                && wire::id(leaf)
                && !leaf.ends_with('.')
                && !name.starts_with("recovery/")
                && crate::catalog::sha(&item.sha)
                && item.size <= 64 * 1024 * 1024,
            "invalid recovery object"
        );
        if set.inventory.get(&name) == Some(&item) {
            continue;
        }
        let dir = guard.join("forward/objects");
        preservation::directory(&dir, false)?;
        let data = read(&dir.join(&item.sha)).context("missing recovery evidence")?;
        ensure!(
            data.len() as u64 == item.size && hash(&data) == item.sha,
            "recovery evidence mismatch"
        );
        let path = root.join(&name);
        if let Some(prior) = set.inventory.get(&name) {
            use std::io::Write;
            // Extend only a byte-identical journal prefix, in scratch.
            // Coverage authenticates the final suffix and its processing ack.
            let (old, prefix) = pack::load(&path)?;
            ensure!(
                parent == "supervisor"
                    && &old == prior
                    && !old.protected
                    && !item.protected
                    && data.starts_with(&prefix),
                "conflicting recovery object"
            );
            File::options()
                .append(true)
                .open(&path)?
                .write_all(&data[prefix.len()..])?;
        } else {
            pack::materialize(&path, &item, &data)?;
        }
        set.inventory.insert(name, item);
    }
    Ok(())
}

pub(super) fn advance(
    home: &Path,
    root: &Path,
    guard: &Path,
    set: &mut Set,
    through: i64,
) -> Result<()> {
    let from = set.image.through;
    ensure!(through >= from, "invalid recovery range");
    let initial_count = set.inventory.len();
    for seq in from + 1..=through {
        let (meta, bytes) = segment(guard, seq)?;
        let name = format!("recovery/{seq:020}.json");
        let item = Item {
            size: bytes.len() as u64,
            sha: meta.digest,
            protected: false,
        };
        pack::materialize(&root.join(&name), &item, &bytes)?;
        set.inventory.insert(name, item);
        extend(root, guard, set, meta.evidence)
            .with_context(|| format!("missing evidence at {seq}"))?;
    }
    // Additional imports have independent receipts. Missing or substituted
    // namespaces fail the bidirectional receipt check during coverage.
    for namespace in retained_imports(guard)? {
        let path = guard.join("forward").join(format!("import-{namespace}"));
        let objects: Objects = serde_json::from_slice(&read(&path)?)?;
        let dir = format!("imports/{namespace}/");
        ensure!(
            objects.files.keys().all(|k| k.starts_with(&dir))
                && objects.directories.iter().all(|k| k == "imports"
                    || k == dir.trim_end_matches('/')
                    || k.starts_with(&dir)),
            "import inventory mismatch"
        );
        extend(root, guard, set, objects)?;
    }
    if through == from {
        // An admitted import is an independent decision. Its receipt can
        // outlive the whole home even without a later SQLite transaction.
        ensure!(
            set.inventory.len() > initial_count,
            "invalid recovery range"
        );
        return Ok(());
    }
    let allocations = guard.join("allocations");
    if allocations.try_exists()? {
        preservation::directory(&allocations, false)?;
        for entry in fs::read_dir(&allocations)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_str().context("invalid allocation")?;
            ensure!(
                name.strip_suffix(".log").is_some_and(crate::valid_id)
                    && set.inventory.contains_key(&format!("supervisor/{name}")),
                "uncovered allocation"
            );
            let (item, _) = pack::load(&entry.path())?;
            set.inventory
                .insert(format!("checkpoints/allocations/{name}"), item);
        }
    }
    let mut db = Connection::open_with_flags(
        root.join("controller.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?;
    db.execute_batch("PRAGMA trusted_schema=OFF")?;
    check_database(&db)?;
    set.checkpoint = History::advance(&mut db, root, home, from, through)?;
    db.close().map_err(|(_, e)| e)?;
    Ok(())
}

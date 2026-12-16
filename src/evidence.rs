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
    publish_large(path, data)
}
pub(super) fn publish_large(path: &Path, data: &[u8]) -> Result<String> {
    let sha = hash(data);
    let parent = path.parent().context("no evidence directory")?;
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path)?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    ensure!(fs::read(path)? == data, "publication readback failed");
    Ok(sha)
}
pub fn save(path: &Path, value: &impl Serialize) -> Result<String> {
    let data = serde_json::to_vec(value)?;
    ensure!(data.len() as u64 <= LIMIT, "oversized evidence");
    publish(path, &data)
}
pub fn bytes(path: &Path) -> Result<Vec<u8>> {
    let m = fs::symlink_metadata(path).with_context(|| format!("missing {}", path.display()))?;
    ensure!(m.is_file() && m.len() <= LIMIT, "invalid evidence file");
    let mut bytes = vec![];
    File::open(path)?.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == m.len(), "file changed during read");
    Ok(bytes)
}
pub fn checked<T: DeserializeOwned>(path: &Path, sha: &str) -> Result<T> {
    let data = bytes(path)?;
    ensure!(hash(&data) == sha, "digest mismatch for {}", path.display());
    Ok(serde_json::from_slice(&data)?)
}

//! SQLite supplies the consistent image. Optional block differences preserve
//! exact rowids, indexes and ordering without interpreting recovery values as SQL.
use super::*;
use std::io::{BufReader, BufWriter, Read, Write};
const BLOCK: usize = 4096;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Image {
    bytes: u64,
    sha256: String,
    base: Option<String>,
    blocks: u64,
    pub from: i64,
    pub through: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<Log>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Log {
    pub anchor: String,
    pub order: String,
}
fn header(db: &Connection) -> Result<(i64, String)> {
    ensure!(crate::storage::current(db)?, "unsupported snapshot schema");
    Ok(db.query_row(
        "SELECT seq,sha FROM history ORDER BY seq DESC LIMIT 1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}
fn open(path: &Path) -> Result<Connection> {
    Ok(Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?)
}
fn base(path: &Path, expected: &str) -> Result<BufReader<File>> {
    preservation::parents(path)?;
    ensure!(
        crate::catalog::sha(expected) && pack::file_sha(path)? == expected,
        "base snapshot mismatch"
    );
    // Readers of a WAL-mode snapshot can leave an empty WAL and a shared
    // memory index. Only the pinned main file is read as a block source.
    for ext in ["-wal", "-journal"] {
        let mut p = path.as_os_str().to_owned();
        p.push(ext);
        let side = PathBuf::from(p);
        if side.try_exists()? {
            evidence::open_file(&side, 0, false).context("base snapshot is live")?;
        }
    }
    Ok(BufReader::new(
        evidence::open_file(path, u64::MAX, false)?.0,
    ))
}
fn block(input: &mut Option<BufReader<File>>, dest: &mut [u8]) -> Result<()> {
    dest.fill(0);
    if let Some(reader) = input {
        let mut n = 0;
        while n < dest.len() {
            let k = reader.read(&mut dest[n..])?;
            if k == 0 {
                break;
            }
            n += k;
        }
    }
    Ok(())
}
pub(super) fn create(
    s: &Store,
    dir: &Path,
    prior: Option<&Path>,
    expected: Option<String>,
    target: Option<String>,
) -> Result<Image> {
    let temp = tempfile::tempdir_in(dir)?;
    let path = temp.path().join("image");
    if let Some(target) = target {
        let (through, head) = header(&s.db)?;
        ensure!(
            target == head && s.history.status()["digest"] == target,
            "wrong replay target"
        );
        let prior = prior.context("missing replay base")?;
        let sha = expected.as_deref().context("missing snapshot digest")?;
        let mut source = base(prior, sha)?;
        let bytes = std::io::copy(&mut source, &mut File::create_new(&path)?)?;
        ensure!(pack::file_sha(&path)? == sha, "base changed");
        let (from, anchor) = header(&open(&path)?)?;
        ensure!(
            from > 0
                && from < through
                && s.db
                    .query_row("SELECT sha FROM history WHERE seq=?", [from], |r| r
                        .get::<_, String>(0))?
                    == anchor,
            "invalid recovery range"
        );
        return Ok(Image {
            bytes,
            sha256: sha.to_owned(),
            base: expected,
            blocks: 0,
            from,
            through,
            replay: Some(Log {
                anchor,
                order: s.history.order(),
            }),
        });
    }
    s.db.backup("main", &path, None)?;
    let (through, head) = header(&open(&path)?)?;
    ensure!(
        s.history.status()["digest"] == head,
        "snapshot head mismatch"
    );
    let bytes = path.metadata()?.len();
    let sha256 = pack::file_sha(&path)?;
    let (from, mut source) = match (prior, expected.as_deref()) {
        (Some(old), Some(sha)) => {
            let mut file = base(old, sha)?;
            let copy = temp.path().join("base");
            std::io::copy(&mut file, &mut File::create_new(&copy)?)?;
            ensure!(pack::file_sha(&copy)? == sha, "base changed");
            let (n, anchor) = header(&open(&copy)?)?;
            ensure!(
                n > 0
                    && n <= through
                    && s.db
                        .query_row("SELECT sha FROM history WHERE seq=?", [n], |r| r
                            .get::<_, String>(0))?
                        == anchor,
                "unrelated snapshot"
            );
            (n, Some(base(old, sha)?))
        }
        (None, None) => (through, None),
        _ => bail!("supply base and its independent digest together"),
    };
    let mut actual = BufReader::new(File::open(&path)?);
    let mut old = [0u8; BLOCK];
    let mut buf = [0u8; BLOCK];
    let mut out = BufWriter::new(File::create_new(dir.join("controller.blocks"))?);
    let mut blocks = 0;
    for i in 0..bytes.div_ceil(BLOCK as u64) {
        let n = (bytes - i * BLOCK as u64).min(BLOCK as u64) as usize;
        actual.read_exact(&mut buf[..n])?;
        block(&mut source, &mut old[..n])?;
        if source.is_none() || old[..n] != buf[..n] {
            out.write_all(&i.to_be_bytes())?;
            out.write_all(&buf[..n])?;
            blocks += 1;
        }
    }
    out.flush()?;
    out.get_ref().sync_all()?;
    Ok(Image {
        bytes,
        sha256,
        base: expected,
        blocks,
        replay: None,
        from,
        through,
    })
}
impl Image {
    pub fn restore(
        &self,
        dir: &Path,
        prior: Option<&Path>,
        output: &Path,
        home: &Path,
        archive_root: &Path,
        checkpoint: &Value,
    ) -> Result<()> {
        let mut source = match (prior, &self.base) {
            (Some(path), Some(sha)) => Some(base(path, sha)?),
            (None, None) => None,
            _ => bail!("wrong recovery base"),
        };
        if let Some(log) = &self.replay {
            ensure!(
                self.blocks == 0
                    && self.base.as_ref() == Some(&self.sha256)
                    && !dir.join("controller.blocks").try_exists()?,
                "invalid replay source"
            );
            let mut input = source.context("missing replay base")?;
            ensure!(
                std::io::copy(&mut input, &mut File::create_new(output)?)? == self.bytes
                    && pack::file_sha(output)? == self.sha256,
                "base changed"
            );
            let mut db =
                Connection::open_with_flags(output, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
            db.execute_batch("PRAGMA trusted_schema=OFF")?;
            ensure!(
                header(&db)? == (self.from, log.anchor.clone()),
                "invalid replay anchor"
            );
            super::check_database(&db)?;
            let status = History::advance(
                &mut db,
                archive_root,
                home,
                self.from,
                self.through,
                &log.order,
            )?;
            ensure!(status == *checkpoint, "wrong replay checkpoint");
            db.close().map_err(|(_, e)| e)?;
            return Ok(());
        }
        let (f, _) = evidence::open_file(&dir.join("controller.blocks"), u64::MAX, false)?;
        preservation::single(&f)?;
        let mut file = BufReader::new(f);
        let mut out = BufWriter::new(File::create_new(output)?);
        let mut buf = [0; BLOCK];
        let mut remaining = self.blocks;
        let mut next = None;
        for i in 0..self.bytes.div_ceil(BLOCK as u64) {
            let n = (self.bytes - i * BLOCK as u64).min(BLOCK as u64) as usize;
            block(&mut source, &mut buf[..n])?;
            if next.is_none() && remaining > 0 {
                let mut size = [0u8; 8];
                file.read_exact(&mut size)?;
                next = Some(u64::from_be_bytes(size));
                remaining -= 1;
            }
            if next == Some(i) {
                file.read_exact(&mut buf[..n])?;
                next = None;
            } else {
                ensure!(
                    source.is_some() && next.is_none_or(|k| k > i),
                    "image range gap"
                );
            }
            out.write_all(&buf[..n])?;
        }
        out.flush()?;
        out.get_ref().sync_all()?;
        drop(out);
        ensure!(
            next.is_none()
                && remaining == 0
                && file.read(&mut [0])? == 0
                && pack::file_sha(output)? == self.sha256,
            "snapshot digest mismatch"
        );
        Ok(())
    }
}

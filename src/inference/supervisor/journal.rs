use super::*;
// Each operation owns a bounded length-prefixed segment. Only verified
// contiguous prefixes are acknowledged by the controller. Keep every tail.
pub(super) struct Journal {
    file: File,
    witness: Option<PathBuf>,
    pub(crate) seq: u32,
    pub(crate) head: String,
    op: String,
}
fn path(root: &Path, op: &str) -> Result<PathBuf> {
    ensure!(crate::valid_id(op), "invalid journal operation");
    Ok(root.join("supervisor").join(format!("{op}.log")))
}
impl Journal {
    pub(super) fn create(op: &str) -> Result<Self> {
        let file = File::create_new(path(Path::new("."), op)?)?;
        #[cfg(unix)]
        File::open("supervisor")?.sync_all()?;
        Ok(Self {
            file,
            witness: None,
            seq: 0,
            head: hash(op.as_bytes()),
            op: op.into(),
        })
    }
    pub(super) fn delegated(op: &str, dir: &Path) -> Result<Self> {
        let mut j = Self::create(op)?;
        let file = witness(dir, op)?;
        File::create_new(&file)?.sync_all()?;
        #[cfg(unix)]
        File::open(dir)?.sync_all()?;
        j.witness = Some(file);
        Ok(j)
    }
    pub(super) fn check(&self) -> Result<()> {
        if let Some(path) = &self.witness {
            ensure!(
                path.metadata()?.len() == u64::from(self.seq) * 64,
                "allocation stopped"
            );
        }
        Ok(())
    }
    pub(super) fn append(&mut self, event: &str, data: Value) -> Result<()> {
        self.admit(event, data, || Ok(()))
    }
    // A control change and the last local dispatch check share this lock.
    // No adapter read, discovery or external wait owns the lock.
    pub(super) fn admit(
        &mut self,
        event: &str,
        data: Value,
        send: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let mut pin = self.witness.as_deref().map(|p| lock(p, true)).transpose()?;
        self.check()?;
        if let Some(file) = &mut pin
            && self.seq != 0
        {
            use std::io::{Seek, SeekFrom};
            file.seek(SeekFrom::End(-64))?;
            let mut last = [0; 64];
            file.read_exact(&mut last)?;
            ensure!(last == self.head.as_bytes(), "allocation witness changed");
        }
        self.seq += 1;
        let bytes = canonical(
            &json!({"schema":"supervision/1","sequence":self.seq,"operation":self.op,
            "previous":self.head,"event":event,"data":data}),
        )?;
        ensure!(
            self.seq <= 200 && bytes.len() <= MAX_FRAME,
            "supervisor event too large"
        );
        let mut frame = Vec::with_capacity(4 + bytes.len());
        frame.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        frame.extend_from_slice(&bytes);
        self.file.write_all(&frame)?;
        self.file.sync_all()?;
        self.head = hash(&bytes);
        if let Some(pin) = &mut pin {
            pin.write_all(self.head.as_bytes())?;
            pin.sync_all()?;
        }
        send()
    }
    pub(super) fn reply(&self, value: Value) -> Result<()> {
        let mut out = io::stdout().lock();
        serde_json::to_writer(
            &mut out,
            &json!({"sequence":self.seq,"head":self.head,"value":value}),
        )?;
        out.write_all(b"\n")?;
        out.flush()?;
        Ok(())
    }
}
const MAX_FRAME: usize = 256 * 1024;
fn witness(dir: &Path, op: &str) -> Result<PathBuf> {
    ensure!(
        crate::valid_id(op) && std::fs::symlink_metadata(dir)?.is_dir(),
        "invalid allocation directory"
    );
    Ok(dir.join(format!("{op}.log")))
}
fn lock(path: &Path, write: bool) -> Result<File> {
    ensure!(
        std::fs::symlink_metadata(path)?.is_file(),
        "invalid witness"
    );
    let f = File::options().read(true).append(write).open(path)?;
    crate::storage::publication_lock(&f, !write)?;
    Ok(f)
}
fn verify(root: &Path, op: &str, n: u32, head: &str) -> Result<Vec<Value>> {
    ensure!((1..=200).contains(&n), "invalid supervisor sequence");
    // The supervisor may append an unconfirmed suffix during a control
    // command. Read exactly the pinned frames from the same open handle.
    let (mut src, _) =
        crate::evidence::open_file(&path(root, op)?, (MAX_FRAME as u64 + 4) * 200, false)?;
    let mut previous = hash(op.as_bytes());
    let mut entries = vec![];
    for i in 1..=n {
        let mut len = [0; 4];
        src.read_exact(&mut len)?;
        let len = u32::from_be_bytes(len) as usize;
        ensure!(len <= MAX_FRAME, "supervisor journal gap");
        let mut raw = vec![0; len];
        src.read_exact(&mut raw)?;
        let item: Value = wire::decode(&raw)?;
        ensure!(
            item["schema"] == "supervision/1"
                && item["sequence"] == i
                && item["previous"] == previous
                && item["operation"] == op,
            "invalid supervisor chain"
        );
        previous = hash(&raw);
        entries.push(item);
    }
    ensure!(
        previous == head && (n < 4 || src.read(&mut [0u8])? == 0),
        "supervisor checkpoint mismatch"
    );
    Ok(entries)
}

// The second store contains exactly one SHA-256 per flushed frame.
// A fence is irreversible. A torn write on either side blocks import.
pub(crate) fn segment(
    root: &Path,
    dir: &Path,
    op: &str,
    anchor: &Checkpoint,
    stop: bool,
) -> Result<(Checkpoint, Vec<Value>)> {
    let mut pin = lock(&witness(dir, op)?, stop)?;
    let mut bytes = Vec::new();
    (&mut pin).take(200 * 64 + 2).read_to_end(&mut bytes)?;
    let stopped = bytes.last() == Some(&b'!');
    if stopped {
        bytes.pop();
    }
    if !stopped && stop {
        pin.write_all(b"!")?;
        pin.sync_all()?;
    }
    let n = bytes.len() / 64;
    ensure!(
        bytes.len().is_multiple_of(64)
            && n >= anchor.seq as usize
            && n <= 200
            && (anchor.seq == 2 || (n == anchor.seq as usize && stopped)),
        "allocation journal gap"
    );
    ensure!(
        bytes.as_chunks::<64>().0[anchor.seq as usize - 1].as_slice() == anchor.head.as_bytes(),
        "allocation anchor mismatch"
    );
    let head = std::str::from_utf8(&bytes[(n - 1) * 64..])?.to_owned();
    let items = verify(root, op, n as u32, &head)?;
    let mut expected = 0;
    for (item, digest) in items.iter().zip(bytes.as_chunks::<64>().0) {
        let raw = canonical(item)?;
        ensure!(
            hash(&raw).as_bytes() == digest,
            "allocation witness mismatch"
        );
        expected += 4 + raw.len() as u64;
    }
    ensure!(
        path(root, op)?.metadata()?.len() == expected,
        "unwitnessed supervisor suffix"
    );
    Ok((
        Checkpoint {
            seq: n as u32,
            head,
        },
        items,
    ))
}
pub fn verify_operation(db: &Connection, root: &Path, dir: &Path, op: &str) -> Result<()> {
    use rusqlite::OptionalExtension;
    let sql = if crate::storage::version(db)? >= 908 {
        "SELECT seq,head,revision IS NOT NULL FROM supervisor_checkpoints WHERE operation=?"
    } else {
        "SELECT seq,head,0 FROM supervisor_checkpoints WHERE operation=?"
    };
    if let Some((seq, head, delegated)) = db
        .query_row(sql, [op], |r| {
            Ok((r.get(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?))
        })
        .optional()?
    {
        if delegated {
            segment(root, dir, op, &Checkpoint { seq, head }, false)?;
        } else {
            verify(root, op, seq, &head)?;
        }
    }
    Ok(())
}
pub fn verify_all(db: &Connection, root: &Path, dir: &Path) -> Result<()> {
    let schema = crate::storage::version(db)?;
    if schema < 907 {
        return Ok(());
    }
    let mut s = db.prepare(if schema >= 908 {
        "SELECT operation,seq,head,revision IS NOT NULL FROM supervisor_checkpoints"
    } else {
        "SELECT operation,seq,head,0 FROM supervisor_checkpoints"
    })?;
    let mut rows = s.query([])?;
    while let Some(row) = rows.next()? {
        let op = row.get::<_, String>(0)?;
        let anchor = Checkpoint {
            seq: row.get(1)?,
            head: row.get(2)?,
        };
        if row.get::<_, bool>(3)? {
            segment(root, dir, &op, &anchor, false)?;
        } else {
            verify(root, &op, anchor.seq, &anchor.head)?;
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub(crate) seq: u32,
    pub(crate) head: String,
}
impl Checkpoint {
    pub fn read(
        store: &Store,
        op: &str,
        reply: Value,
        seq: u32,
        offer: &str,
    ) -> Result<(Self, Value)> {
        ensure!(reply["sequence"] == seq, "missing supervisor events");
        let head = reply["head"]
            .as_str()
            .context("missing journal head")?
            .to_owned();
        let entries = verify(&store.root, op, seq, &head)?;
        if seq == 4 {
            let previous: String = store.db.query_row(
                "SELECT head FROM supervisor_checkpoints WHERE operation=? AND seq=2",
                [op],
                |r| r.get(0),
            )?;
            ensure!(
                entries[2]["previous"] == previous && entries[2]["event"] == "dispatch_intent",
                "discontinuous supervisor report"
            );
        }
        let value = reply["value"].clone();
        let last = &entries[seq as usize - 1];
        ensure!(
            entries[0]["data"]["offer"] == offer
                && last["event"] == if seq == 2 { "accepted" } else { "observed" }
                && last["data"]["digest"] == digest(&value)?,
            "supervisor report mismatch"
        );
        Ok((Self { seq, head }, value))
    }
    pub fn commit(&self, tx: &Connection, op: &str) -> Result<()> {
        let changed = if self.seq == 2 {
            tx.execute(
                "INSERT INTO supervisor_checkpoints(operation,seq,head) VALUES(?,?,?)",
                params![op, self.seq, self.head],
            )?
        } else {
            tx.execute(
                "UPDATE supervisor_checkpoints SET seq=?,head=? WHERE operation=? AND seq=2",
                params![self.seq, self.head, op],
            )?
        };
        ensure!(changed == 1, "stale supervisor report");
        Ok(())
    }
}

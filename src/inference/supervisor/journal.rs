use super::*;
// Each operation owns a bounded length-prefixed segment. Only verified
// contiguous prefixes are acknowledged by the controller. Keep every tail.
pub(super) struct Journal {
    file: File,
    seq: u32,
    head: String,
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
            seq: 0,
            head: hash(op.as_bytes()),
            op: op.into(),
        })
    }
    pub(super) fn append(&mut self, event: &str, data: Value) -> Result<()> {
        self.seq += 1;
        let bytes = canonical(
            &json!({"schema":"supervision/1","sequence":self.seq,"operation":self.op,
            "previous":self.head,"event":event,"data":data}),
        )?;
        ensure!(bytes.len() <= 16384, "supervisor event too large");
        let mut frame = Vec::with_capacity(4 + bytes.len());
        frame.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        frame.extend_from_slice(&bytes);
        self.file.write_all(&frame)?;
        self.file.sync_all()?;
        self.head = hash(&bytes);
        Ok(())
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
fn verify(root: &Path, op: &str, n: u32, head: &str) -> Result<Vec<Value>> {
    ensure!((1..=8).contains(&n), "invalid supervisor sequence");
    // The supervisor may append an unconfirmed suffix during a control
    // command. Read exactly the pinned frames from the same open handle.
    let (mut src, _) = crate::evidence::open_file(&path(root, op)?, 8 * 16388, false)?;
    let mut previous = hash(op.as_bytes());
    let mut entries = vec![];
    for i in 1..=n {
        let mut len = [0; 4];
        src.read_exact(&mut len)?;
        let len = u32::from_be_bytes(len) as usize;
        ensure!(len <= 16384, "supervisor journal gap");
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

pub fn verify_operation(db: &Connection, root: &Path, op: &str) -> Result<()> {
    use rusqlite::OptionalExtension;
    let cursor: Option<(u32, String)> = db
        .query_row(
            "SELECT seq,head FROM supervisor_checkpoints WHERE operation=?",
            [op],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((seq, head)) = cursor {
        verify(root, op, seq, &head)?;
    }
    Ok(())
}
pub fn verify_all(db: &Connection, root: &Path) -> Result<()> {
    if crate::storage::version(db)? < 907 {
        return Ok(());
    }
    let mut s = db.prepare("SELECT operation,seq,head FROM supervisor_checkpoints")?;
    let mut rows = s.query([])?;
    while let Some(row) = rows.next()? {
        verify(
            root,
            &row.get::<_, String>(0)?,
            row.get(1)?,
            &row.get::<_, String>(2)?,
        )?;
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    seq: u32,
    head: String,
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
                "INSERT INTO supervisor_checkpoints VALUES(?,?,?)",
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

use super::*;
// Each operation owns a bounded length-prefixed segment. Only verified
// contiguous prefixes are acknowledged by the controller. Keep every tail.
pub(super) struct Journal {
    file: File,
    pub(super) hold_us: u64,
    #[cfg(test)]
    sync_delay: Duration,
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
            hold_us: 0,
            #[cfg(test)]
            sync_delay: Duration::ZERO,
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
    // A cancellation may have imported the last admitted prefix already.
    // Never reopen it, advance its cursor, or send an effect after the fence.
    // The independent witness can retain one bounded teardown observation.
    pub(super) fn teardown(&self, observation: Teardown) -> Result<()> {
        use std::io::{Seek, SeekFrom};
        let mut file = lock(self.witness.as_deref().context("missing witness")?, true)?;
        ensure!(
            self.seq >= 3 && file.metadata()?.len() == u64::from(self.seq) * 64 + 1,
            "missing or sealed fence"
        );
        file.seek(SeekFrom::End(-65))?;
        let mut last = [0; 65];
        file.read_exact(&mut last)?;
        ensure!(
            last[64] == b'!' && last[..64] == *self.head.as_bytes(),
            "changed fence"
        );
        let data = canonical(&json!(observation))?;
        ensure!(data.len() <= MAX_TEARDOWN, "oversize teardown");
        let seal = teardown_digest(&self.op, self.seq, &self.head, &observation)?;
        file.write_all(&[seal.as_bytes(), &data].concat())?;
        file.sync_all()?;
        Ok(())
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
        let start = Instant::now();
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
        #[cfg(test)]
        std::thread::sleep(self.sync_delay);
        self.file.sync_all()?;
        self.head = hash(&bytes);
        if let Some(pin) = &mut pin {
            pin.write_all(self.head.as_bytes())?;
            pin.sync_all()?;
        }
        let result = send();
        drop(pin);
        self.hold_us = start.elapsed().as_micros() as u64;
        result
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
const MAX_TEARDOWN: usize = 4096;
pub(super) const WITNESS_LIMIT: u64 = 200 * 64 + 1 + 64 + MAX_TEARDOWN as u64;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Teardown {
    pub owner: String,
    pub revision: i64,
    pub elapsed_us: u64,
    pub stop_sent: Option<bool>,
    pub transport_ceased: bool,
    pub progress: Vec<Value>,
    // Preserve the exact canonical seal of every historical observation.
    #[serde(default, skip_serializing_if = "StopFailures::is_empty")]
    pub stop_failures: StopFailures,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restriction: Option<Value>,
}

pub(super) fn valid_restriction(note: &Value, activated: i64) -> bool {
    let s = &note["scope"];
    let id = |key: &str| s[key].as_str().is_some_and(crate::valid_id);
    let scope = match s.as_object().map(|o| o.len()) {
        Some(1) => id("experiment"),
        Some(2) => {
            (id("experiment") && id("evaluation"))
                || (id("grant")
                    && s["revision"]
                        .as_i64()
                        .is_some_and(|r| r > 1 && note["revision"].as_i64().is_some_and(|v| r < v)))
        }
        Some(4) => {
            s["rule"] == "deny"
                && ["actor", "target"]
                    .iter()
                    .all(|key| s[*key] == "*" || s[*key].as_str().is_some_and(wire::id))
                && s["action"].as_str().is_some_and(wire::id)
        }
        _ => false,
    };
    scope
        && note.as_object().is_some_and(|o| o.len() == 5)
        && note["command_id"].as_str().is_some_and(crate::valid_id)
        && note["initiator"].as_str().is_some_and(wire::id)
        && note["revision"].as_i64().is_some_and(|r| r > activated)
        && note["effect"] == "admission_closed"
}
fn teardown_digest(op: &str, seq: u32, head: &str, note: &Teardown) -> Result<String> {
    digest(&("supervision.teardown/1", op, seq, head, note))
}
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
pub(super) fn entry(raw: &[u8], op: &str, seq: u32, previous: &str) -> Result<Value> {
    let item: Value = wire::decode(raw)?;
    ensure!(
        item["schema"] == "supervision/1"
            && item["sequence"] == seq
            && item["previous"] == previous
            && item["operation"] == op,
        "invalid supervisor chain"
    );
    let data = &item["data"];
    if let Some(raw) = data.get("stop_failures") {
        let failures: StopFailures = serde_json::from_value(raw.clone())?;
        ensure!(
            item["event"] == "finished"
                && data["local_ceased"] == false
                && data.get("transport_ceased").is_none_or(|v| v == false)
                && !failures.is_empty(),
            "inconsistent local stop evidence"
        );
    }
    Ok(item)
}

pub(super) fn prefix(
    src: &mut File,
    op: &str,
    n: u32,
    head: &str,
    pins: Option<&[u8]>,
) -> Result<Vec<Value>> {
    ensure!((1..=200).contains(&n), "invalid supervisor sequence");
    let mut previous = hash(op.as_bytes());
    let mut entries = vec![];
    for i in 1..=n {
        let mut len = [0; 4];
        src.read_exact(&mut len)?;
        let len = u32::from_be_bytes(len) as usize;
        ensure!(len <= MAX_FRAME, "supervisor journal gap");
        let mut raw = vec![0; len];
        src.read_exact(&mut raw)?;
        let item = entry(&raw, op, i, &previous)?;
        previous = hash(&raw);
        if let Some(pins) = pins {
            ensure!(
                previous.as_bytes() == pins.as_chunks::<64>().0[i as usize - 1]
                    && canonical(&item)? == raw,
                "allocation witness mismatch"
            );
        }
        entries.push(item);
    }
    ensure!(previous == head, "supervisor checkpoint mismatch");
    Ok(entries)
}

fn journal(root: &Path, op: &str) -> Result<File> {
    Ok(crate::evidence::open_file(&path(root, op)?, (MAX_FRAME as u64 + 4) * 200, false)?.0)
}

fn verify(root: &Path, op: &str, n: u32, head: &str) -> Result<Vec<Value>> {
    let mut src = journal(root, op)?;
    let entries = prefix(&mut src, op, n, head, None)?;
    ensure!(
        (n < 4 && entries.last().is_none_or(|v| v["event"] != "refused"))
            || src.read(&mut [0u8])? == 0,
        "supervisor checkpoint mismatch"
    );
    Ok(entries)
}

// A writer cannot begin another frame before completing this witness.
// Keep the original bytes in place. No observation in this suffix is evidence
// of settlement. The import checkpoint binds both fragments to the prefix.
fn interrupted_head(op: &str, n: u32, head: &str, tail: &[u8], partial: &[u8]) -> Result<String> {
    ensure!(
        n < 200 && !tail.is_empty() && tail.len() <= MAX_FRAME + 4,
        "allocation journal gap"
    );
    let mut header = [0; 4];
    let size = tail.len().min(4);
    header[..size].copy_from_slice(&tail[..size]);
    let len = u32::from_be_bytes(header) as usize;
    ensure!(len <= MAX_FRAME, "invalid journal length");
    if size == 4 {
        ensure!(len > 0 && tail.len() <= len + 4, "invalid journal suffix");
        if tail.len() == len + 4 {
            let raw = &tail[4..];
            let item = entry(raw, op, n + 1, head)?;
            ensure!(
                canonical(&item)? == raw && hash(raw).as_bytes().starts_with(partial),
                "invalid interrupted witness"
            );
        } else {
            ensure!(partial.is_empty(), "witness ahead of journal");
        }
    } else {
        ensure!(partial.is_empty(), "witness ahead of journal");
    }
    digest(&(
        "supervision.interruption/1",
        op,
        n,
        head,
        hash(tail),
        hash(partial),
    ))
}

pub(crate) struct Segment {
    pub cursor: Checkpoint,
    pub entries: Vec<Value>,
    pub interrupted: bool,
    pub teardown: Option<Value>,
}

// The admission lock also protects recovery. Only an active allocation can
// acquire a new suffix. A settled head must match exactly, even at seq 2.
pub(crate) fn segment(
    root: &Path,
    dir: &Path,
    op: &str,
    anchor: &Checkpoint,
    stop: bool,
) -> Result<Segment> {
    read_segment(root, dir, op, anchor, stop, false)
}
pub(super) fn read_segment(
    root: &Path,
    dir: &Path,
    op: &str,
    anchor: &Checkpoint,
    stop: bool,
    settled: bool,
) -> Result<Segment> {
    let mut pin = lock(&witness(dir, op)?, stop)?;
    let mut bytes = Vec::new();
    (&mut pin).take(WITNESS_LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= WITNESS_LIMIT, "oversize witness");
    let (bytes, suffix) = match bytes.iter().position(|b| *b == b'!') {
        Some(i) => (&bytes[..i], Some(&bytes[i + 1..])),
        None => (&bytes[..], None),
    };
    let stopped = suffix.is_some();
    let n = bytes.len() / 64;
    ensure!(
        (2..=200).contains(&n)
            && if settled {
                stopped && n == anchor.seq as usize
            } else {
                anchor.seq == 2
            },
        "allocation journal gap"
    );
    if !settled {
        ensure!(
            &bytes[64..128] == anchor.head.as_bytes(),
            "allocation anchor mismatch"
        );
    }
    if !stopped && stop {
        pin.write_all(b"!")?;
        pin.sync_all()?;
    }
    let (pins, partial) = bytes.split_at(n * 64);
    let mut head = std::str::from_utf8(&pins[pins.len() - 64..])?.to_owned();
    let mut src = journal(root, op)?;
    let seq = n as u32;
    let entries = prefix(&mut src, op, seq, &head, Some(pins))?;
    let mut tail = Vec::new();
    src.take(MAX_FRAME as u64 + 5).read_to_end(&mut tail)?;
    let interrupted = !tail.is_empty() || !partial.is_empty();
    if interrupted {
        ensure!(
            entries.last().is_some_and(|e| e["event"] != "finished"),
            "suffix after finish"
        );
        head = interrupted_head(op, seq, &head, &tail, partial)?;
    }
    ensure!(
        !settled || head == anchor.head,
        "allocation checkpoint mismatch"
    );
    let teardown = if let Some(raw) = suffix.filter(|s| !s.is_empty()) {
        ensure!(
            !interrupted && seq >= 3 && raw.len() > 64 && raw.len() <= 64 + MAX_TEARDOWN,
            "invalid teardown boundary"
        );
        let (seal, payload) = raw.split_at(64);
        let note: Teardown = wire::decode(payload)?;
        let control = &entries[2]["data"]["control"];
        let mut progress = crate::harness::Progress::default();
        for item in &note.progress {
            let received = item["received_us"].as_u64().context("missing offset")?;
            ensure!(received <= note.elapsed_us, "late progress");
            progress.observe(
                &json!({"schema":"agent.progress/1","phase":item["reported"]}),
                received,
            )?;
        }
        let mut checked = json!({"progress":[]});
        progress.attach(&mut checked);
        ensure!(
            canonical(&json!(note))? == payload
                && seal == teardown_digest(op, seq, &head, &note)?.as_bytes()
                && (entries[0]["data"]["allocation"]["runtime"].is_object()
                    || (entries[0]["data"]["allocation"]["tool"].is_object()
                        && note.stop_sent.is_none()
                        && note.progress.is_empty()))
                && entries[2]["event"] == "dispatch_intent"
                && entries[n - 1]["event"] != "finished"
                && (!note.transport_ceased || note.stop_failures.is_empty())
                && control["owner"] == note.owner
                && control["revision"] == note.revision
                && note
                    .restriction
                    .as_ref()
                    .is_none_or(|r| valid_restriction(r, note.revision))
                && checked["progress"] == json!(note.progress),
            "invalid teardown evidence"
        );
        Some(json!(note))
    } else {
        None
    };
    Ok(Segment {
        cursor: Checkpoint { seq, head },
        entries,
        interrupted,
        teardown,
    })
}

fn verify_heads(db: &Connection, root: &Path, dir: &Path, only: Option<&str>) -> Result<()> {
    let schema = crate::storage::version(db)?;
    if schema < 907 {
        return Ok(());
    }
    let mut sql = if schema >= 908 {
        "SELECT s.operation,s.seq,s.head,s.revision IS NOT NULL,o.state<>'running'
         FROM supervisor_checkpoints s JOIN operations o ON o.id=s.operation"
    } else {
        "SELECT s.operation,s.seq,s.head,0,0 FROM supervisor_checkpoints s"
    }
    .to_string();
    if only.is_some() {
        sql.push_str(" WHERE s.operation=?");
    }
    let mut s = db.prepare_cached(&sql)?;
    let mut rows = s.query(rusqlite::params_from_iter(only))?;
    while let Some(row) = rows.next()? {
        let op = row.get::<_, String>(0)?;
        let anchor = Checkpoint {
            seq: row.get(1)?,
            head: row.get(2)?,
        };
        let delegated = row.get::<_, bool>(3)?;
        if delegated {
            read_segment(root, dir, &op, &anchor, false, row.get(4)?)?;
        } else {
            verify(root, &op, anchor.seq, &anchor.head)?;
        }
        if schema >= 1101 && (delegated || anchor.seq == 2) {
            let ack: Option<String> = db.query_row(
                "SELECT processed FROM supervisor_checkpoints WHERE operation=?",
                [&op],
                |r| r.get(0),
            )?;
            if let Some(raw) = ack {
                super::acknowledgements::verify_suffix(&raw, root, dir, &op, &anchor, delegated)?;
            }
        }
    }
    Ok(())
}
pub fn verify_operation(db: &Connection, root: &Path, dir: &Path, op: &str) -> Result<()> {
    verify_heads(db, root, dir, Some(op))
}
pub fn verify_all(db: &Connection, root: &Path, dir: &Path) -> Result<()> {
    verify_heads(db, root, dir, None)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub(crate) seq: u32,
    pub(crate) head: String,
}
impl Checkpoint {
    // Separate from acceptance. Only the exact owner's terminal refusal
    // can cover this journal, and it can never supply an activation cursor.
    pub(in crate::inference) fn record_refusal(
        store: &mut Store,
        op: &str,
        reply: &Value,
        offer: &str,
        owner: &Owner,
        allocation: &Allocation,
    ) -> Result<()> {
        let head = reply["head"].as_str().context("missing refusal head")?;
        let entries = verify(&store.root, op, 2, head)?;
        let first = &entries[0];
        ensure!(
            reply["sequence"] == 2
                && reply["value"] == refusal(offer)
                && first["event"] == "received"
                && first["data"]["offer"] == offer
                && first["data"]["owner"] == json!(owner)
                && first["data"]["allocation"] == json!(allocation)
                && entries[1]["event"] == "refused"
                && entries[1]["data"] == json!({"digest": digest(&reply["value"])?}),
            "invalid supervision refusal"
        );
        let tx = store.db.transaction_with_behavior(Immediate)?;
        Self {
            seq: 2,
            head: head.to_owned(),
        }
        .commit(&tx, op)?;
        store.history.commit(tx, "supervision.refused")?;
        Ok(())
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_tree_cannot_support_a_positive_finish() {
        let mut record = json!({"schema":"supervision/1","sequence":4,"previous":"p","operation":"o","event":"finished",
           "data":{"local_ceased":false,"stop_failures":{"harness":{"request_failed":false,"observation":"late_confirmation"}}}});
        let check = |v: &Value| entry(v.to_string().as_bytes(), "o", 4, "p");
        assert!(check(&record).is_ok());
        record["data"]["transport_ceased"] = json!(true);
        assert!(check(&record).is_err());
        record["data"]["transport_ceased"] = json!(false);
        record["data"]["local_ceased"] = json!(true);
        assert!(check(&record).is_err());
    }

    #[test]
    fn admission_fence_stalls_and_aborts() -> Result<()> {
        const MARKER: &str = "non_reader_child";
        if std::env::args().any(|s| s == MARKER) {
            std::thread::sleep(Duration::from_secs(10));
            return Ok(());
        }
        let root = tempfile::tempdir()?;
        let op = crate::id();
        let proof = witness(root.path(), &op)?;
        File::create_new(&proof)?;
        let mut j = Journal {
            file: tempfile::tempfile()?,
            witness: Some(proof.clone()),
            seq: 0,
            hold_us: 0,
            sync_delay: Duration::from_millis(160),
            head: hash(op.as_bytes()),
            op,
        };
        let start = Instant::now();
        let mut dispatched = false;
        let result = j.admit("call_intent", json!({}), || {
            ensure!(
                start.elapsed() < Duration::from_millis(120),
                supervision::Deadline
            );
            dispatched = true;
            Ok(())
        });
        assert!(result.unwrap_err().is::<supervision::Deadline>() && !dispatched);
        println!(
            "MEASURE slow_sync hold_us={} abort_us={}",
            j.hold_us,
            start.elapsed().as_micros()
        );
        assert!((160_000..1_000_000).contains(&j.hold_us));
        File::open(&proof)?.try_lock_shared()?;

        j.sync_delay = Duration::ZERO;
        for revoked in [false, true] {
            let mut pipe = Session::start(
                &std::env::current_exe()?,
                &[
                    "admission_fence_stalls_and_aborts".into(),
                    "--skip".into(),
                    MARKER.into(),
                ],
            )?;
            let start = Instant::now();
            let mut checked = false;
            let result = j.admit("call_intent", json!({}), || {
                pipe.send_checked(
                    &json!("x".repeat(256 * 1024)),
                    Instant::now() + Duration::from_millis(120),
                    || {
                        checked = true;
                        ensure!(
                            !revoked || start.elapsed() < Duration::from_millis(40),
                            "revoked"
                        );
                        Ok(())
                    },
                )
            });
            println!(
                "MEASURE blocked_write revoked={revoked} hold_us={} abort_us={}",
                j.hold_us,
                start.elapsed().as_micros()
            );
            let error = result.unwrap_err();
            assert!(checked && j.hold_us < 1_000_000 && pipe.stop_and_wait());
            if revoked {
                assert_eq!(error.to_string(), "revoked")
            } else {
                assert!(error.is::<supervision::Deadline>())
            }
            File::open(&proof)?.try_lock_shared()?;
        }
        Ok(())
    }

    #[test]
    fn recover_every_interrupted_publication_boundary() -> Result<()> {
        let root = tempfile::tempdir()?;
        let op = crate::id();
        let dir = root.path().join("witnesses");
        std::fs::create_dir(&dir)?;
        std::fs::create_dir(root.path().join("supervisor"))?;
        let log = path(root.path(), &op)?;
        let proof = witness(&dir, &op)?;
        let mut j = Journal {
            file: File::create_new(&log)?,
            hold_us: 0,
            sync_delay: Duration::ZERO,
            witness: Some(proof.clone()),
            seq: 0,
            head: hash(op.as_bytes()),
            op: op.clone(),
        };
        File::create_new(&proof)?;
        j.append("received", json!({}))?;
        j.append("accepted", json!({}))?;
        let anchor = Checkpoint {
            seq: 2,
            head: j.head.clone(),
        };
        j.append("dispatch_intent", json!({}))?;
        j.append("reserved", json!({}))?;
        let offset = j.file.metadata()?.len() as usize;
        let mut sent = false;
        j.admit("call_intent", json!({"operation":op}), || {
            assert_eq!(std::fs::metadata(&proof)?.len(), 320);
            sent = true;
            Ok(())
        })?;
        assert!(sent);
        drop(j);
        let raw = std::fs::read(&log)?;
        let pins = std::fs::read(&proof)?;
        // Replay byte boundaries only in disposable test stores.
        for (length, count) in (offset..=raw.len())
            .map(|i| (i, 256))
            .chain((257..=320).map(|i| (raw.len(), i)))
        {
            std::fs::write(&log, &raw[..length])?;
            std::fs::write(&proof, &pins[..count])?;
            let s = segment(root.path(), &dir, &op, &anchor, true)?;
            assert_eq!(s.interrupted, length > offset && count < 320);
            assert_eq!(s.entries.len(), count / 64);
            assert_eq!(std::fs::read(&log)?, raw[..length]);
            assert_eq!(std::fs::read(&proof)?, [&pins[..count], b"!"].concat());
            read_segment(root.path(), &dir, &op, &s.cursor, false, true)?;
            assert_eq!(
                segment(root.path(), &dir, &op, &anchor, true)?.cursor.head,
                s.cursor.head
            );
            if s.interrupted {
                std::fs::write(&log, &raw[..length - 1])?;
                assert!(read_segment(root.path(), &dir, &op, &s.cursor, false, true).is_err());
            }
        }
        std::fs::write(&log, &raw[..raw.len() - 1])?;
        assert!(segment(root.path(), &dir, &op, &anchor, false).is_err());
        std::fs::write(&log, &raw)?;
        let mut broken = pins[..278].to_vec();
        broken[266] ^= 1;
        std::fs::write(&proof, &broken)?;
        assert!(segment(root.path(), &dir, &op, &anchor, false).is_err());
        std::fs::write(&proof, &pins[..192])?;
        assert!(segment(root.path(), &dir, &op, &anchor, false).is_err());
        Ok(())
    }
}

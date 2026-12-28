//! Explicit offline acknowledgements. The controller owns import and
//! coverage decisions. The supervisor verifies the exact prefix on its
//! own channel. No acknowledgement deletes evidence or settles an effect.
use super::*;
use crate::evidence;
use std::fs;
const LIMIT: u64 = 200 * (256 * 1024 + 4);

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
struct Prefix {
    operation: String,
    sequence: u32,
    head: String,
    delegated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    suffix: Option<Suffix>,
}
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
struct Suffix {
    sequence: u32,
    head: String,
    event: String,
}

pub(super) fn verify_suffix(
    raw: &str,
    root: &Path,
    dir: &Path,
    op: &str,
    cursor: &Checkpoint,
    delegated: bool,
) -> Result<()> {
    let ack: Ack = serde_json::from_str(raw)?;
    ensure!(
        ack.prefix.operation == op
            && ack.prefix.sequence == cursor.seq
            && ack.prefix.head == cursor.head
            && ack.prefix.delegated == delegated
            && ack.prefix.verify(root, dir)?,
        "processed journal changed"
    );
    Ok(())
}
impl Prefix {
    fn teardown(&self, note: Option<Value>) -> Result<Option<Suffix>> {
        note.map(|v| {
            Ok(Suffix {
                sequence: self.sequence,
                head: digest(&v)?,
                event: "teardown".into(),
            })
        })
        .transpose()
    }
    // The original admission cursor is never a claim about a later effect.
    // Only a complete canonical continuation can receive its own coverage.
    fn suffix(&self, root: &Path, witness: &Path) -> Result<Option<Suffix>> {
        if self.delegated {
            let cursor = Checkpoint {
                seq: self.sequence,
                head: self.head.clone(),
            };
            let segment =
                journal::read_segment(root, witness, &self.operation, &cursor, false, true)?;
            return self.teardown(segment.teardown);
        }
        if self.sequence != 2 {
            return Ok(None);
        }
        let (bytes, _) = self.files(root, witness)?;
        let mut rest = bytes.as_slice();
        let mut head = hash(self.operation.as_bytes());
        let mut result = None;
        let mut issued = None;
        let mut activated = None;
        for seq in 1..=4 {
            if rest.is_empty() && seq > 2 {
                break;
            }
            let mut size = [0; 4];
            rest.read_exact(&mut size)?;
            let len = u32::from_be_bytes(size) as usize;
            ensure!(
                len > 0 && len <= 256 * 1024 && rest.len() >= len,
                "journal gap"
            );
            let (raw, tail) = rest.split_at(len);
            let v = journal::entry(raw, &self.operation, seq, &head)?;
            let event = v["event"].as_str().context("missing journal event")?;
            head = hash(raw);
            ensure!(
                canonical(&v)? == raw
                    && match seq {
                        1 => {
                            let plan = &v["data"]["allocation"];
                            if plan["parent"] == self.operation && plan["tool"].is_null() {
                                issued = v["data"]["owner"]["issued_revision"].as_i64();
                            }
                            event == "received"
                        }
                        2 =>
                            head == self.head
                                && (event == "accepted" || (event == "refused" && tail.is_empty())),
                        3 if event == "stop" => {
                            let data = &v["data"];
                            tail.is_empty()
                                && data.as_object().is_some_and(|o| o.len() == 3)
                                && data["cessation"] == "unconfirmed"
                                && data["authority_revision"].as_i64().is_some_and(|rev| {
                                    issued.is_some_and(|i| i > 0 && i < rev)
                                        && journal::valid_restriction(&data["restriction"], rev)
                                })
                        }
                        3 => {
                            activated = v["data"]["control"]["revision"].as_i64();
                            event == "dispatch_intent"
                        }
                        4 => match event {
                            "stop" => {
                                let mut data = v["data"].clone();
                                let note =
                                    data.as_object_mut().and_then(|o| o.remove("restriction"));
                                note.is_none_or(|r| activated.is_some_and(|a| journal::valid_restriction(&r,a)))
                                    && (data == json!({"cessation":"unconfirmed"})
                                        || [true, false].into_iter().any(|ceased| data
                                            == json!({"cessation":"unconfirmed","local_ceased":ceased})))
                            }
                            "observed" => v["data"]["digest"]
                                .as_str()
                                .is_some_and(crate::catalog::sha),
                            _ => false,
                        },
                        _ => false,
                    },
                "invalid journal suffix"
            );
            if seq > 2 {
                result = Some(Suffix {
                    sequence: seq,
                    head: head.clone(),
                    event: event.into(),
                })
            }
            rest = tail;
        }
        ensure!(rest.is_empty(), "uncovered journal suffix");
        Ok(result)
    }
    fn files(&self, root: &Path, witness: &Path) -> Result<(Vec<u8>, Option<Vec<u8>>)> {
        ensure!(crate::valid_id(&self.operation), "invalid journal id");
        let name = format!("{}.log", self.operation);
        let log = evidence::read_file(&root.join("supervisor").join(&name), LIMIT, false)?;
        let pins = if self.delegated {
            Some(evidence::read_file(
                &witness.join(name),
                journal::WITNESS_LIMIT,
                false,
            )?)
        } else {
            None
        };
        Ok((log, pins))
    }
    fn verify(&self, root: &Path, witness: &Path) -> Result<bool> {
        if self.delegated {
            let segment = journal::read_segment(
                root,
                witness,
                &self.operation,
                &Checkpoint {
                    seq: self.sequence,
                    head: self.head.clone(),
                },
                false,
                true,
            )?;
            ensure!(
                self.suffix == self.teardown(segment.teardown)?,
                "changed delegated suffix"
            );
            return Ok(segment.entries[0]["data"].get("owner").is_some());
        }
        let (log, pins) = self.files(root, witness)?;
        ensure!(
            self.suffix == self.suffix(root, witness)?,
            "changed journal suffix"
        );
        let mut file = File::open(
            root.join("supervisor")
                .join(format!("{}.log", self.operation)),
        )?;
        let entries = journal::prefix(
            &mut file,
            &self.operation,
            self.suffix.as_ref().map_or(self.sequence, |s| s.sequence),
            self.suffix.as_ref().map_or(&self.head, |s| &s.head),
            pins.as_deref(),
        )?;
        ensure!(
            file.read(&mut [0])? == 0
                && self.head == hash(&canonical(&entries[self.sequence as usize - 1])?),
            "journal gap"
        );
        ensure!(
            log.len() == file.metadata()?.len() as usize,
            "journal changed"
        );
        Ok(entries[0]["data"].get("owner").is_some())
    }
    fn backup(&self, root: &Path, witness: &Path, dest: &Path) -> Result<String> {
        let (log, pins) = self.files(root, witness)?;
        let name = format!("{}.log", self.operation);
        let dir = dest.join("allocations");
        evidence::publish_large(&dest.join("supervisor").join(&name), &log)?;
        if let Some(pin) = &pins {
            evidence::publish_large(&dir.join(&name), pin)?
        }
        ensure!(
            self.verify(dest, &dir)? && self.files(dest, &dir)? == (log, pins),
            "backup mismatch"
        );
        digest(&(
            "journal.coverage/1",
            self,
            wire::hash(dest.canonicalize()?.as_os_str().as_encoded_bytes()),
        ))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Ack {
    prefix: Prefix,
    checkpoint: Value,
    processed: Option<String>,
    coverage: Option<String>,
}
impl Ack {
    fn check(&self, prior: Option<&Ack>) -> Result<()> {
        ensure!(
            self.checkpoint["schema"] == "checkpoint/1"
                && self.checkpoint["digest"]
                    .as_str()
                    .is_some_and(crate::catalog::sha),
            "invalid checkpoint"
        );
        match prior {
            Some(prev) => {
                prev.check(None)?;
                ensure!(
                    self.prefix == prev.prefix
                        && self.processed == Some(digest(prev)?)
                        && self.coverage.as_deref().is_some_and(crate::catalog::sha)
                        && ["installation", "generation"]
                            .iter()
                            .all(|k| self.checkpoint[*k] == prev.checkpoint[*k])
                        && seq(&self.checkpoint)? > seq(&prev.checkpoint)?,
                    "unprocessed recovery range"
                );
            }
            None => ensure!(
                self.processed.is_none() && self.coverage.is_none(),
                "missing processed acknowledgement"
            ),
        }
        Ok(())
    }
}
fn seq(v: &Value) -> Result<u64> {
    Ok(v["sequence"]
        .as_str()
        .context("missing sequence")?
        .parse()?)
}

pub(super) fn accept(frame: Value) -> Result<()> {
    let ack: Ack = serde_json::from_value(frame["ack"].clone())?;
    let prior: Option<Ack> = serde_json::from_value(frame["prior"].clone())?;
    ack.check(prior.as_ref())?;
    let dir: PathBuf = serde_json::from_value(frame["witness"].clone())?;
    let guard = dir.parent().context("no binding")?;
    let owner: Value = wire::decode(&evidence::bytes(&guard.join("owner.json"))?)?;
    ensure!(
        ["installation", "generation"]
            .iter()
            .all(|k| owner[*k] == ack.checkpoint[*k]),
        "stale acknowledgement"
    );
    let pin = guard.join(format!("{:020}.json", seq(&ack.checkpoint)?));
    ensure!(
        evidence::read_file(&pin, 4096, true)? == canonical(&ack.checkpoint)?
            && ack.prefix.verify(Path::new("."), &dir)?,
        "unverified acknowledgement"
    );
    let mut output = io::stdout().lock();
    writeln!(output, "{}", json!({"acknowledged":digest(&ack)?}))?;
    output.flush()?;
    Ok(())
}

pub(crate) fn check_coverage(s: &Store) -> Result<()> {
    let guard = s.history.witnesses();
    let mut stmt=s.db.prepare("SELECT operation,seq,head,revision IS NOT NULL,processed,recoverable FROM supervisor_checkpoints")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let mut prefix = Prefix {
            operation: row.get(0)?,
            sequence: row.get(1)?,
            head: row.get(2)?,
            delegated: row.get(3)?,
            suffix: None,
        };
        prefix.suffix = prefix.suffix(&s.root, &guard)?;
        ensure!(
            prefix.verify(&s.root, &guard)?,
            "unowned supervisor journal"
        );
        let read = |index| -> Result<Option<Ack>> {
            Ok(row
                .get::<_, Option<String>>(index)?
                .map(|v| serde_json::from_str(&v))
                .transpose()?)
        };
        let prior = read(4)?;
        for (ack, parent) in [(prior.as_ref(), None), (read(5)?.as_ref(), prior.as_ref())] {
            if let Some(ack) = ack {
                ack.check(parent)?;
                let pin = s
                    .history
                    .guard()
                    .join(format!("{:020}.json", seq(&ack.checkpoint)?));
                ensure!(
                    ack.prefix == prefix
                        && evidence::read_file(&pin, 4096, true)? == canonical(&ack.checkpoint)?,
                    "invalid recovery acknowledgement"
                );
            }
        }
    }
    Ok(())
}
pub fn acknowledge(store: &mut Store, backup: Option<&Path>) -> Result<Value> {
    store.permit("administer", "*")?;
    store.permit("integrity", "*")?;
    ensure!(
        !store
            .db
            .query_row("SELECT EXISTS(SELECT 1 FROM runs WHERE busy)", [], |r| r
                .get::<_, bool>(
                0
            ))?,
        "busy installation"
    );
    let guard = store.history.witnesses();
    let mut pending = vec![];
    let mut withheld = 0;
    {
        let mut stmt = store.db.prepare(
            "SELECT s.operation,s.seq,s.head,s.revision IS NOT NULL,s.processed,s.recoverable,o.state
            FROM supervisor_checkpoints s JOIN operations o ON o.id=s.operation ORDER BY s.rowid",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let mut prefix = Prefix {
                operation: row.get(0)?,
                sequence: row.get(1)?,
                head: row.get(2)?,
                delegated: row.get(3)?,
                suffix: None,
            };
            let processed: Option<String> = row.get(4)?;
            let covered: Option<String> = row.get(5)?;
            if covered.is_some() || (backup.is_none() && processed.is_some()) {
                continue;
            }
            if row.get::<_, String>(6)? == "running" {
                withheld += 1;
                continue;
            }
            prefix.suffix = prefix.suffix(&store.root, &guard)?;
            if !prefix.verify(&store.root, &guard)? {
                withheld += 1;
                continue;
            }
            let prior = processed
                .as_deref()
                .map(serde_json::from_str::<Ack>)
                .transpose()?;
            ensure!(
                backup.is_none() || prior.is_some(),
                "process journals before backup"
            );
            pending.push((prefix, prior))
        }
    }
    if let Some(dir) = backup {
        store.permit_backup(dir)?;
        ensure!(!pending.is_empty(), "no new coverage");
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(dir)?;
        }
        #[cfg(windows)]
        fs::create_dir(dir)?;
    }
    let mut session = channel(store)?;
    let key = if backup.is_some() {
        "recoverable"
    } else {
        "processed"
    };
    let mut messages = vec![];
    for (prefix, prior) in pending {
        let coverage = backup
            .map(|dir| prefix.backup(&store.root, &guard, dir))
            .transpose()?;
        let ack = Ack {
            prefix,
            checkpoint: store.history.status(),
            processed: prior.as_ref().map(digest).transpose()?,
            coverage,
        };
        ack.check(prior.as_ref())?;
        let deadline = Instant::now() + Duration::from_secs(10);
        session.send(
            &json!({"schema":"supervision.ack/1","witness":guard,"ack":ack,"prior":prior}),
            deadline,
        )?;
        ensure!(
            session.receive(deadline, || Ok(()))? == json!({"acknowledged":digest(&ack)?}),
            "incorrect acknowledgement"
        );
        messages.push(ack)
    }
    if let Some(dir) = backup {
        evidence::save(&dir.join("coverage.json"), &messages)?;
        #[cfg(unix)]
        File::open(dir.parent().context("backup parent")?)?.sync_all()?;
    }
    if !messages.is_empty() {
        let tx = store.db.transaction_with_behavior(Immediate)?;
        for ack in &messages {
            ensure!(tx.execute(&format!("UPDATE supervisor_checkpoints SET {key}=? WHERE operation=? AND seq=? AND head=? AND {key} IS NULL"),
                params![serde_json::to_string(ack)?,ack.prefix.operation,ack.prefix.sequence,ack.prefix.head])?==1,"stale checkpoint");
        }
        store
            .history
            .commit(tx, &format!("journal.{key}_through"))?;
    }
    Ok(
        json!({"acknowledgement":format!("{key}_through"),"count":messages.len(),"withheld":withheld}),
    )
}

#[cfg(test)]
#[test]
fn stop_during_direct_confirmation() -> Result<()> {
    use std::process::{Command, Stdio};

    const CHILD: &str = "ISOBENCH_TEST_DIRECT_CONFIRMATION";
    let op = "a".repeat(32);
    let restriction = json!({"command_id":"b".repeat(32),"initiator":"operator",
        "scope":{"experiment":"c".repeat(32)},"revision":10});
    let stop = |owner: &Value| {
        json!({"schema":"supervision.stop/1","owner":owner,
        "revision":9,"restriction":restriction})
    };
    if let Ok(mode) = std::env::var(CHILD) {
        let owner: Owner = serde_json::from_value(json!({"installation":crate::id(),
            "generation":"1","controller":crate::id(),"supervisor":std::process::id(),
            "assignment":crate::id(),"ownership":1,"operation":op,
            "fingerprint":hash(b"direct"),"issued_revision":8}))?;
        let confirmation = Link::new(&owner, 9)?.confirm(json!({}));
        let mut log = Journal::create(&op)?;
        log.append(
            "received",
            json!({"owner":owner,"allocation":{"parent":op}}),
        )?;
        log.append("accepted", json!({}))?;
        log.reply(confirmation.clone())?;
        let (closed, eof) = mpsc::sync_channel(1);
        let input = control(move || {
            let _ = closed.send(());
        });
        if mode != "challenge" {
            // Hold the consumer until the production reader has processed
            // both frames. A full queue must never turn a stop into bare EOF.
            eof.recv_timeout(Duration::from_secs(5))?;
            let first = input.try_recv()?;
            if mode == "renewal" {
                assert_eq!(first["schema"], "supervision.renew/1");
                assert_eq!(input.try_recv()?, stop(&confirmation["owner"]));
                return Ok(());
            }
            assert_eq!(first, confirmation);
        }
        let activation = control::Lease::activate_direct(
            &input,
            &owner,
            &confirmation,
            governance::now()? + 30,
            Instant::now() + Duration::from_secs(5),
            &mut log,
        );
        assert!(activation.is_err(), "stop granted dispatch authority");
        return Ok(());
    }

    for mode in ["queued", "renewal", "challenge"] {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::create_dir(root.join("supervisor"))?;
        let mut child = Command::new(std::env::current_exe()?)
            .args(["stop_during_direct_confirmation", "--quiet", "--nocapture"])
            .env(CHILD, mode)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        // Respond to the first real challenge without racing a timer or a worker.
        let mut output = io::BufReader::new(child.stdout.take().unwrap());
        let mut frames = output
            .by_ref()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(&line.ok()?).ok());
        let accepted = frames.next().context("no acceptance")?;
        assert_eq!(accepted["sequence"], 2);
        if mode == "challenge" {
            let status = frames.next().context("missing challenge")?;
            assert_eq!(status["schema"], "supervision.status/1");
            assert_eq!(status["round"], 1);
            assert_eq!(status["revision"], 9);
            writeln!(child.stdin.as_mut().unwrap(), "{}", stop(&status["owner"]))?;
        } else {
            let confirmation = &accepted["value"];
            let owner = &confirmation["owner"];
            let first = if mode == "renewal" {
                json!({"schema":"supervision.renew/1","owner":owner,
                    "revision":9,"round":1,"challenge":crate::id()})
            } else {
                confirmation.clone()
            };
            writeln!(child.stdin.take().unwrap(), "{first}\n{}", stop(owner))?;
        }
        let mut tail = String::new();
        output.read_to_string(&mut tail)?;
        assert!(child.wait()?.success(), "{tail}");
        if mode == "renewal" {
            continue;
        }

        // Reopen only after the supervisor exits. The accepted cursor stays at two.
        let guard = root.join("allocations");
        let mut prefix = Prefix {
            operation: op.clone(),
            sequence: 2,
            head: accepted["head"].as_str().unwrap().into(),
            delegated: false,
            suffix: None,
        };
        prefix.suffix = prefix.suffix(root, &guard)?;
        let suffix = prefix.suffix.as_ref().context("missing stop")?;
        assert_eq!((suffix.sequence, suffix.event.as_str()), (3, "stop"));
        assert!(prefix.verify(root, &guard)?);
        let backup = root.join("backup");
        prefix.backup(root, &guard, &backup)?;
        let mut expected = restriction.clone();
        expected["effect"] = json!("admission_closed");
        for dir in [root, backup.as_path()] {
            let mut file = File::open(dir.join("supervisor").join(format!("{op}.log")))?;
            let rows = journal::prefix(&mut file, &op, 3, &suffix.head, None)?;
            assert_eq!(rows[2]["data"]["restriction"], expected);
            assert_eq!(rows[2]["data"]["cessation"], "unconfirmed");
            assert!(rows.iter().all(|row| row["event"] != "dispatch_intent"));
        }
    }
    Ok(())
}

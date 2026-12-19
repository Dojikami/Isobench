//! A source owns exactly one sequence. Holes and explicit losses are different.
use super::*;
const MAX_SEQ: i64 = 4096;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Source {
    pub id: String,
    pub collector: String,
    pub clock: String,
    pub priority: String,
    pub run: Option<String>,
    pub resource: Option<String>,
    pub kinds: BTreeMap<String, Option<Format>>,
    pub accuracy_ns: String,
    pub capture: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) action: Option<String>,
    pub qualification: Option<Proof>,
    previous: Option<String>,
    break_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continues: Option<String>,
}
impl Source {
    pub fn validate(&self, db: &Connection, e: &str) -> Result<()> {
        ensure!(
            wire::id(&self.id)
                && wire::id(&self.clock)
                && wire::id(&self.collector)
                && matches!(self.priority.as_str(), "essential" | "optional")
                && self.resource.as_deref().is_none_or(wire::id)
                && !(self.resource.is_some() && self.run.is_some())
                && self.previous.is_some() == self.break_reason.is_some()
                && self.break_reason.as_deref().is_none_or(wire::id)
                && (1..=32).contains(&self.kinds.len()),
            "invalid source"
        );
        if let Some(field) = &self.capture {
            let unit = match field.as_str() {
                "elapsed_us" | "service_us" => "us",
                "completion_tokens" | "prompt_tokens" => "tokens",
                _ => bail!("unsupported capture field"),
            };
            ensure!(
                self.run.is_some()
                    && (self.action.as_deref() != Some("tool") || field == "service_us")
                    && self.collector == "local"
                    && self.clock == "sequence"
                    && self.accuracy_ns == "0"
                    && self.kinds.len() == 1
                    && self
                        .kinds
                        .get(field)
                        .and_then(Option::as_ref)
                        .is_some_and(|f| f.unit == unit && f.scale == 0),
                "invalid capture declaration"
            );
        } else {
            ensure!(
                integer(&self.accuracy_ns)? > 0 && self.clock != "sequence",
                "missing clock accuracy"
            );
        }
        if let Some(action) = &self.action {
            ensure!(
                matches!(action.as_str(), "inference" | "tool") && self.resource.is_none(),
                "invalid service action"
            );
        }
        if let Some(run) = &self.run {
            ensure!(
                db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM executions WHERE experiment=? AND id=?)",
                    params![e, run],
                    |r| r.get::<_, bool>(0)
                )?,
                "invalid run binding"
            );
        }
        if let Some(proof) = &self.qualification {
            proof.validate()?;
            ensure!(proof.issuer != self.collector, "self qualification");
        }
        if let Some(id) = &self.continues {
            let prior = source(db, e, id)?;
            ensure!(
                self.previous.is_none()
                    && self.resource.is_some()
                    && self.resource == prior.resource
                    && self.clock == prior.clock
                    && self.collector == prior.collector
                    && self.priority == prior.priority
                    && self.kinds == prior.kinds
                    && self.accuracy_ns == prior.accuracy_ns
                    && coverage(db, e, id)?["complete"] == true
                    && bounds(db, e, id)?.0 > 0,
                "incompatible observation window"
            );
        }
        for (kind, format) in &self.kinds {
            ensure!(wire::id(kind), "invalid observation kind");
            if let Some(format) = format {
                format.validate()?;
            }
        }
        Ok(())
    }
    pub fn register(&self, db: &Connection, e: &str) -> Result<Value> {
        if let Some(previous) = &self.previous {
            ensure!(db.execute("UPDATE observation_sources SET broken=1 WHERE experiment=? AND id=? AND broken=0 AND collector=?",
                params![e,previous,self.collector])?==1,"unknown or superseded source");
            // The successor cannot downgrade the obligation it interrupts.
            if source(db, e, previous)?.priority == "essential" {
                block(db, e)?;
            }
        }
        db.execute("INSERT INTO observation_sources(experiment,id,collector,previous,definition) VALUES(?,?,?,?,?)",
            params![e,self.id,self.collector,self.previous.as_ref().or(self.continues.as_ref()),serde_json::to_vec(self)?])?;
        Ok(json!({"source":self.id,"registration_sha":digest(self)?}))
    }
    pub fn public(&self) -> Result<Value> {
        let mut value = serde_json::to_value(self)?;
        if let Some(proof) = value["qualification"].as_object_mut() {
            proof.remove("evidence");
        }
        value["registration_sha"] = json!(digest(self)?);
        Ok(value)
    }
}
// Import just one approved numeric field from an existing supervisor capture.
// Method-reported observations remain evidence and have no trusted import path.
pub(super) fn capture(s: &Store, e: &str, src: &Source) -> Result<String> {
    let run = src.run.as_deref().context("capture run")?;
    let field = src.capture.as_ref().context("missing capture field")?;
    let r = s.load(run)?;
    crate::preservation::verify(s, &r)?;
    let manifest = crate::preservation::manifest(&r)?.context("missing capture")?;
    ensure!(manifest["experiment"] == e, "capture scope");
    let events = &r.submission().context("missing submission")?.0.events;
    let mut data = String::new();
    let mut selected = 0;
    for (i, ev) in events.iter().enumerate() {
        let pin = &manifest["observations"][i];
        ensure!(
            pin["scope"] == "supervisor" && pin["sha256"] == digest(ev)?,
            "untrusted capture"
        );
        let mut reading = &ev.data;
        let mut sequence = ev.seq;
        if let Some(wanted) = &src.action {
            // Direct generation uses the executor operation. In trajectories
            // only inference has a provider receipt nested inside the event.
            let action = match ev.data["schema"].as_str() {
                Some("chat.observation/1") => "inference",
                Some("agent.observation/1") if ev.data["action"] == "tool" => "tool",
                Some("agent.observation/1") if ev.data["action"] == "inference" => {
                    let nested = &ev.data["inference"];
                    ensure!(
                        nested["schema"] == "chat.observation/1"
                            && ["operation", "offer_sha", "parameters_sha"]
                                .iter()
                                .all(|k| nested[*k] == ev.data[*k])
                            && nested["elapsed_us"] == ev.data["service_us"],
                        "unbound inference capture"
                    );
                    if field != "service_us" {
                        reading = nested;
                    }
                    "inference"
                }
                _ => bail!("unsupported service capture"),
            };
            if action != wanted {
                continue;
            }
            // No artificial gaps for excluded operations. Pin the original
            // sequence and digest beside the new stream position.
            selected += 1;
            sequence = selected;
        }
        let amount = reading[field]
            .as_u64()
            .context("unavailable capture field")?;
        let mut row = json!({"schema":"observation/1","source":src.id,"seq":sequence.to_string(),
            "clock":"sequence","run":run,"operation":ev.data["operation"],"event":field,
            "value":amount.to_string(),"unit":src.kinds[field].as_ref().unwrap().unit,"capture_sha":pin["sha256"]});
        if src.action.is_some() {
            row["request"] = ev.data["parameters_sha"].clone();
            row["capture_seq"] = json!(ev.seq.to_string());
        }
        data.push_str(&serde_json::to_string(&row)?);
        data.push('\n');
    }
    ensure!(!data.is_empty(), "missing capture events");
    Ok(data)
}
pub(super) fn integer(s: &str) -> Result<i64> {
    let n = s.parse::<i64>()?;
    ensure!(n >= 0 && n.to_string() == s, "noncanonical integer");
    Ok(n)
}
fn seq(s: &str) -> Result<i64> {
    let n = integer(s)?;
    ensure!((1..=MAX_SEQ).contains(&n), "sequence outside source window");
    Ok(n)
}
pub(super) fn source(db: &Connection, e: &str, id: &str) -> Result<Source> {
    let bytes: Vec<u8> = db
        .query_row(
            "SELECT definition FROM observation_sources WHERE experiment=? AND id=?",
            params![e, id],
            |r| r.get(0),
        )
        .optional()?
        .context("unknown observation source")?;
    Ok(wire::decode(&bytes)?)
}
pub(super) fn owned(s: &Store, e: &str, id: &str) -> Result<Source> {
    let src = source(&s.db, e, id)?;
    ensure!(src.collector == s.history.actor(), "collector mismatch");
    Ok(src)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Event {
    schema: String,
    source: String,
    seq: String,
    clock: String,
    t_ns: Option<String>,
    capture_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capture_seq: Option<String>,
    event: String,
    run: Option<String>,
    operation: Option<String>,
    request: Option<String>,
    resource: Option<String>,
    unit: Option<String>,
    value: Option<String>,
}
pub(crate) fn portable_event(raw: &[u8], pin: &Value, registration: &Value) -> Result<()> {
    let ev: Event = wire::decode(raw)?;
    ensure!(
        ev.schema == "observation/1"
            && pin["sha"] == digest(&ev)?
            && pin["seq"] == ev.seq
            && registration["id"] == ev.source
            && registration["clock"] == ev.clock,
        "portable observation mismatch"
    );
    Ok(())
}
impl Event {
    fn validate(&self, db: &Connection, e: &str, src: &Source) -> Result<i64> {
        let n = seq(&self.seq)?;
        ensure!(
            self.capture_seq.is_some() == (src.capture.is_some() && src.action.is_some()),
            "unbound capture sequence"
        );
        if src.capture.is_some() {
            ensure!(
                self.t_ns.is_none() && self.capture_sha.as_deref().is_some_and(crate::catalog::sha),
                "unbound capture"
            );
        } else {
            ensure!(self.capture_sha.is_none(), "unbound capture");
            integer(self.t_ns.as_deref().context("missing timestamp")?)?;
        }
        ensure!(
            self.schema == "observation/1" && self.source == src.id && self.clock == src.clock,
            "observation binding mismatch"
        );
        match src
            .kinds
            .get(&self.event)
            .context("undeclared observation kind")?
        {
            Some(format) => {
                ensure!(self.unit.as_ref() == Some(&format.unit), "unit mismatch");
                format.parse(self.value.as_deref().context("missing value")?)?;
            }
            None => ensure!(
                self.value.is_none() && self.unit.is_none(),
                "unexpected value"
            ),
        }
        if let Some(resource) = &src.resource {
            ensure!(
                self.resource.as_ref() == Some(resource)
                    && self.operation.is_none()
                    && self.run.is_none()
                    && self.request.is_none(),
                "shared attribution requires a qualified method"
            );
        } else {
            let op = self.operation.as_deref().context("operation required")?;
            let run = self.run.as_deref().context("run required")?;
            ensure!(self.resource.is_none() && src.run.as_deref().is_none_or(|id|id==run)
                && db.query_row("SELECT EXISTS(SELECT 1 FROM operations o JOIN activities a ON a.id=o.activity
                    LEFT JOIN inference_details i ON i.operation=o.id
                    LEFT JOIN agent_details d ON d.operation=o.id
                    WHERE a.experiment=?1 AND o.id=?2 AND o.run=?3 AND
                    CASE ?5
                      WHEN 'inference' THEN i.operation IS NOT NULL AND ?4 IN (o.id,i.parameters_sha)
                      WHEN 'tool' THEN o.action='tool' AND ?4 IN (o.id,d.parameters_sha)
                      ELSE ?4 IS NULL OR ?4=o.request_sha OR ?4=o.id END)",
                    params![e,op,run,self.request,src.action],|r|r.get::<_,bool>(0))?,"operation binding mismatch");
        }
        Ok(n)
    }
}
struct Entry {
    n: i64,
    sha: String,
    offset: usize,
    length: usize,
    operation: Option<String>,
    state: &'static str,
}
pub(super) struct Delivery {
    source: String,
    artifact: String,
    bytes: usize,
    entries: Vec<Entry>,
    clock: String,
    ns: String,
    received: i64,
    elapsed: String,
    loss: Option<&'static str>,
}
fn bounds(db: &Connection, e: &str, id: &str) -> Result<(i64, Option<i64>, bool)> {
    Ok(db.query_row(
        "SELECT high,tail,broken FROM observation_sources WHERE experiment=? AND id=?",
        params![e, id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?)
}
pub(super) fn prepare(s: &Store, e: &str, src: &Source, data: &str) -> Result<Delivery> {
    let started = Instant::now();
    let (clock, ns) = reading();
    let received = governance::now()?;
    ensure!(
        !data.is_empty() && data.len() <= BATCH as usize,
        "invalid batch length"
    );
    let (mut high, tail, broken) = bounds(&s.db, e, &src.id)?;
    let mut entries = vec![];
    let mut seen = BTreeMap::new();
    let mut offset = 0;
    let mut verified = BTreeSet::new();
    let mut previous = s.db.prepare_cached(
        "SELECT sha,artifact FROM observations WHERE experiment=?1 AND source=?2 AND seq=?3
          ORDER BY (sha=?4) DESC LIMIT 1",
    )?;
    for record in data.split_inclusive('\n') {
        ensure!(
            entries.len() < 128 && record.len() <= 4096,
            "batch limit exceeded"
        );
        let line = record
            .strip_suffix('\n')
            .unwrap_or(record)
            .trim_end_matches('\r');
        let event: Event = wire::decode(line.as_bytes())?;
        ensure!(
            crate::preservation::permitted(line.as_bytes())
                && crate::preservation::permitted(&serde_json::to_vec(&event)?),
            "restricted observation"
        );
        let n = event.validate(&s.db, e, src)?;
        ensure!(tail.is_none_or(|end| n <= end), "past source closure");
        let sha = digest(&event)?;
        let prior = previous
            .query_row(params![e, src.id, n, sha], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .optional()?;
        if let Some((_, artifact)) = &prior
            && verified.insert(artifact.clone())
        {
            measurement_file(&s.root, artifact, None)?;
        }
        let gap=s.db.query_row("SELECT EXISTS(SELECT 1 FROM observation_gaps WHERE experiment=? AND source=? AND ? BETWEEN first AND last)",params![e,src.id,n],|r|r.get::<_,bool>(0))?;
        let batch = seen.entry(n).or_insert_with(BTreeSet::new);
        let state = if prior.as_ref().is_some_and(|(h, _)| h == &sha) || !batch.insert(sha.clone())
        {
            "duplicate"
        } else if prior.is_some() || batch.len() > 1 || gap {
            "conflict"
        } else if n <= tail.unwrap_or(high) {
            "delayed"
        } else {
            "accepted"
        };
        ensure!(!broken || state == "duplicate", "source continuity lost");
        high = high.max(n);
        entries.push(Entry {
            n,
            sha,
            offset,
            length: line.len(),
            operation: event.operation,
            state,
        });
        offset += record.len();
    }
    let artifact = hash(data.as_bytes());
    let mut loss = None;
    if entries.iter().any(|v| v.state != "duplicate") {
        let (free, reserve): (i64, i64) = s.db.query_row(
            "SELECT maximum-used,reserve FROM collection_profiles WHERE experiment=?",
            [e],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if free - (data.len() as i64)
            < if src.priority == "essential" {
                0
            } else {
                reserve
            }
        {
            loss = Some("storage_limit");
        } else if let Err(err) = measurement_file(&s.root, &artifact, Some(data.as_bytes())) {
            // Never turn substitution or an integrity failure into a storage gap.
            loss = match err
                .downcast_ref::<std::io::Error>()
                .map(std::io::Error::kind)
            {
                Some(std::io::ErrorKind::StorageFull) => Some("storage_full"),
                Some(
                    std::io::ErrorKind::ReadOnlyFilesystem | std::io::ErrorKind::QuotaExceeded,
                ) => Some("storage_unavailable"),
                _ => return Err(err),
            };
        }
        #[cfg(test)]
        crate::integrity::interrupt("after_observations");
    }
    Ok(Delivery {
        source: src.id.clone(),
        bytes: data.len(),
        artifact,
        entries,
        clock: clock.into(),
        ns,
        received,
        elapsed: started.elapsed().as_micros().to_string(),
        loss,
    })
}

impl Delivery {
    pub fn commit(self, db: &Connection, e: &str) -> Result<Value> {
        let src = &self.source;
        let priority = source(db, e, src)?.priority;
        let fresh = self.entries.iter().any(|v| v.state != "duplicate");
        if fresh && self.loss.is_none() {
            db.execute(
                "INSERT INTO observation_batches VALUES(?,?,?,?,?,?,?,?)",
                params![
                    e,
                    src,
                    self.artifact,
                    self.bytes as i64,
                    self.clock,
                    self.ns,
                    self.received,
                    self.elapsed
                ],
            )?;
            db.execute(
                "UPDATE collection_profiles SET used=used+? WHERE experiment=?",
                params![self.bytes as i64, e],
            )?;
        }
        let conflict = self.entries.iter().any(|v| v.state == "conflict");
        let mut delivered = vec![];
        let mut lost = BTreeSet::new();
        for entry in self.entries {
            let mut state = entry.state;
            if state != "duplicate" {
                if let Some(reason) = self.loss {
                    if state == "conflict" {
                        db.execute(
                            "UPDATE observation_sources SET broken=1 WHERE experiment=? AND id=?",
                            params![e, src],
                        )?;
                    } else if lost.insert(entry.n) {
                        insert_gap(db, e, src, entry.n, entry.n, reason, &priority)?;
                    }
                    state = "lost";
                } else {
                    db.execute(
                        "INSERT INTO observations VALUES(?,?,?,?,?,?,?,?,?)",
                        params![
                            e,
                            src,
                            entry.n,
                            entry.sha,
                            self.artifact,
                            entry.offset as i64,
                            entry.length as i64,
                            state,
                            entry.operation
                        ],
                    )?;
                }
            }
            delivered.push(json!({"seq":entry.n.to_string(),"status":state,"sha":entry.sha}));
        }
        if priority == "essential" && (self.loss.is_some() || conflict) {
            block(db, e)?;
        }
        let mut result = advance(db, e, src)?;
        result["records"] = json!(delivered);
        result["loss"] = json!(self.loss);
        result["batch_sha"] = json!(self.artifact);
        Ok(result)
    }
}

fn block(db: &Connection, e: &str) -> Result<()> {
    db.execute(
        "UPDATE collection_profiles SET blocked='essential_loss' WHERE experiment=?",
        [e],
    )?;
    Ok(())
}
fn insert_gap(
    db: &Connection,
    e: &str,
    id: &str,
    first: i64,
    last: i64,
    reason: &str,
    priority: &str,
) -> Result<()> {
    db.execute(
        "INSERT INTO observation_gaps VALUES(?,?,?,?,?,?)",
        params![e, id, first, last, reason, priority],
    )?;
    if priority == "essential" {
        block(db, e)?;
    }
    Ok(())
}
pub(super) fn gap(
    db: &Connection,
    e: &str,
    id: &str,
    first: &str,
    last: &str,
    reason: &str,
) -> Result<Value> {
    let (a, b) = (seq(first)?, seq(last)?);
    let (_, tail, broken) = bounds(db, e, id)?;
    ensure!(
        !broken && a <= b && tail.is_none_or(|n| b <= n) && wire::id(reason),
        "invalid gap"
    );
    ensure!(!db.query_row("SELECT EXISTS(SELECT 1 FROM observations WHERE experiment=?1 AND source=?2 AND seq BETWEEN ?3 AND ?4
        UNION ALL SELECT 1 FROM observation_gaps WHERE experiment=?1 AND source=?2 AND first<=?4 AND last>=?3)",
        params![e,id,a,b],|r|r.get::<_,bool>(0))?,"overlapping gap");
    insert_gap(db, e, id, a, b, reason, &source(db, e, id)?.priority)?;
    advance(db, e, id)
}
pub(super) fn close(db: &Connection, e: &str, id: &str, tail: &str) -> Result<Value> {
    let end = integer(tail)?;
    ensure!(
        end <= MAX_SEQ
            && db.execute(
                "UPDATE observation_sources SET tail=?1 WHERE experiment=?2 AND id=?3
        AND broken=0 AND high<=?1 AND (tail IS NULL OR tail=?1)",
                params![end, e, id]
            )? == 1,
        "invalid source closure"
    );
    advance(db, e, id)
}
fn advance(db: &Connection, e: &str, id: &str) -> Result<Value> {
    let v = coverage(db, e, id)?;
    db.execute(
        "UPDATE observation_sources SET through=?,high=? WHERE experiment=? AND id=?",
        params![v["through"].as_str(), v["high"].as_str(), e, id],
    )?;
    Ok(v)
}
pub(super) fn coverage(db: &Connection, e: &str, id: &str) -> Result<Value> {
    let (_, tail, broken) = bounds(db, e, id)?;
    let mut stmt=db.prepare_cached("SELECT seq,seq,NULL,NULL FROM observations WHERE experiment=?1 AND source=?2 AND disposition<>'conflict'
        UNION ALL SELECT first,last,reason,priority FROM observation_gaps WHERE experiment=?1 AND source=?2 ORDER BY 1")?;
    let mut rows = stmt.query(params![e, id])?;
    let mut gaps = vec![];
    let mut missing = vec![];
    let mut high = 0;
    let mut through = None;
    while let Some(row) = rows.next()? {
        let (first, last): (i64, i64) = (row.get(0)?, row.get(1)?);
        if first > high + 1 {
            through.get_or_insert(high);
            missing.push([(high + 1).to_string(), (first - 1).to_string()]);
        }
        if let Some(reason) = row.get::<_, Option<String>>(2)? {
            gaps.push(json!({"first":first.to_string(),"last":last.to_string(),"reason":reason,"priority":row.get::<_,String>(3)?}));
        }
        high = last;
    }
    if let Some(end) = tail
        && end > high
    {
        missing.push([(high + 1).to_string(), end.to_string()]);
    }
    let conflicts:i64=db.query_row("SELECT COUNT(*) FROM observations WHERE experiment=? AND source=? AND disposition='conflict'",
        params![e,id],|r|r.get(0))?;
    Ok(
        json!({"source":id,"through":through.unwrap_or(high).to_string(),"high":high.to_string(),
        "tail":tail.map(|x|x.to_string()),"missing":missing,"gaps":gaps,"broken":broken,"conflicts":conflicts,
        "complete":tail.is_some() && !broken && missing.is_empty() && gaps.is_empty() && conflicts==0}),
    )
}

// Rebuild every input from its protected bytes, never from a caller-supplied
// numeric summary. A specific index entry remains addressable after late arrivals.
pub(super) fn references(db: &Connection, e: &str, id: &str) -> Result<Vec<Value>> {
    let mut stmt=db.prepare("SELECT o.seq,o.sha,o.artifact,o.offset,o.length,o.disposition,b.clock,b.received_ns,b.received_at
        FROM observations o JOIN observation_batches b USING(experiment,source,artifact)
        WHERE o.experiment=? AND o.source=? ORDER BY o.seq,o.rowid LIMIT 4097")?;
    let mut rows = stmt.query(params![e, id])?;
    let mut refs = vec![];
    while let Some(r) = rows.next()? {
        ensure!(refs.len() < 4096, "metric input limit");
        refs.push(json!({"seq":r.get::<_,i64>(0)?.to_string(),"sha":r.get::<_,String>(1)?,
            "artifact":r.get::<_,String>(2)?,"offset":r.get::<_,i64>(3)?,"length":r.get::<_,i64>(4)?,
            "disposition":r.get::<_,String>(5)?,"receipt_clock":r.get::<_,String>(6)?,
            "receipt_ns":r.get::<_,String>(7)?,"received":r.get::<_,i64>(8)?}));
    }
    Ok(refs)
}
pub(super) fn events(s: &Store, e: &str, src: &Source, refs: &[Value]) -> Result<Vec<Value>> {
    let mut cache = BTreeMap::new();
    let mut events = vec![];
    let mut total = 0;
    for index in refs {
        let sha = index["artifact"].as_str().context("artifact")?;
        if !cache.contains_key(sha) {
            let data = measurement_file(&s.root, sha, None)?;
            total += data.len();
            ensure!(total <= 16 * 1024 * 1024, "metric byte limit");
            cache.insert(sha, data);
        }
        let offset = index["offset"].as_u64().context("offset")? as usize;
        let len = index["length"].as_u64().context("length")? as usize;
        let record = cache[sha]
            .get(offset..offset.checked_add(len).context("offset")?)
            .context("invalid record offset")?;
        let ev: Event = wire::decode(record)?;
        ensure!(
            index["sha"] == digest(&ev)? && index["seq"] == ev.seq,
            "observation index mismatch"
        );
        ev.validate(&s.db, e, src)?;
        events.push(serde_json::to_value(ev)?);
    }
    if src.capture.is_some() && !events.is_empty() {
        let expected = capture(s, e, src)?;
        let expected = expected
            .lines()
            .map(|line| {
                Ok(serde_json::to_value(wire::decode::<Event>(
                    line.as_bytes(),
                )?)?)
            })
            .collect::<Result<Vec<Value>>>()?;
        ensure!(expected == events, "capture changed");
    }
    Ok(events)
}

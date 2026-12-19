//! An immutable calculation pins its definition, data cut and attribution.
//! Replay reopens the referenced evidence without selecting newer observations.
use super::*;
use stream::integer;
mod operating;
pub(crate) use operating::{range, schedule};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Metric {
    name: String,
    revision: u32,
    output: Format,
    sources: Vec<String>,
    event: Option<String>,
    reduction: String,
    group: String,
    attribution: String,
    missing: String,
    timing: Option<Timing>,
    external: Option<Reducer>,
    pub work: Option<work::Rule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inference: Option<operating::Rule>,
    qualification: Proof,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Timing {
    start: String,
    end: String,
    observer: String,
    clock: String,
    time: String,
    max_error_ns: String,
    receipt_accuracy_ns: Option<String>,
    overlap: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reducer {
    revision: String,
    sha256: String,
}

fn code(profile: Option<&Path>, reducer: &Reducer) -> Result<Vec<u8>> {
    let code = evidence::bytes(profile.context("supply the approved reducer via --profile")?)?;
    ensure!(hash(&code) == reducer.sha256, "reducer substitution");
    supervision::inspect(&code, &reducer.revision)?;
    Ok(code)
}
impl Metric {
    pub fn validate(&self, s: &Store, e: &str, profile: Option<&Path>) -> Result<()> {
        self.qualification.validate()?;
        self.output.validate()?;
        ensure!(
            wire::id(&self.name)
                && self.revision > 0
                && matches!(self.missing.as_str(), "strict" | "available"),
            "invalid metric"
        );
        let op = self.reduction.as_str();
        ensure!(
            matches!(op, "work" | "inference") == self.work.is_some()
                && (op == "inference") == self.inference.is_some()
                && (op == "external") == self.external.is_some()
                && matches!(op, "rate" | "duration") == self.timing.is_some(),
            "inconsistent reduction"
        );
        if let Some(w) = &self.work {
            if let Some(rule) = &self.inference {
                w.validate()?;
                return rule.validate(s, e, self, w);
            }
            ensure!(
                self.sources.is_empty()
                    && self.event.is_none()
                    && self.group == "planned_run"
                    && self.attribution == "planned_task"
                    && self.missing == "strict"
                    && self.output.unit == "tasks",
                "invalid useful work metric"
            );
            return w.validate();
        }
        ensure!(
            matches!(
                op,
                "sum" | "mean" | "count" | "duration" | "rate" | "external"
            ) && (1..=8).contains(&self.sources.len())
                && self.sources.iter().collect::<BTreeSet<_>>().len() == self.sources.len(),
            "unsupported reduction"
        );
        let shared = self.attribution == "shared";
        ensure!(
            (shared && self.group == "resource" && self.timing.is_none())
                || (self.attribution == "operation"
                    && matches!(
                        self.group.as_str(),
                        "operation" | "actor" | "run" | "experiment" | "action"
                    )),
            "unsupported attribution"
        );
        let mut input = None;
        let mut meters = BTreeSet::new();
        for id in &self.sources {
            let src = stream::source(&s.db, e, id)?;
            ensure!(
                self.group != "action" || src.action.is_some(),
                "service action required"
            );
            ensure!(shared == src.resource.is_some(), "incompatible scope");
            if let Some(resource) = &src.resource {
                ensure!(meters.insert(resource.clone()), "ambiguous shared meter");
            }
            if let Some(t) = &self.timing {
                ensure!(
                    src.capture.is_none()
                        && self.sources.len() == 1
                        && t.start != t.end
                        && src.kinds.contains_key(&t.start)
                        && src.kinds.contains_key(&t.end)
                        && t.observer == src.collector
                        && t.clock == src.clock
                        && match (t.time.as_str(), &t.receipt_accuracy_ns) {
                            ("event", None) => true,
                            ("receipt", Some(error)) => integer(error)? > 0,
                            _ => false,
                        }
                        && integer(&t.max_error_ns)? > 0
                        && matches!(t.overlap.as_str(), "merge" | "sum"),
                    "invalid time boundaries"
                );
            }
            if op == "duration" {
                ensure!(
                    self.event.is_none() && matches!(self.output.unit.as_str(), "ns" | "ms" | "s"),
                    "invalid duration"
                );
            } else {
                let kind = self.event.as_ref().context("missing metric event")?;
                let format = src.kinds.get(kind).context("unsupported metric event")?;
                if op == "count" {
                    ensure!(self.output.unit == "events", "invalid count unit");
                } else {
                    let format = format.as_ref().context("numeric input required")?;
                    ensure!(
                        input.as_ref().is_none_or(|f| f == format),
                        "incompatible input formats"
                    );
                    if op == "rate" {
                        ensure!(
                            self.output.unit == format!("{}_per_s", format.unit),
                            "invalid rate unit"
                        );
                    } else if op != "external" {
                        ensure!(self.output.unit == format.unit, "incompatible units");
                    }
                    input = Some(format.clone());
                }
            }
        }
        if let Some(r) = &self.external {
            ensure!(
                wire::id(&r.revision) && crate::catalog::sha(&r.sha256),
                "invalid reducer pin"
            );
            code(profile, r)?;
        }
        Ok(())
    }
    pub fn register(&self, db: &Connection, e: &str) -> Result<Value> {
        let sha = digest(self)?;
        ensure!(
            db.execute(
                "INSERT INTO metrics SELECT ?1,?2,?3,?4,?5 WHERE
            ?3=1+(SELECT coalesce(max(revision),0) FROM metrics WHERE experiment=?1 AND name=?2)",
                params![e, self.name, self.revision, sha, serde_json::to_vec(self)?]
            )? == 1,
            "stale metric revision"
        );
        Ok(json!({"name":self.name,"revision":self.revision,"definition_sha":sha}))
    }
}

pub(super) fn load(db: &Connection, e: &str, name: &str, revision: u32) -> Result<Metric> {
    let (sha, bytes): (String, Vec<u8>) = db.query_row(
        "SELECT sha,definition FROM metrics WHERE experiment=? AND name=? AND revision=?",
        params![e, name, revision],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    ensure!(hash(&bytes) == sha, "metric digest mismatch");
    Ok(wire::decode(&bytes)?)
}
pub(super) struct Calculation {
    metric: Metric,
    inputs: String,
    artifact: String,
    links: super::super::analysis::Links,
}
impl Calculation {
    pub fn commit(self, db: &Connection, e: &str) -> Result<Value> {
        self.metric.qualification.validate()?;
        let id = id();
        db.execute(
            "INSERT INTO measurements VALUES(?,?,?,?,?,?)",
            params![
                id,
                e,
                self.metric.name,
                self.metric.revision,
                self.inputs,
                self.artifact
            ],
        )?;
        for source in &self.metric.sources {
            db.execute(
                "INSERT INTO measurement_sources VALUES(?,?,?)",
                params![id, e, source],
            )?;
        }
        self.links.index(db, &id)?;
        Ok(json!({"measurement":id,"artifact":self.artifact,"inputs":self.inputs}))
    }
}

pub(super) fn compute(
    s: &Store,
    e: &ExperimentId,
    m: Metric,
    profile: Option<&Path>,
) -> Result<Calculation> {
    m.qualification.validate()?;
    let key = e.as_str();
    let mut sources = vec![];
    for id in &m.sources {
        let src = stream::source(&s.db, key, id)?;
        sources.push(
            json!({"registration":src.public()?,"coverage":stream::coverage(&s.db,key,id)?,
            "records":stream::references(&s.db,key,id)?}),
        );
    }
    let at = governance::now()?;
    let mut data = if let Some(w) = &m.work
        && m.inference.is_none()
    {
        work::snapshot(s, e, w, at, false)?
    } else {
        // Resolve identities from the controller, never from the collector.
        let rows = |sql| query::rows(&s.db, sql, key);
        json!({
            "sources":sources,
            "operations":rows("SELECT o.id,o.run,o.actor,o.action,o.state,o.activity,o.assignment,o.request_sha,
                 d.parent,d.seq FROM operations o JOIN activities a ON a.id=o.activity LEFT JOIN agent_details d ON d.operation=o.id
                 WHERE a.experiment=? ORDER BY o.rowid")?,
            "tasks":rows("SELECT t.* FROM operation_tasks t JOIN executions x ON x.id=t.run WHERE x.experiment=? ORDER BY t.rowid")?,
            "resources":rows("SELECT r.operation,r.kind,r.resource,r.position FROM reservations r JOIN operations o ON o.id=r.operation
                JOIN activities a ON a.id=o.activity WHERE a.experiment=? ORDER BY r.rowid")?,
            "dependencies":rows("SELECT activity,predecessor FROM dependencies WHERE experiment=? ORDER BY rowid")?,
            "accounting":rows("SELECT c.operation,c.unit,c.part,c.verified,CASE WHEN c.final IS NULL THEN c.maximum-c.verified ELSE 0 END AS unresolved
                FROM charges c JOIN operations o ON o.id=c.operation JOIN activities a ON a.id=o.activity WHERE a.experiment=? ORDER BY c.rowid")?
        })
    };
    if let Some(rule) = &m.inference {
        rule.snapshot(s, e, &m, at, &mut data)?;
    }
    let collection = query::rows(
        &s.db,
        "SELECT * FROM collection_profiles WHERE experiment=?",
        key,
    )?
    .pop();
    let input = json!({"experiment":key,"collection":collection,"name":m.name,"revision":m.revision,"definition_sha":digest(&m)?,
        "cutoff":s.history.status(),"computed_at":at,"controller":crate::build()?,"data":data});
    let inputs = digest(&input)?;
    let output = reduce(s, e, &m, &input, profile)?;
    let links = super::super::analysis::Links::from_input(&s.db, &input)?;
    // Share the exact selected facts, never the cut, definition or decision.
    // The logical input digest still covers the fully expanded value.
    let mut metadata = input;
    let data = metadata.as_object_mut().unwrap().remove("data").unwrap();
    let bytes = commands::canonical(&data)?;
    let data_sha = hash(&bytes);
    measurement_file(&s.root, &data_sha, Some(&bytes))?;
    let bytes = commands::canonical(&json!({"schema":"measurement/2","input":metadata,
        "data_sha":data_sha,"output":output}))?;
    let artifact = hash(&bytes);
    measurement_file(&s.root, &artifact, Some(&bytes))?;
    Ok(Calculation {
        metric: m,
        inputs,
        artifact,
        links,
    })
}

enum Purpose<'a> {
    Integrity,
    Read,
    Replay(Option<&'a Path>),
}

/// Recovery already requires installation backup, integrity and scoped
/// read/export authority. Verify every reference without returning the cut.
pub(crate) fn verify(s: &Store, e: &ExperimentId, id: &str) -> Result<()> {
    inspect(s, e, id, Purpose::Integrity).map(drop)
}

pub(crate) fn read(
    s: &Store,
    e: &ExperimentId,
    id: &str,
    replay: bool,
    profile: Option<&Path>,
) -> Result<Value> {
    let purpose = if replay {
        Purpose::Replay(profile)
    } else {
        Purpose::Read
    };
    inspect(s, e, id, purpose)
}

fn inspect(s: &Store, e: &ExperimentId, id: &str, purpose: Purpose<'_>) -> Result<Value> {
    let (name, rev, inputs, artifact): (String, u32, String, String) = s.db.query_row(
        "SELECT name,revision,inputs,artifact FROM measurements WHERE id=? AND experiment=?",
        params![id, e.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let m = load(&s.db, e.as_str(), &name, rev)?;
    if m.work.is_some() && !matches!(purpose, Purpose::Integrity) {
        s.permit("evaluate", e.as_str())?;
    }
    if matches!(purpose, Purpose::Replay(_)) {
        s.permit("administer", e.as_str())?;
    }
    let mut result = super::expand(&measurement_file(&s.root, &artifact, None)?, |sha| {
        measurement_file(&s.root, sha, None)
    })?;
    let input = &result["input"];
    ensure!(
        digest(input)? == inputs
            && input["definition_sha"] == digest(&m)?
            && input["data"]["reports"].is_object() == m.work.is_some()
            && input["experiment"] == e.as_str(),
        "measurement binding mismatch"
    );
    if let Purpose::Replay(profile) = purpose {
        ensure!(
            reduce(s, e, &m, input, profile)? == result["output"],
            "reduction changed"
        );
    } else if m.inference.is_some() {
        operating::verify(s, e, &input["data"])?;
        for src in array(&input["data"]["sources"])? {
            records(s, e.as_str(), src)?;
        }
    } else if m.work.is_some() {
        work::verify(s, e, &input["data"])?;
    } else {
        for src in array(&input["data"]["sources"])? {
            records(s, e.as_str(), src)?;
        }
    }
    // New contradictions and delayed evidence affect new selections only.
    let mut changed = vec![];
    if m.work.is_none() || m.inference.is_some() {
        for item in array(&input["data"]["sources"])? {
            let source = text(&item["registration"]["id"])?;
            if stream::coverage(&s.db, e.as_str(), source)? != item["coverage"] {
                changed.push(source.to_owned());
            }
        }
    }
    result["coverage_changed_since_cutoff"] = json!(changed);
    result["artifact"] = json!(artifact);
    result["replayed"] = json!(matches!(purpose, Purpose::Replay(_)));
    Ok(result)
}
fn array(v: &Value) -> Result<&[Value]> {
    Ok(v.as_array().context("missing measurement data")?)
}
fn text(v: &Value) -> Result<&str> {
    v.as_str().context("missing measurement reference")
}
fn records(s: &Store, e: &str, v: &Value) -> Result<(Source, Vec<Value>)> {
    let src = stream::source(&s.db, e, text(&v["registration"]["id"])?)?;
    ensure!(
        v["registration"] == src.public()?,
        "source binding mismatch"
    );
    let events = stream::events(s, e, &src, array(&v["records"])?)?;
    Ok((src, events))
}

#[derive(Default)]
struct Sample {
    value: Option<i128>,
    start: Option<i64>,
    end: Option<i64>,
    keys: Vec<Value>,
}
fn reduce(
    s: &Store,
    e: &ExperimentId,
    m: &Metric,
    input: &Value,
    profile: Option<&Path>,
) -> Result<Value> {
    let data = &input["data"];
    if let Some(rule) = &m.inference {
        return rule.reduce(s, e, m, input);
    }
    if let Some(w) = &m.work {
        work::verify(s, e, data)?;
        return work::reduce(data, w, &m.output);
    }
    let mut groups: BTreeMap<String, BTreeMap<String, Sample>> = BTreeMap::new();
    let mut invalid = BTreeSet::new();
    let mut unsupported = BTreeSet::new();
    let mut incomplete = false;
    let mut clocks = BTreeSet::new();
    let mut input_format = None;
    let ops = array(&data["operations"])?
        .iter()
        .map(|op| Ok((text(&op["id"])?, op)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    for stream in array(&data["sources"])? {
        let (src, events) = records(s, e.as_str(), stream)?;
        let coverage = &stream["coverage"];
        if coverage["broken"] == true {
            invalid.insert("continuity_lost");
        }
        if coverage["conflicts"] != 0 {
            invalid.insert("source_conflict");
        }
        if coverage["complete"] != true {
            incomplete = true;
        }
        if src.qualification.is_none() {
            unsupported.insert("unqualified_source");
        }
        if let Some(t) = &m.timing
            && integer(t.receipt_accuracy_ns.as_deref().unwrap_or(&src.accuracy_ns))?
                > integer(&t.max_error_ns)?
        {
            unsupported.insert("clock_accuracy");
        }
        let mut previous = 0;
        for (ev, index) in events.iter().zip(array(&stream["records"])?) {
            if index["disposition"] == "conflict" {
                continue;
            }
            if !src
                .qualification
                .as_ref()
                .is_some_and(|q| index["received"].as_i64().is_some_and(|r| r < q.expires))
            {
                unsupported.insert("source_outside_qualification");
            }
            let kind = text(&ev["event"])?;
            let at = if src.capture.is_some() {
                0
            } else {
                integer(text(&ev["t_ns"])?)?
            };
            if let Some(t) = &m.timing
                && t.time == "event"
                && at < previous
            {
                invalid.insert("clock_regressed");
            }
            previous = at;
            let value = m.event.as_deref() == Some(kind);
            if !value
                && !m
                    .timing
                    .as_ref()
                    .is_some_and(|t| t.start == kind || t.end == kind)
            {
                continue;
            }
            let (group, key) = if let Some(resource) = &src.resource {
                (resource.clone(), format!("{}:{at}", src.clock))
            } else {
                let id = text(&ev["operation"])?;
                let op = ops.get(id).context("operation missing from measurement")?;
                if op["actor"] == src.collector && src.capture.is_none() {
                    unsupported.insert("self_report");
                }
                let group = match m.group.as_str() {
                    "action" => src.action.as_deref().context("service action required")?,
                    "experiment" => e.as_str(),
                    "operation" => id,
                    "actor" => text(&op["actor"])?,
                    "run" => text(&op["run"])?,
                    _ => bail!("bad grouping"),
                };
                (group.to_owned(), id.to_owned())
            };
            let sample = groups.entry(group).or_default().entry(key).or_default();
            sample.keys.push(json!([src.id, ev["seq"]]));
            if value {
                let amount = if m.reduction == "count" {
                    1
                } else {
                    let f = src.kinds[kind].as_ref().context("missing format")?;
                    input_format = Some(f.clone());
                    f.parse(text(&ev["value"])?)?
                };
                if sample.value.replace(amount).is_some_and(|n| n != amount) {
                    invalid.insert("conflicting_reports");
                }
            }
            if let Some(t) = &m.timing {
                let when = if t.time == "event" {
                    clocks.insert(src.clock.clone());
                    at
                } else {
                    clocks.insert(text(&index["receipt_clock"])?.to_string());
                    integer(text(&index["receipt_ns"])?)?
                };
                if t.start == kind && sample.start.replace(when).is_some() {
                    invalid.insert("ambiguous_start");
                }
                if t.end == kind && sample.end.replace(when).is_some() {
                    invalid.insert("ambiguous_end");
                }
            }
        }
    }
    if clocks.len() > 1 {
        invalid.insert("clock_changed");
    }
    let mut output = json!({"format":m.output,"clock_ids":clocks,"attribution":m.attribution,"units_seen":groups.values().map(BTreeMap::len).sum::<usize>(),
        "invalid":invalid,"unsupported":unsupported,"incomplete":incomplete,"groups":[]});
    if !invalid.is_empty() {
        output["status"] = json!("invalid");
        return Ok(output);
    }
    if !unsupported.is_empty() {
        output["status"] = json!("unsupported");
        return Ok(output);
    }
    ensure!(
        m.external.is_none() || groups.len() <= 16,
        "reducer group limit"
    );
    let mut rows = vec![];
    let mut unavailable = groups.is_empty();
    let mut estimated = incomplete;
    for (key, samples) in groups {
        let mut intervals = vec![];
        let mut values = vec![];
        let mut missing = vec![];
        let mut keys = vec![];
        let mut broken = false;
        for (id, sample) in samples {
            keys.extend(sample.keys);
            if m.timing.is_some() {
                let (Some(start), Some(end)) = (sample.start, sample.end) else {
                    missing.push(id);
                    continue;
                };
                if end <= start {
                    broken = true;
                    continue;
                }
                if m.event.is_some() && sample.value.is_none() {
                    missing.push(id);
                    continue;
                }
                intervals.push((start, end));
            }
            if let Some(v) = sample.value {
                values.push(v);
            }
        }
        intervals.sort_unstable();
        let mut duration = 0i128;
        let mut until = 0;
        for (start, end) in &intervals {
            let from = if m.timing.as_ref().is_some_and(|t| t.overlap == "merge") {
                until.max(*start)
            } else {
                *start
            };
            duration += i128::from((end - from).max(0));
            until = until.max(*end);
        }
        let partial = incomplete || !missing.is_empty();
        let mut row = json!({"group":key,"observations":keys,"missing":missing,"samples":values.len(),
            "intervals_ns":intervals.iter().map(|(a,b)|[a.to_string(),b.to_string()]).collect::<Vec<_>>(),"elapsed_ns":duration.to_string()});
        if broken {
            output["status"] = json!("invalid");
            output["invalid"] = json!(["nonpositive_interval"]);
            return Ok(output);
        }
        if (partial && (m.missing == "strict" || m.timing.is_some()))
            || (m.event.is_some() && values.is_empty())
            || (m.timing.is_some() && duration == 0)
        {
            row["status"] = json!("missing");
            unavailable = true;
        } else {
            let f = input_format.as_ref().map_or(1, Format::factor);
            let sum: i128 = values.iter().sum();
            let value = match m.reduction.as_str() {
                "sum" | "count" => m.output.divide(sum, f)?,
                "mean" => m.output.divide(sum, f * values.len() as i128)?,
                "duration" => m.output.divide(
                    duration,
                    match m.output.unit.as_str() {
                        "ns" => 1,
                        "ms" => 1_000_000,
                        _ => 1_000_000_000,
                    },
                )?,
                "rate" => m.output.divide(
                    sum.checked_mul(1_000_000_000).context("rate overflow")?,
                    f.checked_mul(duration).context("duration overflow")?,
                )?,
                "external" => external(
                    m,
                    profile,
                    &values,
                    input_format.as_ref().context("missing input format")?,
                    &key,
                    input,
                )?,
                _ => bail!("unknown reduction"),
            };
            estimated |= partial;
            row["value"] = json!(value);
            row["status"] = json!(if partial { "estimated" } else { "measured" });
        }
        rows.push(row);
    }
    output["groups"] = json!(rows);
    output["status"] = json!(if unavailable {
        "missing"
    } else if estimated {
        "estimated"
    } else {
        "measured"
    });
    Ok(output)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    schema: String,
    input_sha: String,
    revision: String,
    unit: String,
    value: String,
}
fn external(
    m: &Metric,
    profile: Option<&Path>,
    values: &[i128],
    format: &Format,
    group: &str,
    input: &Value,
) -> Result<String> {
    let reducer = m.external.as_ref().context("missing reducer")?;
    let code = code(profile, reducer)?;
    let body = json!({"input":format,"output":m.output,"values":values.iter().map(i128::to_string).collect::<Vec<_>>(),
        "revision":reducer.revision,"selection":digest(&(digest(input)?,group))?});
    let sha = digest(&body)?;
    let request = json!({"schema":"reduction/1","body":body,"input_sha":sha});
    let bytes = supervision::reduce(&code, &serde_json::to_vec(&request)?)?;
    ensure!(bytes.len() <= 4096, "oversized reduction");
    let reply: Reply = wire::decode(&bytes)?;
    ensure!(
        reply.schema == "reduction-result/1"
            && reply.input_sha == sha
            && reply.revision == reducer.revision
            && reply.unit == m.output.unit,
        "wrong reduction binding"
    );
    m.output.parse(&reply.value)?;
    Ok(reply.value)
}

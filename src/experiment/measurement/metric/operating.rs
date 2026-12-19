//! Inference qualifications are experiment-wide cuts. A coordinate is one
//! exact offered shape. Neither a neighbouring point nor a retry can fill it.
use super::*;
mod hardware;
use crate::experiment::{analysis, execution};

const CURRENT: &str = "operating-range/2";

fn limitations(s: &Store, e: &ExperimentId, data: &Value) -> Result<BTreeSet<&'static str>> {
    analysis::work_limitations(
        &s.db,
        e.as_str(),
        data,
        data["points"][0]["load"]["eligibility"] == "independent",
    )
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Rule {
    preview_sha: String,
    clock: String,
    adapter_accuracy_ns: String,
    max_error_ns: String,
    max_sample_gap_ns: String,
    provider_phases: bool,
}

fn points(s: &Store, e: &ExperimentId) -> Result<Vec<Value>> {
    let d = execution::frozen(&s.db, e)?;
    let mut points = vec![];
    for (c, n) in d.coordinates() {
        if n == 1 {
            let selected = d.clone().at(c, n)?;
            points.push(
                selected
                    .selection
                    .as_ref()
                    .context("missing load profile")?
                    .configuration(&selected)?,
            );
        }
    }
    ensure!(!points.is_empty(), "empty load");
    Ok(points)
}

pub(crate) fn schedule(s: &Store, e: &ExperimentId) -> Result<Value> {
    let mut plans = points(s, e)?;
    for point in &mut plans {
        let load = &point["load"];
        *point = json!({"combination":point["combination"],"configuration":point["configuration"],
            "repetitions":point["repetitions"],"max_tokens":point["request"]["max_tokens"],"profile":point["profile"],
            "pattern":load["pattern"],"concurrency":load["concurrency"],
            "context_tokens":load["context_tokens"],"resource":load["resource"]});
    }
    let preview: String = s.db.query_row(
        "SELECT preview FROM plans WHERE experiment=? AND revision=1",
        [e.as_str()],
        |r| r.get(0),
    )?;
    Ok(json!({"schema":"schedule/1","experiment":e.as_str(),"preview_sha":preview,"points":plans}))
}

pub(crate) fn range(
    s: &Store,
    e: &ExperimentId,
    id: &str,
    configuration: &str,
    context_tokens: u32,
    max_tokens: u32,
    concurrency: u32,
) -> Result<Value> {
    let result = super::read(s, e, id, true, None)?;
    let output = &result["output"];
    let data = &result["input"]["data"];
    let now = governance::now()?;
    ensure!(
        output["schema"] == CURRENT
            && array(&result["coverage_changed_since_cutoff"])?.is_empty()
            && limitations(s, e, data)?.is_empty()
            && result["input"]["computed_at"]
                .as_i64()
                .is_some_and(|t| t <= now)
            && output["expires"].as_i64().is_some_and(|t| now < t),
        "stale or unavailable operating range"
    );
    // Replay verifies the pinned proof. Only current use also requires that
    // each proof contributing to this independent cut is still the latest.
    if data["points"][0]["load"]["eligibility"] == "independent" {
        let mut newer = s.db.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM evaluation_qualifications WHERE evaluation=? AND revision>?)",
        )?;
        for row in array(&data["results"])? {
            if let Some(revision) = row["qualification"]["revision"].as_i64() {
                let superseded: bool =
                    newer.query_row(params![text(&row["evaluation"])?, revision], |r| r.get(0))?;
                ensure!(
                    !superseded,
                    "stale or unavailable operating range: qualification_changed"
                );
            }
        }
    }
    let point = array(&output["points"])?
        .iter()
        .find(|p| {
            p["configuration"] == configuration
                && p["context_tokens"] == context_tokens
                && p["max_tokens"] == max_tokens
                && p["concurrency"] == concurrency
                && p["status"] == "qualified"
        })
        .context("outside qualified operating range")?;
    Ok(
        json!({"measurement":id,"cutoff":result["input"]["cutoff"],"point":point,
        "expires":output["expires"],"scope":"historical_observations_only"}),
    )
}

// Only the controller-bound direct path can supply a streamed request.
// The original manifest and normalized delta sequence remain independently checkable.
fn capture(s: &Store, run: &Value) -> Result<Value> {
    if !run["manifest_sha"].is_string() {
        return Ok(Value::Null);
    }
    let r = s.load(text(&run["run"])?)?;
    crate::preservation::verify(s, &r)?;
    let manifest = crate::preservation::manifest(&r)?.context("missing publication")?;
    let events = &r.submission().context("missing submission")?.0.events;
    let [event] = events.as_slice() else {
        bail!("ambiguous direct request")
    };
    let obs = &event.data;
    let pin = &manifest["observations"][0];
    ensure!(
        pin["scope"] == "supervisor"
            && pin["sha256"] == digest(event)?
            && event.seq == 1
            && obs["schema"] == "chat.observation/1"
            && obs["stream"]["schema"] == "chat.stream/1",
        "untrusted stream"
    );
    Ok(json!({"event_sha":pin["sha256"],"observation":obs}))
}

pub(super) fn verify(s: &Store, e: &ExperimentId, data: &Value) -> Result<()> {
    work::verify(s, e, data)?;
    ensure!(
        data["points"] == json!(points(s, e)?),
        "changed load binding"
    );
    for run in array(&data["runs"])? {
        ensure!(
            run["capture"] == capture(s, run)?,
            "changed inference capture"
        );
    }
    Ok(())
}

impl Rule {
    pub(super) fn validate(&self, s: &Store, key: &str, m: &Metric, w: &work::Rule) -> Result<()> {
        let e = ExperimentId::try_from(key.to_owned()).map_err(anyhow::Error::msg)?;
        let d = execution::frozen(&s.db, &e)?;
        let selection = d.selection.as_ref().context("missing profile")?;
        let load = selection.load()?.context("missing load")?;
        ensure!(
            m.sources.len() <= 8
                && m.sources.iter().collect::<BTreeSet<_>>().len() == m.sources.len()
                && m.event.is_none()
                && m.group == "configuration"
                && m.attribution == "shared"
                && m.output.unit == "tokens_per_s"
                && m.missing == "strict"
                && w.matches_load(load)
                && self.preview_sha == selection.summary()["preview_sha"]
                && wire::id(&self.clock)
                && integer(&self.adapter_accuracy_ns)? > 0
                && integer(&self.max_error_ns)? > 0
                && integer(&self.max_sample_gap_ns)? > 0,
            "invalid inference metric"
        );
        for id in &m.sources {
            let source = stream::source(&s.db, key, id)?;
            ensure!(
                source.priority == "essential",
                "essential hardware source required"
            );
            ensure!(
                source.resource.as_ref() == Some(&load.resource)
                    && source
                        .kinds
                        .get("occupied_bytes")
                        .and_then(Option::as_ref)
                        .is_some_and(|f| f.unit == "bytes" && f.scale == 0),
                "wrong hardware scope"
            );
        }
        Ok(())
    }
    pub(super) fn snapshot(
        &self,
        s: &Store,
        e: &ExperimentId,
        m: &Metric,
        at: i64,
        data: &mut Value,
    ) -> Result<()> {
        let mut quality = work::snapshot(
            s,
            e,
            m.work.as_ref().context("missing quality rule")?,
            at,
            true,
        )?;
        for run in quality["runs"].as_array_mut().context("runs")? {
            run["capture"] = capture(s, run)?;
        }
        data["operation_tasks"] = data["tasks"].take();
        data.as_object_mut()
            .unwrap()
            .append(quality.as_object_mut().unwrap());
        data["points"] = json!(points(s, e)?);
        // Preserve the selection decision at this cutoff, including known
        // defects on methods used elsewhere, without recording their origin.
        data["operating_rule"] = json!(CURRENT);
        data["qualification_gaps"] = json!(limitations(s, e, data)?);
        data["calls"]=json!(query::rows(&s.db,"SELECT i.*,o.run,o.actor,a.configuration
            FROM inference_calls i JOIN operations o ON i.operation=o.id JOIN admissions a ON a.operation=o.id
            WHERE i.experiment=? ORDER BY i.ordinal",e.as_str())?);
        Ok(())
    }

    fn phase(&self, stream: &Value, kind: &str, format: &Format) -> Result<Value> {
        let p = &stream[kind];
        if !p.is_object() || !self.provider_phases {
            return Ok(
                json!({"status":"unsupported","reason":if p.is_object(){"unqualified_counter"}else{"counter_unavailable"}}),
            );
        }
        let t = integer(text(&p["duration_ns"])?)?;
        let n = p["tokens"].as_u64().context("missing phase count")?;
        let step = p["resolution_ns"].as_i64().context("missing resolution")?;
        if t <= step || step > integer(&self.max_error_ns)? || n == 0 {
            return Ok(json!({"status":"unsupported","reason":"phase_resolution"}));
        }
        Ok(
            json!({"status":"measured","source":"provider","duration_ns":p["duration_ns"],
            "tokens":n,"resolution_ns":step,"tokens_per_s":format.divide(i128::from(n)*1_000_000_000,i128::from(t))?}),
        )
    }

    pub(super) fn reduce(
        &self,
        s: &Store,
        e: &ExperimentId,
        m: &Metric,
        input: &Value,
    ) -> Result<Value> {
        let data = &input["data"];
        verify(s, e, data)?;
        let current = match data.get("operating_rule") {
            None => false, // M18 cuts predate freshness and dispatch accounting.
            Some(v) if v == CURRENT => true,
            _ => bail!("unknown operating rule"),
        };
        let mut shared_gaps = BTreeSet::new();
        if current {
            for gap in array(&data["qualification_gaps"])? {
                shared_gaps.insert(text(gap)?);
            }
            // A load varies request limits within a single deployment.
            let discovery: BTreeSet<_> = array(&data["runs"])?
                .iter()
                .filter_map(|r| r["capture"]["observation"]["stream"]["models_sha"].as_str())
                .collect();
            if discovery.len() > 1 {
                shared_gaps.insert("discovery_changed");
            }
        }
        let format = Format {
            unit: "tasks".into(),
            precision: 18,
            scale: 0,
            rounding: decimal::Rounding::Exact,
        };
        let quality = work::reduce(data, m.work.as_ref().context("missing work")?, &format)?;
        let mut expires = m.qualification.expires;
        if current {
            for report in data["reports"]
                .as_object()
                .context("missing reports")?
                .values()
            {
                if report["qualification"] == "operator_evidence" {
                    expires = expires.min(
                        report["approval_expires"]
                            .as_i64()
                            .context("missing approval expiry")?,
                    );
                }
            }
        }
        for point in array(&data["points"])? {
            if let Some(t) = point["controls_expire"].as_i64() {
                expires = expires.min(t);
            }
        }
        if data["points"][0]["load"]["eligibility"] == "independent" {
            for row in array(&data["results"])? {
                if let Some(t) = row["qualification"]["expires"].as_i64() {
                    expires = expires.min(t);
                }
            }
        }
        let meter = hardware::read(s, e, input, self, expires)?;
        let error = integer(&self.adapter_accuracy_ns)?;
        let uncertainty = error.saturating_mul(2);
        let mut results = vec![];
        for point in array(&data["points"])? {
            let load = &point["load"];
            let mut gaps = shared_gaps.clone();
            let mut limits = BTreeSet::new();
            let mut requests = vec![];
            let mut intervals = vec![];
            let mut successes = 0usize;
            let mut attempts = 0usize;
            let mut dispatched = 0usize;
            let mut prevented = 0usize;
            let mut passes = 0usize;
            let mut prompt = BTreeSet::new();
            let mut completion = BTreeSet::new();
            let mut providers = BTreeSet::new();
            let mut discovery = BTreeSet::new();
            let mut peak = 0;
            let mut first_max = 0;
            let mut elapsed_max = 0;
            let runs = array(&data["runs"])?
                .iter()
                .filter(|r| r["combination"] == point["combination"]);
            for run in runs {
                let call = array(&data["calls"])?
                    .iter()
                    .find(|c| c["run"] == run["run"]);
                let mut request = json!({"run":run["run"],"planned":run["planned"],"repetition":run["repetition"],
                    "status":"missing","first_token_ns":null,"end_to_end_ns":null});
                if !run["predecessor"].is_null() {
                    gaps.insert("retry_changed_load");
                }
                let passed = array(&quality["groups"])?
                    .iter()
                    .any(|g| g["planned"] == run["planned"] && g["count"] == "1")
                    && (!current
                        || array(&data["results"])?.iter().any(|r| {
                            r["run"] == run["run"]
                                && r["applicable"] == true
                                && r["eligible"] == true
                                && r["verdict"] == "pass"
                        }));
                if !passed {
                    gaps.insert("quality_not_established");
                }
                request["quality_pass"] = json!(passed);
                passes += usize::from(passed);
                if current {
                    // Only a verified response proves dispatch. A reservation
                    // or an activation without settlement remains uncertain.
                    request["dispatch"] = json!(match call {
                        None => "no_offer",
                        Some(c)
                            if c["allocation"] == "consumed" && c["response_sha"].is_string() =>
                        {
                            dispatched += 1;
                            "confirmed"
                        }
                        Some(c) if c["allocation"] == "returned" => {
                            prevented += 1;
                            "prevented"
                        }
                        _ => "uncertain",
                    });
                }
                if let Some(c) = call {
                    attempts += 1;
                    request["operation"] = c["operation"].clone();
                    request["parameters_sha"] = c["parameters_sha"].clone();
                    request["allocation"] = c["allocation"].clone();
                    request["outcome"] = c["outcome"].clone();
                }
                let capture = &run["capture"];
                if capture.is_null() {
                    gaps.insert("missing_stream");
                    requests.push(request);
                    continue;
                }
                let obs = &capture["observation"];
                let c = call.context("missing request binding")?;
                ensure!(
                    c["configuration"] == point["configuration"]
                        && c["allocation"] == "consumed"
                        && c["adapter_sha"] == point["binding"]["adapter_sha"]
                        && c["max_tokens"] == point["request"]["max_tokens"]
                        && [
                            "parameters_sha",
                            "operation",
                            "model",
                            "offer_sha",
                            "response_sha",
                            "provider_id",
                            "completion_tokens",
                            "prompt_tokens",
                            "elapsed_us",
                            "finish"
                        ]
                        .iter()
                        .all(|k| c[*k] == obs[*k]),
                    "request binding mismatch"
                );
                let stream = &obs["stream"];
                let sent = integer(text(&stream["sent_ns"])?)?;
                let start = integer(text(&stream["start_ns"])?)?;
                let end = integer(text(&stream["end_ns"])?)?;
                let elapsed = end - start;
                let first = array(&stream["chunks"])?
                    .first()
                    .map(|x| integer(text(&x["at_ns"])?))
                    .transpose()?
                    .map(|t| t - sent);
                let p = obs["prompt_tokens"].as_u64().context("prompt tokens")?;
                let g = obs["completion_tokens"]
                    .as_u64()
                    .context("completion tokens")?;
                if p == 0
                    || g == 0
                    || p + point["request"]["max_tokens"].as_u64().context("output")?
                        > load["context_tokens"].as_u64().context("context")?
                {
                    gaps.insert("context_or_usage");
                }
                prompt.insert(p);
                completion.insert(g);
                if !providers.insert(text(&obs["provider_id"])?) {
                    gaps.insert("ambiguous_provider_identity");
                }
                discovery.insert(text(&stream["models_sha"])?);
                request["event_sha"] = capture["event_sha"].clone();
                request["status"] = json!("response");
                request["prompt_tokens"] = json!(p);
                request["completion_tokens"] = json!(g);
                request["finish"] = obs["finish"].clone();
                if stream["clock"] != self.clock
                    || stream["resolution_ns"].as_i64().is_none_or(|n| n > error)
                    || uncertainty > integer(&self.max_error_ns)?
                {
                    gaps.insert("unqualified_adapter_clock");
                    request["timing"] = json!("unsupported");
                } else {
                    request["timing"] = json!("measured");
                    if elapsed > uncertainty {
                        request["end_to_end_ns"] = json!(elapsed.to_string());
                        elapsed_max = elapsed_max.max(elapsed);
                        if elapsed.saturating_add(uncertainty)
                            > integer(text(&load["max_elapsed_ns"])?)?
                        {
                            limits.insert("end_to_end");
                        }
                        if let Some(sample) = meter.peak(start, end, error) {
                            peak = peak.max(sample);
                            request["shared_peak_bytes"] = json!(sample.to_string());
                        } else {
                            gaps.insert("hardware_coverage");
                        }
                        if end - sent > uncertainty {
                            intervals.push((sent + error, end - error));
                        }
                    } else {
                        gaps.insert("unresolved_elapsed");
                    }
                    if let Some(t) = first.filter(|t| *t > uncertainty) {
                        first_max = first_max.max(t);
                        request["first_token_ns"] = json!(t.to_string());
                        if t.saturating_add(uncertainty) > integer(text(&load["max_first_ns"])?)? {
                            limits.insert("first_token");
                        }
                    } else {
                        gaps.insert("missing_or_unresolved_first_token");
                    }
                }
                for kind in ["prefill", "generation"] {
                    request[kind] = self.phase(stream, kind, &m.output)?;
                    if load["require_phases"] == true && request[kind]["status"] != "measured" {
                        gaps.insert("phase_coverage");
                    }
                }
                successes += 1;
                requests.push(request);
            }
            if input["collection"]["blocked"].is_string() {
                gaps.insert("essential_loss");
            }
            if input["computed_at"].as_i64().context("missing cutoff")? >= meter.expires {
                gaps.insert("expired_review");
            }
            if array(&data["accounting"])?
                .iter()
                .any(|r| r["unresolved"] != 0)
            {
                gaps.insert("unresolved_charge");
            }
            if discovery.len() > 1 {
                gaps.insert("discovery_changed");
            }
            if peak > integer(text(&load["max_occupied_bytes"])?)? {
                limits.insert("shared_memory");
            }
            let concurrent = intervals
                .iter()
                .map(|(t, _)| intervals.iter().filter(|(a, b)| a <= t && t < b).count())
                .max()
                .unwrap_or(0);
            if load["concurrency"] != concurrent {
                gaps.insert("concurrency_unobserved");
            }
            if requests.len() != successes || point["repetitions"] != requests.len() {
                gaps.insert("incomplete_load");
            }
            let status = if !gaps.is_empty() {
                "evidence_gap"
            } else if !limits.is_empty() {
                "limit_exceeded"
            } else {
                "qualified"
            };
            let positive = |n: i64| (n > 0).then(|| n.to_string());
            let mut result = json!({"configuration":point["configuration"],"context_tokens":load["context_tokens"],
                "max_tokens":point["request"]["max_tokens"],"concurrency":load["concurrency"],
                "observed_peak_concurrency":concurrent,"observed_prompt_tokens":prompt,"observed_completion_tokens":completion,
                "status":status,"gaps":gaps,"limiting_constraints":limits,"eligibility":load["eligibility"],
                "reliability":{"planned":point["repetitions"],"positions":requests.len(),"sealed_responses":successes},
                "max_first_token_ns":positive(first_max),"max_end_to_end_ns":positive(elapsed_max),
                "shared_peak_bytes":if requests.iter().any(|r|r["shared_peak_bytes"].is_string()){Some(peak.to_string())}else{None},
                "requests":requests});
            if current {
                result["models_sha"] = json!(discovery);
                let counts = &mut result["reliability"];
                counts["offers"] = json!(attempts);
                counts["dispatched"] = json!(dispatched);
                counts["prevented"] = json!(prevented);
                counts["uncertain_dispatch"] = json!(attempts - dispatched - prevented);
                counts["quality_passes"] = json!(passes);
            } else {
                result["reliability"]["issued"] = json!(attempts);
            }
            results.push(result);
        }
        let covered = results
            .iter()
            .filter(|p| p["status"] == "qualified")
            .map(|p| &p["configuration"])
            .collect::<Vec<_>>();
        Ok(
            json!({"schema":if current {CURRENT} else {"operating-range/1"},"scope":"exact_points_only","covered":covered,
            "points":results,"rate_format":m.output,"meter":meter.summary,"expires":meter.expires,
            "adapter_accuracy_ns":self.adapter_accuracy_ns,"clock":self.clock,
            "energy":{"status":"unsupported"},"device_telemetry":{"status":"unsupported"},"cache":{"status":"unsupported"}}),
        )
    }
}

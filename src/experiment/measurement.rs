//! Measurement is another client of the experiment writer. Never grant
//! dispatch, budget settlement or result-selection authority to a collector.
use super::*;
use crate::{governance, integrity::History, preservation::measurement_file};
use rusqlite::Transaction;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
    time::Instant,
};
use wire::{digest, hash};

pub(crate) fn portable_metric(raw: &[u8]) -> Result<Value> {
    let metric: metric::Metric = wire::decode(raw)?;
    ensure!(serde_json::to_vec(&metric)? == raw, "metric encoding");
    Ok(serde_json::to_value(metric)?)
}

/// Read legacy inline cuts in place. External inputs are immutable, versioned
/// JSON values, never instructions for selecting the current observation set.
pub(crate) fn expand(raw: &[u8], get: impl FnOnce(&str) -> Result<Vec<u8>>) -> Result<Value> {
    let mut v: Value = wire::decode(raw)?;
    ensure!(
        v["input"].is_object() && v["output"].is_object(),
        "invalid measurement"
    );
    match v["schema"].as_str() {
        Some("measurement/1") => {
            ensure!(v["input"]["data"].is_object(), "missing measurement data")
        }
        Some("measurement/2") => {
            ensure!(
                commands::canonical(&v)? == raw && v["input"].get("data").is_none(),
                "noncanonical measurement"
            );
            let sha = v["data_sha"].as_str().context("missing data pin")?;
            let bytes = get(sha)?;
            let data: Value = wire::decode(&bytes)?;
            ensure!(
                data.is_object() && hash(&bytes) == sha && commands::canonical(&data)? == bytes,
                "invalid measurement data"
            );
            v["input"]["data"] = data;
        }
        _ => bail!("unsupported measurement revision"),
    }
    Ok(v)
}

// These are ordered serde_json bytes, not canonical JSON. Changing a
// fingerprint requires a new version and a reader for the original format.
#[cfg(test)]
#[test]
fn legacy_bytes_and_fingerprints() -> Result<()> {
    fn check<T: serde::de::DeserializeOwned + Serialize>(raw: &str, expected: &str) -> Result<T> {
        let bytes = raw.trim_end_matches(['\r', '\n']).as_bytes();
        let parsed: T = wire::decode(bytes)?;
        assert_eq!(serde_json::to_vec(&parsed)?, bytes);
        assert_eq!(digest(&parsed)?, expected);
        Ok(parsed)
    }
    check::<Proof>(
        include_str!("../../tests/golden/proof.json"),
        "1dd9ce7a9a09b8388fe52f53f9dde9814b75911a3a227e811fae0f408dc4f300",
    )?;
    check::<stream::Event>(
        include_str!("../../tests/golden/event.json"),
        "4d26987e3f6628da0edf84994bfe43de3110b33ca43a2b4ba610047681bacfc2",
    )?;
    let record = check::<crate::record::Record>(
        include_str!("../../tests/golden/record.json"),
        "53fa8d9a54c999cc5479eb7f9f325808b3f2a7771ae226052be5d3fdbc59a60c",
    )?;
    let policy = check::<crate::evaluation::Policy>(
        include_str!("../../tests/golden/policy.json"),
        "d45b4e10fd3298d16656bac2bf369adc717b67741058d836b895e3437693dade",
    )?;
    record.verify()?;
    assert_eq!(
        policy.method()?,
        "ba51ecb9d428de41d810810190b5333771bb2d2d46b25cc1808c619d624a5a82"
    );
    let (assignment, runtime, _) = policy.contract("input", "controller")?;
    assert_eq!(
        assignment,
        "f6d48a50c0fe13f388593b9ab9c4dfb1243f5d322f81b142de3dff7191b0f38d"
    );
    assert_eq!(
        runtime,
        "32f79856c623f72a7e6f418e144da4fd0520d9a77b175a224221298cb31bf6ca"
    );
    Ok(())
}

pub(super) mod decimal;
mod metric;
pub(crate) use metric::{range, read, schedule, verify};
mod stream;
pub(crate) use stream::portable_event;
mod work;
use decimal::Format;
use metric::Metric;
use stream::{Delivery, Source};
pub(super) const BATCH: u64 = 128 * 1024;

fn reading() -> (&'static str, String) {
    static CLOCK: OnceLock<(String, Instant)> = OnceLock::new();
    let (clock, origin) = CLOCK.get_or_init(|| (id(), Instant::now()));
    (clock, origin.elapsed().as_nanos().to_string())
}

pub(super) fn mark(db: &Connection, activity: &str, event: &str) -> Result<()> {
    let (clock, t) = reading();
    db.execute(
        "INSERT INTO controller_times VALUES(?,?,?,?)",
        params![activity, event, clock, t],
    )?;
    Ok(())
}
pub(crate) fn activated(db: &Connection, op: &str) -> Result<()> {
    let (clock, ns) = reading();
    db.execute("INSERT INTO controller_times SELECT activity,'work_started',?1,?2 FROM operations WHERE id=?3 AND action='execute'",params![clock,ns,op])?;
    Ok(())
}
pub(crate) fn available(db: &Connection, e: &str) -> Result<()> {
    ensure!(!db.query_row("SELECT EXISTS(SELECT 1 FROM collection_profiles WHERE experiment=? AND blocked IS NOT NULL)",[e],|r|r.get::<_,bool>(0))?,"essential_capture_unavailable");
    Ok(())
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    issuer: String,
    conditions: String,
    limitations: String,
    expires: i64,
    evidence: String,
    evidence_sha: String,
}
impl Proof {
    fn validate(&self) -> Result<()> {
        ensure!(
            wire::id(&self.issuer)
                && self.expires > governance::now()?
                && [&self.conditions, &self.limitations, &self.evidence]
                    .iter()
                    .all(|s| !s.trim().is_empty() && s.len() <= 2048)
                && hash(self.evidence.as_bytes()) == self.evidence_sha,
            "invalid qualification"
        );
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(tag = "schema", deny_unknown_fields)]
enum Change {
    #[serde(rename = "collection/1")]
    Collection { maximum: i64, reserve: i64 },
    #[serde(rename = "source/1")]
    Source { registration: Box<Source> },
    #[serde(rename = "capture/1")]
    Capture { source: String },
    #[serde(rename = "batch/1")]
    Batch { source: String, data: String },
    #[serde(rename = "gap/1")]
    Gap {
        source: String,
        first: String,
        last: String,
        reason: String,
    },
    #[serde(rename = "close/1")]
    Close { source: String, tail: String },
    #[serde(rename = "metric/1")]
    Define { metric: Box<Metric> },
    #[serde(rename = "compute/1")]
    Compute { name: String, revision: u32 },
    #[serde(rename = "qualification/1")]
    Qualify {
        evaluation: String,
        report_sha: String,
        method_sha: String,
        proof: Proof,
    },
}

pub(super) fn authority(v: &Value) -> &'static str {
    match v["schema"].as_str() {
        Some("batch/1" | "gap/1" | "close/1" | "capture/1") => "collect",
        Some("qualification/1") => "qualify",
        _ => "administer",
    }
}

pub(super) struct Prepared {
    change: Change,
    delivery: Option<Delivery>,
    calculation: Option<metric::Calculation>,
    revision: i64,
    evaluate: bool,
}

pub(super) fn prepare(
    s: &Store,
    e: &ExperimentId,
    v: &Value,
    profile: Option<&Path>,
) -> Result<Prepared> {
    let key = e.as_str();
    ensure!(
        s.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM experiments WHERE id=?)",
            [key],
            |r| r.get::<_, bool>(0)
        )?,
        "unknown experiment"
    );
    let bytes = serde_json::to_vec(v)?;
    ensure!(
        bytes.len() <= wire::commands::FRAME && crate::preservation::permitted(&bytes),
        "restricted measurement document"
    );
    let change: Change = wire::decode(&bytes)?;
    let mut delivery = None;
    let mut calculation = None;
    let mut evaluate = false;
    let revision = s.history.next_revision();
    match &change {
        Change::Collection { maximum, reserve } => {
            ensure!(
                (1..=1_073_741_824).contains(maximum) && (1..=*maximum).contains(reserve),
                "invalid collection limits"
            );
        }
        Change::Source { registration } => registration.validate(&s.db, key)?,
        Change::Batch { source, data } => {
            let src = stream::owned(s, key, source)?;
            ensure!(src.capture.is_none(), "sealed source only");
            delivery = Some(stream::prepare(s, key, &src, data)?);
        }
        Change::Capture { source } => {
            let src = stream::owned(s, key, source)?;
            let data = stream::capture(s, key, &src)?;
            delivery = Some(stream::prepare(s, key, &src, &data)?);
        }
        Change::Gap { source, .. } | Change::Close { source, .. } => {
            ensure!(
                stream::owned(s, key, source)?.capture.is_none(),
                "sealed source only"
            );
        }
        Change::Define { metric } => metric.validate(s, key, profile)?,
        Change::Compute { name, revision } => {
            let m = metric::load(&s.db, key, name, *revision)?;
            evaluate = m.work.is_some();
            if evaluate {
                s.permit("evaluate", key)?;
            }
            calculation = Some(metric::compute(s, e, m, profile)?);
        }
        Change::Qualify {
            evaluation,
            report_sha,
            method_sha,
            proof,
        } => {
            evaluate = true;
            s.permit("evaluate", key)?;
            proof.validate()?;
            let report = assessment::read(s, e, evaluation)?;
            let reviewer = s.history.actor();
            ensure!(reviewer!="local" && reviewer==proof.issuer && report["approval"]["issuer"]!=reviewer
                && report["qualification"]=="operator_evidence" && report["kind"]!="exploratory"
                && report["method_sha"]==*method_sha && digest(&report)?==*report_sha
                && report["operations"].as_array().is_some_and(|ops|ops.len()==2 && ops.iter().all(|o|o["actor"]!=reviewer))
                && !s.db.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE run=? AND actor=? AND action IN ('execute','inference','tool'))",
                    params![report["source_run"].as_str(),reviewer],|r|r.get::<_,bool>(0))?,
                "independent review required");
        }
    }
    Ok(Prepared {
        change,
        delivery,
        calculation,
        revision,
        evaluate,
    })
}

pub(super) fn apply(
    tx: &Transaction<'_>,
    history: &History,
    e: &ExperimentId,
    p: Prepared,
) -> Result<Value> {
    let key = e.as_str();
    ensure!(
        history.next_revision() == p.revision,
        "measurement inputs changed"
    );
    if p.evaluate {
        governance::authorize(tx, history, "evaluate", key)?;
    }
    let mut result = match p.change {
        Change::Collection { maximum, reserve } => {
            tx.execute(
                "INSERT INTO collection_profiles(experiment,maximum,reserve) VALUES(?,?,?)",
                params![key, maximum, reserve],
            )?;
            json!({"maximum":maximum,"reserve":reserve})
        }
        Change::Source { registration } => registration.register(tx, key)?,
        Change::Capture { source } => {
            let mut result = p.delivery.context("missing capture")?.commit(tx, key)?;
            let high = result["high"].as_str().context("capture size")?;
            let ack = stream::close(tx, key, &source, high)?;
            for (k, v) in ack.as_object().unwrap() {
                result[k] = v.clone();
            }
            result
        }
        Change::Batch { .. } => p.delivery.context("missing batch")?.commit(tx, key)?,
        Change::Gap {
            source,
            first,
            last,
            reason,
        } => stream::gap(tx, key, &source, &first, &last, &reason)?,
        Change::Close { source, tail } => stream::close(tx, key, &source, &tail)?,
        Change::Define { metric } => metric.register(tx, key)?,
        Change::Compute { .. } => p
            .calculation
            .context("missing calculation")?
            .commit(tx, key)?,
        Change::Qualify {
            evaluation,
            report_sha,
            proof,
            ..
        } => {
            proof.validate()?;
            let revision: i64 = tx.query_row(
                "INSERT INTO evaluation_qualifications
                 (evaluation,reviewer,report_sha,proof,revision,reviewed_at)
                 SELECT ?1,?2,?3,?4,coalesce(max(revision),0)+1,?5
                 FROM evaluation_qualifications WHERE evaluation=?1 RETURNING revision",
                params![
                    evaluation,
                    history.actor(),
                    report_sha,
                    serde_json::to_vec(&proof)?,
                    governance::now()?
                ],
                |r| r.get(0),
            )?;
            json!({"evaluation":evaluation,"report_sha":report_sha,"qualification":digest(&proof)?,"revision":revision})
        }
    };
    result["experiment"] = json!(key);
    Ok(result)
}

pub(super) fn summary(s: &Store, e: &ExperimentId, detail: bool) -> Result<Value> {
    let key = e.as_str();
    ensure!(
        crate::storage::version(&s.db)? >= 1401,
        "measurement upgrade required"
    );
    let rows = |sql| query::rows(&s.db, sql, key);
    let mut sources = rows(if detail {
        "SELECT s.id,s.collector,s.previous,count(b.artifact) AS batches,
           coalesce(sum(b.size),0) AS retained_bytes,
           coalesce(sum(CAST(b.prepare_us AS INTEGER)),0) AS prepare_us
           FROM observation_sources s LEFT JOIN observation_batches b
             ON b.experiment=s.experiment AND b.source=s.id
           WHERE s.experiment=? GROUP BY s.rowid ORDER BY s.rowid"
    } else {
        "SELECT id,collector,previous FROM observation_sources WHERE experiment=? ORDER BY rowid"
    })?;
    for row in &mut sources {
        let src = stream::source(&s.db, key, row["id"].as_str().context("bad source")?)?;
        row["registration"] = src.public()?;
        if detail {
            row["coverage"] = stream::coverage(&s.db, key, &src.id)?;
        } else if let Some(registration) = row["registration"].as_object_mut() {
            // The inventory lists the predecessor without distinguishing
            // a routine continuation from a broken collection window.
            for field in ["previous", "continues", "break_reason"] {
                registration.remove(field);
            }
        }
    }
    let collection = rows(if detail {
        "SELECT experiment,maximum,reserve,used,blocked FROM collection_profiles WHERE experiment=?"
    } else {
        "SELECT experiment,maximum,reserve FROM collection_profiles WHERE experiment=?"
    })?
    .pop();
    let mut metrics = rows(
        "SELECT name,revision,sha,CAST(definition AS TEXT) AS definition FROM metrics WHERE experiment=? ORDER BY rowid",
    )?;
    for m in &mut metrics {
        let mut definition: Value =
            wire::decode(m["definition"].as_str().context("metric")?.as_bytes())?;
        if let Some(proof) = definition["qualification"].as_object_mut() {
            proof.remove("evidence");
        }
        m["definition"] = definition;
    }
    Ok(
        json!({"schema":"measurements/1","experiment":key,"sources":sources,"metrics":metrics,
        "collection":collection,
        "measurements":rows("SELECT * FROM measurements WHERE experiment=? ORDER BY rowid")?,
        "qualifications":rows("SELECT q.evaluation,q.report_sha,q.reviewer,q.revision,q.reviewed_at FROM evaluation_qualifications q JOIN evaluations v ON v.id=q.evaluation WHERE v.experiment=? ORDER BY q.rowid")?}),
    )
}

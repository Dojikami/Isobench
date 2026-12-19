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

mod decimal;
mod metric;
mod stream;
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

pub(super) fn summary(s: &Store, e: &ExperimentId) -> Result<Value> {
    let key = e.as_str();
    ensure!(
        crate::storage::current(&s.db)?,
        "measurement upgrade required"
    );
    let rows = |sql| query::rows(&s.db, sql, key);
    let mut sources = rows(
        "SELECT s.id,s.collector,s.previous,count(b.artifact) AS batches,
           coalesce(sum(b.size),0) AS retained_bytes,
           coalesce(sum(CAST(b.prepare_us AS INTEGER)),0) AS prepare_us
           FROM observation_sources s LEFT JOIN observation_batches b
             ON b.experiment=s.experiment AND b.source=s.id
           WHERE s.experiment=? GROUP BY s.rowid ORDER BY s.rowid",
    )?;
    for row in &mut sources {
        let src = stream::source(&s.db, key, row["id"].as_str().context("bad source")?)?;
        row["registration"] = src.public()?;
        row["coverage"] = stream::coverage(&s.db, key, &src.id)?;
    }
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
        "collection":rows("SELECT * FROM collection_profiles WHERE experiment=?")?.pop(),
        "measurements":rows("SELECT * FROM measurements WHERE experiment=? ORDER BY rowid")?,
        "qualifications":rows("SELECT q.evaluation,q.report_sha,q.reviewer,q.revision,q.reviewed_at FROM evaluation_qualifications q JOIN evaluations v ON v.id=q.evaluation WHERE v.experiment=? ORDER BY q.rowid")?}),
    )
}
pub(super) fn read(
    s: &Store,
    e: &ExperimentId,
    id: &str,
    replay: bool,
    profile: Option<&Path>,
) -> Result<Value> {
    metric::read(s, e, id, replay, profile)
}

//! A revision joins complete local plans to immutable measurement selections.
//! New information changes suitability for use, never the recorded finding.
mod comparison;
mod lineage;
mod selection;
use super::*;
use crate::{governance, integrity::History};
pub(super) use lineage::Links;
pub(super) use lineage::impact;
use measurement::decimal::Format;
pub(super) use selection::work_limitations;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use wire::{commands::canonical, hash};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Specification {
    schema: String,
    name: String,
    revision: u32,
    previous: Option<String>,
    reason: String,
    measurement: String,
    comparison: Option<Peer>,
    value: String,
    group: Option<String>,
    tolerance: String,
    summary_format: Option<Format>,
    treatments: Vec<String>,
    #[serde(default)]
    exclusions: Vec<Exclusion>,
    #[serde(default)]
    controls: Vec<Control>,
    baseline: Option<Baseline>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Peer {
    experiment: ExperimentId,
    measurement: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exclusion {
    combination: usize,
    repetition: usize,
    rule: String,
    reason: String,
    evidence_sha: String,
}

// Additional measured controls supplied by the reviewer. They cannot
// override a known difference in effective configuration or metric semantics.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Control {
    field: String,
    format: Format,
    reference: String,
    candidate: String,
    tolerance: String,
    minimum: String,
    maximum: String,
    evidence_sha: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Baseline {
    revision: String,
    provenance_sha: String,
    validation: String,
    decision: Option<String>,
}

fn text(v: &Value) -> Result<&str> {
    v.as_str().context("missing analysis reference")
}
fn array(v: &Value) -> Result<&[Value]> {
    Ok(v.as_array().context("missing analysis list")?)
}
fn pin(value: &Value) -> Result<String> {
    Ok(hash(&canonical(value)?))
}
fn reason(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 512
}

impl Specification {
    fn selections<'a>(
        &'a self,
        e: &'a ExperimentId,
    ) -> impl Iterator<Item = (&'a ExperimentId, &'a str)> {
        std::iter::once((e, self.measurement.as_str())).chain(
            self.comparison
                .iter()
                .map(|p| (&p.experiment, p.measurement.as_str())),
        )
    }
    fn validate(&self, e: &ExperimentId) -> Result<()> {
        ensure!(
            self.schema == "analysis/1"
                && wire::id(&self.name)
                && reason(&self.reason)
                && self.revision > 0
                && (self.revision == 1) == self.previous.is_none()
                && self
                    .selections(e)
                    .all(|(_, id)| crate::record::valid_id(id))
                && matches!(self.value.as_str(), "count" | "rate" | "value")
                && self.comparison.as_ref().is_none_or(|p| p.experiment != *e)
                && self.controls.len() <= 32
                && self.treatments.len() <= 32
                && (self.comparison.is_some()
                    || (self.controls.is_empty()
                        && self.treatments.is_empty()
                        && self.baseline.is_none())),
            "invalid analysis specification"
        );
        let mut names = BTreeSet::new();
        for field in &self.treatments {
            ensure!(
                names.insert(field) && selection::variable(field),
                "invalid treatment"
            );
        }
        for control in &self.controls {
            ensure!(
                wire::id(&control.field)
                    && names.insert(&control.field)
                    && crate::catalog::sha(&control.evidence_sha),
                "invalid control"
            );
        }
        if let Some(b) = &self.baseline {
            ensure!(
                wire::id(&b.revision)
                    && crate::catalog::sha(&b.provenance_sha)
                    && matches!(b.validation.as_str(), "external" | "estimated" | "reviewed")
                    && b.decision.as_deref().is_none_or(wire::id),
                "invalid baseline reference"
            );
        }
        let mut coordinates = BTreeSet::new();
        for x in &self.exclusions {
            ensure!(
                coordinates.insert((x.combination, x.repetition))
                    && wire::id(&x.rule)
                    && reason(&x.reason)
                    && crate::catalog::sha(&x.evidence_sha),
                "invalid exclusion"
            );
        }
        Ok(())
    }
}

fn access(db: &Connection, h: &History, e: &str, work: bool) -> Result<()> {
    for action in ["read", "analyze"] {
        governance::authorize(db, h, action, e)?;
    }
    if work {
        governance::authorize(db, h, "evaluate", e)?;
    }
    Ok(())
}

pub(super) fn authorize_revision(db: &Connection, h: &History, e: &str, id: &str) -> Result<()> {
    access(db, h, e, false)?;
    let mut stmt = db.prepare(
        "SELECT i.experiment, json_extract(CAST(m.definition AS TEXT),'$.reduction')='work'
        FROM analysis_revisions r JOIN analysis_inputs i ON r.id=i.analysis
        JOIN measurements c ON c.id=i.measurement AND c.experiment=i.experiment
        JOIN metrics m ON m.experiment=c.experiment AND m.name=c.name AND m.revision=c.revision
        WHERE r.experiment=? AND r.id=?",
    )?;
    let mut rows = stmt.query(params![e, id])?;
    let mut own = false;
    while let Some(row) = rows.next()? {
        let scope: String = row.get(0)?;
        own |= scope == e;
        access(db, h, &scope, row.get(1)?)?;
    }
    ensure!(own, "analysis_missing");
    Ok(())
}

pub(super) struct Prepared {
    e: ExperimentId,
    spec: Specification,
    revision: i64,
    sha: String,
    bytes: Vec<u8>,
}

// Method versions, review evidence, reporting perspective and rounding may
// change. The quantity and the population being studied must stay the same.
fn same_subject(old: &Value, new: &Value) -> Result<bool> {
    let a = &old["metric"];
    let b = &new["metric"];
    let criteria = |m: &Value| -> Result<BTreeSet<String>> {
        if m["work"].is_null() {
            return Ok(BTreeSet::new());
        }
        Ok(serde_json::from_value(m["work"]["criteria"].clone())?)
    };
    fn scope(input: &Value) -> Vec<[Option<&str>; 4]> {
        let mut sources: Vec<_> = input["sources"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|s| ["run", "action", "resource", "capture"].map(|k| s[k].as_str()))
            .collect();
        sources.sort_unstable();
        sources
    }
    Ok(old["experiment"] == new["experiment"]
        && old["preview_sha"] == new["preview_sha"]
        && old["format"]["unit"] == new["format"]["unit"]
        && ["name", "event", "group", "attribution"]
            .iter()
            .all(|&k| a[k] == b[k])
        && ["start", "end"]
            .iter()
            .all(|&k| a["timing"][k] == b["timing"][k])
        && criteria(a)? == criteria(b)?
        && (a["work"]["eligibility"] != "independent" || b["work"]["eligibility"] == "independent")
        && scope(old) == scope(new))
}

pub(super) fn prepare(s: &Store, e: &ExperimentId, document: &Value) -> Result<Prepared> {
    let bytes = canonical(document)?;
    ensure!(
        bytes.len() <= 64 * 1024 && crate::preservation::permitted(&bytes),
        "restricted analysis document"
    );
    let spec: Specification = wire::decode(&bytes)?;
    spec.validate(e)?;
    let revision = s.history.next_revision();
    let previous = if let Some(prev) = &spec.previous {
        authorize_revision(&s.db, &s.history, e.as_str(), prev)?;
        let previous = verify(&s.db, prev)?;
        ensure!(
            previous["specification"]["comparison"]["experiment"]
                == document["comparison"]["experiment"],
            "comparison scope changed"
        );
        ensure!(
            previous["specification"]["value"] == spec.value,
            "analysis value changed"
        );
        let prior: Specification = serde_json::from_value(previous["specification"].clone())?;
        let excluded = |s: &Specification| {
            s.exclusions
                .iter()
                .map(|x| (x.combination, x.repetition))
                .collect::<BTreeSet<_>>()
        };
        ensure!(
            prior.group == spec.group && excluded(&prior) == excluded(&spec),
            "analysis question changed"
        );
        Some(previous)
    } else {
        None
    };
    let mut inputs = vec![];
    for (experiment, id) in spec.selections(e) {
        access(&s.db, &s.history, experiment.as_str(), false)?;
        let cut = measurement::read(s, experiment, id, false, None)?;
        let input = selection::snapshot(s, experiment, id, &spec, &cut, None)?;
        if let Some(old) = &previous {
            ensure!(
                same_subject(&old["inputs"][inputs.len()], &input)?,
                "analysis question changed"
            );
        }
        inputs.push(input);
    }
    selection::classify(&mut inputs)?;
    let finding = comparison::calculate(&spec, &inputs)?;
    let body = json!({"schema":"analysis-revision/2","experiment":e,"actor":s.history.actor(),
        "checkpoint":s.history.status(),"controller":crate::build()?,"recorded":governance::now()?,
        "specification":document,"inputs":inputs,"finding":finding});
    let bytes = canonical(&body)?;
    ensure!(bytes.len() <= wire::MESSAGE, "analysis revision too large");
    Ok(Prepared {
        e: e.clone(),
        spec,
        revision,
        sha: hash(&bytes),
        bytes,
    })
}

impl Prepared {
    pub(super) fn commit(self, tx: &Connection, h: &History) -> Result<Value> {
        ensure!(
            h.next_revision() == self.revision,
            "analysis inputs changed"
        );
        let spec = &self.spec;
        let e = self.e.as_str();
        let head:Option<(String,u32)>=tx.query_row(
            "SELECT id,revision FROM analysis_revisions WHERE experiment=? AND name=? ORDER BY revision DESC LIMIT 1",
            params![e,spec.name],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        ensure!(
            head.as_ref().map(|x| &x.0) == spec.previous.as_ref()
                && head.map_or(0, |x| x.1) == spec.revision - 1,
            "stale analysis revision"
        );
        let key = id();
        tx.execute(
            "INSERT INTO analysis_revisions VALUES(?,?,?,?,?,?,?,?)",
            params![
                key,
                e,
                spec.name,
                spec.revision,
                spec.previous,
                h.actor(),
                self.sha,
                self.bytes
            ],
        )?;
        for (experiment, measurement) in spec.selections(&self.e) {
            tx.execute(
                "INSERT INTO analysis_inputs VALUES(?,?,?)",
                params![key, experiment.as_str(), measurement],
            )?;
        }
        authorize_revision(tx, h, e, &key)?;
        Ok(json!({"experiment":e,"analysis":key,"revision":spec.revision,"sha":self.sha}))
    }
}

// Internal recovery does not return private selections or need an evaluator grant.
pub(crate) fn verify(db: &Connection, id: &str) -> Result<Value> {
    let (sha,bytes,e,name,revision,previous,actor):(String,Vec<u8>,String,String,u32,Option<String>,String)=
        db.query_row("SELECT sha,body,experiment,name,revision,previous,actor FROM analysis_revisions WHERE id=?",
            [id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?)))?;
    let body: Value = wire::decode(&bytes)?;
    let spec: Specification = serde_json::from_value(body["specification"].clone())?;
    ensure!(
        hash(&bytes) == sha
            && canonical(&body)? == bytes
            && matches!(
                body["schema"].as_str(),
                Some("analysis-revision/1" | "analysis-revision/2")
            )
            && body["experiment"] == e
            && body["actor"] == actor
            && spec.name == name
            && spec.revision == revision
            && spec.previous == previous,
        "analysis binding mismatch"
    );
    let e = e.parse().map_err(anyhow::Error::msg)?;
    spec.validate(&e)?;
    let inputs = array(&body["inputs"])?;
    ensure!(
        inputs.len() == spec.selections(&e).count()
            && inputs.len()
                == db.query_row(
                    "SELECT count(*) FROM analysis_inputs WHERE analysis=?",
                    [id],
                    |r| r.get::<_, u32>(0).map(|n| n as usize)
                )?,
        "analysis selection mismatch"
    );
    for ((scope, cut), input) in spec.selections(&e).zip(inputs) {
        ensure!(input["experiment"]==scope.as_str() && input["measurement"]==cut && db.query_row(
            "SELECT EXISTS(SELECT 1 FROM analysis_inputs i JOIN measurements m ON m.id=i.measurement AND i.experiment=m.experiment
                JOIN plans p ON p.experiment=i.experiment AND p.revision=1
                WHERE i.analysis=? AND i.experiment=? AND m.id=? AND m.artifact=? AND m.inputs=? AND p.preview=?)",
            params![id,scope.as_str(),cut,text(&input["artifact"])?,text(&input["inputs_sha"])?,text(&input["preview_sha"])?],
            |r|r.get::<_,bool>(0))?, "analysis selection mismatch");
    }
    ensure!(
        comparison::calculate(&spec, inputs)? == body["finding"],
        "analysis changed"
    );
    Ok(body)
}

pub(super) fn read(
    s: &Store,
    e: &ExperimentId,
    id: &str,
    detail: bool,
    replay: bool,
    profile: Option<&Path>,
) -> Result<Value> {
    authorize_revision(&s.db, &s.history, e.as_str(), id)?;
    let body = verify(&s.db, id)?;
    let spec: Specification = serde_json::from_value(body["specification"].clone())?;
    let mut limits = BTreeSet::new();
    let mut rebuilt = vec![];
    for ((scope, cut), input) in spec.selections(e).zip(array(&body["inputs"])?) {
        let measurement = measurement::read(s, scope, cut, replay, profile)?;
        rebuilt.push(selection::snapshot(
            s,
            scope,
            cut,
            &spec,
            &measurement,
            Some(input),
        )?);
        limits.extend(selection::limitations(
            &s.db,
            scope.as_str(),
            &measurement,
            input,
        )?);
    }
    selection::classify(&mut rebuilt)?;
    if body["schema"] == "analysis-revision/1" {
        // Original comparisons predate these controls. Preserve the sealed
        // inputs and arithmetic while reporting newly detectable conflicts.
        for input in &mut rebuilt {
            let fields = input["conditions"]
                .as_object_mut()
                .context("condition map")?;
            for key in selection::QUALIFICATION_FIELDS {
                if fields.remove(key) == Some(Value::Bool(false)) {
                    limits.insert(key);
                }
            }
        }
    }
    ensure!(
        array(&body["inputs"])? == rebuilt,
        "analysis inputs changed"
    );
    let successor: Option<String> =
        s.db.query_row(
            "SELECT id FROM analysis_revisions WHERE previous=?",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    if successor.is_some() {
        limits.insert("superseded");
    }
    let mut result = json!({"schema":"finding/1","analysis":id,"experiment":e,"name":spec.name,"revision":spec.revision,
        "previous":spec.previous,"successor":successor,"sha":pin(&body)?,"finding":body["finding"],"replayed":replay,
        "usable":limits.is_empty() && body["finding"]["status"]!="incomparable","current_limitations":limits});
    if detail {
        result["revision_record"] = body;
    }
    Ok(result)
}

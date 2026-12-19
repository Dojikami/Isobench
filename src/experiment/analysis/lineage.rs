//! Index immutable cut dependencies at computation. Older cuts remain in
//! place and use a verified, scoped fallback when queried by dependency.
use super::*;

#[derive(Default)]
pub(crate) struct Links(BTreeSet<(&'static str, String)>);

impl Links {
    fn link(&mut self, kind: &'static str, v: &Value) {
        if let Some(value) = v.as_str() {
            self.0.insert((kind, value.to_owned()));
        }
    }
    pub(crate) fn from_input(db: &Connection, input: &Value) -> Result<Self> {
        let mut links = Self::default();
        let data = &input["data"];
        links.link("metric", &input["definition_sha"]);
        if let Some(reports) = data["reports"].as_object() {
            for run in array(&data["runs"])? {
                links.link("run", &run["run"]);
                links.link("manifest", &run["manifest_sha"]);
                links.link("planned", &run["planned"]);
            }
            for report in reports.values() {
                links.link("method", &report["method_sha"]);
                links.link("report", &report["report_sha"]);
            }
            for result in array(&data["results"])? {
                for (kind, key) in [
                    ("result", "id"),
                    ("evaluation", "evaluation"),
                    ("target", "target"),
                    ("assessment", "selected"),
                    ("criterion", "criterion"),
                ] {
                    links.link(kind, &result[key]);
                }
                links.link("qualification", &result["qualification"]["proof_sha"]);
            }
        } else {
            for source in array(&data["sources"])? {
                links.link("source", &source["registration"]["id"]);
                if source["registration"]["capture"].is_string()
                    && !array(&source["records"])?.is_empty()
                {
                    let manifest: String = db.query_row(
                        "SELECT manifest_sha FROM publications WHERE run=? AND state='verified'",
                        [text(&source["registration"]["run"])?],
                        |r| r.get(0),
                    )?;
                    links.0.insert(("manifest", manifest));
                }
                for record in array(&source["records"])? {
                    links.link("batch", &record["artifact"]);
                }
            }
            // Whole-experiment context includes operations outside measured groups.
            for operation in array(&data["operations"])? {
                links.link("operation", &operation["id"]);
                links.link("run", &operation["run"]);
            }
            // The plan is immutable. Associate even unstarted coordinates
            // with this experiment-wide selection without inventing readings.
            for planned in query::rows(
                db,
                "SELECT id FROM planned_runs WHERE experiment=?",
                text(&input["experiment"])?,
            )? {
                links.link("planned", &planned["id"]);
            }
        }
        Ok(links)
    }
    pub(crate) fn index(&self, db: &Connection, measurement: &str) -> Result<()> {
        let mut stmt = db.prepare_cached("INSERT INTO measurement_dependencies VALUES(?,?,?)")?;
        for (kind, key) in &self.0 {
            stmt.execute(params![measurement, kind, key])?;
        }
        Ok(())
    }
}

pub(in crate::experiment) fn impact(
    s: &Store,
    e: &ExperimentId,
    kind: &str,
    key: &str,
) -> Result<Value> {
    let db = &s.db;
    let scope = e.as_str();
    // An impact report can identify selected judgments and their targets.
    let work = match kind {
        "method" | "report" | "target" | "qualification" | "evaluation" | "result"
        | "assessment" | "criterion" => true,
        "metric" | "source" | "operation" | "batch" | "run" | "planned" | "manifest"
        | "experiment" | "measurement" => false,
        _ => bail!("unknown dependency kind"),
    };
    access(db, &s.history, scope, work)?;
    let mut cuts = BTreeSet::new();
    let mut unverified = vec![];
    let mut stmt=db.prepare("SELECT m.id,
        EXISTS(SELECT 1 FROM measurement_dependencies d WHERE d.measurement=m.id AND d.kind=?2 AND d.reference=?3),
        EXISTS(SELECT 1 FROM measurement_dependencies d WHERE d.measurement=m.id),
        json_extract(CAST(t.definition AS TEXT),'$.reduction')='work'
        FROM measurements m JOIN metrics t USING(experiment,name,revision)
        WHERE m.experiment=?1 ORDER BY m.id")?;
    let mut rows = stmt.query(params![scope, kind, key])?;
    while let Some(row) = rows.next()? {
        let cut: String = row.get(0)?;
        let work_cut = row.get::<_, bool>(3)?;
        if (work && !work_cut) || (work_cut && matches!(kind, "source" | "operation" | "batch")) {
            continue;
        }
        let matched = if kind == "experiment" {
            key == scope
        } else if kind == "measurement" {
            cut == key
        } else if row.get::<_, bool>(2)? {
            row.get::<_, bool>(1)?
        } else {
            if work_cut {
                s.permit("evaluate", scope)?;
            }
            match measurement::read(s, e, &cut, false, None) {
                Ok(m) => Links::from_input(db, &m["input"])?
                    .0
                    .iter()
                    .any(|(k, v)| *k == kind && v == key),
                Err(_) => {
                    unverified.push(cut);
                    continue;
                }
            }
        };
        if matched {
            if work_cut {
                s.permit("evaluate", scope)?;
            }
            cuts.insert(cut);
        }
    }
    let mut analyses = vec![];
    let mut related = BTreeSet::new();
    for cut in &cuts {
        let mut stmt =
            db.prepare_cached("SELECT analysis FROM analysis_inputs WHERE measurement=?")?;
        for row in stmt.query_map([cut], |r| r.get::<_, String>(0))? {
            related.insert(row?);
        }
    }
    if kind == "run" {
        // A later analysis can include a cancelled or unstarted execution
        // in its denominator even if no operation was present at the cut.
        let mut stmt=db.prepare("SELECT a.id FROM analysis_inputs i JOIN analysis_revisions a ON a.id=i.analysis,
            json_each(CAST(a.body AS TEXT),'$.inputs') p, json_each(p.value,'$.runs') r
            WHERE i.experiment=?1 AND json_extract(p.value,'$.experiment')=?1 AND json_extract(r.value,'$.run')=?2")?;
        for row in stmt.query_map(params![scope, key], |r| r.get::<_, String>(0))? {
            related.insert(row?);
        }
    }
    for id in &related {
        let owner: String = db.query_row(
            "SELECT experiment FROM analysis_revisions WHERE id=?",
            [id],
            |r| r.get(0),
        )?;
        // Fail closed on a restricted peer. Never disclose even its ID.
        authorize_revision(db, &s.history, &owner, id)?;
        let b = verify(db, id)?;
        analyses.push(
            json!({"analysis":id,"experiment":owner,"revision":b["specification"]["revision"],
                "baseline":b["specification"]["baseline"],"status_at_cutoff":b["finding"]["status"],
                "review_required":true}),
        );
    }
    let mut targets = vec![];
    if kind == "method" {
        let mut records = db.prepare(
            "SELECT id,source_run,input_sha,report_sha,policy FROM evaluations
            WHERE experiment=? AND policy IS NOT NULL ORDER BY rowid",
        )?;
        let mut rows = records.query([scope])?;
        while let Some(row) = rows.next()? {
            let review: crate::evaluation::Review = wire::decode(&row.get::<_, Vec<u8>>(4)?)?;
            if review.policy.method()? == key {
                let evaluation: String = row.get(0)?;
                let results=query::rows(db,"SELECT a.target,a.id AS assessment,r.id AS result,r.perspective
                    FROM assessments a LEFT JOIN result_revisions r ON r.selected=a.id WHERE a.evaluation=? ORDER BY a.rowid",&evaluation)?;
                targets.push(json!({"evaluation":evaluation,"run":row.get::<_,String>(1)?,"input_sha":row.get::<_,Option<String>>(2)?,
                    "report_sha":row.get::<_,Option<String>>(3)?,"targets":results}));
            }
        }
    }
    Ok(
        json!({"schema":"impact/1","experiment":e,"kind":kind,"reference":key,"evaluations":targets,
        "measurements":cuts,"analyses":analyses,"unverified_legacy_cuts":unverified}),
    )
}

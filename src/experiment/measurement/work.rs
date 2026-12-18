//! Re-evaluation changes the selected verdict, never the counting unit.
use super::*;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Rule {
    criteria: Vec<String>,
    eligibility: String,
    perspective: String,
    rate: Format,
}
impl Rule {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.criteria.is_empty()
                && self.criteria.iter().all(|c| wire::id(c))
                && self.criteria.iter().collect::<BTreeSet<_>>().len() == self.criteria.len()
                && matches!(self.eligibility.as_str(), "diagnostic" | "independent")
                && matches!(
                    self.perspective.as_str(),
                    "original" | "retrospective" | "actual"
                )
                && self.rate.unit == "tasks_per_hour",
            "invalid work selection"
        );
        self.rate.validate()
    }
}
pub(super) fn snapshot(s: &Store, e: &ExperimentId, rule: &Rule, at: i64) -> Result<Value> {
    let key = e.as_str();
    let rows = |sql| query::rows(&s.db, sql, key);
    let runs=rows("SELECT x.id AS run,x.planned,x.state,x.predecessor,x.activity,p.revision,p.combination,p.repetition,
        v.id AS original,v.activity AS original_activity,v.outcome,w.manifest_sha,
        t.clock AS start_clock,t.t_ns AS start,u.clock AS end_clock,u.t_ns AS end
        FROM executions x JOIN planned_runs p ON x.planned=p.id
        JOIN evaluations v ON v.source_run=x.id AND v.predecessor IS NULL
        LEFT JOIN publications w ON w.run=x.id
        LEFT JOIN controller_times t ON t.activity=x.activity AND t.event='work_started'
        LEFT JOIN controller_times u ON u.activity=v.activity AND u.event='result_received'
        WHERE x.experiment=? ORDER BY x.rowid")?;
    let mut selected=rows("SELECT r.id,r.predecessor,r.perspective,r.criterion,r.selected,r.target,
          a.run,a.task,a.number,a.verdict,a.limitation,v.id AS evaluation,v.input_sha,v.report_sha,
          q.reviewer,q.report_sha AS reviewed,CAST(q.proof AS TEXT) AS proof,t.clock,t.t_ns
        FROM result_revisions r JOIN assessments a ON a.id=r.selected JOIN evaluations v ON v.id=a.evaluation
        LEFT JOIN evaluation_qualifications q ON q.evaluation=v.id
        LEFT JOIN controller_times t ON t.activity=v.activity AND t.event='result_received'
        WHERE v.experiment=? AND r.perspective<>'exploratory' AND a.task IS NOT NULL ORDER BY r.rowid")?;
    let mut targets = BTreeSet::new();
    selected.reverse();
    selected.retain(|v| {
        (rule.perspective != "original" || v["perspective"] == "original")
            && rule.criteria.iter().any(|c| v["criterion"] == *c)
            && targets.insert((v["target"].to_string(), v["criterion"].to_string()))
    });
    selected.reverse();
    let mut reports = BTreeMap::new();
    for row in &mut selected {
        let id = text(&row["evaluation"])?.to_owned();
        if !reports.contains_key(&id) {
            let report = assessment::read(s, e, &id)?;
            reports.insert(id.clone(),json!({"method_sha":report["method_sha"],"qualification":report["qualification"],
                "scope":report["approval"]["scope"],"limitations":report["approval"]["limitations"],"report_sha":row["report_sha"]}));
        }
        let proof = row.as_object_mut().unwrap().remove("proof").unwrap();
        let mut qualified = false;
        if let Some(raw) = proof.as_str() {
            let q: Proof = wire::decode(raw.as_bytes())?;
            qualified = q.expires > at
                && row["report_sha"] == row["reviewed"]
                && reports[&id]["qualification"] == "operator_evidence";
            row["qualification"] = json!({"issuer":q.issuer,"evidence_sha":q.evidence_sha,"expires":q.expires,
                "conditions":q.conditions,"limitations":q.limitations,"proof_sha":digest(&q)?});
        }
        row["eligible"] = json!(rule.eligibility == "diagnostic" || qualified);
    }
    let preview: String = s.db.query_row(
        "SELECT preview FROM plans WHERE experiment=? AND revision=1",
        [key],
        |r| r.get(0),
    )?;
    Ok(
        json!({"workload_revision":preview,"runs":runs,"reports":reports,"results":selected,
        "tasks":rows("SELECT t.* FROM planned_tasks t JOIN executions x ON x.id=t.run WHERE x.experiment=? ORDER BY t.rowid")?,
        "attempts":rows("SELECT t.*,a.target FROM attempts t JOIN executions x ON x.id=t.run
            LEFT JOIN assessment_targets a USING(run,task,number) WHERE x.experiment=? ORDER BY t.rowid")?,
        "gaps":rows("SELECT g.* FROM capture_gaps g JOIN executions x ON x.id=g.run WHERE x.experiment=? ORDER BY g.rowid")?}),
    )
}
pub(super) fn verify(s: &Store, e: &ExperimentId, data: &Value) -> Result<()> {
    for (id, report) in data["reports"].as_object().context("missing reports")? {
        ensure!(
            digest(&assessment::read(s, e, id)?)? == report["report_sha"],
            "evaluation evidence changed"
        );
    }
    for r in array(&data["runs"])? {
        if r["manifest_sha"].is_string() {
            crate::preservation::verify(s, &s.load(text(&r["run"])?)?)?;
        }
    }
    Ok(())
}
fn text(v: &Value) -> Result<&str> {
    v.as_str().context("invalid work evidence")
}
fn array(v: &Value) -> Result<&[Value]> {
    Ok(v.as_array().context("missing work evidence")?)
}

#[derive(Default)]
struct Task {
    pass: bool,
    fail: bool,
    unknown: bool,
    unsupported: bool,
}
impl Task {
    fn status(&self) -> &'static str {
        if self.pass {
            "pass"
        } else if self.unsupported {
            "unsupported"
        } else if self.unknown {
            "inconclusive"
        } else if self.fail {
            "fail"
        } else {
            "unattempted"
        }
    }
}
pub(super) fn reduce(data: &Value, rule: &Rule, format: &Format) -> Result<Value> {
    let mut planned: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
    for run in array(&data["runs"])? {
        planned.entry(text(&run["planned"])?).or_default().push(run);
    }
    let results = array(&data["results"])?;
    let mut groups = vec![];
    for (plan, runs) in planned {
        let mut tasks: BTreeMap<&str, Task> = BTreeMap::new();
        let mut clocks = BTreeSet::new();
        let mut missing = false;
        let mut start = i64::MAX;
        let mut end = 0;
        for run in runs {
            let id = &run["run"];
            for (clock, time, initial) in
                [("start_clock", "start", true), ("end_clock", "end", false)]
            {
                if let (Some(c), Some(t)) = (run[clock].as_str(), run[time].as_str()) {
                    clocks.insert(c);
                    let t = stream::integer(t)?;
                    if initial {
                        start = start.min(t)
                    } else {
                        end = end.max(t)
                    }
                } else {
                    missing = true
                }
            }
            for row in array(&data["tasks"])?.iter().filter(|v| v["run"] == *id) {
                let task = text(&row["task"])?;
                let t = tasks.entry(task).or_default();
                let matches = |v: &&Value| v["run"] == *id && v["task"] == task;
                let mut found = false;
                t.unknown |= array(&data["gaps"])?.iter().any(|x| matches(&x));
                for a in array(&data["attempts"])?
                    .iter()
                    .filter(matches)
                    .filter(|a| a["selected"] == 1)
                {
                    found = true;
                    let mut passed = true;
                    let mut failed = false;
                    for criterion in &rule.criteria {
                        let Some(j) = results
                            .iter()
                            .find(|v| v["target"] == a["target"] && v["criterion"] == *criterion)
                        else {
                            passed = false;
                            continue;
                        };
                        if rule.perspective == "actual" {
                            if let (Some(c), Some(time)) = (j["clock"].as_str(), j["t_ns"].as_str())
                            {
                                clocks.insert(c);
                                end = end.max(stream::integer(time)?);
                            } else {
                                missing = true;
                            }
                        }
                        if j["eligible"] != true {
                            t.unsupported = true;
                            passed = false;
                            continue;
                        }
                        passed &= j["verdict"] == "pass";
                        failed |= j["verdict"] == "fail";
                    }
                    t.pass |= passed;
                    t.fail |= failed;
                    t.unknown |= !passed && !failed;
                }
                if !found
                    && (row["disposition"] != "unattempted"
                        || run["state"] != "completed"
                        || !run["manifest_sha"].is_string())
                {
                    t.unknown = true;
                }
            }
        }
        let outcomes = tasks
            .iter()
            .map(|(name, t)| (*name, t.status()))
            .collect::<BTreeMap<_, _>>();
        let count = tasks.values().filter(|v| v.pass).count() as i128;
        let unsupported = outcomes.values().any(|v| *v == "unsupported");
        let mut group = json!({"planned":plan,"tasks":outcomes,"count":format.divide(count,1)?,"clock_ids":clocks,
            "rate":Value::Null,"status":if unsupported{"unsupported"}else if rule.eligibility=="diagnostic"{"diagnostic"}else{"measured"}});
        if clocks.len() > 1 || (!missing && end <= start) {
            group["rate_status"] = json!("invalid");
        } else if missing {
            group["rate_status"] = json!("missing");
        } else {
            group["elapsed_ns"] = json!((end - start).to_string());
            group["rate_status"] = group["status"].clone();
            if !unsupported {
                group["rate"] = json!(
                    rule.rate
                        .divide(count * 3_600_000_000_000, i128::from(end - start))?
                );
            }
        }
        groups.push(group);
    }
    Ok(
        json!({"groups":groups,"format":format,"policy":rule,"counting_unit":"planned_run_revision_task"}),
    )
}

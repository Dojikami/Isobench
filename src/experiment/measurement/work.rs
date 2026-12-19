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
    pub(super) fn matches_load(&self, load: &crate::catalog::Load) -> bool {
        matches!(self.perspective.as_str(), "original" | "retrospective")
            && self.eligibility == load.eligibility
            && self.criteria.as_slice() == [load.criterion.as_str()]
    }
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
pub(super) fn snapshot(
    s: &Store,
    e: &ExperimentId,
    rule: &Rule,
    at: i64,
    inference: bool,
) -> Result<Value> {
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
          q.reviewer,q.report_sha AS reviewed,q.revision AS qualification_revision,q.reviewed_at,
          CAST(q.proof AS TEXT) AS proof,t.clock,t.t_ns
        FROM result_revisions r JOIN assessments a ON a.id=r.selected JOIN evaluations v ON v.id=a.evaluation
        LEFT JOIN evaluation_qualifications q ON q.evaluation=v.id AND q.revision=(
            SELECT max(revision) FROM evaluation_qualifications WHERE evaluation=v.id)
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
    let mut applicability = BTreeMap::new();
    for row in &mut selected {
        let id = text(&row["evaluation"])?.to_owned();
        if !reports.contains_key(&id) {
            let report = assessment::read(s, e, &id)?;
            // A missing finding does not identify the scope. Use the verified
            // approval and preserved boundary, leaving report/1 bytes intact.
            for a in array(&report["inputs"]["attempts"])? {
                let applies = match text(&report["approval"]["scope"])? {
                    "attempts" => true,
                    "submission" => a["boundary"] == "submission",
                    _ => bail!("invalid task scope"),
                };
                applicability.insert((id.clone(), text(&a["target"])?.to_owned()), applies);
            }
            let mut selected_report = json!({"method_sha":report["method_sha"],"qualification":report["qualification"],
                "scope":report["approval"]["scope"],"limitations":report["approval"]["limitations"],"report_sha":row["report_sha"]});
            if inference && report["qualification"] == "operator_evidence" {
                selected_report["approval_expires"] = report["approval"]["expires"].clone();
            }
            reports.insert(id.clone(), selected_report);
        }
        row["applicable"] = json!(
            applicability
                .get(&(id.clone(), text(&row["target"])?.to_owned()))
                .context("unbound work target")?
        );
        let revision = row
            .as_object_mut()
            .unwrap()
            .remove("qualification_revision")
            .unwrap();
        let proof = row.as_object_mut().unwrap().remove("proof").unwrap();
        let mut qualified = false;
        if let Some(raw) = proof.as_str() {
            let q: Proof = wire::decode(raw.as_bytes())?;
            qualified = q.expires > at
                && row["report_sha"] == row["reviewed"]
                && reports[&id]["qualification"] == "operator_evidence";
            row["qualification"] = json!({"revision":revision,"issuer":q.issuer,"evidence_sha":q.evidence_sha,"expires":q.expires,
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
        json!({"verdict_rule":"complete_criteria/2","workload_revision":preview,"runs":runs,"reports":reports,"results":selected,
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
    // Historical M14 cuts predate revision numbers. Their only proof is
    // preserved as revision one by the upgrade. Never reselect on replay.
    if crate::storage::version(&s.db)? >= 1401 {
        let mut lookup = s.db.prepare_cached(
            "SELECT proof FROM evaluation_qualifications
            WHERE evaluation=? AND revision=? AND report_sha=? AND reviewer=?",
        )?;
        for row in array(&data["results"])? {
            if let Some(q) = row.get("qualification") {
                let revision = if data.get("verdict_rule").is_some() {
                    q["revision"]
                        .as_i64()
                        .context("missing qualification revision")?
                } else {
                    1
                };
                let proof: Vec<u8> = lookup.query_row(
                    params![
                        text(&row["evaluation"])?,
                        revision,
                        text(&row["report_sha"])?,
                        text(&row["reviewer"])?
                    ],
                    |r| r.get(0),
                )?;
                ensure!(
                    wire::hash(&proof) == q["proof_sha"],
                    "qualification evidence changed"
                );
            }
        }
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
    // Only already sealed M14 snapshots use the earlier fail-first rule.
    let (complete_criteria, scoped) = match data.get("verdict_rule") {
        None => (false, false),
        Some(rule) if rule == "complete_criteria/1" => (true, false),
        Some(rule) if rule == "complete_criteria/2" => (true, true),
        _ => bail!("unknown work verdict rule"),
    };
    let results = array(&data["results"])?;
    if scoped {
        ensure!(
            results.iter().all(|v| v["applicable"].is_boolean()),
            "missing applicability"
        );
    }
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
                    // Required criteria must all apply to the same target.
                    // An absent judgment cannot establish an exclusion.
                    if scoped
                        && results.iter().any(|v| {
                            v["target"] == a["target"]
                                && rule.criteria.iter().any(|c| v["criterion"] == *c)
                                && v["applicable"] == false
                        })
                    {
                        continue;
                    }
                    found = true;
                    let mut incomplete = false;
                    let mut failed = false;
                    for criterion in &rule.criteria {
                        let Some(j) = results
                            .iter()
                            .find(|v| v["target"] == a["target"] && v["criterion"] == *criterion)
                        else {
                            incomplete = true;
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
                            incomplete = true;
                            continue;
                        }
                        match j["verdict"].as_str() {
                            Some("pass") => {}
                            Some("fail") => failed = true,
                            _ => incomplete = true,
                        }
                    }
                    t.pass |= !failed && !incomplete;
                    t.fail |= failed;
                    t.unknown |= incomplete && (complete_criteria || !failed);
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

#[cfg(test)]
mod tests {
    use super::*;

    // Each pair is one selected target. A second row is another attempt
    // on the same run or a retry of the same planned task.
    fn outcome(pairs: &[(&str, &str)], retry: bool) -> Result<Value> {
        let rule: Rule = serde_json::from_value(
            json!({"criteria":["a","b"],"eligibility":"independent","perspective":"original",
            "rate":{"unit":"tasks_per_hour","precision":18,"scale":0,"rounding":"exact"}}),
        )?;
        let format: Format = serde_json::from_value(
            json!({"unit":"tasks","precision":10,"scale":0,"rounding":"exact"}),
        )?;
        let mut data = json!({"verdict_rule":"complete_criteria/2","runs":[],"tasks":[],"attempts":[],"results":[],"gaps":[]});
        for (i, (a, b)) in pairs.iter().enumerate() {
            let run = if retry { i } else { 0 };
            if retry || i == 0 {
                data["runs"].as_array_mut().unwrap().push(json!({"run":run,"planned":"plan","state":"completed","manifest_sha":"verified"}));
                data["tasks"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"run":run,"task":"one","disposition":"produced"}));
            }
            data["attempts"]
                .as_array_mut()
                .unwrap()
                .push(json!({"run":run,"task":"one","target":i,"selected":1}));
            for (criterion, verdict) in [("a", *a), ("b", *b)] {
                if verdict != "missing" {
                    data["results"].as_array_mut().unwrap().push(json!({"target":i,"criterion":criterion,
                        "applicable":verdict!="excluded", "eligible":!matches!(verdict,"unsupported"|"excluded"),
                        "verdict":if verdict=="unsupported"{"pass"}else{verdict}}));
                }
            }
        }
        Ok(reduce(&data, &rule, &format)?["groups"][0].clone())
    }

    #[test]
    fn scope_is_an_intersection_and_does_not_mask_missing_evidence() -> Result<()> {
        for pair in [
            ("pass", "excluded"),
            ("excluded", "missing"),
            ("excluded", "unsupported"),
        ] {
            assert_eq!(outcome(&[pair], false)?["tasks"]["one"], "inconclusive");
            assert_eq!(
                outcome(&[pair, ("fail", "pass")], false)?["tasks"]["one"],
                "fail"
            );
            assert_eq!(
                outcome(&[pair, ("fail", "missing")], false)?["tasks"]["one"],
                "inconclusive"
            );
            assert_eq!(
                outcome(&[pair, ("fail", "pass"), ("pass", "pass")], true)?["count"],
                "1"
            );
        }
        Ok(())
    }

    #[test]
    fn complete_failure_requires_every_required_verdict() -> Result<()> {
        for (other, status) in [
            ("fail", "fail"),
            ("pass", "fail"),
            ("missing", "inconclusive"),
            ("inconclusive", "inconclusive"),
            ("unsupported", "unsupported"),
        ] {
            for pair in [("fail", other), (other, "fail")] {
                let row = outcome(&[pair], false)?;
                assert_eq!(row["tasks"]["one"], status, "{pair:?}");
                assert_eq!(row["count"], "0");
            }
        }
        Ok(())
    }

    #[test]
    fn attempts_and_retries_never_combine_partial_targets_or_multiply_credit() -> Result<()> {
        for retry in [false, true] {
            for (second, status) in [
                (("fail", "pass"), "fail"),
                (("pass", "missing"), "inconclusive"),
                (("inconclusive", "fail"), "inconclusive"),
                (("unsupported", "fail"), "unsupported"),
                (("pass", "pass"), "pass"),
            ] {
                let row = outcome(&[("pass", "fail"), second], retry)?;
                assert_eq!(row["tasks"]["one"], status);
                assert_eq!(row["count"], if status == "pass" { "1" } else { "0" });
            }
            let disjoint = outcome(&[("pass", "missing"), ("missing", "pass")], retry)?;
            assert_eq!(disjoint["tasks"]["one"], "inconclusive");
            let row = outcome(
                &[("unsupported", "fail"), ("pass", "pass"), ("pass", "pass")],
                retry,
            )?;
            assert_eq!(row["tasks"]["one"], "pass");
            assert_eq!(row["count"], "1");
        }
        Ok(())
    }
}

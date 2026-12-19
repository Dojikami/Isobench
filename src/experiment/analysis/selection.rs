//! Selection records point into the verified experiment-wide cut. Compare
//! private conditions in memory, retaining only field-level matches.
use super::*;

pub(super) fn variable(field: &str) -> bool {
    matches!(
        field,
        "pins.inference.adapter_sha"
            | "pins.inference.destination"
            | "pins.inference.model"
            | "pins.tool.adapter_sha"
            | "pins.tool.destination"
            | "pins.workload_sha"
            | "pins.session_sha"
            | "pins.environment_sha"
            | "pins.roles.executor"
    ) || field.strip_prefix("config.").is_some_and(wire::id)
}

type Conditions = BTreeMap<String, String>;
fn fields(out: &mut Conditions, prefix: &str, v: &Value) -> Result<()> {
    if let Some(map) = v.as_object().filter(|m| !m.is_empty()) {
        for (key, value) in map {
            // Dotted names in nested objects are not interchangeable with paths.
            let name = key.replace('~', "~0").replace('.', "~1");
            fields(out, &format!("{prefix}.{name}"), value)?;
        }
    } else {
        out.insert(prefix.into(), pin(v)?);
    }
    Ok(())
}

fn runs(db: &Connection, e: &str) -> Result<Vec<Value>> {
    query::rows(
        db,
        "SELECT p.id AS planned,p.combination,p.repetition,x.id AS run,x.state,x.predecessor,
        v.id AS original,v.outcome,v.gap,w.manifest_sha,o.actor,o.id AS operation,d.instance_sha,
        d.configuration,d.contract_sha FROM planned_runs p
        LEFT JOIN executions x ON x.planned=p.id
        LEFT JOIN evaluations v ON v.source_run=x.id AND v.predecessor IS NULL
        LEFT JOIN publications w ON w.run=x.id
        LEFT JOIN operations o ON o.activity=x.activity AND o.action='execute'
        LEFT JOIN admissions d ON d.operation=o.id
        WHERE p.experiment=? ORDER BY p.combination,p.repetition,x.rowid",
        e,
    )
}

fn configuration(db: &Connection, e: &str, conditions: &mut Conditions) -> Result<Value> {
    let (preview, raw): (String, Vec<u8>) = db.query_row(
        "SELECT preview,frozen FROM plans WHERE experiment=? AND revision=1",
        [e],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let d: Definition = wire::decode(&raw)?;
    d.validate()?;
    let mut plan = serde_json::to_value(&d.plan)?;
    plan.as_object_mut().unwrap().remove("config");
    fields(conditions, "workload", &plan)?;
    fields(conditions, "pins", &serde_json::to_value(&d.pins)?)?;
    conditions.insert("protected_inputs".into(), pin(&d.key)?);
    conditions.insert("controller".into(), d.controller.clone());
    let mut settings = BTreeMap::new();
    let mut omitted = vec![];
    let mut capture = |c: usize, v: &Value| -> Result<()> {
        let mut map = Conditions::new();
        if let Some(obj) = v.as_object().filter(|m| m.keys().all(|k| wire::id(k))) {
            for (k, v) in obj {
                map.insert(format!("config.{k}"), pin(v)?);
            }
        } else {
            map.insert("config".into(), pin(v)?);
        }
        settings.insert(c.to_string(), map);
        Ok(())
    };
    if let Some(sel) = &d.selection {
        let selection = serde_json::to_value(sel)?;
        let resolution = &selection["resolution"];
        let request = &resolution["request"];
        for key in ["source", "profile"] {
            conditions.insert(format!("catalog.{key}"), pin(&request[key])?);
        }
        for key in ["definitions", "executor_mediation", "reviews"] {
            conditions.insert(format!("catalog.{key}"), pin(&resolution[key])?);
        }
        for row in array(&resolution["combinations"])? {
            let c = row["combination"].as_u64().context("combination")? as usize;
            if !array(&row["excluded"])?.is_empty() {
                omitted.push(json!({"combination":c,"rule_sha":pin(&row["excluded"])?}));
            } else {
                capture(c, &row["settings"])?;
            }
        }
    } else {
        capture(1, &d.plan.config)?;
    }
    Ok(
        json!({"preview_sha":preview,"plan_revision":1,"settings":settings,
        "plan_exclusions":omitted,"runs":runs(db,e)?}),
    )
}

fn policy(v: &Value) -> Value {
    let mut p = v.clone();
    if let Some(q) = p.as_object_mut() {
        q.remove("evidence");
        q.remove("expires");
    }
    p
}

pub(super) const QUALIFICATION_FIELDS: [&str; 2] = [
    "evaluation.qualification.conditions",
    "evaluation.qualification.limitations",
];

// Compare the proof that applied at the cut, never the latest renewal. Match
// by logical coordinates because record and reviewer identities are local.
fn qualifications(data: &Value, spec: &Specification, conditions: &mut Conditions) -> Result<()> {
    let mut coordinates = BTreeMap::new();
    let mut executions = BTreeMap::new();
    for run in array(&data["runs"])? {
        let c = run["combination"].as_u64().context("combination")? as usize;
        let n = run["repetition"].as_u64().context("repetition")? as usize;
        if !spec
            .exclusions
            .iter()
            .any(|x| (x.combination, x.repetition) == (c, n))
        {
            // Work snapshots retain execution order. Attempt numbers can
            // restart on a retry of the same planned repetition.
            let ordinal = executions.entry((c, n)).or_insert(0_usize);
            coordinates.insert(text(&run["run"])?, (c, n, *ordinal));
            *ordinal += 1;
        }
    }
    let mut scopes = BTreeSet::new();
    let mut limits = BTreeSet::new();
    for result in array(&data["results"])? {
        let proof = &result["qualification"];
        if proof.is_null() || result["applicable"] != true || result["eligible"] != true {
            continue;
        }
        let Some(pair) = coordinates.get(text(&result["run"])?) else {
            continue;
        };
        let key = (
            pair,
            text(&result["criterion"])?,
            text(&result["task"])?,
            result["number"].as_i64(),
        );
        scopes.insert((key, pin(&proof["conditions"])?));
        limits.insert((key, pin(&proof["limitations"])?));
    }
    conditions.insert(QUALIFICATION_FIELDS[0].into(), pin(&json!(scopes))?);
    conditions.insert(QUALIFICATION_FIELDS[1].into(), pin(&json!(limits))?);
    Ok(())
}

fn definitions(
    db: &Connection,
    cut: &Value,
    out: &mut Value,
    conditions: &mut Conditions,
) -> Result<()> {
    let input = &cut["input"];
    let data = &input["data"];
    let bytes: Vec<u8> = db.query_row(
        "SELECT definition FROM metrics WHERE experiment=? AND name=? AND revision=?",
        params![
            text(&input["experiment"])?,
            text(&input["name"])?,
            input["revision"].as_i64()
        ],
        |r| r.get(0),
    )?;
    let mut m = measurement::portable_metric(&bytes)?;
    ensure!(
        m["reduction"] != "inference",
        "use the exact operating range query"
    );
    m["qualification"] = policy(&m["qualification"]);
    fields(conditions, "metric", &m)?;
    out["metric"] = m;
    conditions.insert(
        "measurement.controller".into(),
        text(&input["controller"])?.into(),
    );
    for k in ["maximum", "reserve"] {
        conditions.insert(format!("collection.{k}"), pin(&input["collection"][k])?);
    }
    if data["reports"].is_object() {
        conditions.insert("work.verdict_rule".into(), pin(&data["verdict_rule"])?);
        let mut methods: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut selected = vec![];
        for result in array(&data["results"])? {
            let report = &data["reports"][text(&result["evaluation"])?];
            let method = text(&report["method_sha"])?;
            methods
                .entry(text(&result["criterion"])?.into())
                .or_default()
                .insert(method.into());
            selected.push(json!({"result":result["id"],"evaluation":result["evaluation"],
                "assessment":result["selected"],"target":result["target"],"report_sha":result["report_sha"],
                "method_sha":method,"criterion":result["criterion"],"applicable":result["applicable"],
                "eligible":result["eligible"],"qualification":result["qualification"]["proof_sha"]}));
        }
        fields(conditions, "evaluation", &json!(methods))?;
        out["methods"] = json!(methods);
        out["selected"] = json!(selected);
    } else {
        let mut sources = vec![];
        for (index, src) in array(&data["sources"])?.iter().enumerate() {
            let mut reg = src["registration"].clone();
            let mut comparable = reg.clone();
            comparable
                .as_object_mut()
                .context("source")?
                .remove("registration_sha");
            comparable["qualification"] = policy(&reg["qualification"]);
            if let Some(run) = reg["run"].as_str() {
                let row = array(&out["runs"])?
                    .iter()
                    .find(|r| r["run"] == run)
                    .context("unbound source")?;
                comparable["run"] = json!([
                    row["combination"],
                    row["repetition"],
                    row["predecessor"].is_string()
                ]);
            }
            fields(conditions, &format!("source.{index}"), &comparable)?;
            reg.as_object_mut().unwrap().remove("qualification");
            sources.push(reg);
        }
        out["sources"] = json!(sources);
    }
    Ok(())
}

// Never give a reader a standalone digest of a guessable answer or setting.
// Preview and artifact pins bind the original inputs for authorized replay.
pub(super) fn classify(inputs: &mut [Value]) -> Result<()> {
    fn classify_map(map: &mut Value, reference: Option<&Value>) -> Result<()> {
        for (key, value) in map.as_object_mut().context("condition map")? {
            *value = json!(reference.is_none_or(|r| r.get(key) == Some(value)));
        }
        Ok(())
    }
    let (first, rest) = inputs.split_first_mut().context("missing reference")?;
    if let Some(peer) = rest.first_mut() {
        classify_map(&mut peer["conditions"], Some(&first["conditions"]))?;
        for (key, map) in peer["settings"].as_object_mut().context("configuration")? {
            classify_map(map, Some(&first["settings"][key]))?;
        }
    }
    classify_map(&mut first["conditions"], None)?;
    for map in first["settings"]
        .as_object_mut()
        .context("configuration")?
        .values_mut()
    {
        classify_map(map, None)?;
    }
    Ok(())
}

pub(super) fn snapshot(
    s: &Store,
    e: &ExperimentId,
    id: &str,
    spec: &Specification,
    cut: &Value,
    historical: Option<&Value>,
) -> Result<Value> {
    let mut conditions = Conditions::new();
    let mut v = configuration(&s.db, e.as_str(), &mut conditions)?;
    if let Some(original) = historical {
        v["runs"] = original["runs"].clone();
    }
    definitions(&s.db, cut, &mut v, &mut conditions)?;
    let input = &cut["input"];
    let work = v["metric"]["reduction"] == "work";
    if work {
        qualifications(&input["data"], spec, &mut conditions)?;
    }
    ensure!(work == (spec.value != "value"), "wrong measurement family");
    let grouping = v["metric"]["group"].clone();
    let group = text(&grouping)?;
    ensure!(
        matches!(
            group,
            "run" | "planned_run" | "experiment" | "action" | "resource" | "actor"
        ),
        "use a run or aggregate metric"
    );
    let aggregate = !matches!(group, "run" | "planned_run");
    ensure!(
        (aggregate && group != "experiment") == spec.group.is_some()
            && spec.group.as_deref().is_none_or(wire::id)
            && (!aggregate || spec.exclusions.is_empty()),
        "invalid group or aggregate exclusion"
    );
    let format = if spec.value == "rate" {
        &v["metric"]["work"]["rate"]
    } else {
        &v["metric"]["output"]
    };
    v["format"] = format.clone();
    v["aggregate"] = json!(aggregate);
    v["scope"] = json!(if work { "planned_run" } else { group });
    v["experiment"] = json!(e);
    v["measurement"] = json!(id);
    v["measurement_schema"] = cut["schema"].clone();
    v["artifact"] = cut["artifact"].clone();
    v["inputs_sha"] = json!(wire::digest(input)?);
    v["data_sha"] = cut["data_sha"].clone();
    v["definition_sha"] = input["definition_sha"].clone();
    v["cutoff"] = input["cutoff"].clone();
    v["computed_at"] = input["computed_at"].clone();
    v["samples"] = samples(cut, &v, spec)?;
    if !work {
        let output = &cut["output"];
        v["quality"] = json!({"status":output["status"],"invalid":output["invalid"],"unsupported":output["unsupported"]});
        if group != "resource" {
            let (scope, partial) = observed(&s.db, e.as_str(), &v, output)?;
            conditions.insert("observation.operations".into(), pin(&scope)?);
            v["partial_run_coverage"] = json!(partial);
        }
    }
    v["conditions"] = json!(conditions);
    v["limitations"] = match historical {
        Some(old) => old["limitations"].clone(),
        None => json!(limitations(&s.db, e.as_str(), cut, &v)?),
    };
    Ok(v)
}

fn observed(db: &Connection, e: &str, v: &Value, output: &Value) -> Result<(Value, bool)> {
    let mut lookup=db.prepare_cached("SELECT o.id,o.run,o.action,o.actor FROM observations b JOIN operations o ON o.id=b.operation
        WHERE b.experiment=? AND b.source=? AND b.seq=? AND b.disposition<>'conflict'")?;
    let mut actions: BTreeMap<String, BTreeMap<String, (String, String)>> = BTreeMap::new();
    for group in array(&output["groups"])? {
        if v["aggregate"] == true && group["group"] != v["samples"][0]["selected_group"] {
            continue;
        }
        for pair in array(&group["observations"])? {
            let (op, run, action, actor): (String, String, String, String) = lookup
                .query_row(params![e, text(&pair[0])?, text(&pair[1])?], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?;
            actions.entry(run).or_default().insert(op, (action, actor));
        }
    }
    let mut scope = vec![];
    let mut partial = false;
    for run in array(&v["runs"])? {
        if v["aggregate"] != true
            && array(&v["samples"])?
                .iter()
                .any(|r| r["planned"] == run["planned"] && r["included"] == false)
        {
            continue;
        }
        let mut operations: Vec<_> = actions
            .get(run["run"].as_str().unwrap_or_default())
            .into_iter()
            .flat_map(|ops| ops.values())
            .collect();
        partial |= operations.is_empty();
        operations.sort();
        scope.push(json!([run["combination"], run["repetition"], operations]));
    }
    Ok((json!(scope), partial))
}

// Work gives no credit for either a gap or an explicit uncertain verdict.
// Only the latter can support a complete verified-work observation.
fn assessed_uncertainty(
    data: &Value,
    planned: &Value,
    task: &str,
    criteria: &[Value],
) -> Result<bool> {
    let results = array(&data["results"])?;
    let gaps = array(&data["gaps"])?;
    let mut assessed = false;
    for run in array(&data["runs"])?
        .iter()
        .filter(|r| r["planned"] == *planned)
    {
        let matches = |r: &&Value| r["run"] == run["run"] && r["task"] == task;
        if run["state"] != "completed" || gaps.iter().any(|g| matches(&g)) {
            return Ok(false);
        }
        for attempt in array(&data["attempts"])?
            .iter()
            .filter(matches)
            .filter(|a| a["selected"] == 1)
        {
            for criterion in criteria {
                let Some(result) = results
                    .iter()
                    .find(|r| r["target"] == attempt["target"] && r["criterion"] == *criterion)
                else {
                    return Ok(false);
                };
                if result["applicable"] != true || result["eligible"] != true {
                    return Ok(false);
                }
                if result["verdict"] == "inconclusive" {
                    if result["limitation"] != "assessor_uncertain" {
                        return Ok(false);
                    }
                    assessed = true;
                }
            }
        }
    }
    Ok(assessed)
}

fn samples(cut: &Value, v: &Value, spec: &Specification) -> Result<Value> {
    let groups = array(&cut["output"]["groups"])?;
    let runs = array(&v["runs"])?;
    let unavailable = match cut["output"]["status"].as_str() {
        Some("invalid" | "unsupported") => &cut["output"]["status"],
        _ => &Value::Null,
    };
    if v["aggregate"] == true {
        let key = spec.group.as_deref().unwrap_or(text(&v["experiment"])?);
        let group = groups
            .iter()
            .find(|g| g["group"] == key)
            .unwrap_or(&Value::Null);
        return Ok(
            json!([{"combination":0,"repetition":0,"status":group.get("status").unwrap_or(unavailable),"value":group["value"],
            "selected_group":key,"included":true}]),
        );
    }
    let mut rows = vec![];
    for run in runs.iter().filter(|r| r["predecessor"].is_null()) {
        let c = run["combination"].as_u64().context("combination")? as usize;
        let n = run["repetition"].as_u64().context("repetition")? as usize;
        let excluded = spec
            .exclusions
            .iter()
            .any(|x| x.combination == c && x.repetition == n);
        let group = groups
            .iter()
            .find(|g| {
                if spec.value == "value" {
                    g["group"] == run["run"]
                } else {
                    g["planned"] == run["planned"]
                }
            })
            .unwrap_or(&Value::Null);
        let status = if spec.value == "rate" {
            &group["rate_status"]
        } else {
            group.get("status").unwrap_or(unavailable)
        };
        let mut row = json!({"combination":c,"repetition":n,"included":!excluded,"planned":run["planned"],
            "value":group[&spec.value],"status":status,"elapsed_ns":group["elapsed_ns"]});
        if let Some(tasks) = group["tasks"].as_object() {
            let mut outcomes = BTreeMap::new();
            let mut unresolved = false;
            for (task, verdict) in tasks {
                *outcomes.entry(text(verdict)?).or_insert(0) += 1;
                if verdict == "inconclusive"
                    && !assessed_uncertainty(
                        &cut["input"]["data"],
                        &run["planned"],
                        task,
                        array(&v["metric"]["work"]["criteria"])?,
                    )?
                {
                    unresolved = true;
                }
            }
            row["unresolved"] = json!(unresolved);
            row["outcomes"] = json!(outcomes);
        }
        rows.push(row);
    }
    ensure!(
        rows.iter().filter(|r| r["included"] == false).count() == spec.exclusions.len(),
        "exclusion outside plan"
    );
    Ok(json!(rows))
}

// This check also runs on every read. The stored copy reflects only what
// was known when the revision was recorded.
pub(super) fn limitations(
    db: &Connection,
    e: &str,
    cut: &Value,
    v: &Value,
) -> Result<BTreeSet<&'static str>> {
    let data = &cut["input"]["data"];
    let current = runs(db, e)?;
    let mut issues = selection_issues(
        db,
        e,
        data,
        &current,
        v["metric"]["work"]["eligibility"] == "independent",
    )?;
    if array(&v["runs"])? != current {
        issues.insert("execution_history_changed");
    }
    if !array(&cut["coverage_changed_since_cutoff"])?.is_empty() {
        issues.insert("source_coverage_changed");
    }
    if !data["reports"].is_object() && v["partial_run_coverage"] == true {
        issues.insert("partial_run_coverage");
    }
    Ok(issues)
}

// The same known defects and superseding judgments govern analysis and
// current range use. A replay of a historical measurement never calls this.
pub(in crate::experiment) fn work_limitations(
    db: &Connection,
    e: &str,
    data: &Value,
    independent: bool,
) -> Result<BTreeSet<&'static str>> {
    selection_issues(db, e, data, &runs(db, e)?, independent)
}

fn selection_issues(
    db: &Connection,
    e: &str,
    data: &Value,
    current: &[Value],
    independent: bool,
) -> Result<BTreeSet<&'static str>> {
    let mut issues = BTreeSet::new();
    if db.query_row("SELECT EXISTS(SELECT 1 FROM collection_profiles WHERE experiment=? AND blocked IS NOT NULL)",[e],|r|r.get::<_,bool>(0))?{
        issues.insert("essential_capture_unavailable");
    }
    if let Some(reports) = data["reports"].as_object() {
        if data["verdict_rule"] != "complete_criteria/2" {
            issues.insert("historical_verdict_scope");
        }
        let at_cut = array(&data["runs"])?;
        if at_cut.len() != current.len()
            || current.iter().any(|r| {
                !at_cut.iter().any(|old| {
                    old["run"] == r["run"]
                        && old["state"] == r["state"]
                        && old["outcome"] == r["outcome"]
                })
            })
        {
            issues.insert("work_cut_precedes_execution");
        }
        let mut newer = db.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM result_revisions
            WHERE predecessor=? AND perspective<>'exploratory')",
        )?;
        for result in array(&data["results"])? {
            if newer.query_row([text(&result["id"])?], |r| r.get::<_, bool>(0))? {
                issues.insert("newer_result");
            }
        }
        // A defect applies to the selected method wherever it was used.
        // Never surface the other experiment, target, or review text.
        let mut corrections =
            db.prepare("SELECT policy FROM evaluations WHERE kind='correction'")?;
        for row in corrections.query_map([], |r| r.get::<_, Vec<u8>>(0))? {
            let review: crate::evaluation::Review = wire::decode(&row?)?;
            let old = review
                .policy
                .corrects
                .as_deref()
                .context("missing correction reference")?;
            if reports.values().any(|r| r["method_sha"] == old) {
                issues.insert("method_under_correction");
            }
            // A diagnostic cut can illustrate what changed. Only selection
            // under the independent rule checks the revised qualifications.
            if !independent {
                let corrected = review.policy.method()?;
                if reports.values().any(|r| r["method_sha"] == corrected) {
                    issues.insert("correction_requires_independent_review");
                }
            }
        }
    } else {
        let ops = array(&data["operations"])?;
        if current.iter().any(|r| {
            r["operation"].is_string()
                && !ops
                    .iter()
                    .any(|o| o["id"] == r["operation"] && o["state"] != "running")
        }) {
            issues.insert("observation_cut_precedes_execution");
        }
    }
    Ok(issues)
}

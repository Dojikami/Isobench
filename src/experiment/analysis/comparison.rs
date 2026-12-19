//! Deterministic equal-weight summaries and paired differences. Never pool
//! configurations or infer a point estimate across an incomplete cohort.
use super::*;

fn differences(a: &Value, b: &Value, out: &mut BTreeSet<String>) -> Result<()> {
    for map in [a, b] {
        for k in map.as_object().context("missing condition map")?.keys() {
            if a.get(k) != b.get(k) {
                out.insert(k.to_owned());
            }
        }
    }
    Ok(())
}

fn check_controls(
    spec: &Specification,
    left: &Value,
    right: &Value,
    issues: &mut BTreeSet<String>,
) -> Result<BTreeSet<String>> {
    let mut changed = BTreeSet::new();
    differences(&left["conditions"], &right["conditions"], &mut changed)?;
    let mut planned = BTreeSet::new();
    for settings in [&left["settings"], &right["settings"]] {
        for key in settings.as_object().context("missing settings")?.keys() {
            let a = &left["settings"][key];
            let b = &right["settings"][key];
            if a.is_null() || b.is_null() {
                issues.insert("plan.combinations".into());
                continue;
            }
            let combination = key.parse::<u64>()?;
            if left["aggregate"] == true
                || array(&left["samples"])?
                    .iter()
                    .any(|r| included(r) && r["combination"] == combination)
            {
                differences(a, b, &mut changed)?;
            }
        }
    }
    for field in changed {
        if spec.treatments.contains(&field) {
            planned.insert(field);
        } else {
            issues.insert(field);
        }
    }
    if left["plan_exclusions"] != right["plan_exclusions"] {
        issues.insert("plan.exclusions".into());
    }
    for treatment in &spec.treatments {
        if !planned.contains(treatment) {
            issues.insert(format!("unobserved_treatment.{treatment}"));
        }
    }
    for control in &spec.controls {
        let parse = |s: &str| control.format.parse(s);
        let a = parse(&control.reference)?;
        let b = parse(&control.candidate)?;
        let min = parse(&control.minimum)?;
        let max = parse(&control.maximum)?;
        let margin = parse(&control.tolerance)?;
        ensure!(margin >= 0 && min <= max, "invalid control bounds");
        if !(min..=max).contains(&a) || !(min..=max).contains(&b) || (a - b).abs() > margin {
            issues.insert(format!("control.{}", control.field));
        }
    }
    Ok(planned)
}

fn included(row: &Value) -> bool {
    row["included"] == true
}

fn cohort(
    v: &Value,
    issues: &mut BTreeSet<String>,
    warnings: &mut BTreeSet<String>,
) -> Result<Value> {
    for limitation in array(&v["limitations"])? {
        issues.insert(text(limitation)?.into());
    }
    if v["metric"]["work"]["eligibility"] == "diagnostic" {
        warnings.insert("diagnostic_only".into());
    }
    if v["metric"]["work"]["perspective"] == "retrospective" {
        warnings.insert("retrospective_original_intervals".into());
    }
    if let Some(methods) = v["methods"].as_object() {
        for (criterion, set) in methods {
            if array(set)?.len() != 1 {
                issues.insert(format!("mixed_methods.{criterion}"));
            }
        }
    }
    let rows = array(&v["samples"])?;
    let mut states = BTreeMap::new();
    let mut outcomes = BTreeMap::new();
    let mut eligible = 0;
    let mut planned = BTreeSet::new();
    for run in array(&v["runs"])? {
        planned.insert(text(&run["planned"])?);
        let state = run["state"].as_str().unwrap_or("missing");
        *states.entry(state).or_insert(0) += 1;
        if v["aggregate"] != true
            && rows
                .iter()
                .any(|r| !included(r) && r["planned"] == run["planned"])
        {
            continue;
        }
        if v["scope"] != "planned_run" {
            if state != "completed" {
                issues.insert("incomplete_execution".into());
            }
            if v["scope"] == "run" && run["predecessor"].is_string() {
                issues.insert("unattributed_retry".into());
            }
        }
        if matches!(state, "pending" | "running" | "missing") {
            issues.insert("unfinished_plan".into());
        }
        if run["instance_sha"].is_string() {
            warnings.insert("instance_specific".into());
        }
    }
    for row in rows.iter().filter(|r| included(r)) {
        let status = row["status"].as_str().unwrap_or("missing");
        if let Some(tasks) = row["outcomes"].as_object() {
            for (verdict, n) in tasks {
                *outcomes.entry(verdict).or_insert(0_u64) +=
                    n.as_u64().context("invalid verdict count")?;
                match verdict.as_str() {
                    "pass" | "fail" => {}
                    "inconclusive" if row["unresolved"] == false => {
                        warnings.insert("inconclusive_without_credit".into());
                    }
                    "unattempted" => {
                        warnings.insert("unattempted_without_credit".into());
                    }
                    _ => {
                        issues.insert(format!("task.{verdict}"));
                    }
                }
            }
        }
        if !matches!(status, "measured" | "diagnostic") || !row["value"].is_string() {
            issues.insert(format!("sample.{status}"));
        } else {
            eligible += 1;
        }
    }
    if v["scope"] == "resource" {
        warnings.insert("shared_resource_no_run_attribution".into());
    }
    if v["aggregate"] == true {
        warnings.insert("experiment_aggregate".into());
    }
    let excluded = rows.iter().filter(|r| !included(r)).count();
    if excluded > 0 {
        warnings.insert("review_exclusion_evidence".into());
    }
    if rows.len() == excluded {
        issues.insert("no_included_observations".into());
    }
    Ok(
        json!({"planned":planned.len(),"executions":states,"excluded":excluded,"denominator":planned.len()-excluded,
        "samples":rows.len()-excluded,"available":eligible,"outcomes":outcomes}),
    )
}

fn coordinate(row: &Value) -> Result<(u64, u64)> {
    Ok((
        row["combination"].as_u64().context("combination")?,
        row["repetition"].as_u64().context("repetition")?,
    ))
}

#[derive(Default)]
struct Pairs {
    reference: Vec<i128>,
    candidate: Vec<i128>,
    delta: Vec<i128>,
}

fn describe(values: &[i128], source: &Format, summary: &Format) -> Result<Value> {
    let n = values.len() as i128;
    let sum = values
        .iter()
        .try_fold(0_i128, |acc, v| acc.checked_add(*v))
        .context("sum overflow")?;
    let low = *values.iter().min().context("empty sample")?;
    let high = *values.iter().max().unwrap();
    Ok(
        json!({"n":n as usize,"mean":summary.divide(sum,source.factor()*n)?,
        "observed_range":[summary.divide(low,source.factor())?,summary.divide(high,source.factor())?]}),
    )
}

pub(super) fn calculate(spec: &Specification, inputs: &[Value]) -> Result<Value> {
    let left = inputs.first().context("missing baseline")?;
    let right = inputs.get(1);
    let fmt: Format = serde_json::from_value(left["format"].clone())?;
    let margin = fmt.parse(&spec.tolerance)?;
    ensure!(margin >= 0, "negative tolerance");
    let default = if spec.value == "count" {
        Format {
            precision: 18,
            scale: fmt.scale.max(3),
            ..fmt.clone()
        }
    } else {
        fmt.clone()
    };
    let summary = spec.summary_format.as_ref().unwrap_or(&default);
    summary.validate()?;
    ensure!(
        summary.unit == fmt.unit && summary.scale >= fmt.scale,
        "incompatible summary format"
    );
    let mut issues = BTreeSet::new();
    let mut warnings = BTreeSet::from([
        "observational_only".to_string(),
        "deployment_unqualified".to_string(),
    ]);
    let cohorts = inputs
        .iter()
        .map(|v| cohort(v, &mut issues, &mut warnings))
        .collect::<Result<Vec<_>>>()?;
    let mut planned = BTreeSet::new();
    let rows = array(&left["samples"])?;
    if let Some(other) = right {
        planned = check_controls(spec, left, other, &mut issues)?;
        if left["format"] != other["format"] {
            issues.insert("numeric_interpretation".into());
        }
        let population = |v: &Value| -> Result<BTreeMap<_, _>> {
            let mut population = BTreeMap::new();
            for run in array(&v["runs"])? {
                let coordinate = coordinate(run)?;
                let actors = population.entry(coordinate).or_insert_with(BTreeSet::new);
                if let Some(actor) = run["actor"].as_str() {
                    actors.insert(actor.to_owned());
                }
            }
            Ok(population)
        };
        let a = population(left)?;
        let b = population(other)?;
        if a.keys().ne(b.keys()) {
            issues.insert("plan.repetitions".into());
        } else if a != b {
            issues.insert("execution.actor".into());
        }
        let peer = array(&other["samples"])?;
        if rows.len() != peer.len()
            || rows.iter().zip(peer).any(|(a, b)| {
                coordinate(a).ok() != coordinate(b).ok() || included(a) != included(b)
            })
        {
            issues.insert("plan.repetitions".into());
        }
    }
    if spec
        .baseline
        .as_ref()
        .is_some_and(|b| b.validation != "reviewed")
    {
        issues.insert("baseline.reference_only".into());
    }
    let mut summaries = vec![];
    if issues.is_empty() {
        let mut by_combination: BTreeMap<u64, Pairs> = BTreeMap::new();
        for (i, row) in rows.iter().enumerate().filter(|(_, r)| included(r)) {
            let pair = by_combination.entry(coordinate(row)?.0).or_default();
            let a = fmt.parse(text(&row["value"])?)?;
            pair.reference.push(a);
            if let Some(peer) = right {
                let b = fmt.parse(text(&peer["samples"][i]["value"])?)?;
                pair.candidate.push(b);
                pair.delta.push(b - a);
            }
        }
        for (combination, pairs) in by_combination {
            let mut row = json!({"combination":combination,"reference":describe(&pairs.reference,&fmt,summary)?});
            if pairs.reference.len() < 2 {
                warnings.insert("no_replication_variance".into());
            }
            if right.is_some() {
                row["candidate"] = describe(&pairs.candidate, &fmt, summary)?;
                row["effect"] = describe(&pairs.delta, &fmt, summary)?;
                // Decide from coefficients before rounding the published mean.
                let sum: i128 = pairs.delta.iter().sum();
                row["within_tolerance"] = json!(sum.abs() <= margin * pairs.delta.len() as i128);
            }
            summaries.push(row);
        }
    }
    let status = if !issues.is_empty() {
        "incomparable"
    } else if right.is_some() {
        "comparable"
    } else {
        "descriptive"
    };
    Ok(
        json!({"method":"paired_mean/1","weighting":"equal_within_combination","uncertainty":"observed_range",
        "effect_direction":"candidate_minus_reference","format":summary,"conversion":"identity",
        "source_format":fmt,"tolerance":spec.tolerance,"value":spec.value,"scope":left["scope"],
        "perspective":left["metric"]["work"]["perspective"],"eligibility":left["metric"]["work"]["eligibility"],
        "status":status,"offending_fields":issues,"limitations":warnings,"planned_differences":planned,
        "cohorts":cohorts,"summaries":summaries}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> Specification {
        serde_json::from_value(json!({"schema":"analysis/1","name":"paired","revision":1,
            "reason":"exercise arithmetic","measurement":"a","value":"value","tolerance":"0.01","treatments":[]})).unwrap()
    }

    fn side(values: &[&str]) -> Value {
        let mut runs = vec![];
        let mut samples = vec![];
        for (i, value) in values.iter().enumerate() {
            runs.push(json!({"combination":1,"repetition":i+1,"actor":format!("worker{i}"),"state":"completed","planned":i.to_string()}));
            samples.push(json!({"combination":1,"repetition":i+1,"value":value,"planned":i.to_string(),"included":true,"status":"measured"}));
        }
        json!({"format":{"unit":"ms","precision":18,"scale":2,"rounding":"half_even"},
            "runs":runs,"scope":"run","samples":samples,"settings":{"1":{}},"conditions":{},"limitations":[]})
    }

    #[test]
    fn exact_threshold_precedes_rounding() -> Result<()> {
        let sides = [
            side(&["10.00", "10.00", "10.00"]),
            side(&["10.00", "10.02", "10.02"]),
        ];
        let result = calculate(&spec(), &sides)?;
        let summary = &result["summaries"][0];
        assert_eq!(summary["effect"]["mean"], "0.01");
        assert_eq!(summary["effect"]["observed_range"], json!(["0.00", "0.02"]));
        assert_eq!(summary["within_tolerance"], false);
        let mut exact = spec();
        let mut format: Format = serde_json::from_value(sides[0]["format"].clone())?;
        format.rounding = measurement::decimal::Rounding::Exact;
        exact.summary_format = Some(format);
        assert!(calculate(&exact, &sides).is_err());
        Ok(())
    }

    #[test]
    fn verified_rates_use_equal_weight_and_keep_inconclusive_tasks() -> Result<()> {
        let mut s = spec();
        s.value = "rate".into();
        let mut a = side(&["4.00", "3.00"]);
        a["format"]["unit"] = json!("tasks_per_hour");
        a["scope"] = json!("planned_run");
        a["samples"][0]["outcomes"] = json!({"pass":2});
        a["samples"][1]["outcomes"] = json!({"pass":1,"inconclusive":1});
        a["samples"][1]["unresolved"] = json!(false);
        let result = calculate(&s, &[a.clone()])?;
        assert_eq!(result["summaries"][0]["reference"]["mean"], "3.50");
        assert_eq!(result["cohorts"][0]["outcomes"]["inconclusive"], 1);
        a["samples"][1]["unresolved"] = json!(true);
        assert_eq!(calculate(&s, &[a.clone()])?["summaries"], json!([]));
        a["samples"][1]["outcomes"] = json!({"pass":2});
        a["samples"][1]["value"] = json!("6.00");
        a["metric"] = json!({"work":{"perspective":"retrospective"}});
        let revised = calculate(&s, &[a])?;
        assert_eq!(revised["summaries"][0]["reference"]["mean"], "5.00");
        assert_eq!(revised["perspective"], "retrospective");
        Ok(())
    }

    #[test]
    fn aggregate_is_not_a_single_repetition() -> Result<()> {
        let mut a = side(&["1.00"]);
        a["aggregate"] = json!(true);
        a["scope"] = json!("resource");
        let mut b = a.clone();
        b["runs"] = side(&["1.00", "2.00"])["runs"].take();
        let result = calculate(&spec(), &[a, b])?;
        assert_eq!(result["offending_fields"], json!(["plan.repetitions"]));
        assert_eq!(result["summaries"], json!([]));
        Ok(())
    }

    #[test]
    fn check_each_actor_and_only_credit_included_treatments() -> Result<()> {
        let mut a = side(&["1.00", "2.00"]);
        let mut b = a.clone();
        b["runs"][0]["actor"] = json!("worker1");
        b["runs"][1]["actor"] = json!("worker0");
        let result = calculate(&spec(), &[a.clone(), b])?;
        assert_eq!(result["offending_fields"], json!(["execution.actor"]));
        a["runs"][1]["combination"] = json!(2);
        a["samples"][1]["combination"] = json!(2);
        a["samples"][1]["included"] = json!(false);
        a["settings"]["2"] = json!({"config.factor":true});
        let mut b = a.clone();
        b["settings"]["2"]["config.factor"] = json!(false);
        let mut s = spec();
        s.treatments.push("config.factor".into());
        let result = calculate(&s, &[a, b])?;
        assert_eq!(
            result["offending_fields"],
            json!(["unobserved_treatment.config.factor"])
        );
        Ok(())
    }
}

use crate::controller::Record;
use anyhow::{Result, ensure};
use contracts::*;
use serde::Serialize;
use serde_json::{Value, json};
mod ablation;
pub use ablation::ablation;
mod programs;
pub use programs::{program_report, trace};

#[derive(Serialize, Default)]
struct Counts {
    correct: usize,
    assessed: usize,
}
#[derive(Serialize, Default)]
struct Summary {
    variant: String,
    planned: u32,
    evaluated: u32,
    search: Counts,
    validation: Counts,
    calls: usize,
    call_us: u64,
    reported_generated_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    panel: Option<PanelStats>,
}

#[derive(Serialize, Default)]
pub(crate) struct PanelStats {
    assessed: usize,
    agreements: usize,
    arbitrations: usize,
    corrected: usize,
    regressed: usize,
    roles: std::collections::BTreeMap<String, RoleStats>,
}

#[derive(Serialize)]
struct RoleStats {
    calls: usize,
    correct: usize,
    call_us: u64,
    reported_generated_tokens: Option<u64>,
}

/// Compare each draft against the sealed key only after independent scoring.
/// Attribute overhead even when a third call leaves the decision unchanged.
pub(crate) fn panel_stats(r: &Record, index: usize) -> Option<PanelStats> {
    r.plan.variants[index].panel.as_ref()?;
    let mut stats = PanelStats::default();
    for (run, receipts) in r.experiment.runs.iter().zip(&r.receipts) {
        if run.variant != index || run.accepted.is_none() {
            continue;
        }
        let Outcome::Submission(s) = &receipts[0].outcome else {
            unreachable!()
        };
        for (t, group) in r.plan.tasks.iter().zip(s.groups()) {
            let initial = &group[0].output;
            let final_label = &group.last().unwrap().output;
            stats.assessed += 1;
            stats.agreements += usize::from(Panel::agree(&group[0], &group[1], &r.plan.examples));
            stats.arbitrations += usize::from(group.len() == 3);
            stats.corrected += usize::from(initial != &t.expected && final_label == &t.expected);
            stats.regressed += usize::from(initial == &t.expected && final_label != &t.expected);
            for c in group {
                let role = stats.roles.entry(c.role.clone()).or_insert(RoleStats {
                    calls: 0,
                    correct: 0,
                    call_us: 0,
                    reported_generated_tokens: Some(0),
                });
                role.calls += 1;
                role.correct += usize::from(c.output == t.expected);
                role.call_us += c.elapsed_us;
                role.reported_generated_tokens = role
                    .reported_generated_tokens
                    .zip(c.generated_tokens)
                    .map(|(n, k)| n + u64::from(k));
            }
        }
    }
    Some(stats)
}
fn totals(r: &Record) -> Vec<Summary> {
    let mut stats: Vec<_> = r
        .plan
        .variants
        .iter()
        .enumerate()
        .map(|(i, v)| Summary {
            variant: v.name.clone(),
            panel: panel_stats(r, i),
            planned: r.plan.repetitions,
            reported_generated_tokens: Some(0),
            ..Default::default()
        })
        .collect();
    for (run, receipts) in r.experiment.runs.iter().zip(&r.receipts) {
        let summary = &mut stats[run.variant];
        for receipt in receipts {
            match &receipt.outcome {
                Outcome::Submission(s) => {
                    for c in &s.calls {
                        summary.calls += 1;
                        summary.call_us += c.elapsed_us;
                        summary.reported_generated_tokens = summary
                            .reported_generated_tokens
                            .zip(c.generated_tokens)
                            .map(|(n, k)| n + u64::from(k));
                    }
                }
                Outcome::Grades(g) => {
                    summary.evaluated += 1;
                    summary.validation.assessed += g.scores.len();
                    summary.validation.correct += g.scores.iter().filter(|s| s.pass).count();
                }
                Outcome::Report(v) => {
                    summary.evaluated += 1;
                    for (task, verdict) in r.plan.tasks.iter().zip(&v.verdicts) {
                        let counts = match task.split {
                            Split::Search => &mut summary.search,
                            Split::Validation => &mut summary.validation,
                        };
                        counts.assessed += 1;
                        counts.correct += usize::from(verdict.pass);
                    }
                }
                Outcome::Failed { .. } => {}
            }
        }
    }
    for s in &mut stats {
        if s.calls == 0 || s.evaluated < s.planned {
            s.reported_generated_tokens = None;
        }
    }
    stats
}
fn conditions(r: &Record) -> Vec<(&str, &str)> {
    r.receipts
        .iter()
        .flatten()
        .filter_map(|x| match &x.outcome {
            Outcome::Submission(s) => Some((
                s.environment.runtime.as_str(),
                s.environment.hardware.as_str(),
            )),
            _ => None,
        })
        .collect()
}
fn complete(r: &Record) -> bool {
    r.experiment.state == "concluded" && r.experiment.runs.iter().all(|run| run.accepted.is_some())
}
fn uniform(r: &Record) -> bool {
    let envs = conditions(r);
    !envs.is_empty() && envs.windows(2).all(|w| w[0] == w[1])
}
pub fn summary(r: &Record) -> Value {
    let mut summary = json!({
        "experiment_id":r.experiment.id,"command_id":r.experiment.command_id,
        "state":r.experiment.state,"plan_sha":r.experiment.plan_sha,
        "complete_coverage":complete(r),"uniform_runtime":uniform(r),
        "activities":r.experiment.runs.iter().map(|run|json!({
            "id":run.id,"workload":run.workload,"evaluation":run.evaluation,
            "variant":r.plan.variants[run.variant].name,"repetition":run.repetition
        })).collect::<Vec<_>>(),
        "variants":totals(r)
    });
    if let Some(report) = ablation(r) {
        summary["ablation"] = report;
    }
    if let Some(report) = program_report(r) {
        summary["programs"] = report;
    }
    summary
}

#[derive(Serialize)]
struct Assessment<'a> {
    variant: &'a str,
    status: &'static str,
    runtime: Option<&'a str>,
    hardware: Option<&'a str>,
    validation_hits: usize,
    validation_total: usize,
    p95_task_us: Option<u64>,
    calls_per_task: usize,
    all_normal_stops: bool,
}

fn assess<'a>(r: &'a Record, c: &Criteria) -> Vec<Assessment<'a>> {
    let mut results = vec![];
    for (index, s) in totals(r).into_iter().enumerate() {
        let mut peak = 0;
        let mut durations = vec![];
        let mut envs = std::collections::BTreeSet::new();
        let mut normal = true;
        for (run, receipts) in r.experiment.runs.iter().zip(&r.receipts) {
            if run.variant != index {
                continue;
            }
            if let Some(Outcome::Submission(sub)) = receipts.first().map(|r| &r.outcome) {
                envs.insert((&sub.environment.runtime, &sub.environment.hardware));
                for (i, calls) in sub.groups().enumerate() {
                    if r.plan.is_program() || r.plan.tasks[i].split == Split::Validation {
                        peak = peak.max(calls.len());
                        normal &= calls.iter().all(|call| call.finish == "stop");
                        durations.push(calls.iter().map(|call| call.elapsed_us).sum::<u64>());
                    }
                }
            }
        }
        let consistent = envs.len() == 1;
        let env = envs.first().filter(|_| consistent);
        let covered = r.experiment.state == "concluded" && consistent && s.evaluated == s.planned;
        durations.sort_unstable();
        let p95 = covered.then(|| durations[(durations.len() * 95).div_ceil(100) - 1]);
        let status = if !covered {
            "inconclusive"
        } else if normal
            && s.validation.correct * 10000 >= s.validation.assessed * c.min_accuracy_bps as usize
            && peak <= c.max_calls_per_task as usize
            && p95.is_some_and(|n| n <= u64::from(c.max_p95_us))
        {
            "pass"
        } else {
            "fail"
        };
        results.push(Assessment {
            variant: &r.plan.variants[index].name,
            status,
            runtime: env.map(|e| e.0.as_str()),
            hardware: env.map(|e| e.1.as_str()),
            validation_hits: s.validation.correct,
            validation_total: s.validation.assessed,
            p95_task_us: p95,
            calls_per_task: peak,
            all_normal_stops: covered && normal,
        });
    }
    results
}
pub fn qualify(r: &Record) -> Result<Value> {
    let c = r
        .plan
        .criteria
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("no frozen qualification criteria"))?;
    Ok(
        json!({"schema":"qualification/1","experiment":r.experiment.id,"plan_sha":r.experiment.plan_sha,
        "criteria":c,"metric":"validation-task-sum-us/1","results":assess(r,c)}),
    )
}
pub fn compare(a: &Record, b: &Record) -> Result<Value> {
    let mut first = a.plan.clone();
    first.variants = b.plan.variants.clone();
    ensure!(
        first == b.plan && a.experiment.backend == b.experiment.backend,
        "incompatible plans or backend"
    );
    ensure!(
        complete(a) && complete(b),
        "comparison requires complete verified coverage"
    );
    ensure!(
        uniform(a) && uniform(b) && conditions(a).first() == conditions(b).first(),
        "observed runtime or hardware differs"
    );
    let outputs = |r: &Record| {
        r.receipts
            .iter()
            .flatten()
            .filter_map(|x| match &x.outcome {
                Outcome::Submission(s) => {
                    Some(s.calls.iter().map(|c| c.output.clone()).collect::<Vec<_>>())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    Ok(
        json!({"left":summary(a),"right":summary(b),"same_plan":a.plan==b.plan,"same_outputs":if a.plan==b.plan{Some(outputs(a)==outputs(b))}else{None}}),
    )
}
pub fn select(r: &Record) -> Result<Value> {
    ensure!(
        !r.plan.is_ablation(),
        "ablation has fixed controls; inspect the verified contrasts"
    );
    ensure!(
        !r.plan.is_program(),
        "programs use hidden tests and have no search split"
    );
    ensure!(
        r.plan.schema == "experiment/1",
        "confirmation has no search cases; use the study decision"
    );
    ensure!(
        complete(r) && uniform(r),
        "selection requires complete verified coverage on comparable runtimes"
    );
    let stats = totals(r);
    ensure!(
        stats.len() > 1 && stats[0].validation.assessed > 0,
        "need a challenger and held-out validation"
    );
    let mut best = 0;
    for i in 1..stats.len() {
        if stats[i].search.correct > stats[best].search.correct {
            best = i;
        }
    }
    let assessments = r.plan.criteria.as_ref().map(|c| assess(r, c));
    let eligible = |i: usize| assessments.as_ref().is_none_or(|a| a[i].status == "pass");
    let validated =
        best != 0 && stats[best].validation.correct > stats[0].validation.correct && eligible(best);
    let recommended = if validated {
        Some(&stats[best].variant)
    } else if eligible(0) {
        Some(&stats[0].variant)
    } else {
        None
    };
    Ok(
        json!({"schema":"selection/1","experiment":r.experiment.id,"plan_sha":r.experiment.plan_sha,
        "rule":"most search hits, first wins ties, require strict validation gain over first",
        "winner":stats[best].variant,"validated_gain":validated,"recommended":recommended,"qualification":assessments,
        "inputs":stats,"receipt_digests":r.experiment.runs.iter().flat_map(|run|run.operations.iter().map(|o|&o.receipt_sha)).collect::<Vec<_>>() }),
    )
}

/// Exact two-sided sign test on distinct tasks. Repetitions affect the
/// direction of each task's difference, never the number of signs.
pub(crate) fn paired_hits(left: &[u32], right: &[u32]) -> Value {
    let mut wins = 0u32;
    let mut losses = 0u32;
    for (x, y) in left.iter().zip(right) {
        wins += u32::from(x > y);
        losses += u32::from(x < y);
    }
    let n = wins + losses;
    let mut coefficient = 1u64;
    let mut cumulative = 1u64;
    for k in 1..=wins.min(losses) {
        coefficient = coefficient * u64::from(n + 1 - k) / u64::from(k);
        cumulative += coefficient;
    }
    let denominator = 1u64 << n;
    json!({"task_wins":wins,"task_losses":losses,"task_ties":right.len()-n as usize,
        "exact_sign_test":{"numerator":(2*cumulative).min(denominator),"denominator":denominator}})
}

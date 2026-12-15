//! One row per variant. Accuracy counts all attempts. Paired uncertainty
//! groups repetitions by task so deterministic repeats cannot inflate n.
use super::{Goal, Policy};
use crate::controller::Record;
use contracts::*;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Serialize)]
pub(super) struct Arm {
    name: String,
    correct: u32,
    assessed: u32,
    planned: u32,
    calls: u32,
    reported_generated_tokens: Option<u64>,
    call_us: u64,
    p95_task_us: Option<u64>,
    normal_stops: bool,
    eligible: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    panel: Option<crate::analysis::PanelStats>,
    #[serde(skip)]
    hits: Vec<u32>,
}

fn environments(r: &Record) -> BTreeSet<(&str, &str)> {
    r.receipts
        .iter()
        .flatten()
        .filter_map(|receipt| match &receipt.outcome {
            Outcome::Submission(s) => Some((
                s.environment.runtime.as_str(),
                s.environment.hardware.as_str(),
            )),
            _ => None,
        })
        .collect()
}

fn complete(r: &Record) -> bool {
    r.experiment.state == "concluded"
        && r.experiment.runs.iter().all(|run| run.accepted.is_some())
        && environments(r).len() == 1
}

fn arms(design: &Policy<'_>, record: &Record) -> Vec<Arm> {
    let plan = &record.plan;
    let limits = design.limits;
    plan.variants
        .iter()
        .enumerate()
        .map(|(index, v)| {
            let mut peak = 0;
            let mut arm = Arm {
                name: v.name.clone(),
                panel: crate::analysis::panel_stats(record, index),
                correct: 0,
                assessed: 0,
                planned: plan.tasks.len() as u32 * plan.repetitions,
                calls: 0,
                reported_generated_tokens: Some(0),
                call_us: 0,
                p95_task_us: None,
                normal_stops: true,
                eligible: false,
                hits: vec![0; plan.tasks.len()],
            };
            let mut times = vec![];
            for (run, receipts) in record.experiment.runs.iter().zip(&record.receipts) {
                if run.variant != index {
                    continue;
                }
                for receipt in receipts {
                    match &receipt.outcome {
                        Outcome::Submission(s) => {
                            for group in s.groups() {
                                peak = peak.max(group.len());
                                times.push(group.iter().map(|c| c.elapsed_us).sum::<u64>());
                            }
                            for c in &s.calls {
                                arm.calls += 1;
                                arm.call_us += c.elapsed_us;
                                arm.normal_stops &= c.finish == "stop";
                                arm.reported_generated_tokens = arm
                                    .reported_generated_tokens
                                    .zip(c.generated_tokens)
                                    .map(|(sum, n)| sum + u64::from(n));
                            }
                        }
                        Outcome::Report(report) => {
                            for (i, v) in report.verdicts.iter().enumerate() {
                                arm.assessed += 1;
                                arm.correct += u32::from(v.pass);
                                arm.hits[i] += u32::from(v.pass);
                            }
                        }
                        Outcome::Failed { .. } => {}
                    }
                }
            }
            if times.len() == arm.planned as usize {
                times.sort_unstable();
                arm.p95_task_us = Some(times[(95 * times.len()).div_ceil(100) - 1]);
            } else {
                arm.reported_generated_tokens = None;
                arm.normal_stops = false;
            }
            arm.eligible = complete(record)
                && arm.normal_stops
                && peak as u32 <= limits.max_calls_per_task
                && arm.correct * 10000 >= limits.min_accuracy_bps * arm.planned
                && arm
                    .p95_task_us
                    .is_some_and(|t| t <= u64::from(limits.max_p95_us))
                && (design.goal != Goal::MinimizeTokens || arm.reported_generated_tokens.is_some());
            arm
        })
        .collect()
}

fn cost(a: &Arm, goal: Goal) -> Option<u64> {
    match goal {
        Goal::MaximizeAccuracy => Some(0),
        Goal::MinimizeCalls => Some(a.calls.into()),
        Goal::MinimizeTokens => a.reported_generated_tokens,
    }
}

fn improves(a: &Arm, b: &Arm, goal: Goal) -> bool {
    if !a.eligible || a.correct < b.correct {
        return false;
    }
    match goal {
        Goal::MaximizeAccuracy => a.correct > b.correct,
        _ => cost(a, goal).zip(cost(b, goal)).is_some_and(|(x, y)| x < y),
    }
}

fn paired(challenger: &Arm, baseline: &Arm) -> Value {
    let mut wins = 0u32;
    let mut losses = 0u32;
    for (x, y) in challenger.hits.iter().zip(&baseline.hits) {
        wins += u32::from(x > y);
        losses += u32::from(x < y);
    }
    // Exact two-sided sign test under exchangeable win/loss signs, ties omitted.
    // Keep a rational probability in the durable record (at most 32 distinct tasks).
    let n = wins + losses;
    let mut coefficient = 1u64;
    let mut cumulative = 1u64;
    for k in 1..=wins.min(losses) {
        coefficient = coefficient * u64::from(n + 1 - k) / u64::from(k);
        cumulative += coefficient;
    }
    let denominator = 1u64 << n;
    json!({"task_wins":wins,"task_losses":losses,"task_ties":baseline.hits.len()-n as usize,
        "accuracy_delta":{"numerator":challenger.correct as i64-baseline.correct as i64,"denominator":baseline.planned},
        "exact_sign_test":{"numerator":(2*cumulative).min(denominator),"denominator":denominator},
        "call_delta":challenger.calls as i64-baseline.calls as i64,
        "generated_token_delta":challenger.reported_generated_tokens.zip(baseline.reported_generated_tokens)
            .map(|(x,y)|x as i64-y as i64)})
}

fn provenance(record: &Record) -> Value {
    json!({
        "experiment":record.experiment.id,"plan_sha":record.experiment.plan_sha,
        "backend":record.experiment.backend,"conditions":environments(record),
        "runs":record.experiment.runs.iter().map(|r|json!({
            "id":r.id,"variant":r.variant,"repetition":r.repetition,
            "workload":r.workload,"evaluation":r.evaluation,
            "receipts":r.operations.iter().map(|o|o.receipt_sha.as_deref()).collect::<Vec<_>>()
        })).collect::<Vec<_>>()
    })
}

pub(super) fn choose(d: &Policy<'_>, search: &Record) -> (Value, Option<usize>) {
    let stats = arms(d, search);
    let baseline = &stats[0];
    let mut eligible: Vec<_> = (1..stats.len())
        .filter(|&i| improves(&stats[i], baseline, d.goal))
        .collect();
    eligible.sort_by_key(|&i| {
        (
            cost(&stats[i], d.goal),
            std::cmp::Reverse(stats[i].correct),
            i,
        )
    });
    let valid = complete(search) && baseline.normal_stops && cost(baseline, d.goal).is_some();
    let candidate = eligible.first().copied().filter(|_| valid);
    let status = if !valid {
        "inconclusive"
    } else if candidate.is_some() {
        "confirm"
    } else {
        "no_improvement"
    };
    (
        json!({"schema":"choice/1","status":status,"goal":d.goal,"baseline":baseline.name,
        "candidate":candidate.map(|i|&stats[i].name),"metrics":stats,"source":provenance(search)}),
        candidate,
    )
}

pub(super) fn decision(
    d: &Policy<'_>,
    search: &Record,
    choice: &Value,
    confirmation: Option<&Record>,
) -> Value {
    let mut outcome = "inconclusive";
    let mut paired_effect = Value::Null;
    let mut measures = Value::Null;
    let mut recommended = None;
    if let Some(record) = confirmation {
        let stats = arms(d, record);
        let (challenger, baseline) = (&stats[0], &stats[1]);
        if complete(record)
            && environments(record) == environments(search)
            && baseline.normal_stops
            && cost(baseline, d.goal).is_some()
            && cost(challenger, d.goal).is_some()
        {
            paired_effect = paired(challenger, baseline);
            if improves(challenger, baseline, d.goal) {
                outcome = "confirmed";
                recommended = Some(challenger.name.clone());
            } else if baseline.eligible {
                outcome = "retained";
                recommended = Some(baseline.name.clone());
            } else {
                outcome = "no_eligible_change";
            }
        }
        measures = json!(stats);
    } else if choice["status"] == "no_improvement" {
        outcome = "stopped_after_search";
    }
    json!({"schema":"decision/1","goal":d.goal,"outcome":outcome,"recommended":recommended,
        "confirmation":confirmation.map(provenance),"metrics":measures,"paired":paired_effect,
        "scope":"observed cases only; no automatic promotion"})
}

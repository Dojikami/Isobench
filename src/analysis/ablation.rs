//! Predeclared panel-minus-reader contrasts on the same tasks and repetitions.
//! A standalone result is always a separate inference and evaluation.
use super::*;

pub fn ablation(r: &Record) -> Option<Value> {
    if !r.plan.is_ablation() {
        return None;
    }
    let p = &r.plan;
    let assessments = assess(r, p.criteria.as_ref().unwrap());
    let mut result = json!({
        "schema":"ablation.report/1",
        "experiment": r.experiment.id, "plan_sha": r.experiment.plan_sha,
        "parent":r.experiment.parent,
        "order_balanced":p.repetitions.is_multiple_of(3),
        "status":"inconclusive", "contrasts":[], "frontier":[]
    });
    if !complete(r) || !uniform(r) || !assessments.iter().all(|a| a.all_normal_stops) {
        return Some(result);
    }

    let stats = totals(r);
    let mut hits = vec![vec![0u32; p.tasks.len()]; 3];
    let mut changes = [0usize; 2];
    for (runs, receipts) in r
        .experiment
        .runs
        .as_chunks::<3>()
        .0
        .iter()
        .zip(r.receipts.as_chunks::<3>().0)
    {
        // Match by variant, as the dispatch order rotates each repetition.
        let mut groups = [vec![], vec![], vec![]];
        for (run, pair) in runs.iter().zip(receipts) {
            let Outcome::Submission(s) = &pair[0].outcome else {
                unreachable!()
            };
            let Outcome::Report(report) = &pair[1].outcome else {
                unreachable!()
            };
            groups[run.variant].extend(s.groups());
            for (sum, verdict) in hits[run.variant].iter_mut().zip(&report.verdicts) {
                *sum += u32::from(verdict.pass);
            }
        }
        for i in 1..3 {
            for (panel, solo) in groups[0].iter().zip(&groups[i]) {
                // Each digest already matched its reconstructed prompt.
                debug_assert_eq!(panel[i - 1].messages_sha, solo[0].messages_sha);
                changes[i - 1] += usize::from(panel[i - 1].output != solo[0].output);
            }
        }
    }

    let contrasts: Vec<_> = (1..3)
        .map(|i| {
            let (panel, solo) = (&stats[0], &stats[i]);
            let mut paired = paired_hits(&hits[0], &hits[i]);
            paired["accuracy_delta"] = json!({
                "numerator":panel.validation.correct as i64 - solo.validation.correct as i64,
                "denominator":panel.validation.assessed
            });
            paired["call_delta"] = json!(panel.calls as i64 - solo.calls as i64);
            paired["generated_token_delta"] = json!(
                panel
                    .reported_generated_tokens
                    .zip(solo.reported_generated_tokens)
                    .map(|(a, b)| a as i64 - b as i64)
            );
            json!({
                "control":solo.variant, "paired":paired,
                "reader_output_changes":changes[i-1],
                "task_counts":p.tasks.iter().enumerate().map(|(j,t)|
                    json!({"task":t.id,"panel_correct":hits[0][j],"control_correct":hits[i][j]})
                ).collect::<Vec<_>>()
            })
        })
        .collect();

    // A tied objective vector retains both arms. Only qualified configurations
    // can dominate, and cost here is the number of calls, never inferred tokens.
    let eligible = |i: usize| assessments[i].status == "pass";
    let frontier: Vec<_> = (0..3)
        .filter(|&i| {
            eligible(i)
                && !(0..3).any(|j| {
                    let (a, b) = (&stats[j], &stats[i]);
                    eligible(j)
                        && a.validation.correct >= b.validation.correct
                        && a.calls <= b.calls
                        && (a.validation.correct > b.validation.correct || a.calls < b.calls)
                })
        })
        .map(|i| &stats[i].variant)
        .collect();
    result["status"] = json!("measured");
    result["frontier"] = json!(frontier);
    result["contrasts"] = json!(contrasts);
    result["arms"] = json!((0..3).map(|i| json!({
        "name":stats[i].variant, "correct":stats[i].validation.correct, "calls":stats[i].calls,
        "generated_tokens":stats[i].reported_generated_tokens,
        "p95_task_us":assessments[i].p95_task_us,"eligible":eligible(i)
    })).collect::<Vec<_>>());
    Some(result)
}

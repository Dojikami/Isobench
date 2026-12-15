//! Derive diagnostics from verified original grades. A good draft is never
//! substituted for the final handoff, even when every test would have passed.
use super::*;
use anyhow::Context;
use contracts::program::{self, Table};

#[derive(Serialize, Default)]
struct Outcomes {
    assessed: usize,
    submitted: usize,
    accepted: usize,
    sample_only: usize,
    hidden_matches: usize,
    hidden_planned: usize,
    first_candidate_correct: usize,
    repaired: usize,
    lost: usize,
    invalid_trials: usize,
    overflow_trials: usize,
}

pub fn program_report(r: &Record) -> Option<Value> {
    let p = &r.plan;
    if !p.is_program() {
        return None;
    }
    let balanced = p.repetitions.is_multiple_of(p.variants.len() as u32);
    let mut report = json!({"schema":"program.report/1","experiment":r.experiment.id,
        "plan_sha":r.experiment.plan_sha,"order_balanced":balanced,
        "status":"inconclusive","arms":[],"contrasts":[]});
    if !complete(r) {
        return Some(report);
    }
    let assessments = assess(r, p.criteria.as_ref().unwrap());
    let mut hits = vec![vec![0u32; p.problems.len()]; p.variants.len()];
    let mut arms = vec![];
    for (i, a) in assessments.iter().enumerate() {
        let mut observations = Outcomes::default();
        let mut calls = 0;
        let mut prompt = Some(0u64);
        let mut generated = Some(0u64);
        for (run, rs) in r.experiment.runs.iter().zip(&r.receipts) {
            if run.variant != i {
                continue;
            }
            let (Outcome::Submission(s), Outcome::Grades(g)) = (&rs[0].outcome, &rs[1].outcome)
            else {
                unreachable!()
            };
            let trace = p.build(i).replay(s).expect("verified conversation");
            for c in &s.calls {
                calls += 1;
                prompt = prompt.zip(c.input_tokens).map(|(a, b)| a + u64::from(b));
                generated = generated
                    .zip(c.generated_tokens)
                    .map(|(a, b)| a + u64::from(b));
            }
            for (j, score) in g.scores.iter().enumerate() {
                let t = &p.problems[j];
                let expected: Vec<_> = std::iter::once(&t.brief.sample)
                    .chain(&t.hidden)
                    .map(|f| digest(&f.expected).expect("integer table"))
                    .collect();
                let first = score.trials[0] == expected;
                let last = score.trials.last().unwrap();
                observations.assessed += 1;
                observations.hidden_planned += t.hidden.len();
                observations.first_candidate_correct += usize::from(first);
                observations.accepted += usize::from(score.pass);
                observations.repaired += usize::from(!first && score.pass);
                observations.lost += usize::from(first && !score.pass);
                observations.invalid_trials += score
                    .trials
                    .iter()
                    .filter(|row| row.iter().any(|x| x == "invalid"))
                    .count();
                observations.overflow_trials += score
                    .trials
                    .iter()
                    .filter(|row| row.iter().any(|x| x == "overflow"))
                    .count();
                if trace[j].submitted {
                    observations.submitted += 1;
                    observations.sample_only += usize::from(last[0] == expected[0] && !score.pass);
                    observations.hidden_matches += last
                        .iter()
                        .zip(&expected)
                        .skip(1)
                        .filter(|(x, y)| x == y)
                        .count();
                }
                hits[i][j] += u32::from(score.pass);
            }
        }
        let tasks: Vec<_> = p
            .problems
            .iter()
            .zip(&hits[i])
            .map(|(p, n)| json!({"task":p.brief.id,"accepted":n}))
            .collect();
        arms.push(
            json!({"name":a.variant,"outcomes":observations,"tasks":tasks,"calls":calls,
            "input_tokens":prompt,"generated_tokens":generated,"p95_task_us":a.p95_task_us,
            "qualification":a.status,"all_normal_stops":a.all_normal_stops}),
        );
    }
    report["arms"] = json!(arms);
    if uniform(r) && assessments.iter().all(|a| a.all_normal_stops) {
        report["status"] = json!("measured");
        report["contrasts"] = json!(
            (1..hits.len())
                .map(|i| json!({
                    "variant":p.variants[i].name,"baseline":p.variants[0].name,
                    "paired":paired_hits(&hits[i],&hits[0])
                }))
                .collect::<Vec<_>>()
        );
    }
    Some(report)
}

pub fn trace(
    r: &Record,
    variant: &str,
    repetition: u32,
    task: &str,
    extra: Option<Table>,
) -> Result<Value> {
    ensure!(r.plan.is_program(), "trace requires a program export");
    let (run, rs) = r
        .experiment
        .runs
        .iter()
        .zip(&r.receipts)
        .find(|(run, _)| {
            r.plan.variants[run.variant].name == variant && run.repetition == repetition
        })
        .context("unknown variant or repetition")?;
    ensure!(run.accepted.is_some(), "run has no grade");
    let (Outcome::Submission(s), Outcome::Grades(g)) = (&rs[0].outcome, &rs[1].outcome) else {
        unreachable!()
    };
    let i = r
        .plan
        .problems
        .iter()
        .position(|p| p.brief.id == task)
        .context("unknown task")?;
    let grade = program::grade(&r.plan, run.variant, s, g.target.clone())?;
    let challenge = &grade.challenges[i];
    let calls = s.groups().nth(i).unwrap();
    let replay = r.plan.build(run.variant).replay(s)?;
    let mut trials = vec![];
    for (turn, call) in calls.iter().enumerate() {
        let mut results = vec![];
        for (k, f) in challenge.tests.iter().enumerate() {
            let actual = challenge.apply(turn, &f.rows)?;
            results.push(json!({"test":k,"actual":actual,
                "match":g.scores[i].trials[turn][k]==digest(&f.expected)?}));
        }
        trials.push(json!({"turn":turn+1,"call":call,"results":results}));
    }
    let mut out = json!({"schema":"program.trace/1","run":run.id,"target":g.target,
        "grade_sha":run.operations[1].receipt_sha,"conversation":replay[i],
        "tests":challenge.tests,"trials":trials,"accepted":g.scores[i].pass});
    if let Some(rows) = extra {
        ensure!(challenge.submitted, "no submitted program");
        out["ungraded"] = challenge.apply(calls.len() - 1, &rows)?;
    }
    Ok(out)
}

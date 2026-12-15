//! Bounded program synthesis. A builder sees only the brief. A grader sees
//! the submitted attempts and fixtures, never the model or its instructions.
use super::*;
use anyhow::Context;
use serde_json::{Value, json};
mod machine;
use machine::Action;

pub type Table = Vec<Vec<i64>>;
record!(Fixture {
    rows: Table,
    expected: Table
});
record!(Brief{id:String,text:String,columns:Vec<String>,sample:Fixture});
record!(Problem{brief:Brief,hidden:Vec<Fixture>});
record!(Build{variant:Variant,system:String,inputs:Vec<Brief>});
record!(Challenge{task:String,width:usize,tests:Vec<Fixture>,candidates:Vec<String>,submitted:bool});
record!(Grade{target:String,challenges:Vec<Challenge>});
record!(Score{task:String,trials:Vec<Vec<String>>,pass:bool});
record!(Grades{instance:String,target:String,scores:Vec<Score>});

fn table(rows: &Table, width: usize, max: usize) -> bool {
    (1..=12).contains(&width)
        && rows.len() <= max
        && rows.iter().all(|row| {
            row.len() == width
                && row
                    .iter()
                    .all(|x| (-machine::LIMIT..=machine::LIMIT).contains(x))
        })
}

pub(super) fn validate(p: &Plan, external: bool) -> Result<Budget> {
    ensure!(
        external && p.examples.is_empty() && p.tasks.is_empty(),
        "programs require an adapter and program problems only"
    );
    ensure!(
        (1..=8).contains(&p.problems.len()) && (1..=8).contains(&p.variants.len()),
        "invalid program matrix"
    );
    let mut names = HashSet::new();
    let mut prompts = HashSet::new();
    for Problem { brief: b, hidden } in &p.problems {
        ensure!(
            name(&b.id)
                && names.insert(&b.id)
                && nonempty(&b.text)
                && prompts.insert(material_key(&b.text)),
            "invalid or duplicate problem"
        );
        ensure!(
            (1..=8).contains(&b.columns.len())
                && b.columns.iter().all(|c| name(c))
                && b.columns.iter().collect::<HashSet<_>>().len() == b.columns.len(),
            "invalid columns"
        );
        ensure!(
            (2..=8).contains(&hidden.len()) && !b.sample.rows.is_empty(),
            "need a sample and two to eight hidden tests"
        );
        let mut seen = HashSet::new();
        let width = b
            .sample
            .expected
            .first()
            .context("sample must demonstrate a result")?
            .len();
        for (i, t) in std::iter::once(&b.sample).chain(hidden).enumerate() {
            ensure!(
                seen.insert(&t.rows)
                    && table(&t.rows, b.columns.len(), if i == 0 { 8 } else { 64 })
                    && table(&t.expected, width, t.rows.len()),
                "invalid, duplicate or overlapping table"
            );
        }
    }
    let c = p
        .criteria
        .as_ref()
        .context("programs require qualification criteria")?;
    ensure!(
        c.min_accuracy_bps <= 10000 && c.max_p95_us > 0 && (1..=4).contains(&c.max_calls_per_task),
        "invalid program criteria"
    );
    names.clear();
    let mut budget = Budget {
        runs: p.repetitions * p.variants.len() as u32,
        calls: 0,
        requested_tokens: 0,
    };
    for v in &p.variants {
        ensure!(
            name(&v.name)
                && names.insert(&v.name)
                && name(&v.model)
                && nonempty(&v.instruction)
                && v.instruction.len() <= 2048
                && v.panel.is_none()
                && matches!(v.method, Method::Direct | Method::Interactive)
                && (1..=2048).contains(&v.max_tokens),
            "invalid program variant"
        );
        let calls = p.repetitions * p.problems.len() as u32 * v.method.max_calls();
        budget.calls += calls;
        budget.requested_tokens += calls * v.max_tokens;
    }
    Ok(budget)
}

impl Plan {
    pub fn build(&self, index: usize) -> Build {
        let variant = self.variants[index].clone();
        let policy = if variant.method == Method::Interactive {
            "You have four turns. Feedback is [tool result, turns left]. First use preview (returns sample output) or test (returns sample match and actual output). Then submit a complete pipeline as soon as ready. You can try more previews or tests before submitting. Submit by turn four."
        } else {
            "One turn. Use submit now."
        };
        let system = format!(
            "{}\n{}\n{}",
            variant.instruction,
            include_str!("program/manual.txt")
                .trim()
                .replace("\r\n", "\n"),
            policy
        );
        Build {
            variant,
            system,
            inputs: self.problems.iter().map(|p| p.brief.clone()).collect(),
        }
    }
}

#[derive(Serialize)]
pub struct Replay {
    pub task: String,
    pub messages: Vec<Value>,
    pub submitted: bool,
}

impl Build {
    pub fn replay(&self, s: &Submission) -> Result<Vec<Replay>> {
        let mut groups = s.groups();
        let mut traces = vec![];
        for b in &self.inputs {
            let calls = groups.next().context("missing program calls")?;
            let cap = self.variant.method.max_calls() as usize;
            let mut messages = vec![
                json!({"role":"system","content":self.system}),
                json!({"role":"user","content":serde_json::to_string(b)?}),
            ];
            let mut submitted = false;
            let mut probed = false;
            for (turn, c) in calls.iter().enumerate() {
                ensure!(
                    !submitted && turn < cap && c.task == b.id && c.role == "build",
                    "unexpected program call"
                );
                ensure!(
                    c.messages_sha.as_ref() == Some(&digest(&messages)?),
                    "tool history mismatch"
                );
                messages.push(json!({"role":"assistant","content":c.output}));
                let action = (c.finish == "stop")
                    .then(|| Action::parse(&c.output))
                    .flatten();
                let mut feedback = json!(["invalid"]);
                if let Some(a) = action {
                    if a.verb == "submit" && (probed || cap == 1) {
                        submitted = true;
                        continue;
                    }
                    if a.verb != "submit" && cap > 1 {
                        probed = true;
                        feedback = match a.run(&b.sample.rows, b.columns.len()) {
                            Ok(rows) if a.verb == "preview" => json!(["preview", rows]),
                            Ok(rows) => json!(["test", rows == b.sample.expected, rows]),
                            Err(fault) => json!([fault]),
                        };
                    }
                }
                let left = cap - turn - 1;
                messages.push(json!({"role":"user","content":serde_json::to_string(&json!([feedback,left]))?}));
            }
            ensure!(submitted || calls.len() == cap, "early program stop");
            traces.push(Replay {
                task: b.id.clone(),
                messages,
                submitted,
            });
        }
        ensure!(groups.next().is_none(), "extra program calls");
        Ok(traces)
    }
}

pub fn grade(plan: &Plan, index: usize, s: &Submission, target: String) -> Result<Grade> {
    let traces = plan.build(index).replay(s)?;
    let challenges = plan
        .problems
        .iter()
        .zip(traces)
        .zip(s.groups())
        .map(|((p, t), g)| Challenge {
            task: t.task,
            width: p.brief.columns.len(),
            submitted: t.submitted,
            tests: std::iter::once(&p.brief.sample)
                .chain(&p.hidden)
                .cloned()
                .collect(),
            candidates: g
                .iter()
                .map(|c| {
                    if c.finish == "stop" {
                        c.output.clone()
                    } else {
                        String::new()
                    }
                })
                .collect(),
        })
        .collect();
    Ok(Grade { target, challenges })
}

impl Challenge {
    /// Preview data only. This never issues an assessment or alters the receipt.
    pub fn apply(&self, turn: usize, rows: &Table) -> Result<Value> {
        ensure!(table(rows, self.width, 64), "invalid input table");
        let raw = self.candidates.get(turn).context("missing attempt")?;
        let output = Action::parse(raw)
            .ok_or("invalid")
            .and_then(|a| a.run(rows, self.width));
        Ok(match output {
            Ok(rows) => json!({"rows":rows}),
            Err(e) => json!({"error":e}),
        })
    }

    pub fn score(&self) -> Result<Score> {
        let mut trials = vec![];
        let mut pass = false;
        for raw in &self.candidates {
            let action = Action::parse(raw);
            pass = self.submitted;
            let mut cells = vec![];
            for t in &self.tests {
                let result = action
                    .as_ref()
                    .ok_or("invalid")
                    .and_then(|a| a.run(&t.rows, self.width));
                pass &= result.as_ref() == Ok(&t.expected);
                cells.push(match result {
                    Ok(rows) => digest(&rows)?,
                    Err(e) => e.into(),
                });
            }
            trials.push(cells);
        }
        Ok(Score {
            task: self.task.clone(),
            trials,
            pass,
        })
    }
}
impl Grade {
    pub fn verify(&self, r: &Grades) -> Result<()> {
        ensure!(
            nonempty(&r.instance)
                && r.target == self.target
                && r.scores.len() == self.challenges.len(),
            "wrong grade coverage or target"
        );
        for (challenge, s) in self.challenges.iter().zip(&r.scores) {
            ensure!(
                challenge.score()? == *s,
                "program observations or grade differ"
            );
        }
        Ok(())
    }
}

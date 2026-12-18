//! Table/1 is a reference method. A response stream is replayed as data.
//! No program supplied by a respondent is loaded as executable code.
mod machine;
use anyhow::{Context, Result, ensure};
use machine::Action;
use serde::{Deserialize, Serialize};
use serde_json::{Value, from_value, json};
use std::collections::{BTreeMap, BTreeSet};
use wire::*;

type Table = Vec<Vec<i64>>;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    rows: Table,
    expected: Table,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    brief: String,
    columns: Vec<String>,
    sample: Fixture,
    replies: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    interactive: bool,
    instruction: String,
}
fn table(rows: &Table, width: usize, max: usize) -> bool {
    (1..=12).contains(&width)
        && rows.len() <= max
        && rows.iter().all(|r| {
            r.len() == width
                && r.iter()
                    .all(|n| (-machine::LIMIT..=machine::LIMIT).contains(n))
        })
}
fn sample(t: &Task) -> Result<Input> {
    let input: Input = from_value(t.input.clone())?;
    let s = &input.sample;
    ensure!(
        t.needs.is_empty()
            && t.outputs == ["submission"]
            && !input.brief.trim().is_empty()
            && input.columns.len() <= 8
            && input.columns.iter().all(|x| id(x))
            && input.columns.iter().collect::<BTreeSet<_>>().len() == input.columns.len()
            && !s.rows.is_empty()
            && table(&s.rows, input.columns.len(), 8)
            && table(
                &s.expected,
                s.expected.first().context("sample result")?.len(),
                s.rows.len()
            ),
        "invalid example"
    );
    Ok(input)
}

fn validate(p: &Plan) -> Result<Config> {
    let c: Config = from_value(p.config.clone())?;
    ensure!(
        !c.instruction.trim().is_empty() && (1..=8).contains(&p.tasks.len()),
        "invalid table work"
    );
    for task in &p.tasks {
        let i = sample(task)?;
        let cap = if c.interactive { 4 } else { 1 };
        ensure!(
            (1..=cap).contains(&i.replies.len()) && i.replies.iter().all(|x| x.len() <= 4096),
            "invalid reply stream"
        );
        let mut ready = !c.interactive;
        let mut submitted = false;
        for raw in &i.replies {
            ensure!(!submitted, "extra response");
            if let Some(a) = Action::parse(raw) {
                if a.verb == "submit" {
                    submitted = ready;
                } else if c.interactive {
                    ready = true;
                }
            }
        }
        ensure!(submitted || i.replies.len() == cap, "missing response");
    }
    Ok(c)
}
fn execute(p: &Plan) -> Result<Submission> {
    let c = validate(p)?;
    let mut sub = Submission {
        items: vec![],
        events: vec![],
    };
    for t in &p.tasks {
        let i = sample(t)?;
        let cap = if c.interactive { 4 } else { 1 };
        ensure!((1..=cap).contains(&i.replies.len()), "turn limit");
        let mut context = json!([
            c.instruction,
            include_str!("manual.txt").trim().replace("\r\n", "\n"),
            c.interactive,
            i.brief,
            i.columns,
            i.sample
        ]);
        let mut can_submit = !c.interactive;
        let mut submitted = None;
        for (n, raw) in i.replies.iter().enumerate() {
            ensure!(submitted.is_none() && raw.len() <= 4096, "unexpected reply");
            let prompt_sha = digest(&context)?;
            let mut feedback = json!(["invalid"]);
            if let Some(action) = Action::parse(raw) {
                if action.verb == "submit" && can_submit {
                    submitted = Some(raw);
                    feedback = Value::Null;
                } else if action.verb != "submit" && c.interactive {
                    can_submit = true;
                    feedback = match action.run(&i.sample.rows, i.columns.len()) {
                        Ok(rows) if action.verb == "preview" => json!(["preview", rows]),
                        Ok(rows) => json!(["test", rows == i.sample.expected, rows]),
                        Err(fault) => json!([fault]),
                    };
                }
            }
            let left = cap - n - 1;
            sub.events.push(Event {
                seq: sub.events.len() as u32 + 1,
                task: Some(t.id.clone()),
                data: json!({"prompt_sha":prompt_sha,"feedback":feedback,"reply":raw,"left":left}),
            });
            context
                .as_array_mut()
                .unwrap()
                .push(json!([raw, feedback, left]));
        }
        ensure!(
            submitted.is_some() || i.replies.len() == cap,
            "truncated conversation"
        );
        sub.items.push(Item {
            task: t.id.clone(),
            state: State::Produced,
            inputs: vec![],
            artifacts: vec![Artifact {
                name: "submission".into(),
                bytes: serde_json::to_vec(&submitted)?,
            }],
        });
    }
    Ok(sub)
}
fn grade(t: &Target) -> Result<Assessment> {
    let mut keys: BTreeMap<String, Vec<Fixture>> = if t.key.is_null() {
        BTreeMap::new()
    } else {
        wire::decode_body(&t.key)?
    };
    let mut findings = vec![];
    for (task, item) in t.plan.tasks.iter().zip(&t.submission.items) {
        let i = sample(task)?;
        let Some(tests) = keys.remove(&task.id) else {
            findings.push(Finding {
                task: Some(task.id.clone()),
                verdict: Verdict::Inconclusive,
                detail: json!("missing_reference"),
            });
            continue;
        };
        let width = i.columns.len();
        let mut seen = BTreeSet::from([&i.sample.rows]);
        ensure!(
            (2..=8).contains(&tests.len())
                && tests.iter().all(|f| seen.insert(&f.rows)
                    && table(&f.rows, width, 64)
                    && table(&f.expected, i.sample.expected[0].len(), f.rows.len())),
            "invalid tests"
        );
        let text: Option<String> =
            serde_json::from_slice(&item.artifacts.first().context("missing submission")?.bytes)?;
        let mut trials = vec![];
        let mut pass = false;
        // Store the answer-independent output digest of every draft on every case.
        for event in t
            .submission
            .events
            .iter()
            .filter(|e| e.task.as_ref() == Some(&task.id))
        {
            let raw = event.data["reply"].as_str().context("missing draft")?;
            let action = Action::parse(raw);
            pass =
                text.as_deref() == Some(raw) && action.as_ref().is_some_and(|a| a.verb == "submit");
            let mut cells = vec![];
            for f in std::iter::once(&i.sample).chain(&tests) {
                let result = action
                    .as_ref()
                    .ok_or("invalid")
                    .and_then(|a| a.run(&f.rows, width));
                pass &= result.as_ref() == Ok(&f.expected);
                cells.push(match result {
                    Ok(rows) => digest(&rows)?,
                    Err(e) => e.to_owned(),
                });
            }
            trials.push(cells);
        }
        findings.push(Finding {
            task: Some(task.id.clone()),
            verdict: if pass { Verdict::Pass } else { Verdict::Fail },
            detail: json!({"trials":trials}),
        });
    }
    ensure!(keys.is_empty(), "extra tests");
    Ok(Assessment {
        target: t.seal.clone(),
        findings,
    })
}
pub fn handle(req: &Request) -> Result<Output> {
    ensure!(req.binding.method == "table.1", "unknown revision");
    let body = &req.body;
    Ok(match req.binding.role {
        Role::Validator => {
            let p: Plan = wire::decode_body(body)?;
            validate(&p)?;
            Output::Valid
        }
        Role::Executor => Output::Submission(execute(&wire::decode_body(body)?)?),
        Role::Assessor => Output::Assessment(grade(&wire::decode_body(body)?)?),
        Role::Checker => {
            let (t, a): (Target, Assessment) = wire::decode_body(body)?;
            Output::Checked(execute(&t.plan)? == t.submission && grade(&t)? == a)
        }
        Role::Reader => {
            let view: View = wire::decode_body(body)?;
            Output::View(
                json!({"accepted_transformations":view.verdicts.iter().filter(|v|**v==Verdict::Pass).count(),"assessed":view.verdicts.len()}),
            )
        }
    })
}
wire::guest!("table.1", handle);

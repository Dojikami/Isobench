//! Deterministic classifiers and replay of recorded model responses.
//! The method owns examples, role ordering, prompt construction and scoring.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, from_value, json};
use std::collections::{BTreeMap, BTreeSet};
use wire::*;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Example {
    text: String,
    label: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    policy: String,
    examples: Vec<Example>,
    instructions: Vec<String>,
    #[serde(default)]
    always: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    text: String,
    replies: Vec<String>,
}

fn words(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect()
}
fn predict(config: &Config, text: &str) -> Result<String> {
    let query = words(text);
    let mut best = None;
    for e in &config.examples {
        let score = match config.policy.as_str() {
            "majority" => config
                .examples
                .iter()
                .filter(|x| x.label == e.label)
                .count(),
            "nearest" => words(&e.text).intersection(&query).count(),
            _ => bail!("unsupported classifier"),
        };
        if best.is_none_or(|(s, _)| score > s) {
            best = Some((score, &e.label));
        }
    }
    Ok(best.context("no examples")?.1.clone())
}
fn context(instruction: &str, examples: &[Example], user: &str) -> Result<Value> {
    Ok(
        json!([{"role":"system","content":format!("{}\nExamples\n{}",instruction,serde_json::to_string(examples)?)},
              {"role":"user","content":user}]),
    )
}
fn replies(c: &Config, i: &Input) -> Result<Vec<(&'static str, Value, String)>> {
    ensure!(
        !i.text.trim().is_empty() && i.replies.iter().all(|s| s.len() <= 4096),
        "bad input"
    );
    let mut calls = vec![];
    let mut drafts = i.replies.iter();
    let mut next = || drafts.next().cloned().context("missing reply");
    match c.policy.as_str() {
        "nearest" | "majority" => calls.push(("predict", json!(i.text), predict(c, &i.text)?)),
        "chat" | "review" | "panel" => {
            let first = next()?;
            let mut start = context(&c.instructions[0], &c.examples, &i.text)?;
            calls.push(("predict", start.clone(), first.clone()));
            if c.policy == "review" {
                start.as_array_mut().unwrap().extend([json!({"role":"assistant","content":first}),
                    json!({"role":"user","content":"Review the proposed label. Return the correct label only."})]);
                calls.push(("review", start, next()?));
            } else if c.policy == "panel" {
                let peer = next()?;
                calls.push((
                    "peer",
                    context(&c.instructions[1], &c.examples, &i.text)?,
                    peer.clone(),
                ));
                if c.always || first != peer || !c.examples.iter().any(|e| e.label == first) {
                    let user = serde_json::to_string(&[&i.text, &first, &peer])?;
                    calls.push((
                        "arbitrate",
                        context(&c.instructions[2], &c.examples, &user)?,
                        next()?,
                    ));
                }
            }
        }
        _ => bail!("unknown policy"),
    }
    ensure!(drafts.next().is_none(), "extra reply");
    Ok(calls)
}
fn validate(p: &Plan) -> Result<Config> {
    let config: Config = from_value(p.config.clone())?;
    let count = match config.policy.as_str() {
        "panel" => 3,
        "chat" | "review" => 1,
        "nearest" | "majority" => 0,
        _ => bail!("policy"),
    };
    ensure!(
        !p.tasks.is_empty()
            && (1..=64).contains(&config.examples.len())
            && config.instructions.len() == count
            && config.instructions.iter().all(|x| !x.trim().is_empty())
            && config
                .examples
                .iter()
                .all(|e| !e.text.trim().is_empty() && !e.label.trim().is_empty())
            && (!config.always || config.policy == "panel"),
        "invalid config"
    );
    for t in &p.tasks {
        ensure!(
            t.outputs == ["label"] && t.needs.is_empty(),
            "invalid classification task"
        );
        let i: Input = from_value(t.input.clone())?;
        let n = match config.policy.as_str() {
            "chat" => 1,
            "review" => 2,
            "panel"
                if i.replies.len() >= 2
                    && !config.always
                    && i.replies[0] == i.replies[1]
                    && config.examples.iter().any(|e| e.label == i.replies[0]) =>
            {
                2
            }
            "panel" => 3,
            _ => 0,
        };
        ensure!(
            !i.text.trim().is_empty()
                && i.replies.len() == n
                && i.replies.iter().all(|x| x.len() <= 4096),
            "invalid reply stream"
        );
    }
    Ok(config)
}
fn classify(p: &Plan) -> Result<Submission> {
    let config = validate(p)?;
    let mut sub = Submission {
        items: vec![],
        events: vec![],
    };
    for t in &p.tasks {
        ensure!(
            t.outputs == ["label"] && t.needs.is_empty(),
            "invalid classification task"
        );
        let input: Input = from_value(t.input.clone())?;
        let calls = replies(&config, &input)?;
        for (role, messages, output) in &calls {
            sub.events.push(Event {
                seq: sub.events.len() as u32 + 1,
                task: Some(t.id.clone()),
                data: json!({"role":role,"messages":messages,"output":output}),
            });
        }
        sub.items.push(Item {
            task: t.id.clone(),
            inputs: vec![],
            state: State::Produced,
            artifacts: vec![Artifact {
                name: "label".into(),
                bytes: calls.last().context("no prediction")?.2.as_bytes().to_vec(),
            }],
        });
    }
    Ok(sub)
}
fn score(t: &Target) -> Result<Assessment> {
    let mut keys: BTreeMap<String, String> = if t.key.is_null() {
        BTreeMap::new()
    } else {
        wire::decode_body(&t.key)?
    };
    let mut findings = vec![];
    for item in &t.submission.items {
        let Some(expected) = keys.remove(&item.task) else {
            findings.push(Finding {
                task: Some(item.task.clone()),
                verdict: Verdict::Inconclusive,
                detail: json!("missing_reference"),
            });
            continue;
        };
        let pass = item.artifacts.first().context("missing label")?.bytes == expected.as_bytes();
        findings.push(Finding {
            task: Some(item.task.clone()),
            verdict: if pass { Verdict::Pass } else { Verdict::Fail },
            detail: json!("exact"),
        });
    }
    ensure!(keys.is_empty(), "extra reference");
    Ok(Assessment {
        target: t.seal.clone(),
        findings,
    })
}
pub fn handle(req: &Request) -> Result<Output> {
    ensure!(req.binding.method == "classification.1", "wrong revision");
    let body = &req.body;
    Ok(match req.binding.role {
        Role::Validator => {
            let p: Plan = wire::decode_body(body)?;
            validate(&p)?;
            Output::Valid
        }
        Role::Executor => Output::Submission(classify(&wire::decode_body(body)?)?),
        Role::Assessor => Output::Assessment(score(&wire::decode_body(body)?)?),
        Role::Checker => {
            let (t, a): (Target, Assessment) = wire::decode_body(body)?;
            // Replay the context and decision independently of the submitted label.
            let replay = classify(&t.plan)?;
            let mut agrees = replay == t.submission
                && a.target == t.seal
                && a.findings.len() == replay.items.len();
            for (item, f) in replay.items.iter().zip(&a.findings) {
                let last = replay
                    .events
                    .iter()
                    .rev()
                    .find(|e| e.task.as_ref() == Some(&item.task))
                    .context("missing event")?;
                let Some(expected) = t.key.get(&item.task) else {
                    agrees &= f.task.as_ref() == Some(&item.task)
                        && f.verdict == Verdict::Inconclusive
                        && f.detail == "missing_reference";
                    continue;
                };
                let expected = expected.as_str().context("invalid verification key")?;
                let verdict = if last.data["output"] == expected {
                    Verdict::Pass
                } else {
                    Verdict::Fail
                };
                agrees &= f.task.as_ref() == Some(&item.task)
                    && f.verdict == verdict
                    && f.detail == "exact";
            }
            Output::Checked(agrees)
        }
        Role::Reader => {
            let view: View = wire::decode_body(body)?;
            Output::View(
                json!({"exact_matches":view.verdicts.iter().filter(|v|**v==Verdict::Pass).count(),"total":view.verdicts.len()}),
            )
        }
    })
}
wire::guest!("classification.1", handle);

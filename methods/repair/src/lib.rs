//! A replaceable SQL repair policy. The controller knows neither SQL nor
//! the model's action grammar. Every turn gets a fresh import-free instance.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use wire::{
    Assessment, Continuation, Finding, Generation, Output, Plan, Request, Role, Target, Verdict,
    hash,
};

fn task(plan: &Plan) -> Result<&wire::Task> {
    ensure!(
        plan.tasks.len() == 1
            && plan.tasks[0].outputs.len() == 1
            && plan.config["limit"]["unit"] == "tokens"
            && plan.tasks[0].input.is_string(),
        "invalid repair task"
    );
    Ok(&plan.tasks[0])
}

fn sql(action: &str) -> Result<&str> {
    let query = action
        .trim()
        .strip_prefix("TEST\n")
        .context("expected TEST")?
        .trim();
    ensure!(!query.is_empty() && query.len() <= 4096, "invalid query");
    Ok(query)
}

fn step(c: Continuation) -> Result<Output> {
    let task = task(&c.plan)?;
    let turns = &c.turns;
    let last = turns.last().context("empty continuation")?;
    if last.action == "inference" {
        if last.result.trim() == "SUBMIT" {
            ensure!(turns.len() >= 4, "nothing tested");
            let bytes = sql(&turns[turns.len() - 3].result)?.as_bytes().to_vec();
            return Ok(Output::Submission(wire::Submission {
                items: vec![wire::Item {
                    task: task.id.clone(),
                    state: wire::State::Produced,
                    inputs: vec![],
                    artifacts: vec![wire::Artifact {
                        name: task.outputs[0].clone(),
                        bytes,
                    }],
                }],
                events: vec![],
            }));
        }
        return Ok(Output::Tool(sql(&last.result)?.into()));
    }
    let mut prompt = format!(
        "Repair this SQLite query. {}\n{}\nRespond with TEST on line one and the single SQL query on following lines, without markdown. After a test, if the latest result matches the expected rows, answer only SUBMIT. Otherwise TEST a revised query. No explanations.\n",
        task.input.as_str().context("task")?,
        turns[0].result
    );
    for t in turns.iter().skip(1).rev().take(6).rev() {
        let who = if t.action == "inference" {
            "Your action"
        } else {
            "SQLite result"
        };
        prompt.push_str(&format!("{who}: {}\n", t.result));
    }
    Ok(Output::Generate(Generation {
        prompt,
        max_tokens: c.plan.config["limit"]["value"]
            .as_u64()
            .context("limit")?
            .try_into()?,
    }))
}

fn assess(t: Target) -> Result<Assessment> {
    let item = &t.submission.items[0];
    let query = &item.artifacts[0].bytes;
    let test = &t
        .submission
        .events
        .iter()
        .rev()
        .find(|e| e.data["action"] == "tool")
        .context("untested")?
        .data;
    let result = test["tool_result"].as_str().context("missing result")?;
    ensure!(
        test["parameters_sha"] == hash(query) && test["result_sha"] == hash(result.as_bytes()),
        "wrong query or result"
    );
    let got: Value = wire::decode(result.as_bytes())?;
    let verdict = if !t.key.is_array() {
        Verdict::Inconclusive
    } else if got["rows"] == t.key {
        Verdict::Pass
    } else {
        Verdict::Fail
    };
    Ok(Assessment {
        target: t.seal,
        findings: vec![Finding {
            task: Some(item.task.clone()),
            verdict,
            detail: json!({"scope":"development_rows","query_sha":hash(query)}),
        }],
    })
}

pub fn handle(req: &Request) -> Result<Output> {
    let body = req.body.clone();
    Ok(match req.binding.role {
        Role::Validator => {
            task(&serde_json::from_value(body)?)?;
            Output::Valid
        }
        Role::Executor if body.get("turns").is_some() => step(serde_json::from_value(body)?)?,
        Role::Executor => {
            task(&serde_json::from_value(body)?)?;
            Output::Tool("inspect".into())
        }
        Role::Assessor => Output::Assessment(assess(serde_json::from_value(body)?)?),
        Role::Checker => {
            let (target, assessment): (Target, Assessment) = serde_json::from_value(body)?;
            Output::Checked(assess(target)? == assessment)
        }
        Role::Reader => Output::View(body),
    })
}

wire::guest!("repair.1", handle);

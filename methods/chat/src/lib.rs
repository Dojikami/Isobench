//! A single user message and an optional protected exact-answer check.
use anyhow::{Context, Result, ensure};
use serde_json::json;
use wire::{Assessment, Finding, Generation, Output, Plan, Request, Role, Target, Verdict};

fn request(plan: Plan) -> Result<Generation> {
    ensure!(
        plan.tasks.len() == 1 && plan.tasks[0].outputs.len() == 1,
        "one artifact required"
    );
    let prompt = plan.tasks[0].input.as_str().context("expected text")?;
    let limit = &plan.config["limit"];
    ensure!(
        limit["unit"] == "tokens" && !prompt.trim().is_empty(),
        "invalid request"
    );
    Ok(Generation {
        prompt: prompt.into(),
        max_tokens: limit["value"]
            .as_u64()
            .context("missing limit")?
            .try_into()?,
    })
}

fn assess(t: Target) -> Result<Assessment> {
    let item = &t.submission.items[0];
    let text = std::str::from_utf8(&item.artifacts[0].bytes)?;
    let verdict = match t.key.as_str() {
        None => Verdict::Inconclusive,
        Some(answer) if answer == text.trim() => Verdict::Pass,
        Some(_) => Verdict::Fail,
    };
    Ok(Assessment {
        target: t.seal,
        findings: vec![Finding {
            task: Some(item.task.clone()),
            verdict,
            detail: json!({"bytes":text.len()}),
        }],
    })
}

pub fn handle(r: &Request) -> Result<Output> {
    let body = r.body.clone();
    Ok(match r.binding.role {
        Role::Validator | Role::Executor => {
            let generation = request(serde_json::from_value(body)?)?;
            if r.binding.role == Role::Validator {
                Output::Valid
            } else {
                Output::Generate(generation)
            }
        }
        Role::Assessor => Output::Assessment(assess(serde_json::from_value(body)?)?),
        Role::Checker => {
            let (target, result): (Target, Assessment) = serde_json::from_value(body)?;
            Output::Checked(assess(target)? == result)
        }
        Role::Reader => Output::View(body),
    })
}

wire::guest!("chat.1", handle);

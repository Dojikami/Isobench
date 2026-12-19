//! One visible text file and a protected byte-for-byte reference.
//! Only the supervisor can submit a workspace handoff.
use anyhow::{Context, Result, ensure};
use serde_json::json;
use wire::{Assessment, Finding, Output, Plan, Request, Role, State, Target, Verdict};

fn validate(plan: &Plan) -> Result<()> {
    let [task] = plan.tasks.as_slice() else {
        anyhow::bail!("one workspace required")
    };
    let input = &task.input;
    let instructions = input["instructions"].as_str().context("instructions")?;
    ensure!(
        task.needs.is_empty()
            && task.outputs.len() == 1
            && input.as_object().is_some_and(|o| o.len() == 2)
            && !instructions.trim().is_empty()
            && instructions.len() <= 8192
            && input["initial"].as_str().is_some_and(|s| s.len() <= 32768)
            && plan.config["limit"]["unit"] == "tokens"
            && plan.config["limit"]["value"]
                .as_u64()
                .is_some_and(|n| n > 0),
        "invalid workspace task"
    );
    Ok(())
}

fn assess(t: Target) -> Result<Assessment> {
    validate(&t.plan)?;
    let [item] = t.submission.items.as_slice() else {
        anyhow::bail!("one submitted item required")
    };
    let [file] = item.artifacts.as_slice() else {
        anyhow::bail!("one submitted file required")
    };
    let task = &t.plan.tasks[0];
    ensure!(
        item.state == State::Produced
            && item.task == task.id
            && item.inputs.is_empty()
            && file.name == task.outputs[0]
            && file.bytes.len() <= 32768,
        "invalid handoff"
    );
    let contents = std::str::from_utf8(&file.bytes)?;
    let verdict = match t.key["expected"].as_str() {
        Some(expected) if contents == expected => Verdict::Pass,
        Some(_) => Verdict::Fail,
        None => Verdict::Inconclusive,
    };
    Ok(Assessment {
        target: t.seal,
        findings: vec![Finding {
            task: Some(item.task.clone()),
            verdict,
            detail: json!({"scope":"exact_utf8","sha256":wire::hash(&file.bytes)}),
        }],
    })
}

pub fn handle(req: &Request) -> Result<Output> {
    let body = &req.body;
    Ok(match req.binding.role {
        Role::Validator => {
            validate(&wire::decode_body(body)?)?;
            Output::Valid
        }
        Role::Executor => Output::Rejected,
        Role::Assessor => Output::Assessment(assess(wire::decode_body(body)?)?),
        Role::Checker => {
            let (target, assessment): (Target, Assessment) = wire::decode_body(body)?;
            Output::Checked(assess(target)? == assessment)
        }
        Role::Reader => Output::View(body.clone()),
    })
}

wire::guest!("workspace.1", handle);

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> Target {
        serde_json::from_value(json!({
            "plan":{
                "schema":"workload/2","method":"workspace.1","objective":"Edit a file",
                "config":{"limit":{"unit":"tokens","value":100}},
                "tasks":[{"id":"edit","needs":[],"outputs":["report.txt"],
                    "input":{"instructions":"Replace text","initial":"old"}}]
            },
            "submission":{
                "items":[{"task":"edit","state":"produced","inputs":[],
                    "artifacts":[{"name":"report.txt","bytes":"café\n".as_bytes()}]}],
                "events":[]
            },
            "seal":"sample","key":{"expected":"café\n"}
        }))
        .unwrap()
    }

    #[test]
    fn visible_input_is_bounded_and_no_executor_fallback_exists() -> Result<()> {
        let mut plan = example().plan;
        validate(&plan)?;
        let req = Request::new(Role::Executor, &plan.method, "run", "operation", &plan)?;
        assert_eq!(handle(&req)?, Output::Rejected);
        let input = plan.tasks[0].input.clone();
        for (field, invalid) in [
            ("instructions", json!(" ")),
            ("instructions", json!("x".repeat(8193))),
            ("initial", json!("é".repeat(16385))),
            ("expected", json!("leak")),
        ] {
            plan.tasks[0].input = input.clone();
            plan.tasks[0].input[field] = invalid;
            assert!(validate(&plan).is_err());
        }
        Ok(())
    }

    #[test]
    fn exact_sealed_bytes_and_protected_reference_determine_verdict() -> Result<()> {
        let mut target = example();
        let assessment = assess(target.clone())?;
        assert_eq!(assessment.findings[0].verdict, Verdict::Pass);
        target.seal = "substitution".into();
        let req = Request::new(
            Role::Checker,
            "workspace.1",
            "run",
            "check",
            (&target, assessment),
        )?;
        assert_eq!(handle(&req)?, Output::Checked(false));
        target.submission.items[0].artifacts[0].bytes.pop();
        assert_eq!(assess(target.clone())?.findings[0].verdict, Verdict::Fail);
        target.key = json!(null);
        assert_eq!(
            assess(target.clone())?.findings[0].verdict,
            Verdict::Inconclusive
        );
        target.submission.items[0].artifacts[0].bytes.push(255);
        assert!(assess(target).is_err());
        Ok(())
    }
}

//! Verify the claimed verdict by solving for the slope on each held-out case.
use anyhow::{Context, Result, ensure};
use serde_json::json;
use wire::{Assessment, Output, Request, Role, Target, Verdict, decode_body};

fn check(request: &Request) -> Result<Output> {
    ensure!(request.binding.role == Role::Checker, "checker only");
    let (target, claim): (Target, Assessment) = decode_body(&request.body)?;
    claim.validate(&target.submission, &target.seal)?;
    for finding in claim.findings {
        let name = finding.task.context("task required")?;
        let item = target
            .submission
            .items
            .iter()
            .find(|v| v.task == name)
            .context("missing rule")?;
        ensure!(item.artifacts.len() == 1, "one rule required");
        let [slope, offset]: [u8; 2] = item.artifacts[0].bytes.as_slice().try_into()?;
        let rows: Vec<(u8, u16)> = decode_body(&target.key["cases"][&name])?;
        ensure!(!rows.is_empty(), "empty holdout");
        let mut verdict = Verdict::Pass;
        for &(input, expected) in &rows {
            let x = i32::from(input);
            let delta = i32::from(expected) - i32::from(offset);
            let matched = if x == 0 {
                delta == 0
            } else {
                delta % x == 0 && delta / x == i32::from(slope)
            };
            if !matched {
                verdict = Verdict::Fail;
            }
        }
        if finding.verdict != verdict || finding.detail != json!({"cases": rows.len()}) {
            return Ok(Output::Checked(false));
        }
    }
    Ok(Output::Checked(true))
}

wire::guest!("fixture.1", check);

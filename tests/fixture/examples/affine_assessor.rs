//! Assess the two submitted coefficients against protected (x, y) pairs.
use anyhow::{Result, ensure};
use serde_json::json;
use wire::{Assessment, Finding, Output, Request, Role, Target, Verdict, decode_body};

fn assess(request: &Request) -> Result<Output> {
    ensure!(request.binding.role == Role::Assessor, "assessor only");
    let t: Target = decode_body(&request.body)?;
    let mut findings = vec![];
    for item in t.submission.items {
        let [artifact] = item.artifacts.as_slice() else {
            anyhow::bail!("one rule required")
        };
        let [m, b] = artifact.bytes.as_slice() else {
            anyhow::bail!("two coefficients required")
        };
        let cases: Vec<(u8, u16)> = decode_body(&t.key["cases"][&item.task])?;
        ensure!(!cases.is_empty(), "empty holdout");
        let correct = cases.iter().all(|&(x, y)| {
            let result = u16::from(*m) * u16::from(x) + u16::from(*b);
            // The negative control deliberately truncates predictions.
            #[cfg(feature = "narrow")]
            let result = result & 255;
            result == y
        });
        findings.push(Finding {
            task: Some(item.task),
            verdict: if correct {
                Verdict::Pass
            } else {
                Verdict::Fail
            },
            detail: json!({"cases": cases.len()}),
        });
    }
    Ok(Output::Assessment(Assessment {
        target: t.seal,
        findings,
    }))
}

wire::guest!("fixture.1", assess);

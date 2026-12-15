//! The only local workloads are fixed, trusted code over data-only inputs.
use anyhow::{Result, bail, ensure};
use contracts::*;
use std::{collections::BTreeSet, io, time::Instant};

fn words(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect()
}
fn predict<'a>(work: &'a Work, text: &str) -> Result<&'a str> {
    let query = words(text);
    let mut best = None;
    for e in &work.examples {
        let score = match work.variant.method {
            Method::Majority => work.examples.iter().filter(|x| x.label == e.label).count(),
            Method::Nearest => words(&e.text).intersection(&query).count(),
            _ => bail!("unsupported local model"),
        };
        if best.is_none_or(|(s, _)| score > s) {
            best = Some((score, e.label.as_str()));
        }
    }
    Ok(best.unwrap().1)
}

fn classify(w: Work, instance: String) -> Result<Submission> {
    let mut calls = Vec::new();
    for t in &w.inputs {
        let start = Instant::now();
        let output = predict(&w, &t.text)?.to_owned();
        calls.push(Call {
            task: t.id.clone(),
            role: "predict".into(),
            output,
            elapsed_us: start.elapsed().as_micros() as u64,
            input_tokens: None,
            generated_tokens: None,
            finish: "stop".into(),
            messages_sha: None,
        });
    }
    Ok(Submission {
        environment: Environment {
            instance,
            runtime: format!(
                "isobench/{}-{}",
                env!("CARGO_PKG_VERSION"),
                std::env::consts::OS
            ),
            model: w.variant.model,
            hardware: format!("{}-cpu", std::env::consts::ARCH),
        },
        calls,
    })
}
pub fn run() -> Result<()> {
    let req: Request = read(io::stdin().lock())?;
    ensure!(req.schema == "request/1", "unknown request");
    let instance = format!("process-{}", req.operation);
    let outcome = match req.job {
        Job::Build(_) | Job::Grade(_) => bail!("programs require an adapter"),
        Job::Work(w) => Outcome::Submission(classify(w, instance)?),
        Job::Evaluate(e) => Outcome::Report(Report {
            instance,
            target: e.target,
            verdicts: e
                .checks
                .into_iter()
                .map(|c| Verdict {
                    task: c.task,
                    pass: c.expected.as_bytes() == c.output.as_bytes(),
                })
                .collect(),
        }),
    };
    serde_json::to_writer(
        io::stdout().lock(),
        &Receipt {
            schema: "receipt/1".into(),
            operation: req.operation,
            run: req.run,
            outcome,
        },
    )?;
    Ok(())
}

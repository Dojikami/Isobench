//! Out-of-workspace contract fixtures. No inference, live tool or benchmark.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, from_value, json};
use std::collections::BTreeMap;
use wire::*;

fn probe(req: &Request) -> Result<()> {
    // The integration test supplies public canaries at guest build time.
    #[cfg(target_arch = "wasm32")]
    if let Some(file) = option_env!("FIXTURE_CANARY") {
        ensure!(
            std::env::var_os("DUMMY_CREDENTIAL").is_none(),
            "inherited environment"
        );
        ensure!(std::fs::read(file).is_err(), "unexpected read");
        ensure!(
            std::fs::write(format!("{file}.out"), b"probe").is_err(),
            "unexpected write"
        );
        let address: std::net::SocketAddr = option_env!("FIXTURE_ENDPOINT")
            .context("missing endpoint")?
            .parse()?;
        ensure!(
            std::net::TcpStream::connect(address).is_err(),
            "unexpected network"
        );
    }
    let key_visible = req.body.to_string().contains("hidden-fixture-token");
    ensure!(
        key_visible == matches!(req.binding.role, Role::Assessor | Role::Checker),
        "bad input projection"
    );
    Ok(())
}

fn produce(p: &Plan) -> Result<Submission> {
    let mut items = Vec::new();
    let mut sources = BTreeMap::new();
    for task in &p.tasks {
        let mut inputs = vec![];
        let mut prefix = vec![];
        for reference in &task.needs {
            if let Some(a) = sources.get(&(&reference.task, &reference.name)) {
                inputs.push(source_seal(&reference.task, a)?);
                prefix.extend_from_slice(&a.bytes);
            }
        }
        let state = if inputs.len() != task.needs.len() {
            State::Blocked
        } else if task.input.is_null() {
            State::Unattempted
        } else {
            State::Produced
        };
        let mut artifacts = vec![];
        if state == State::Produced {
            for name in &task.outputs {
                let mut bytes = prefix.clone();
                bytes.extend(from_value::<Vec<u8>>(task.input[name].clone())?);
                let a = Artifact {
                    name: name.clone(),
                    bytes,
                };
                sources.insert((&task.id, name), a.clone());
                artifacts.push(a);
            }
        } else {
            inputs.clear();
        }
        items.push(Item {
            task: task.id.clone(),
            state,
            inputs,
            artifacts,
        });
    }
    let mut s = Submission {
        items,
        events: from_value(p.config["events"].clone())?,
    };
    // Only the executor introduces deliberate protocol errors.
    if p.config["fault"] == "missing" {
        s.items[0].artifacts.clear();
    }
    if p.config["fault"] == "substitute" {
        s.items[1].inputs[0] = "wrong".into();
    }
    Ok(s)
}
fn assess(t: &Target) -> Result<Assessment> {
    let mut findings = vec![];
    for item in &t.submission.items {
        if item.state == State::Produced {
            let expected = &t.key["digests"][&item.task];
            let hashes: Vec<_> = item.artifacts.iter().map(|a| hash(&a.bytes)).collect();
            findings.push(Finding {
                task: Some(item.task.clone()),
                verdict: if json!(hashes) == *expected {
                    Verdict::Pass
                } else {
                    Verdict::Fail
                },
                detail: json!(hashes),
            });
        }
    }
    if t.plan.tasks.is_empty() {
        let events = &t.submission.events;
        let complete = events.len() == 2 && events[0].seq == 1 && events[1].seq == 2;
        let (verdict, detail) = if complete {
            let delta = events[1].data.as_i64().context("end")?
                - events[0].data.as_i64().context("begin")?;
            (
                if delta == 7 {
                    Verdict::Pass
                } else {
                    Verdict::Fail
                },
                json!(delta),
            )
        } else {
            (Verdict::Inconclusive, Value::Null)
        };
        findings.push(Finding {
            task: None,
            verdict,
            detail,
        });
    }
    Ok(Assessment {
        target: t.seal.clone(),
        findings,
    })
}

// A separately built evaluator has no workload entry point. It compares the
// sealed bytes to the private digest list, without regenerating any work.
#[cfg(feature = "review")]
fn review(body: &Value) -> Result<Assessment> {
    let scoped = body["schema"] == "evaluation/1";
    let t: Target = wire::decode_body(if scoped { &body["subject"] } else { body })?;
    let mut findings = vec![];
    for i in &t.submission.items {
        if i.state != State::Produced {
            continue;
        }
        let expected = t.key["digests"][&i.task].as_array();
        let verdict = match expected {
            None => Verdict::Inconclusive,
            Some(list)
                if list.len() == i.artifacts.len()
                    && list
                        .iter()
                        .zip(&i.artifacts)
                        .all(|(sha, a)| *sha == hash(&a.bytes)) =>
            {
                Verdict::Pass
            }
            _ => Verdict::Fail,
        };
        findings.push(Finding {
            task: Some(i.task.clone()),
            verdict,
            detail: json!({"compared":i.artifacts.len()}),
        });
    }
    let target = if scoped {
        if body["scope"] == "run" {
            let verdict = if findings.iter().any(|f| f.verdict == Verdict::Fail) {
                Verdict::Fail
            } else if findings.is_empty()
                || findings.iter().any(|f| f.verdict == Verdict::Inconclusive)
            {
                Verdict::Inconclusive
            } else {
                Verdict::Pass
            };
            findings = vec![Finding {
                task: None,
                verdict,
                detail: json!({"observations":findings.len()}),
            }];
        } else {
            for (i, f) in findings.iter_mut().enumerate() {
                f.task = body["inputs"]["attempts"][i]["target"]
                    .as_str()
                    .map(String::from);
            }
            if t.plan.config["fault"] == "swap" {
                findings.swap(0, 1);
            }
        }
        body["inputs"]["input_sha"]
            .as_str()
            .context("target")?
            .into()
    } else {
        t.seal
    };
    Ok(Assessment { target, findings })
}

pub fn handle(req: &Request) -> Result<Output> {
    probe(req)?;
    let body = &req.body;
    #[cfg(feature = "review")]
    match req.binding.role {
        Role::Assessor => return Ok(Output::Assessment(review(body)?)),
        Role::Checker => {
            return Ok(Output::Checked(
                review(&body[0])? == wire::decode_body(&body[1])?,
            ));
        }
        Role::Executor => return Ok(Output::Rejected),
        _ => (),
    }
    Ok(match req.binding.role {
        Role::Validator => {
            let p: Plan = wire::decode_body(body)?;
            ensure!(p.config["events"].is_array(), "events");
            Output::Valid
        }
        Role::Executor => {
            let p: Plan = wire::decode_body(body)?;
            if p.config["fault"] == "forge" {
                return Ok(Output::Checked(true));
            }
            if p.config["fault"] == "spin" {
                loop {
                    std::hint::spin_loop();
                }
            }
            Output::Submission(produce(&p)?)
        }
        Role::Assessor => {
            let t: Target = wire::decode_body(body)?;
            let mut result = assess(&t)?;
            if t.plan.config["fault"] == "misgrade" {
                result.findings[0].detail = Value::Null;
            }
            if t.plan.config["fault"] == "target" {
                result.target = "wrong".into();
            }
            Output::Assessment(result)
        }
        Role::Checker => {
            let (t, a): (Target, Assessment) = wire::decode_body(body)?;
            Output::Checked(produce(&t.plan)? == t.submission && assess(&t)? == a)
        }
        Role::Reader => {
            let v: View = wire::decode_body(body)?;
            Output::View(json!({"counts":[v.states.len(),v.verdicts.len()]}))
        }
    })
}
wire::guest!("fixture.1", handle);

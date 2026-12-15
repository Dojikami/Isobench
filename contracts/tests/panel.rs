use isobench_contracts::*;
use serde_json::json;

fn plan() -> Plan {
    let design: serde_json::Value =
        serde_json::from_str(include_str!("../../examples/panel.json")).unwrap();
    serde_json::from_value(design["plan"].clone()).unwrap()
}

#[test]
fn budget_includes_every_possible_arbiter() {
    let mut p = plan();
    assert!(p.validate(false).is_err());
    assert_eq!(p.validate(true).unwrap().calls, 36);
    p.repetitions = 4;
    assert!(p.validate(true).is_err());
    p.repetitions = 1;
    p.variants[0].method = Method::Chat;
    assert!(p.validate(true).is_err());
    p.variants[0].method = Method::Panel;
    p.variants[0]
        .panel
        .as_mut()
        .unwrap()
        .peer_instruction
        .clear();
    assert!(p.validate(true).is_err());
    p.variants[0].panel = None;
    assert!(p.validate(true).is_err());
}

fn turn(w: &Work, role: &str, text: &str, output: &str) -> Call {
    let policy = w.variant.panel.as_ref().unwrap();
    let instruction = match role {
        "predict" => &w.variant.instruction,
        "peer" => &policy.peer_instruction,
        _ => &policy.arbiter_instruction,
    };
    let system = format!(
        "{instruction}\nExamples\n{}",
        serde_json::to_string(&w.examples).unwrap()
    );
    let messages = format!(
        r#"[{{"role":"system","content":{}}},{{"role":"user","content":{}}}]"#,
        json!(system),
        json!(text)
    );
    Call {
        task: w.inputs[0].id.clone(),
        role: role.into(),
        output: output.into(),
        finish: "stop".into(),
        input_tokens: None,
        generated_tokens: Some(1),
        elapsed_us: 1,
        messages_sha: Some(hash(messages.as_bytes())),
    }
}

fn valid(w: &Work, calls: &[Call]) -> bool {
    let req = Request {
        schema: "request/1".into(),
        operation: "a".repeat(32),
        run: "b".repeat(32),
        timeout_s: 60,
        job: Job::Work(w.clone()),
    };
    let receipt = Receipt {
        schema: "receipt/1".into(),
        operation: req.operation.clone(),
        run: req.run.clone(),
        outcome: Outcome::Submission(Submission {
            environment: Environment {
                instance: "one".into(),
                runtime: "test".into(),
                model: w.variant.model.clone(),
                hardware: "local".into(),
            },
            calls: calls.to_vec(),
        }),
    };
    req.check_reply(&receipt).is_ok()
}

#[test]
fn only_valid_independent_agreement_can_skip_arbitration() {
    let mut w = plan().work(1);
    w.inputs.truncate(1);
    let text = &w.inputs[0].text;
    let mut calls = vec![
        turn(&w, "predict", text, "access"),
        turn(&w, "peer", text, "access"),
    ];
    assert!(valid(&w, &calls));
    calls[0].finish = "length".into();
    assert!(!valid(&w, &calls));
    calls[0].finish = "stop".into();
    let extra = turn(
        &w,
        "arbitrate",
        &json!([text, "access", "access"]).to_string(),
        "billing",
    );
    calls.push(extra);
    assert!(!valid(&w, &calls));
    let mut forced = w.clone();
    forced.variant.panel.as_mut().unwrap().arbitration = Arbitration::Always;
    assert!(valid(&forced, &calls));
    assert!(!valid(&forced, &calls[..2]));
    calls[1].output = "shipping".into();
    assert!(!valid(&w, &calls[..2]));
    assert!(!valid(&w, &calls)); // The previous arbiter saw different proposals.
    calls[2] = turn(
        &w,
        "arbitrate",
        &json!([text, "access", "shipping"]).to_string(),
        "access",
    );
    assert!(valid(&w, &calls));
    calls[1] = turn(&w, "peer", &format!("{text} access"), "shipping");
    assert!(!valid(&w, &calls)); // Passing the first draft to the peer changes its context.
    calls[1] = turn(&w, "peer", text, "shipping");
    calls.swap(0, 1);
    assert!(!valid(&w, &calls));
    calls.swap(0, 1);
    calls[0].messages_sha = None;
    assert!(!valid(&w, &calls));
    calls.truncate(2);
    calls[0] = turn(&w, "predict", text, "unknown");
    calls[1] = turn(&w, "peer", text, "unknown");
    assert!(!valid(&w, &calls));
}

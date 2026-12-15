use isobench_contracts::*;

fn design() -> Plan {
    read(include_bytes!("../../examples/ablation.json").as_slice()).unwrap()
}

#[test]
fn expansion_is_deterministic_and_controls_are_bound() {
    let source = design();
    assert!(source.validate(true).is_err());
    let p = source.expand().unwrap();
    assert_eq!(p.clone().expand().unwrap(), p);
    assert_eq!(p.variants.len(), 3);
    assert_eq!(p.variants[1].instruction, p.variants[0].instruction);
    assert_eq!(
        p.variants[2].instruction,
        p.variants[0].panel.as_ref().unwrap().peer_instruction
    );
    assert!(p.validate(false).is_err());
    assert_eq!(
        p.validate(true).unwrap(),
        Budget {
            calls: 90,
            runs: 9,
            requested_tokens: 11520
        }
    );
    let mut changed = p.clone();
    changed.variants[1].max_tokens += 1;
    assert!(changed.validate(true).is_err());
    changed = p.clone();
    changed.variants[2].instruction = "unmatched".into();
    assert!(changed.validate(true).is_err());
    changed = p.clone();
    changed.variants[2].model = "another".into();
    assert!(changed.validate(true).is_err());
    changed = p.clone();
    changed.variants.swap(1, 2);
    assert!(changed.validate(true).is_err());
    changed = p.clone();
    changed.tasks[0].split = Split::Search;
    assert!(changed.validate(true).is_err());
    changed.schema = "experiment/1".into();
    assert!(changed.validate(true).is_err());
}

#[test]
fn controls_count_towards_limits_and_cannot_share_cases() {
    let mut p = design();
    p.variants[0].max_tokens = 729;
    assert!(p.expand().unwrap().validate(true).is_err());
    let mut p = design();
    p.repetitions = 5;
    assert!(p.expand().unwrap().validate(true).is_err());
    let mut p = design();
    p.tasks[0].text = "  REVERSE  a card   charge  ".into();
    assert!(p.expand().unwrap().validate(true).is_err());
    let mut p = design();
    p.variants[0].name = "first_only".into();
    assert!(p.expand().unwrap().validate(true).is_err());
}

#[test]
fn standalone_reader_rejects_missing_digest_wrong_role_and_extra_calls() {
    let p = design().expand().unwrap();
    let mut w = p.work(2);
    w.inputs.truncate(1);
    let messages = format!(
        r#"[{{"role":"system","content":{}}},{{"role":"user","content":{}}}]"#,
        serde_json::json!(format!(
            "{}\nExamples\n{}",
            w.variant.instruction,
            serde_json::to_string(&w.examples).unwrap()
        )),
        serde_json::json!(w.inputs[0].text)
    );
    let call = Call {
        task: w.inputs[0].id.clone(),
        role: "predict".into(),
        output: "access".into(),
        elapsed_us: 4,
        input_tokens: None,
        generated_tokens: None,
        finish: "stop".into(),
        messages_sha: Some(hash(messages.as_bytes())),
    };
    let req = Request {
        schema: "request/1".into(),
        operation: "d".repeat(32),
        run: "f".repeat(32),
        timeout_s: p.timeout_s,
        job: Job::Work(w),
    };
    let check = |calls| {
        req.check_reply(&Receipt {
            schema: "receipt/1".into(),
            operation: req.operation.clone(),
            run: req.run.clone(),
            outcome: Outcome::Submission(Submission {
                environment: Environment {
                    instance: "guest".into(),
                    runtime: "service".into(),
                    model: p.variants[0].model.clone(),
                    hardware: "CPU".into(),
                },
                calls,
            }),
        })
    };
    check(vec![call.clone()]).unwrap();
    assert!(check(vec![call.clone(), call.clone()]).is_err());
    assert!(
        check(vec![Call {
            role: "peer".into(),
            ..call.clone()
        }])
        .is_err()
    );
    assert!(
        check(vec![Call {
            messages_sha: None,
            ..call.clone()
        }])
        .is_err()
    );
    assert!(
        check(vec![Call {
            messages_sha: Some("0".repeat(64)),
            ..call
        }])
        .is_err()
    );
}

use isobench_contracts::*;
const EXAMPLE: &str = include_str!("../../examples/routing.json");
fn plan() -> Plan {
    read(EXAMPLE.as_bytes()).unwrap()
}

#[test]
fn external_roles_and_budget_are_explicit() {
    let mut p = plan();
    let v = &mut p.variants[1];
    v.model = "tiny@1".into();
    v.method = Method::Review;
    v.instruction = "Return one label.".into();
    v.max_tokens = 512;
    assert!(p.validate(false).is_err());
    assert_eq!(
        p.validate(true).unwrap(),
        Budget {
            calls: 36,
            runs: 4,
            requested_tokens: 12288
        }
    );
    p.repetitions = 16;
    assert!(p.validate(true).is_err());
}
#[test]
fn wrong_coverage_target_identity_or_forged_verdict_rejected() {
    let mut req = Request {
        schema: "request/1".into(),
        operation: "1".repeat(32),
        run: "2".repeat(32),
        timeout_s: 10,
        job: Job::Evaluate(Evaluation {
            target: "a".repeat(64),
            checks: vec![Check {
                task: "t".into(),
                expected: "billing".into(),
                output: "other".into(),
            }],
        }),
    };
    let mut reply = Receipt {
        schema: "receipt/1".into(),
        operation: req.operation.clone(),
        run: req.run.clone(),
        outcome: Outcome::Report(Report {
            instance: "other".into(),
            target: "a".repeat(64),
            verdicts: vec![Verdict {
                task: "t".into(),
                pass: false,
            }],
        }),
    };
    req.check_reply(&reply).unwrap();
    let Outcome::Report(mut report) = reply.outcome.clone() else {
        unreachable!()
    };
    report.verdicts[0].pass = true;
    reply.outcome = Outcome::Report(report.clone());
    assert!(req.check_reply(&reply).is_err());
    report.verdicts[0].pass = false;
    report.target = "b".repeat(64);
    reply.outcome = Outcome::Report(report.clone());
    assert!(req.check_reply(&reply).is_err());
    report.target = "a".repeat(64);
    report.verdicts.clear();
    reply.outcome = Outcome::Report(report);
    assert!(req.check_reply(&reply).is_err());
    req.operation = "3".repeat(32);
    reply.outcome = Outcome::Failed {
        reason: Failure::Evaluator,
    };
    assert!(req.check_reply(&reply).is_err());
}
#[test]
fn wrong_order_truncated_calls_and_excess_usage_are_invalid() {
    let p = plan();
    let req = Request {
        schema: "request/1".into(),
        operation: "1".repeat(32),
        run: "2".repeat(32),
        timeout_s: 10,
        job: Job::Work(p.work(0)),
    };
    let mut calls: Vec<_> = p
        .tasks
        .iter()
        .map(|t| Call {
            task: t.id.clone(),
            role: "predict".into(),
            output: "billing".into(),
            elapsed_us: 12,
            input_tokens: None,
            generated_tokens: None,
            finish: "stop".into(),
            messages_sha: None,
        })
        .collect();
    let check = |calls| {
        req.check_reply(&Receipt {
            schema: "receipt/1".into(),
            operation: req.operation.clone(),
            run: req.run.clone(),
            outcome: Outcome::Submission(Submission {
                environment: Environment {
                    instance: "a".into(),
                    model: p.variants[0].model.clone(),
                    runtime: "rust".into(),
                    hardware: "CPU".into(),
                },
                calls,
            }),
        })
    };
    check(calls.clone()).unwrap();
    calls.swap(0, 1);
    assert!(check(calls.clone()).is_err());
    calls.swap(1, 0);
    calls[0].generated_tokens = Some(100);
    assert!(check(calls.clone()).is_err());
    calls[0].generated_tokens = None;
    calls.pop();
    assert!(check(calls).is_err());
}

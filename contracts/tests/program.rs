use isobench_contracts::{program::*, *};
fn plan() -> Plan {
    serde_json::from_str(include_str!("../../examples/program.json")).unwrap()
}

#[test]
fn matrix_bounds_and_visibility() {
    let p = plan();
    assert!(p.validate(false).is_err());
    assert_eq!(p.validate(true).unwrap().calls, 20);
    let job = serde_json::to_string(&Job::Build(p.build(1))).unwrap();
    assert!(!job.contains("702") && !job.contains("hidden"));
    let mut cases = vec![];
    for _ in 0..7 {
        cases.push(p.clone())
    }
    cases[0].variants[1].method = Method::Chat;
    cases[1].repetitions = 16;
    cases[2].problems[1].hidden[0] = p.problems[1].brief.sample.clone();
    cases[3].problems[1].hidden[0].rows[0].push(1);
    cases[4].problems[1].hidden[1].rows[0][0] = i64::MIN;
    cases[5].problems[1].hidden[0].expected[0].clear();
    cases[6].problems[1].brief.text = p.problems[0].brief.text.to_uppercase();
    for bad in cases {
        assert!(bad.validate(true).is_err());
    }
}

#[test]
fn evaluates_every_draft_and_rejects_a_changed_cell() {
    let ch = Challenge {
        task: "a".into(),
        width: 2,
        tests: vec![
            Fixture {
                rows: vec![vec![1, 2], vec![1, 4], vec![0, 3]],
                expected: vec![vec![1, 6], vec![0, 3]],
            },
            Fixture {
                rows: vec![],
                expected: vec![],
            },
        ],
        candidates: vec![
            r#"["test",["group",0,"count",1]]"#.into(),
            r#"["submit",["group",0,"sum",1],["sort",1,"desc"]]"#.into(),
        ],
        submitted: true,
    };
    let s = ch.score().unwrap();
    assert!(s.pass);
    assert_ne!(s.trials[0][0], s.trials[1][0]);
    assert_eq!(s.trials[0][1], s.trials[1][1]);
    let job = Grade {
        target: "a".into(),
        challenges: vec![ch],
    };
    let mut r = Grades {
        instance: "b".into(),
        target: "a".into(),
        scores: vec![s],
    };
    job.verify(&r).unwrap();
    r.scores[0].trials[0].reverse();
    assert!(job.verify(&r).is_err());
}

#[test]
fn invalid_programs_are_observations_even_on_empty_input() {
    let mut ch = Challenge {
        task: "a".into(),
        width: 1,
        tests: vec![
            Fixture {
                rows: vec![vec![1000000000]],
                expected: vec![],
            },
            Fixture {
                rows: vec![],
                expected: vec![],
            },
        ],
        candidates: vec![],
        submitted: true,
    };
    for raw in [
        r#"["submit",["select",1]]"#,
        r#"["submit",["take",true]]"#,
        r#"["submit",["where",0,"le",-0]]"#,
        r#"["submit",["take",1e0]]"#,
        r#"["submit",["other"]]"#,
        r#"["submit",["select",0,0,0,0,0,0,0,0,0,0,0,0,0]]"#,
        r#"["submit",["group",0,"min",1]]"#,
        r#"["submit",["sort",0,"up"]]"#,
        r#"["submit",["take",2],[]]"#,
        r#"["submit",["select","0"]]"#,
    ] {
        ch.candidates = vec![raw.into()];
        let s = ch.score().unwrap();
        assert!(!s.pass);
        assert_eq!(s.trials[0], ["invalid", "invalid"], "{raw}");
    }
    ch.candidates = vec![r#"["submit",["derive","mul",0,0]]"#.into()];
    let s = ch.score().unwrap();
    assert_eq!(s.trials[0][0], "overflow");
    assert_eq!(s.trials[0][1], digest(&Vec::<i64>::new()).unwrap());
}

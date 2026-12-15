use isobench_wire::*;
use serde_json::json;

#[test]
fn every_reply_is_bound_to_the_entire_invocation() {
    for role in ROLES {
        let request = Request::new(role, "a", "run", "op", json!(42)).unwrap();
        let rejected = Reply {
            binding: request.binding.clone(),
            output: Output::Rejected,
        };
        assert_eq!(request.verify(rejected.clone()).unwrap(), Output::Rejected);
        for other in ROLES {
            if role != other {
                let mut swapped = rejected.clone();
                swapped.binding.role = other;
                assert!(request.verify(swapped).is_err());
            }
        }
        for new in [
            Request::new(role, "b", "run", "op", 42),
            Request::new(role, "a", "other", "op", 42),
            Request::new(role, "a", "run", "other", 42),
            Request::new(role, "a", "run", "op", 43),
        ] {
            assert!(new.unwrap().verify(rejected.clone()).is_err());
        }
        if role != Role::Checker {
            let mut fake = rejected.clone();
            fake.output = Output::Checked(true);
            assert!(request.verify(fake).is_err());
        }
    }
}

#[test]
fn references_bind_names_and_producers_as_well_as_bytes() {
    let a = Artifact {
        name: "file".into(),
        bytes: vec![7],
    };
    assert_ne!(source_seal("a", &a).unwrap(), source_seal("b", &a).unwrap());
    assert_ne!(
        source_seal("a", &a).unwrap(),
        source_seal(
            "a",
            &Artifact {
                name: "other".into(),
                ..a
            }
        )
        .unwrap()
    );
}

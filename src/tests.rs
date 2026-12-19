use super::*;
use crate::installation::Pins;
use crate::record::Stage;
use wire::{Assessment, Submission};

pub(crate) fn setup() -> (tempfile::TempDir, Store, Record) {
    let tmp = tempfile::tempdir().unwrap();
    let mut db = Store::open(tmp.path(), true).unwrap();
    let method = String::from("synthetic.1");
    let pins = Pins {
        evaluation: None,
        preservation: None,
        admission: None,
        inference: None,
        tool: None,
        session_sha: None,
        workload_sha: None,
        environment_sha: None,
        observer_sha: None,
        contract: "method/1".into(),
        mechanism: installation::Mechanism::RestrictedWasm,
        method: method.clone(),
        roles: ROLES.into_iter().map(|r| (r, "e".repeat(64))).collect(),
        checker_key: false,
    };
    let definition = Definition {
        plan: Plan {
            schema: "workload/2".into(),
            method,
            objective: "test".into(),
            config: json!({}),
            tasks: vec![],
        },
        key: json!({"sentinel":"restricted-answer"}),
        pins,
        controller: "d".repeat(64),
        selection: None,
    };
    let r = Record {
        review: None,
        schema: "record/3".into(),
        run: id(),
        command: id(),
        fingerprint: digest(&definition).unwrap(),
        definition,
        log: vec![],
    };
    db.create(&r).unwrap();
    (tmp, db, r)
}
pub(crate) fn start(db: &mut Store, r: &mut Record) -> String {
    let role = r.verify().unwrap().next().unwrap();
    let op = id();
    let req = r.request(role, &op).unwrap();
    db.advance(
        r,
        Event::Start {
            instance_sha: None,
            role,
            operation: op.clone(),
            request_sha: digest(&req).unwrap(),
        },
    )
    .unwrap();
    op
}
pub(crate) fn sealed(r: &Record, op: &str) -> Event {
    let s = Submission {
        items: vec![],
        events: vec![],
    };
    Event::Seal {
        capture: None,
        seal: r.seal(op, &s).unwrap(),
        submission: s,
    }
}
#[test]
fn private_projection_is_independent_of_installation() {
    let (_tmp, mut db, mut r) = setup();
    let op = start(&mut db, &mut r);
    let event = sealed(&r, &op);
    db.advance(&mut r, event).unwrap();
    let (_, seal) = r.submission().unwrap();
    r.log.push(Event::Assessed {
        assessment: Assessment {
            target: seal.into(),
            findings: vec![],
        },
    });
    for role in ROLES {
        let req = r.request(role, "test").unwrap();
        assert_eq!(
            req.body.to_string().contains("restricted-answer"),
            role == Role::Assessor
        );
        if role == Role::Reader {
            assert_eq!(req.body, json!({"states":[],"verdicts":[]}));
        }
    }
    r.definition.pins.checker_key = true;
    assert!(
        r.request(Role::Checker, "check")
            .unwrap()
            .body
            .to_string()
            .contains("restricted-answer")
    );
}
#[test]
fn restart_before_seal_does_not_dispatch_twice() {
    let (tmp, mut db, mut r) = setup();
    assert!(Store::open(tmp.path(), true).is_err());
    let op = start(&mut db, &mut r);
    drop(db);
    let mut db = Store::open(tmp.path(), true).unwrap();
    let mut loaded = db.load(&r.run).unwrap();
    db.recover(&mut loaded).unwrap();
    db.recover(&mut loaded).unwrap();
    assert_eq!(loaded.verify().unwrap(), Stage::Failed);
    assert!(matches!(&loaded.log[0],Event::Start{operation,..} if *operation==op));
    assert!(matches!(
        loaded.log[1],
        Event::Failure {
            reason: Failure::Interrupted
        }
    ));
}
#[test]
fn recover_published_handoff_once_then_interrupt_assessment() {
    let (tmp, mut db, mut r) = setup();
    let op = start(&mut db, &mut r);
    let mut saved = r.clone();
    saved.log.push(sealed(&r, &op));
    evidence::save(
        &tmp.path().join("records").join(&r.run).join("2.json"),
        saved.log.last().unwrap(),
    )
    .unwrap();
    drop(db);
    let mut db = Store::open(tmp.path(), true).unwrap();
    let mut r = db.load(&r.run).unwrap();
    db.recover(&mut r).unwrap();
    assert_eq!(r.verify().unwrap(), Stage::Sealed);
    let sealed = r.submission().unwrap().1.to_string();
    start(&mut db, &mut r);
    drop(db);
    let mut db = Store::open(tmp.path(), true).unwrap();
    let mut r = db.load(&r.run).unwrap();
    db.recover(&mut r).unwrap();
    assert_eq!(r.verify().unwrap(), Stage::Failed);
    assert_eq!(r.submission().unwrap().1, sealed);
    assert!(r.assessment().is_none());
}
#[test]
fn old_state_and_tampered_history_are_refused() {
    let (tmp, mut db, mut r) = setup();
    db.advance(&mut r, Event::Cancelled).unwrap();
    assert_eq!(db.lookup(&r.command).unwrap(), Some(r.run.clone()));
    fs::write(
        tmp.path().join("records").join(&r.run).join("0.json"),
        b"bad",
    )
    .unwrap();
    assert!(db.load(&r.run).is_err());
    drop(db);
    let conn = rusqlite::Connection::open(tmp.path().join("controller.sqlite")).unwrap();
    conn.pragma_update(None, "user_version", 3).unwrap();
    drop(conn);
    assert!(Store::open(tmp.path(), true).is_err());
}

#[test]
fn restore_gap_is_not_a_new_installation() {
    let (tmp, mut db, mut r) = setup();
    let copy = tmp
        .path()
        .parent()
        .unwrap()
        .join(format!("{}.sqlite", id()));
    assert_eq!(db.snapshot(&copy).unwrap(), db.history.status());
    assert!(db.snapshot(&copy).is_err());
    db.advance(&mut r, Event::Cancelled).unwrap();
    drop(db);
    fs::copy(&copy, tmp.path().join("controller.sqlite")).unwrap();
    fs::remove_file(copy).unwrap();
    assert!(Store::open(tmp.path(), true).is_err());
}
#[test]
fn edited_row_and_missing_checkpoint_block_reads_and_writes() {
    let (tmp, db, _) = setup();
    drop(db);
    let d = rusqlite::Connection::open(tmp.path().join("controller.sqlite")).unwrap();
    d.execute("UPDATE runs SET command='other'", []).unwrap();
    drop(d);
    assert!(Store::open(tmp.path(), true).is_err());
    let (tmp, db, _) = setup();
    drop(db);
    let head = tmp.path().join("checkpoints/00000000000000000001.json");
    assert!(head.metadata().unwrap().permissions().readonly());
    fs::rename(head, tmp.path().join("missing-checkpoint")).unwrap();
    assert!(Store::open(tmp.path(), false).is_err());
    assert!(Store::open(tmp.path(), true).is_err());
}

#[test]
fn unconfirmed_commit_is_not_dispatched_or_returned() {
    let (tmp, mut store, r) = setup();
    let n = store.history.status()["sequence"]
        .as_str()
        .unwrap()
        .parse::<usize>()
        .unwrap()
        + 1;
    // A real post-commit checkpoint write conflict.
    let next = tmp.path().join("checkpoints").join(format!("{n:020}.json"));
    fs::create_dir(next).unwrap();
    let mut current = r;
    let op = id();
    let req = current.request(Role::Executor, &op).unwrap();
    let err = store
        .advance(
            &mut current,
            Event::Start {
                instance_sha: None,
                role: Role::Executor,
                operation: op,
                request_sha: digest(&req).unwrap(),
            },
        )
        .unwrap_err();
    assert!(err.to_string().contains("outcome_unknown"));
    drop(store);
    assert!(Store::open(tmp.path(), false).is_err());
    assert!(Store::open(tmp.path(), true).is_err());
}

#[test]
fn replacement_lock_is_not_authority() {
    let (tmp, store, _) = setup();
    drop(store);
    fs::write(tmp.path().join("writer.lock"), b"replacement").unwrap();
    assert!(Store::open(tmp.path(), false).is_err());
    assert!(Store::open(tmp.path(), true).is_err());
}

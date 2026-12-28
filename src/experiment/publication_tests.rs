//! Stop a real writer between durability steps, then enter through the CLI.
use super::tests::pending;
use crate::{Cli, run, storage::Store};
use clap::Parser;
use rusqlite::Connection;
use serde_json::Value;
use std::{fs, path::Path, process::Command};
use tempfile::TempDir;

fn cli(root: &Path, args: &[&str]) -> anyhow::Result<Value> {
    run(Cli::try_parse_from(
        ["isobench", "--home", root.to_str().unwrap()]
            .into_iter()
            .chain(args.iter().copied()),
    )?)
}

fn finish(root: &Path) -> anyhow::Result<Value> {
    cli(root, &["integrity", "--finish-publication"])
}

fn cancel(root: &Path, experiment: &str) -> anyhow::Result<Value> {
    cli(
        root,
        &[
            "experiment",
            "cancel",
            experiment,
            "--command-id",
            &"1".repeat(32),
        ],
    )
}

fn interrupt(root: &Path, action: &str, boundary: &str) {
    let result = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "experiment::publication_tests::interrupted_decision",
        ])
        .env("ISOBENCH_TEST_STOP", boundary)
        .env("ISOBENCH_TEST_HOME", root)
        .env("ISOBENCH_TEST_ACTION", action)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(73), "{boundary}: {result:?}");
}

fn fixture(boundary: &str) -> (TempDir, String, i64) {
    let (tmp, store, experiment, _) = pending();
    let seq = store.history.status()["sequence"]
        .as_str()
        .unwrap()
        .parse::<i64>()
        .unwrap()
        + 1;
    drop(store);
    interrupt(tmp.path(), experiment.as_str(), boundary);
    (tmp, experiment.as_str().into(), seq)
}

#[test]
fn interrupted_decision() {
    if let Some(root) = std::env::var_os("ISOBENCH_TEST_HOME") {
        let root = Path::new(&root);
        match std::env::var("ISOBENCH_TEST_ACTION").unwrap().as_str() {
            "initialize" => {
                Store::open(root, true).unwrap();
            }
            "finish" => {
                finish(root).unwrap();
            }
            action if action.starts_with("batch-") => {
                ingest(root, &action[6..]).unwrap();
            }
            action if action.starts_with("abandon-") => {
                Store::abandon(root, &action[8..]).unwrap();
            }
            action if action.starts_with("issue-") => {
                let mut store = Store::open(root, true).unwrap();
                let mut record = store.load(&action[6..]).unwrap();
                let operation = "b".repeat(32);
                let role = wire::Role::Executor;
                let request_sha = wire::digest(&record.request(role, &operation).unwrap()).unwrap();
                store
                    .advance(
                        &mut record,
                        crate::record::Event::Start {
                            instance_sha: None,
                            role,
                            operation,
                            request_sha,
                        },
                    )
                    .unwrap();
            }
            e => {
                cancel(root, e).unwrap();
            }
        }
        panic!("test did not reach interrupt");
    }
    for point in [
        "after_commit",
        "after_archive",
        "after_forward",
        "staged_checkpoint",
        "after_checkpoint",
        "before_reply",
    ] {
        let (tmp, e, n) = fixture(point);
        let root = tmp.path();
        let archive = root.join(format!("recovery/{n:020}.json"));
        let witness = root.join(format!("checkpoints/{n:020}.json"));
        assert_eq!(archive.exists(), point != "after_commit");
        assert_eq!(
            witness.exists(),
            matches!(point, "after_checkpoint" | "before_reply")
        );
        if point != "before_reply" {
            assert!(Store::open(root, false).is_err());
            assert!(Store::open(root, true).is_err());
        }
        let pin: Value = serde_json::from_slice(
            &fs::read(root.join(format!("checkpoints/{n:020}.intent"))).unwrap(),
        )
        .unwrap();
        assert!(Store::abandon(root, pin["digest"].as_str().unwrap()).is_err());
        let status = finish(root).unwrap();
        assert_eq!(status["sequence"], n.to_string());
        assert_eq!(status, finish(root).unwrap());
        assert_eq!(
            status,
            serde_json::from_slice::<Value>(&fs::read(witness).unwrap()).unwrap()
        );
        let bytes = fs::read(archive).unwrap();
        assert_eq!(wire::hash(&bytes), status["digest"]);
        let receipt = cli(root, &["command", "get", &"1".repeat(32)]).unwrap();
        assert_eq!(receipt, cancel(root, &e).unwrap());
        assert_eq!(status, cli(root, &["integrity"]).unwrap());
        let state = cli(root, &["experiment", "show", &e]).unwrap();
        assert_eq!(state["state"], "cancelled");
        assert_eq!(state["operations"], serde_json::json!([]));
    }
}

#[test]
fn finishing_issue_neither_dispatches_nor_reconciles() {
    let (tmp, store, experiment, record) = pending();
    let root = tmp.path();
    drop(store);
    interrupt(root, &format!("issue-{}", record.run), "after_commit");
    finish(root).unwrap();
    let view = || cli(root, &["experiment", "show", experiment.as_str()]).unwrap();
    let before = view();
    assert_eq!(before["unresolved_operations"][0]["id"], "b".repeat(32));
    assert_eq!(before["runs"][0]["state"], "running");
    assert_eq!(before["admissions"][0]["delivery"], "pending");
    assert_eq!(before["charges"][0]["verified"], 1);
    assert!(before["reservations"][0]["released_by"].is_null());
    assert!(!root.join("published").exists());
    cancel(root, experiment.as_str()).unwrap();
    let after = view();
    assert_eq!(after["operations"].as_array().unwrap().len(), 1);
    assert_eq!(after["operations"][0]["id"], "b".repeat(32));
    assert_eq!(after["activities"][0]["reason"], "interrupted");
    assert_eq!(after["admissions"][0]["delivery"], "finished");
    assert_eq!(after["charges"], before["charges"]);
    assert!(after["reservations"][0]["released_by"].is_string());
    assert_eq!(after["unresolved_operations"], serde_json::json!([]));
}

#[test]
fn first_committed_publication_and_repeated_interruption() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    assert!(finish(root).is_err());
    assert_eq!(root.read_dir().unwrap().count(), 0);
    interrupt(root, "initialize", "after_commit");
    interrupt(root, "finish", "after_archive");
    interrupt(root, "finish", "after_checkpoint");
    assert_eq!(finish(root).unwrap()["sequence"], "1");
    let store = Store::open(root, true).unwrap();
    assert!(finish(root).is_err());
    drop(store);
    assert!(Store::open(root, false).is_ok());
}

#[test]
fn rollback_does_not_promote_an_intent() {
    let (tmp, e, _) = fixture("staged_intent");
    cancel(tmp.path(), &e).unwrap();
    let (tmp, e, n) = fixture("before_intent");
    assert_eq!(finish(tmp.path()).unwrap()["sequence"], (n - 1).to_string());
    cancel(tmp.path(), &e).unwrap();
    for point in ["after_intent", "before_commit"] {
        let (tmp, e, n) = fixture(point);
        let root = tmp.path();
        assert!(finish(root).is_err());
        assert!(Store::open(root, true).is_err());
        let db = Connection::open(root.join("controller.sqlite")).unwrap();
        let last: i64 = db
            .query_row("SELECT MAX(seq) FROM history", [], |r| r.get(0))
            .unwrap();
        assert_eq!(last, n - 1);
        assert!(!root.join(format!("checkpoints/{n:020}.json")).exists());
        assert!(!root.join(format!("recovery/{n:020}.json")).exists());
        drop(db);
        let pin = fs::read(root.join(format!("checkpoints/{n:020}.intent"))).unwrap();
        let intent: Value = serde_json::from_slice(&pin).unwrap();
        let abandon = |digest: &str| cli(root, &["integrity", "--abandon-intent", digest]);
        assert!(abandon(&"a".repeat(64)).is_err());
        let digest = intent["digest"].as_str().unwrap();
        assert_eq!(abandon(digest).unwrap()["sequence"], n.to_string());
        assert!(abandon(digest).is_err());
        assert_eq!(
            fs::read(root.join(format!("checkpoints/{n:020}.intent"))).unwrap(),
            pin
        );
        let entry: Value =
            serde_json::from_slice(&fs::read(root.join(format!("recovery/{n:020}.json"))).unwrap())
                .unwrap();
        assert_eq!(entry["changes"], serde_json::json!([]));
        assert_eq!(entry["abandoned"], digest);
        assert!(cli(root, &["command", "get", &"1".repeat(32)]).is_err());
        assert_eq!(
            cli(root, &["experiment", "show", &e]).unwrap()["state"],
            "active"
        );
        cancel(root, &e).unwrap();
        finish(root).unwrap();
    }
}

#[test]
fn deferred_constraint_failure_cannot_be_completed_as_a_success() {
    let (tmp, mut store, experiment, r) = pending();
    let root = tmp.path();
    let tx = store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    tx.execute(
        "UPDATE executions SET origin='missing-receipt' WHERE id=?",
        [&r.run],
    )
    .unwrap();
    let err = store.history.commit(tx, "fixture.invalid").unwrap_err();
    assert!(err.to_string().contains("outcome_unknown"));
    assert!(format!("{err:#}").contains("FOREIGN KEY constraint failed"));
    drop(store);
    assert!(finish(root).is_err());
    let marker: Value =
        serde_json::from_slice(&fs::read(root.join("recovery/publishing")).unwrap()).unwrap();
    Store::abandon(root, marker["digest"].as_str().unwrap()).unwrap();
    let view = cli(root, &["experiment", "show", experiment.as_str()]).unwrap();
    assert_eq!(view["runs"][0]["command_id"], r.command);
    assert_eq!(view["state"], "active");
    finish(root).unwrap();
}

#[test]
fn interrupted_abandonment_and_ambiguous_tail() {
    let (tmp, e, n) = fixture("before_commit");
    let root = tmp.path();
    let marker = root.join("recovery/publishing");
    let intent: Value = serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
    let digest = intent["digest"].as_str().unwrap();
    fs::write(&marker, b"other").unwrap();
    assert!(Store::abandon(root, digest).is_err());
    fs::write(&marker, wire::commands::canonical(&intent).unwrap()).unwrap();
    interrupt(root, &format!("abandon-{digest}"), "after_commit");
    assert_eq!(finish(root).unwrap()["sequence"], n.to_string());
    cancel(root, &e).unwrap();
}

#[test]
fn validate_every_authority_before_filling_a_gap() {
    for fault in [
        "lock",
        "intent",
        "marker",
        "prior",
        "extra",
        "row",
        "rehash",
        "archive",
        "checkpoint",
        "order",
    ] {
        let (tmp, _, n) = fixture("after_commit");
        let root = tmp.path();
        let archive = root.join(format!("recovery/{n:020}.json"));
        let witness = root.join(format!("checkpoints/{n:020}.json"));
        let marker = root.join("recovery/publishing");
        let db = Connection::open(root.join("controller.sqlite")).unwrap();
        match fault {
            "lock" => fs::write(root.join("writer.lock"), b"changed").unwrap(),
            "intent" => fs::rename(
                root.join(format!("checkpoints/{n:020}.intent")),
                root.join("removed"),
            )
            .unwrap(),
            "marker" => fs::write(&marker, b"wrong").unwrap(),
            "prior" => fs::remove_file(root.join("recovery/00000000000000000001.json")).unwrap(),
            "extra" => fs::write(root.join("checkpoints/later"), b"extra").unwrap(),
            "row" => {
                db.execute("UPDATE experiments SET revision=revision+1", [])
                    .unwrap();
            }
            "rehash" => {
                // Even a self-consistent chain, matching database and rewritten
                // local marker cannot replace the independently pinned digest.
                let entry: Vec<u8> = db
                    .query_row("SELECT entry FROM history WHERE seq=?", [n], |r| r.get(0))
                    .unwrap();
                let mut changed: Value = serde_json::from_slice(&entry).unwrap();
                changed["decision"] = "forged".into();
                let bytes = wire::commands::canonical(&changed).unwrap();
                let hash = wire::hash(&bytes);
                db.execute(
                    "UPDATE history SET entry=?,sha=? WHERE seq=?",
                    rusqlite::params![bytes, hash, n],
                )
                .unwrap();
                let mut status: Value =
                    serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
                status["digest"] = hash.into();
                fs::write(&marker, wire::commands::canonical(&status).unwrap()).unwrap();
            }
            "archive" => fs::write(&archive, b"partial").unwrap(),
            "checkpoint" => {
                let entry: Vec<u8> = db
                    .query_row("SELECT entry FROM history WHERE seq=?", [n], |r| r.get(0))
                    .unwrap();
                fs::write(&archive, entry).unwrap();
                fs::write(&witness, b"partial").unwrap();
            }
            "order" => {
                fs::copy(root.join(format!("checkpoints/{n:020}.intent")), &witness).unwrap();
            }
            _ => unreachable!(),
        }
        drop(db);
        let before = (fs::read(&archive).ok(), fs::read(&witness).ok());
        assert!(finish(root).is_err(), "{fault}");
        assert_eq!(
            before,
            (fs::read(&archive).ok(), fs::read(&witness).ok()),
            "{fault}"
        );
        assert!(marker.exists());
    }
}

#[test]
fn failed_issue_rolls_back_delivery_reservation_budget_and_assignment() {
    let (tmp, mut store, e, mut r) = pending();
    store
        .db
        .execute_batch(
            "CREATE TEMP TRIGGER reject_issue BEFORE INSERT ON assignment_authority
        BEGIN SELECT RAISE(ABORT,'fault after reservations'); END;",
        )
        .unwrap();
    let role = wire::Role::Executor;
    let operation = crate::id();
    let request_sha = wire::digest(&r.request(role, &operation).unwrap()).unwrap();
    let err = store
        .advance(
            &mut r,
            crate::record::Event::Start {
                instance_sha: None,
                role,
                operation,
                request_sha,
            },
        )
        .unwrap_err();
    assert!(err.to_string().contains("fault after reservations"));
    drop(store);
    let view = cli(tmp.path(), &["experiment", "show", e.as_str()]).unwrap();
    for key in [
        "charges",
        "reservations",
        "admissions",
        "operations",
        "assignments",
    ] {
        assert_eq!(view[key], serde_json::json!([]));
    }
    assert_eq!(view["runs"][0]["state"], "pending");
    assert_eq!(view["balances"].as_array().unwrap().len(), 1);
    assert_eq!(view["balances"][0]["committed"], 0);
    assert_eq!(view["balances"][0]["consumed"], 0);
}

fn ingest(root: &Path, e: &str) -> anyhow::Result<Value> {
    cli(
        root,
        &[
            "experiment",
            "ingest",
            e,
            "sensor",
            root.join("batch").to_str().unwrap(),
            "--command-id",
            &"3".repeat(32),
        ],
    )
}

#[test]
fn interrupted_observation_publication() -> anyhow::Result<()> {
    for stop in ["after_observations", "after_commit", "before_reply"] {
        let (tmp, store, experiment, _) = pending();
        let root = tmp.path();
        drop(store);
        let e = experiment.as_str();
        for doc in [
            serde_json::json!({"schema":"collection/1","maximum":4096,"reserve":1024}),
            serde_json::json!({"schema":"source/1","registration":{"id":"sensor","collector":"local",
             "priority":"essential","clock":"ticks","accuracy_ns":"1","resource":"board","kinds":{"reading":null}}}),
        ] {
            let path = root.join("doc");
            fs::write(&path, doc.to_string())?;
            cli(root, &["experiment", "measure", e, path.to_str().unwrap()])?;
        }
        let raw=br#"{"schema":"observation/1","source":"sensor","seq":"2","event":"reading","clock":"ticks","t_ns":"1","resource":"board"}"#;
        fs::write(root.join("batch"), raw)?;
        interrupt(root, &format!("batch-{e}"), stop);
        let file = root.join("measurements").join(wire::hash(raw));
        assert_eq!(fs::read(&file)?, raw);
        if stop == "after_commit" {
            assert!(Store::open(root, true).is_err());
            finish(root)?;
        }
        let view = || cli(root, &["experiment", "measurements", e, "--detail"]);
        let before = view()?;
        assert_eq!(
            before["collection"]["used"],
            if stop == "after_observations" {
                0
            } else {
                raw.len()
            }
        );
        let ack = ingest(root, e)?;
        assert_eq!(ack, ingest(root, e)?);
        assert_eq!(ack["references"]["through"], "0");
        assert_eq!(ack["references"]["missing"][0][0], "1");
        assert_eq!(view()?["collection"]["used"], raw.len());
        assert_eq!(fs::read_dir(root.join("measurements"))?.count(), 1);
        let store = Store::open(root, false)?;
        for table in ["observations", "observation_batches"] {
            let count: i64 =
                store
                    .db
                    .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?;
            assert_eq!(count, 1);
        }
    }
    Ok(())
}

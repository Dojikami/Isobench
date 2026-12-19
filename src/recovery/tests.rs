//! Real process exits around replay and activation after whole-home loss.
use super::*;
use std::process::Command;

fn prepare(parent: &Path, home: &Path) -> Result<()> {
    let dir = parent.join("set");
    let setup = parent.join("setup");
    if !setup.exists() {
        drop(Store::for_write(home, true)?);
        let set = Action::Backup {
            dir: dir.clone(),
            rpo_seconds: 0,
            rto_seconds: 120,
            base: None,
            base_sha: None,
        }
        .run(home)?;
        let receipt = set["receipt"].as_str().unwrap().to_owned();
        let initial = Action::Verify {
            dir: dir.clone(),
            receipt: receipt.clone(),
            base: None,
            forward: None,
        }
        .run(home)?;
        fs::write(
            &setup,
            serde_json::to_vec(&(receipt, &initial["verification"]))?,
        )?;
        return Ok(());
    }
    if std::env::var("ISOBENCH_TEST_STOP").as_deref() == Ok("after_intent") {
        let mut store = Store::for_write(home, false)?;
        let tx = store.db.transaction()?;
        tx.execute("INSERT INTO actors VALUES('never','agent',NULL)", [])?;
        store.history.commit(tx, "never")?;
        panic!("expected interruption");
    }
    let (receipt, forward): (String, String) = serde_json::from_slice(&fs::read(setup)?)?;
    let guard = parent.join("guard");
    let pin: Value = wire::decode(&protected(&guard.join("00000000000000000002.intent"))?)?;
    Store::abandon(home, pin["digest"].as_str().unwrap())?;
    let mut store = Store::for_write(home, false)?;
    for sql in [
        "INSERT INTO actors VALUES('worker','agent',NULL)",
        "UPDATE actors SET kind='operator' WHERE id='worker'",
        "DELETE FROM actors WHERE id='worker'",
    ] {
        let tx = store.db.transaction()?;
        tx.execute(sql, [])?;
        store.history.commit(tx, "fixture")?;
    }
    let target = store.history.status();
    drop(store);
    fs::rename(home, parent.join("detached"))?;
    let verified = Action::Verify {
        dir: dir.clone(),
        receipt: receipt.clone(),
        base: None,
        forward: Some(forward.clone()),
    }
    .run(home)?;
    assert!(!home.exists());
    assert_eq!(verified["checkpoint"], target);
    assert_eq!(verified["replayed"], 4);
    let evidence = parent.join("inventory");
    let policy = parent.join("review");
    fs::write(&evidence, b"synthetic owner inventory")?;
    fs::write(
        &policy,
        canonical(&json!({
            "schema":"resumption/1","verification":verified["verification"],
            "positions_sha":verified["positions_sha"],"scope":"same_host_retain_all",
            "holds":[],"removals":[],"external_evidence_sha":pack::file_sha(&evidence)?,
            "reason":"isolated interruption exercise"
        }))?,
    )?;
    fs::write(
        parent.join("request"),
        serde_json::to_vec(&Action::Restore {
            dir,
            receipt,
            base: None,
            forward: Some(forward),
            approve: verified["verification"].as_str().unwrap().into(),
            policy,
            evidence,
        })?,
    )?;
    Ok(())
}

#[test]
fn recover_after_exit() -> Result<()> {
    if let Some(parent) = std::env::var_os("ISOBENCH_REPAIR_FIXTURE") {
        let parent = Path::new(&parent);
        let home = parent.join("state");
        if !parent.join("request").exists() {
            return prepare(parent, &home);
        }
        assert!(Store::for_write(&home, true).is_err());
        let request: Action = serde_json::from_slice(&fs::read(parent.join("request"))?)?;
        let result = request.run(&home)?;
        assert_eq!(result["replayed"], 4);
        let db = Connection::open(home.join("controller.sqlite"))?;
        assert_eq!(
            db.query_row("SELECT count(*) FROM actors WHERE id='never'", [], |r| r
                .get::<_, i64>(0))?,
            0
        );
        let bytes: Vec<u8> =
            db.query_row("SELECT entry FROM history WHERE seq=2", [], |r| r.get(0))?;
        let entry: Value = wire::decode(&bytes)?;
        assert_eq!(entry["decision"], "intent.abandoned");
        assert!(entry["abandoned"].is_string());
        assert_eq!(result["lost_decisions"], 0);
        assert_eq!(result["dispatch"], false);
        assert_eq!(
            result["checkpoint"],
            Store::for_write(&home, false)?.history.status()
        );
        return Ok(());
    }
    let temp = tempfile::tempdir()?;
    let parent = temp.path();
    let home = parent.join("state");
    for stop in [
        "seed",
        "after_intent",
        "prepare",
        "during_replay",
        "after_external_fence",
        "after_marker",
        "before_database",
        "after_database",
        "after_resumption",
        "after_marker_removal",
        "after_local_clear",
        "finish",
    ] {
        let output = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "recovery::tests::recover_after_exit",
                "--nocapture",
            ])
            .env("ISOBENCH_REPAIR_FIXTURE", parent)
            .env("ISOBENCH_CHECKPOINTS", parent.join("guard"))
            .env("ISOBENCH_TEST_STOP", stop)
            .output()?;
        let code = if matches!(stop, "seed" | "prepare" | "finish") {
            0
        } else {
            73
        };
        assert_eq!(output.status.code(), Some(code), "{stop}: {output:?}");
        assert_eq!(
            home.join("controller.sqlite").exists(),
            matches!(
                stop,
                "seed"
                    | "after_intent"
                    | "after_database"
                    | "after_resumption"
                    | "after_marker_removal"
                    | "after_local_clear"
                    | "finish"
            )
        );
        assert_eq!(
            home.join("recovery.pending").exists(),
            matches!(
                stop,
                "after_marker" | "before_database" | "after_database" | "after_resumption"
            )
        );
    }
    Ok(())
}

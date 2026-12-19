//! Real process exits around replay and activation after whole-home loss.
use super::*;
use std::process::Command;

fn prepare(parent: &Path, home: &Path) -> Result<()> {
    let base = parent.join("base");
    let dir = parent.join("set");
    let mut store = Store::for_write(home, true)?;
    store.snapshot(&base)?;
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
    let set = Action::Backup {
        dir: dir.clone(),
        rpo_seconds: 0,
        rto_seconds: 120,
        base: Some(base.clone()),
        base_sha: Some(pack::file_sha(&base)?),
        replay_to: Some(target["digest"].as_str().unwrap().into()),
    }
    .run(home)?;
    fs::rename(home, parent.join("detached"))?;
    let receipt = set["receipt"].as_str().unwrap().to_string();
    let verified = Action::Verify {
        dir: dir.clone(),
        receipt: receipt.clone(),
        base: Some(base.clone()),
    }
    .run(home)?;
    assert!(!home.exists());
    assert_eq!(verified["checkpoint"], target);
    assert_eq!(verified["replayed"], 3);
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
            base: Some(base),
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
        assert_eq!(result["replayed"], 3);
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
        let code = if matches!(stop, "prepare" | "finish") {
            0
        } else {
            73
        };
        assert_eq!(output.status.code(), Some(code), "{stop}: {output:?}");
        assert_eq!(
            home.join("controller.sqlite").exists(),
            matches!(
                stop,
                "after_database"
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

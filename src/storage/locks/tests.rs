use super::*;
use crate::storage::Store;
use std::process::Command;

fn legacy(base: &Path) -> Result<PathBuf> {
    let home = base.join("legacy");
    let store = Store::open(&home, true)?;
    let guard = store.history.guard().to_owned();
    let root = store.root.clone();
    drop(store);
    // Reproduce the pre-transition protocol around the same verified history.
    fs::rename(sibling(&root)?, base.join("prior"))?;
    fs::rename(guard.join("control"), base.join("prior-pin"))?;
    fs::write(
        home.join("writer.lock"),
        protected(&guard.join("owner.json"))?,
    )?;
    Ok(root)
}

#[test]
fn migrate_after_interruption() -> Result<()> {
    if let Some(home) = std::env::var_os("ISOBENCH_MIGRATION_TEST") {
        Store::for_write(Path::new(&home), false)?;
        anyhow::bail!("migration did not reach injected interruption")
    }
    for step in [
        "after_control_creation",
        "after_control_pin",
        "after_legacy_fence",
    ] {
        let temp = tempfile::tempdir()?;
        let home = legacy(temp.path())?;
        let before = Store::catalog(&home)?.history.status();
        let dir = sibling(&home)?;
        let guard = History::checkpoints(&home);
        let child = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "storage::locks::tests::migrate_after_interruption",
            ])
            .env("ISOBENCH_TEST_STOP", step)
            .env("ISOBENCH_MIGRATION_TEST", &home)
            .output()?;
        assert_eq!(child.status.code(), Some(73), "{step}: {child:?}");
        let binding = protected(&dir.join("binding.json"))?;
        let gate = home.join("writer.lock");
        let owner = protected(&guard.join("owner.json"))?;
        assert_eq!(
            guard.join("control").try_exists()?,
            step != "after_control_creation"
        );
        assert_eq!(fs::read(&gate)? != owner, step == "after_legacy_fence");
        let store = Store::for_write(&home, false)?;
        assert_eq!(before, store.history.status());
        assert_eq!(protected(&guard.join("control"))?, binding);
        assert_eq!(fs::read(&gate)?, fs::read(dir.join("writer.lock"))?);
        assert_ne!(fs::read(&gate)?, owner);
        assert!(Store::for_write(&home, false).is_err());
        assert_eq!(before, Store::catalog(&home)?.history.status());
    }
    Ok(())
}

#[test]
fn no_transition_across_a_legacy_writer_or_offline_wait() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = legacy(temp.path())?;
    File::create_new(home.join("inference.lock"))?;
    for name in ["session.lock", "inference.lock"] {
        let _old = optional_lock(&home.join(name))?.unwrap();
        assert!(Store::for_write(&home, false).is_err());
        assert!(!sibling(&home)?.try_exists()?);
        assert!(!History::checkpoints(&home).join("control").try_exists()?);
    }
    Store::for_write(&home, false)?;
    Ok(())
}

#[test]
fn gate_replacement_stops_an_active_writer_before_intent() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let mut writer = Store::for_write(&home, true)?;
    let point = writer.history.status();
    let gate = sibling(&writer.root)?.join("writer.lock");
    let original = temp.path().join("original");
    fs::rename(&gate, &original)?;
    fs::copy(&original, &gate)?;
    assert!(writer.history.check_session(&writer.db).is_err());
    let tx = writer.db.transaction()?;
    tx.execute("INSERT INTO actors VALUES('x','agent',NULL)", [])?;
    assert!(writer.history.commit(tx, "fixture").is_err());
    assert!(
        !writer
            .history
            .guard()
            .join("00000000000000000002.intent")
            .try_exists()?
    );
    drop(writer);
    fs::rename(&gate, temp.path().join("substitution"))?;
    fs::rename(original, gate)?;
    assert_eq!(Store::for_write(&home, false)?.history.status(), point);
    Ok(())
}

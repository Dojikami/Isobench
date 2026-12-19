use super::*;
use crate::storage::Store;
use std::process::Command;

fn legacy(base: &Path) -> Result<PathBuf> {
    let home = base.join("legacy");
    if let Some(binary) = std::env::var_os("ISOBENCH_M162") {
        // The old writer must see its own schema until the fence is pinned.
        let created = Command::new(binary)
            .arg("--home")
            .arg(&home)
            .args(["governance", "init"])
            .output()?;
        assert!(created.status.success(), "{created:?}");
        return Ok(home.canonicalize()?);
    }
    let store = Store::open(&home, true)?;
    original_gates(base, store)
}

fn original_gates(base: &Path, store: Store) -> Result<PathBuf> {
    let guard = store.history.guard().to_owned();
    let root = store.root.clone();
    drop(store);
    // Reproduce the pre-transition protocol around the same verified history.
    fs::rename(sibling(&root)?, base.join("prior"))?;
    fs::rename(guard.join("control"), base.join("prior-pin"))?;
    if guard.join("forward").try_exists()? {
        fs::rename(guard.join("forward"), base.join("prior-forward"))?;
    }
    fs::write(
        root.join("writer.lock"),
        protected(&guard.join("owner.json"))?,
    )?;
    Ok(root)
}

#[test]
fn denied_or_unfinished_transition_keeps_the_original_gates() -> Result<()> {
    for fault in ["busy", "standalone", "planned", "publication", "authority"] {
        let (tmp, store) = match fault {
            "planned" | "publication" => {
                let (tmp, mut store, _, mut record) = crate::experiment::tests::pending();
                if fault == "publication" {
                    let op = crate::tests::start(&mut store, &mut record);
                    let seal = crate::tests::sealed(&record, &op);
                    store.advance(&mut record, seal)?;
                    assert!(store.db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM publications WHERE state='pending')",
                        [],
                        |row| row.get::<_, bool>(0)
                    )?);
                }
                (tmp, store)
            }
            "authority" => {
                let tmp = tempfile::tempdir()?;
                let mut store = Store::open(tmp.path(), true)?;
                let tx = store.db.transaction()?;
                tx.execute(
                    "INSERT INTO policies VALUES(2,'local','administer','*','deny',NULL)",
                    [],
                )?;
                store.history.commit(tx, "fixture.deny")?;
                (tmp, store)
            }
            _ => {
                let (tmp, mut store, mut record) = crate::tests::setup();
                if fault == "busy" {
                    crate::tests::start(&mut store, &mut record);
                }
                (tmp, store)
            }
        };
        let before = store.history.status();
        let home = original_gates(tmp.path(), store)?;
        let guard = History::checkpoints(&home);
        for retry in [false, true] {
            let owner = protected(&guard.join("owner.json"))?;
            if retry {
                prepare(&sibling(&home)?, &owner)?;
            }
            let err = Store::migrate_locks(&home).unwrap_err();
            assert_eq!(
                err.to_string(),
                if fault == "authority" {
                    "policy_denied"
                } else {
                    "reconcile with the pinned controller first"
                },
                "{fault}: {err:?}"
            );
            assert_eq!(sibling(&home)?.try_exists()?, retry);
            assert!(!guard.join("control").try_exists()?);
            assert!(!guard.join("forward").try_exists()?);
            assert_eq!(fs::read(home.join("writer.lock"))?, owner);
            if !retry {
                assert_eq!(Store::catalog(&home)?.history.status(), before);
            }
        }
        fs::rename(sibling(&home)?, tmp.path().join("staged"))?;
    }
    Ok(())
}

#[test]
fn migrate_after_interruption() -> Result<()> {
    if let Some(home) = std::env::var_os("ISOBENCH_MIGRATION_TEST") {
        Store::migrate_locks(Path::new(&home))?;
        anyhow::bail!("migration did not reach injected interruption")
    }
    for step in [
        "after_control_creation",
        "after_control_pin",
        "after_legacy_fence",
    ] {
        let temp = tempfile::tempdir()?;
        let home = legacy(temp.path())?;
        let mut before = Store::catalog(&home)?.history.status();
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
        if let Some(binary) = std::env::var_os("ISOBENCH_M162") {
            let prior = |args: &[&str]| {
                Command::new(&binary)
                    .arg("--home")
                    .arg(&home)
                    .args(args)
                    .output()
            };
            if step == "after_control_creation" {
                // Only the sibling exists. A real old writer can still
                // commit, and a retry must verify its new head.
                let change = temp.path().join("change.json");
                fs::write(
                    &change,
                    canonical(&json!({
                        "schema":"actor.create/1","actor":"reader","kind":"human","roles":["researcher"]
                    }))?,
                )?;
                let committed = prior(&["governance", "apply", change.to_str().unwrap()])?;
                assert!(committed.status.success(), "{committed:?}");
                let point: Value = serde_json::from_slice(&prior(&["integrity"])?.stdout)?;
                assert_ne!(before, point);
                before = point;
            } else {
                assert!(!prior(&["governance", "init"])?.status.success());
            }
        }
        if step != "after_legacy_fence" {
            assert!(Store::for_write(&home, false).is_err());
            assert!(Store::finish_publication(&home).is_err());
            assert!(Store::abandon(&home, "invalid").is_err());
        }
        // A previously verified prefix is insufficient if the old controller
        // has since left an unfinished publication or an unmatched intent.
        for extra in [
            home.join("recovery/publishing"),
            guard.join("00000000000000000003.intent"),
        ] {
            fs::write(&extra, b"unfinished")?;
            assert!(Store::migrate_locks(&home).is_err());
            assert_eq!(
                guard.join("control").try_exists()?,
                step != "after_control_creation"
            );
            assert_eq!(fs::read(&gate)? != owner, step == "after_legacy_fence");
            fs::remove_file(extra)?;
        }
        assert_eq!(Store::migrate_locks(&home)?, before);
        if std::env::var_os("ISOBENCH_M162").is_some() {
            assert!(Store::for_write(&home, false).is_err());
            before = Store::upgrade(&home)?;
        }
        let store = Store::for_write(&home, false)?;
        assert_eq!(before, store.history.status());
        assert_eq!(protected(&guard.join("control"))?, binding);
        assert!(guard.join("forward").is_dir());
        assert_eq!(fs::read(&gate)?, fs::read(dir.join("writer.lock"))?);
        assert_ne!(fs::read(&gate)?, owner);
        assert!(Store::for_write(&home, false).is_err());
        assert_eq!(before, Store::catalog(&home)?.history.status());
    }
    Ok(())
}

#[test]
fn upgrade_publication_with_pinned_1401_controller() -> Result<()> {
    if let Some(home) = std::env::var_os("ISOBENCH_UPGRADE_TEST") {
        Store::upgrade(Path::new(&home))?;
        anyhow::bail!("upgrade did not reach injected interruption")
    }
    let Some(binary) = std::env::var_os("ISOBENCH_M164") else {
        eprintln!("supply ISOBENCH_M164 for schema publication checks");
        return Ok(());
    };
    for step in ["before_commit", "after_commit"] {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let created = Command::new(&binary)
            .arg("--home")
            .arg(&home)
            .args(["governance", "init"])
            .output()?;
        assert!(created.status.success(), "{created:?}");
        let initial = fs::read(home.join("recovery/00000000000000000001.json"))?;
        let child = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "storage::locks::tests::upgrade_publication_with_pinned_1401_controller",
            ])
            .env("ISOBENCH_TEST_STOP", step)
            .env("ISOBENCH_UPGRADE_TEST", &home)
            .output()?;
        assert_eq!(child.status.code(), Some(73), "{step}: {child:?}");
        assert!(Store::for_write(&home, false).is_err());
        let pin: Value = wire::decode(&fs::read(home.join("recovery/publishing"))?)?;
        let digest = pin["digest"].as_str().unwrap();
        let point = if step == "before_commit" {
            assert!(Store::finish_publication(&home).is_err());
            Store::abandon(&home, digest)?;
            assert_eq!(super::super::version(&Store::catalog(&home)?.db)?, 1401);
            Store::upgrade(&home)?
        } else {
            assert!(Store::abandon(&home, digest).is_err());
            let head = Store::finish_publication(&home)?;
            assert_eq!(head["digest"], digest);
            head
        };
        let store = Store::for_write(&home, false)?;
        assert_eq!(store.history.status(), point);
        assert_eq!(
            fs::read(home.join("recovery/00000000000000000001.json"))?,
            initial
        );
        assert_eq!(
            store.db.query_row(
                "SELECT count(*) FROM grants WHERE action='analyze'",
                [],
                |row| row.get::<_, i64>(0)
            )?,
            1
        );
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
        assert!(Store::migrate_locks(&home).is_err());
        assert!(!sibling(&home)?.try_exists()?);
        assert!(!History::checkpoints(&home).join("control").try_exists()?);
    }
    Store::migrate_locks(&home)?;
    Ok(())
}

#[test]
fn failed_publication_leaves_no_staging_directory() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path().join("winner");
    prepare(&dir, b"first")?;
    let binding = protected(&dir.join("binding.json"))?;
    assert!(prepare(&dir, b"second").is_err());
    assert_eq!(fs::read_dir(temp.path())?.count(), 1);
    assert_eq!(protected(&dir.join("binding.json"))?, binding);
    Ok(())
}

#[test]
fn validate_before_creating_parents() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("new");
    assert!(Store::for_write(&root.join("../invalid/home"), true).is_err());
    assert_eq!(fs::read_dir(temp.path())?.count(), 0);
    Store::for_write(&root.join("a/b/home"), true)?;
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn database_id_includes_birth_without_opening_a_second_descriptor() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("controller.sqlite");
    let original = File::create_new(&path)?;
    let id = database_id(temp.path())?;
    assert_eq!(id, identity(&original)?);
    assert_eq!(id.split(':').count(), 3);
    fs::rename(&path, temp.path().join("prior"))?;
    std::os::unix::fs::symlink("prior", &path)?;
    assert!(database_id(temp.path()).is_err());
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

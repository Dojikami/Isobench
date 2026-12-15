use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};
use tempfile::{TempDir, tempdir};

const SAMPLE: &str = include_str!("../examples/routing.json");
fn study_design() -> Value {
    let mut data: Value = serde_json::from_str(include_str!("../examples/study.json")).unwrap();
    data["plan"]["repetitions"] = json!(1);
    data
}
struct Lab(TempDir);
impl Lab {
    fn new() -> Self {
        let lab = Self(tempdir().unwrap());
        let mut data: Value = serde_json::from_str(SAMPLE).unwrap();
        data["repetitions"] = json!(1);
        lab.plan(&data);
        lab
    }
    fn dir(&self) -> PathBuf {
        self.0.path().join("private")
    }
    fn plan(&self, p: &Value) {
        fs::write(self.0.path().join("plan"), p.to_string()).unwrap();
    }
    fn call(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_isobench"))
            .current_dir(self.0.path())
            .arg("--home")
            .arg(self.dir())
            .args(args)
            .output()
            .unwrap()
    }
    fn ok(&self, args: &[&str]) -> Value {
        let o = self.call(args);
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        serde_json::from_slice(&o.stdout).unwrap()
    }
    fn err(&self, args: &[&str], msg: &str) {
        let o = self.call(args);
        let stderr = String::from_utf8_lossy(&o.stderr);
        assert!(
            !o.status.success() && stderr.contains(msg),
            "{args:?}: {stderr}"
        );
    }
    fn db(&self) -> Connection {
        Connection::open(self.dir().join("controller.sqlite")).unwrap()
    }
}
fn key(o: &Value) -> &str {
    o["experiment_id"].as_str().unwrap()
}

#[test]
fn run_reproduce_compare_select() {
    let lab = Lab::new();
    let p = lab.ok(&["plan", "plan"]);
    assert!(!lab.dir().exists());
    assert_eq!(p["budget"]["calls"], 12);
    let a = lab.ok(&[
        "run",
        "plan",
        "--expect",
        p["plan_sha"].as_str().unwrap(),
        "--expect-backend",
        p["backend"].as_str().unwrap(),
    ]);
    let id = key(&a);
    let show = lab.ok(&["show", id]);
    assert_eq!(show["experiment"]["runs"][0]["workload"], "completed");
    assert_eq!(show["experiment"]["runs"][0]["accepted"], 2);
    assert_eq!(show["experiment"]["runs"][1]["accepted"], 6);
    let ops = &show["experiment"]["runs"][0]["operations"];
    let path = lab
        .dir()
        .join("operations")
        .join(ops[0]["id"].as_str().unwrap())
        .join("request.json");
    let raw = fs::read_to_string(path).unwrap();
    let request: Value = serde_json::from_str(&raw).unwrap();
    for item in request["job"]["inputs"].as_array().unwrap() {
        assert_eq!(item.as_object().unwrap().len(), 2);
        assert!(item.get("id").is_some() && item.get("text").is_some());
    }
    assert_eq!(
        ops[0]["receipt_sha"],
        show["receipts"][0][1]["outcome"]["target"]
    );
    assert_eq!(lab.ok(&["verify", id])["integrity"], "verified");
    assert_eq!(lab.ok(&["select", id])["recommended"], "candidate");
    let qualification = lab.ok(&["qualify", id]);
    assert_eq!(qualification["results"][0]["status"], "fail");
    assert_eq!(qualification["results"][1]["status"], "pass");
    fs::remove_file(lab.0.path().join("plan")).unwrap();
    let b = lab.ok(&["reproduce", id]);
    assert_ne!(id, key(&b));
    assert_eq!(lab.ok(&["show", key(&b)])["experiment"]["parent"], id);
    assert_eq!(lab.ok(&["compare", id, key(&b)])["same_outputs"], true);
}

#[test]
fn command_key_is_idempotent_and_bound_to_inputs() {
    let lab = Lab::new();
    let cmd = "00112233445566778899aabbccddeeff";
    let a = lab.ok(&["run", "plan", "--command-id", cmd, "--steps", "1"]);
    let b = lab.ok(&["run", "plan", "--command-id", cmd]);
    assert_eq!(a, b);
    assert_eq!(lab.ok(&["list"]).as_array().unwrap().len(), 1);
    let mut data: Value = serde_json::from_str(SAMPLE).unwrap();
    data["benchmark"] = json!("changed@2");
    lab.plan(&data);
    lab.err(&["run", "plan", "--command-id", cmd], "command_conflict");
    assert_eq!(lab.ok(&["resume", key(&a)])["state"], "concluded");
}

#[test]
fn admission_refuses_drift_unsafe_input_and_unknown_epochs() {
    let lab = Lab::new();
    lab.err(&["run", "plan", "--expect", "other"], "plan_changed");
    lab.err(
        &["run", "plan", "--expect-backend", "other"],
        "backend_changed",
    );
    let mut data: Value = serde_json::from_str(SAMPLE).unwrap();
    data["variants"][0]["program"] = json!("arbitrary");
    lab.plan(&data);
    lab.err(&["run", "plan"], "unknown field");
    data["variants"][0]
        .as_object_mut()
        .unwrap()
        .remove("program");
    data["tasks"][1]["text"] = data["examples"][0]["text"].clone();
    lab.plan(&data);
    lab.err(&["plan", "plan"], "overlapping");
    fs::write(
        lab.0.path().join("plan"),
        SAMPLE.replacen('{', r#"{"schema":"experiment/1","#, 1),
    )
    .unwrap();
    lab.err(&["plan", "plan"], "duplicate field");
    fs::write(lab.0.path().join("plan"), vec![b' '; 1048577]).unwrap();
    lab.err(&["plan", "plan"], "document too large");
    assert_eq!(lab.ok(&["list"]), json!([]));
    lab.db().pragma_update(None, "user_version", 99).unwrap();
    lab.err(&["run", "plan"], "unsupported database schema");
}

#[test]
fn cancel_keeps_completed_work_and_excludes_partial_comparisons() {
    let lab = Lab::new();
    let a = lab.ok(&["run", "plan", "--steps", "1"]);
    let id = key(&a);
    lab.ok(&["cancel", id]);
    assert_eq!(
        lab.ok(&["qualify", id])["results"][0]["status"],
        "inconclusive"
    );
    let r = &lab.ok(&["show", id])["experiment"]["runs"];
    assert_eq!(r[0]["workload"], "completed");
    assert_eq!(r[0]["evaluation"], "cancelled");
    assert_eq!(r[1]["workload"], "cancelled");
    lab.err(&["select", id], "complete verified coverage");
    lab.err(&["compare", id, id], "complete verified coverage");
}

#[test]
fn corrupt_or_missing_evidence_blocks_scoring() {
    let lab = Lab::new();
    let a = lab.ok(&["run", "plan", "--steps", "1"]);
    let id = key(&a);
    let show = lab.ok(&["show", id]);
    let op = &show["experiment"]["runs"][0]["operations"][0]["id"];
    let file = lab
        .dir()
        .join("operations")
        .join(op.as_str().unwrap())
        .join("receipt.json");
    fs::write(&file, "{}").unwrap();
    lab.err(&["resume", id], "digest mismatch");
    fs::remove_file(file).unwrap();
    lab.err(&["verify", id], "missing");
    assert_eq!(
        lab.db()
            .query_row("SELECT COUNT(*) FROM operations", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn lost_commit_recovers_original_or_preserves_interrupted_attempt() {
    for keep_receipt in [true, false] {
        let lab = Lab::new();
        let a = lab.ok(&["run", "plan", "--steps", "1"]);
        let id = key(&a);
        // Reconstruct the durable boundary immediately before settlement.
        let db = lab.db();
        db.execute_batch("UPDATE operations SET receipt_sha=NULL,finished=NULL; UPDATE runs SET workload='running' WHERE workload='completed';").unwrap();
        let op: String = db
            .query_row("SELECT id FROM operations", [], |r| r.get(0))
            .unwrap();
        if !keep_receipt {
            let folder = lab.dir().join("operations").join(&op);
            fs::remove_file(folder.join("receipt.json")).unwrap();
            fs::remove_file(folder.join("started")).unwrap();
        }
        lab.err(&["cancel", id], "unsettled");
        lab.err(&["verify", id], "unsettled");
        lab.ok(&["resume", id, "--steps", "1"]);
        let run = &lab.ok(&["show", id])["experiment"]["runs"][0];
        assert_eq!(run["operations"].as_array().unwrap().len(), 1);
        assert_eq!(run["operations"][0]["id"], op);
        assert_eq!(
            run["workload"],
            if keep_receipt {
                "completed"
            } else {
                "interrupted"
            }
        );
    }
}

#[test]
fn rejects_score_drift_and_preserves_matrix() {
    let lab = Lab::new();
    let a = lab.ok(&["run", "plan"]);
    lab.db().execute("UPDATE runs SET accepted=42", []).unwrap();
    lab.err(&["verify", key(&a)], "score mismatch");
}

#[test]
fn portable_readback_does_not_require_sqlite_and_detects_tampering() {
    let lab = Lab::new();
    let a = lab.ok(&["run", "plan"]);
    let export = lab.ok(&["export", key(&a), "bundle"]);
    lab.err(&["export", key(&a), "bundle"], "new export directory");
    fs::rename(lab.dir(), lab.0.path().join("offline")).unwrap();
    assert_eq!(
        lab.ok(&[
            "check",
            "bundle",
            "--expect",
            export["export_sha"].as_str().unwrap()
        ]),
        export
    );
    assert!(!lab.dir().exists());
    lab.err(
        &["check", "bundle", "--expect", "untrusted"],
        "seal mismatch",
    );
    let file = lab
        .0
        .path()
        .join("bundle/objects")
        .join(a["plan_sha"].as_str().unwrap());
    fs::write(file, "tampered").unwrap();
    lab.err(&["check", "bundle"], "digest mismatch");
}

#[test]
fn freezes_before_confirmation_and_rejects_reuse() {
    let lab = Lab::new();
    let mut design = study_design();
    let third = design["plan"]["variants"][0].clone();
    design["plan"]["variants"]
        .as_array_mut()
        .unwrap()
        .push(third);
    design["plan"]["variants"][2]["name"] = json!("other");
    lab.plan(&design);
    let cmd = "a".repeat(32);
    let preview = lab.ok(&["study", "plan", "plan"]);
    assert_eq!(preview["budget_ceiling"]["runs"], 5);
    assert!(!lab.dir().exists());
    let args = [
        "study",
        "run",
        "plan",
        "--search-only",
        "--command-id",
        &cmd,
    ];
    let frozen = lab.ok(&args);
    let id = frozen["study_id"].as_str().unwrap();
    let confirm = frozen["confirmation_id"].as_str().unwrap();
    assert_eq!(frozen["choice"]["candidate"], "candidate");
    assert_eq!(frozen["settled_operations"], 0);
    assert_eq!(lab.ok(&args), frozen);
    assert_eq!(lab.ok(&["study", "resume", id, "--search-only"]), frozen);
    lab.err(
        &["study", "run", "plan", "--command-id", &cmd],
        "command_conflict",
    );
    lab.err(&["resume", confirm], "active study owns");
    lab.err(&["show", confirm], "active study owns");
    lab.err(&["study", "verify", id], "incomplete");
    let search_path = lab
        .dir()
        .join("experiments")
        .join(frozen["search_id"].as_str().unwrap())
        .join("plan.json");
    let search = fs::read_to_string(search_path).unwrap();
    assert!(!search.contains("validation") && !search.contains("password recovery request"));
    assert_eq!(
        lab.db()
            .query_row("SELECT COUNT(*) FROM operations", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        6
    );
    design["plan"]["tasks"][4]["text"] = json!("  PASSWORD   recovery Request ");
    design["plan"]["tasks"][4]["id"] = json!("renamed");
    design["plan"]["benchmark"] = json!("changed");
    lab.plan(&design);
    lab.err(&["study", "run", "plan"], "already used");
    lab.plan(&design["plan"]);
    lab.err(&["run", "plan"], "reserved");
    let done = lab.ok(&["study", "resume", id]);
    assert_eq!(done["decision"]["outcome"], "confirmed");
    assert_eq!(done["decision"]["paired"]["task_wins"], 2);
    assert_eq!(done["decision"]["metrics"].as_array().unwrap().len(), 2);
    assert_eq!(lab.ok(&["study", "resume", id]), done);
    assert_eq!(lab.ok(&["study", "verify", id])["integrity"], "verified");
    lab.err(&["select", confirm], "use the study decision");
    let child = lab.ok(&["show", confirm]);
    lab.plan(&child["plan"]);
    lab.err(&["plan", "plan"], "require a frozen study");
    lab.err(&["run", "plan"], "require a frozen study");
    lab.plan(&design);
    lab.err(&["study", "run", "plan"], "already used");
    let export = lab.ok(&["study", "export", id, "study"]);
    assert_eq!(
        lab.ok(&[
            "study",
            "check",
            "study",
            "--expect",
            export["study_sha"].as_str().unwrap()
        ]),
        export
    );
    let path = lab.0.path().join("study/study.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["decision"]["recommended"] = json!("other");
    fs::write(path, manifest.to_string()).unwrap();
    lab.err(&["study", "check", "study"], "decision drift");
    lab.db()
        .execute("UPDATE studies SET choice='{}'", [])
        .unwrap();
    lab.err(&["study", "verify", id], "selection drift");
}

#[test]
fn validation_can_reverse_a_search_win() {
    let lab = Lab::new();
    let mut design = study_design();
    for i in 3..6 {
        design["plan"]["tasks"][i]["expected"] = json!("billing");
    }
    lab.plan(&design);
    let s = lab.ok(&["study", "run", "plan"]);
    assert_eq!(s["choice"]["candidate"], "candidate");
    assert_eq!(s["decision"]["recommended"], "baseline");
    lab.err(
        &["select", s["confirmation_id"].as_str().unwrap()],
        "use the study decision",
    );
    assert_eq!(s["decision"]["outcome"], "retained");
    assert_eq!(s["decision"]["paired"]["task_losses"], 2);
}

#[test]
fn no_winner_never_exposes_confirmation() {
    let lab = Lab::new();
    let mut d = study_design();
    d["plan"]["variants"].as_array_mut().unwrap().reverse();
    lab.plan(&d);
    let s = lab.ok(&["study", "run", "plan"]);
    assert_eq!(s["decision"]["outcome"], "stopped_after_search");
    assert!(s["confirmation_id"].is_null());
    assert_eq!(lab.ok(&["list"]).as_array().unwrap().len(), 1);
}

#[test]
fn cancelled_confirmation_remains_inconclusive_and_reserved() {
    let lab = Lab::new();
    lab.plan(&study_design());
    let s = lab.ok(&["study", "run", "plan", "--search-only"]);
    let id = s["study_id"].as_str().unwrap();
    let cancelled = lab.ok(&["study", "cancel", id]);
    assert_eq!(cancelled["decision"]["outcome"], "inconclusive");
    assert_eq!(cancelled["settled_operations"], 0);
    lab.err(&["study", "run", "plan"], "already used");
    assert_eq!(lab.ok(&["study", "verify", id])["integrity"], "verified");
}

#[test]
fn schema_one_migration_registers_previously_seen_text() {
    let lab = Lab::new();
    let a = lab.ok(&["run", "plan"]);
    lab.db()
        .execute_batch("DROP TABLE ablation_cases; DROP TABLE material; DROP TABLE studies; PRAGMA user_version=1;")
        .unwrap();
    assert_eq!(lab.ok(&["verify", key(&a)])["integrity"], "verified");
    assert_eq!(lab.ok(&["study", "list"]), json!([]));
    assert_eq!(
        lab.db()
            .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    let mut design = study_design();
    design["plan"]["tasks"][4]["text"] = json!("  LOST   Password ");
    lab.plan(&design);
    lab.err(&["study", "run", "plan"], "already used");
    assert_eq!(
        lab.db()
            .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        3
    );
    assert_eq!(lab.ok(&["verify", key(&a)])["integrity"], "verified");
    lab.plan(&study_design());
    let fresh = lab.ok(&["study", "run", "plan"]);
    assert_eq!(fresh["decision"]["outcome"], "confirmed");
}

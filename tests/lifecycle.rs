use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};
use tempfile::{TempDir, tempdir};

const SAMPLE: &str = include_str!("../examples/routing.json");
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

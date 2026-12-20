"""Controller contract tests over local synthetic data and isolated method instances."""
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "target/release" / ("isobench.exe" if os.name == "nt" else "isobench")
EX = ROOT / "examples"


class Lifecycle(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.base = Path(tmp.name)
        self.home = self.base / "state"
        self.guard = self.base / "independent"
        self.env = dict(os.environ, ISOBENCH_CHECKPOINTS=str(self.guard))
        self.profile = self.base / "installation.json"
        self.cmd = [BIN, "--home", self.home, "--profile", self.profile]
        module = ROOT / "target/wasm32-unknown-unknown/release/method_classification.wasm"
        self.profile.write_text(json.dumps(self.cli("bind", "classification.1", module, "--checker-key")))
        self.inputs = [EX / "labels/plan.json", "--key", EX / "labels/key.json"]

    def cli(self, *args, error=None):
        result = subprocess.run([*self.cmd, *args], env=self.env, cwd=self.base,
                                timeout=60, capture_output=True, text=True)
        if error:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(error, result.stderr)
            return
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def experiment(self, *args, **kwargs):
        return self.cli("experiment", *args, **kwargs)

    def start(self, *more):
        receipt = self.experiment("start", *self.inputs, *more)
        self.e = receipt["references"]["experiment"]
        self.run_id = receipt["references"]["runs"][0]
        return receipt

    def show(self):
        return self.experiment("show", self.e)

    def resume(self, *more):
        return self.experiment("resume", self.e, *more)

    def test_missing_targets_do_not_initialize(self):
        for args in [("cancel", "e"*32), ("resume", "f"*32), ("experiment", "cancel", "a"*32),
                     ("experiment", "resume", "b"*32), ("governance", "apply", "missing.json")]:
            self.cli(*args, error="installation_not_found")
            self.assertFalse(self.home.exists())
            self.assertFalse(self.guard.exists())

    def test_cancel_preserves_run_and_method_evidence(self):
        for steps, method in enumerate([None, "sealed", "sealed", "assessed", "agreed"]):
            self.start()
            self.assertEqual(self.cli("show", self.run_id)["stage"], "pending")
            if steps:
                self.resume("--steps", str(steps))
            self.experiment("cancel", self.e)
            run = self.cli("show", self.run_id)
            self.assertEqual(run["stage"], "agreed" if steps == 4 else "cancelled")
            self.assertEqual(run["method_stage"], method)
            self.assertEqual(run["lifecycle"]["run_state"], self.show()["runs"][0]["state"])
            self.assertEqual(run["lifecycle"]["run_state"], "completed" if steps else "cancelled")
            if steps:
                self.assertEqual(self.cli("report", self.run_id)["stage"], run["stage"])
            if steps >= 2:
                result = self.cli("export", self.run_id, self.base / str(steps), "--include-protected")
                self.assertEqual(result["lifecycle"], run["lifecycle"])
                self.assertEqual(result["method_stage"], method)
            self.assertFalse(self.show()["open_deliverables"])

    def test_state_guards_and_unknown_schema(self):
        self.start()
        self.resume()
        db = sqlite3.connect(self.home / "controller.sqlite")
        try:
            self.assertEqual(db.execute("PRAGMA user_version").fetchone(), (2100,))
            for mutation in ["assignments SET state='unknown'", "planned_tasks SET disposition='bad'",
                             "operations SET reconciliation='pending'", "operations SET state='bad'",
                             "evaluations SET outcome='unchecked'"]:
                with self.assertRaises(sqlite3.IntegrityError):
                    db.execute("UPDATE " + mutation)
            db.rollback()
            db.execute("PRAGMA user_version=999")
        finally:
            db.close()
        self.experiment("show", self.e, error="incompatible")
        self.experiment("cancel", self.e, error="incompatible")
        self.cli("integrity", "--upgrade", error="incompatible")

    def test_monitor_checks_inventory_and_current_authority(self):
        self.start()
        self.resume("--steps", "1")
        pin = sorted(self.guard.glob("*.intent"))[0]
        other = self.guard / ("9"*20 + ".intent")
        pin.rename(other)
        self.experiment("show", self.e, error="outcome_unknown")
        other.rename(pin)
        self.show()
        db = sqlite3.connect(self.home / "controller.sqlite")
        db.execute("DELETE FROM actor_roles")
        db.commit()
        db.close()
        self.experiment("show", self.e, error="outcome_unknown")

    def test_lifecycle_and_late_charge(self):
        start = self.start("--work-funding", "compute", "--evaluation-funding", "review")
        self.assertEqual(self.cli("command", "get", start["command_id"]), start)
        hint = self.home / "requests" / (start["command_id"] + ".json")
        self.assertEqual(json.loads(hint.read_bytes())["fingerprint"], start["fingerprint"])
        self.experiment("conclude", self.e, "--findings", "early", error="required_activity_open")
        v = self.show()
        self.assertEqual([a["funding"] for a in v["activities"]], ["compute", "review"])
        self.assertEqual(v["operations"], [])
        self.assertEqual(v["dependencies"][0]["predecessor"], v["runs"][0]["activity"])
        self.assertEqual(v["runs"][0]["state"], "pending")
        self.assertEqual(v["runs"][0]["command_id"], start["command_id"])
        self.resume("--steps", "1")
        v = self.show()
        self.assertEqual([a["state"] for a in v["activities"]], ["finalizing", "pending"])
        self.assertEqual(v["runs"][0]["state"], "completed")
        self.assertEqual(len(v["attempts"]), 2)
        self.cli("resume", self.run_id, error="use experiment")
        self.cli("export", self.run_id, self.base / "out", "--include-protected", error="not published")
        self.resume("--steps", "2")
        v = self.show()
        self.assertEqual([a["state"] for a in v["activities"]], ["completed", "finalizing"])
        self.experiment("conclude", self.e, "--findings", "early", error="required_activity_open")
        self.resume()
        v = self.show()
        self.assertEqual(v["open_deliverables"], [])
        self.assertEqual(v["runs"][0]["outcome"], "assessed")
        self.assertEqual(len(v["assignments"]), 3)
        self.assertEqual(len(v["operation_tasks"]), 6)
        self.assertEqual([o["action"] for o in v["operations"]], ["execute", "assess", "check"])
        self.assertTrue(all(a["selected"] == 1 for a in v["attempts"]))
        self.assertTrue(all(o["reconciliation"] == "resolved" for o in v["operations"]))
        charge = ["charge", self.e, v["operations"][0]["id"], "--unit", "ticks", "--amount",
                  "9007199254740993", "--source", "report-1"]
        ref = self.experiment(*charge)["references"]["obligation"]
        self.experiment(*charge, error="duplicate_charge")
        self.experiment("conclude", self.e, "--findings", " ", error="findings_required")
        self.experiment("conclude", self.e, "--findings", "Synthetic handoff complete")
        v = self.show()
        self.assertEqual(v["state"], "concluded")
        self.assertEqual(v["accounting"], "outstanding")
        self.assertEqual(self.experiment("obligations", self.e)["obligations"][0]["amount"], "9007199254740993")
        self.experiment("settle", self.e, ref, "--evidence", hashlib.sha256(b"synthetic").hexdigest())
        after = self.show()
        self.assertEqual(after["findings"], v["findings"])
        self.assertEqual(after["obligations"], [])
        self.assertEqual(after["settlements"][0]["id"], ref)
        self.experiment("retry", self.e, self.run_id, error="experiment_not_active")
        self.assertEqual(self.experiment("list")["experiments"][0]["state"], "concluded")
        out = self.base / "out"
        exported = self.cli("export", self.run_id, out, "--include-protected")
        self.assertEqual(self.cli("check", out, "--expect", exported["record_sha"])["semantic_recheck"], "agreed")
        subprocess.run([sys.executable, "-I", "-B", ROOT / "tools/audit_method.py", out,
                        "--expect", exported["record_sha"]], capture_output=True, check=True)

    def test_failed_publication_and_retry(self):
        self.start()
        self.experiment("retry", self.e, self.run_id, error="retry_unavailable")
        self.resume("--steps", "1")
        # A real destination conflict after normal execution. Never replace it.
        destination = self.home / "published" / self.run_id / "submission.json"
        destination.parent.mkdir(parents=True)
        destination.write_bytes(b"unrelated")
        self.resume()
        self.assertEqual(destination.read_bytes(), b"unrelated")
        v = self.show()
        self.assertEqual(v["runs"][0]["state"], "completed")
        self.assertEqual(v["activities"][0]["state"], "failed")
        self.assertEqual(v["activities"][0]["reason"], "publication_failed")
        self.assertEqual(v["runs"][0]["outcome"], "inconclusive")
        self.assertEqual(len(v["operations"]), 1)
        self.assertTrue(all(a["selected"] == 0 for a in v["attempts"]))
        command = ["retry", self.e, self.run_id, "--command-id", "1" * 32]
        retry = self.experiment(*command)
        self.assertEqual(retry, self.experiment(*command))
        self.experiment("retry", self.e, self.run_id, error="retry_unavailable")
        self.resume()
        rows = self.show()["runs"]
        self.assertEqual(len(rows), 2)
        self.assertNotEqual(rows[0]["run"], rows[1]["run"])
        self.assertEqual(rows[1]["predecessor"], rows[0]["run"])
        self.assertEqual(rows[1]["planned"], rows[0]["planned"])
        self.assertEqual(rows[1]["command_id"], retry["command_id"])
        self.assertEqual(rows[1]["outcome"], "assessed")
        self.experiment("conclude", self.e, "--findings", "Publication gap retained")

    def test_matrix_and_replay_without_installation(self):
        self.cli("catalog", "register", EX / "catalog/definitions.json")
        self.inputs[0] = EX / "catalog/preview.json"
        p = self.cli("plan", *self.inputs)
        args = ["--command-id", "a" * 32, "--expect", p["fingerprint"]]
        start = self.start(*args)
        self.assertEqual(len(start["references"]["runs"]), 6)
        v = self.show()
        self.assertEqual(len(v["activities"]), 12)
        self.assertEqual([(r["combination"], r["repetition"]) for r in v["runs"]],
                         [(c, r) for c in range(1, 4) for r in (1, 2)])
        resume = self.resume("--command-id", "b" * 32, "--steps", "1")
        self.profile.rename(self.base / "moved")
        self.assertEqual(start, self.start(*args))
        self.assertEqual(self.resume("--command-id", "b" * 32, "--steps", "1"), resume)
        self.experiment("start", *self.inputs, *args, "--work-funding", "changed", error="command_conflict")
        self.assertEqual(len(self.show()["operations"]), 1)
        cancel = self.experiment("cancel", self.e, "--command-id", "c" * 32)
        self.assertEqual(cancel, self.experiment("cancel", self.e, "--command-id", "c" * 32))
        v = self.show()
        self.assertEqual(v["state"], "cancelled")
        self.assertEqual([r["state"] for r in v["runs"]], ["completed"] + ["cancelled"]*5)
        self.assertFalse(v["open_deliverables"])
        self.experiment("resume", self.e, error="experiment_not_active")

    def submit(self, body):
        if isinstance(body, dict):
            body = json.dumps(body, ensure_ascii=False).encode()
        frame = struct.pack(">I", len(body)) + body
        r = subprocess.run([*self.cmd, "command", "submit"], input=frame, env=self.env,
                           capture_output=True, timeout=30, check=True)
        self.assertEqual(len(r.stdout) - 4, int.from_bytes(r.stdout[:4], "big"))
        return json.loads(r.stdout[4:])

    def test_framed_receipts_and_local_identity(self):
        start = dict(schema="experiment.start/1", input=json.loads(self.inputs[0].read_bytes()),
                     key=json.loads(self.inputs[2].read_bytes()), work_funding="one", evaluation_funding="two")
        cmd = dict(command_id="e" * 32, request=start)
        self.assertEqual(self.submit(b'{"id":1,"id":2}')["schema"], "error/1")
        self.assertEqual(self.submit(dict(cmd, request=dict(start, schema="experiment.start/2")))["schema"], "error/1")
        self.assertEqual(self.submit(dict(cmd, caller_id="supplied"))["schema"], "error/1")
        self.assertFalse(self.home.exists())
        receipt = self.submit(cmd)
        canonical = json.dumps(cmd, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode()
        self.assertEqual(receipt["fingerprint"], hashlib.sha256(canonical).hexdigest())
        self.assertEqual(receipt, self.submit(dict(reversed(list(cmd.items())))))
        self.assertEqual(receipt, self.cli("command", "get", cmd["command_id"]))
        self.assertEqual(self.submit(dict(cmd, on_behalf_of="x"))["code"], "command_conflict")
        self.assertEqual(self.submit(dict(cmd, command_id="d" * 32, on_behalf_of="x"))["code"],
                         "representation_denied")
        self.assertEqual(self.submit(dict(cmd, request=dict(start, work_funding="three")))["code"],
                         "command_conflict")
        self.assertEqual(len(self.experiment("list")["experiments"]), 1)
        db = sqlite3.connect(self.home / "controller.sqlite")
        try:
            log = [json.loads(x[0]) for x in db.execute("SELECT entry FROM history ORDER BY seq")]
            self.assertEqual(db.execute("PRAGMA foreign_key_check").fetchall(), [])
        finally:
            db.close()
        changed = [json.loads(c["key"])[0] for c in log[1]["changes"]]
        self.assertTrue({"plans", "experiments", "executions", "planned_runs", "activities",
                         "planned_tasks", "evaluations", "receipts", "dependencies"} <= set(changed))
        self.assertEqual(len({r["caller"] for r in log}), 1)
        self.assertEqual([r["sequence"] for r in log], [str(n+1) for n in range(len(log))])
        self.assertTrue(all(r["decision"].startswith("denied") for r in log[2:]))
        self.assertEqual(len(log), 5)

    def test_history_guard_backup_and_lost_receipt(self):
        receipt = self.start()
        status = self.cli("integrity", "--snapshot", self.base / "snapshot.sqlite")
        checkpoints = sorted(self.guard.glob("[0-9]*.json"))
        self.assertEqual(status, json.loads(checkpoints[-1].read_bytes()))
        archive = sorted((self.home / "recovery").glob("*.json"))
        for i, (entry, head) in enumerate(zip(archive, checkpoints, strict=True)):
            sha = hashlib.sha256(entry.read_bytes()).hexdigest()
            self.assertEqual(sha, json.loads(head.read_bytes())["digest"])
            if i:
                self.assertEqual(json.loads(entry.read_bytes())["previous"], previous)
            previous = sha
        self.assertEqual(self.cli("integrity"), status)
        self.resume("--steps", "1")
        db = sqlite3.connect(self.home / "controller.sqlite")
        db.execute("DELETE FROM receipts")
        db.commit()
        db.close()
        self.cli("command", "get", receipt["command_id"], error="outcome_unknown")
        self.experiment("start", *self.inputs, "--command-id", receipt["command_id"], error="outcome_unknown")

    def test_checkpoint_gap_blocks_dispatch(self):
        self.start()
        checkpoint = sorted(self.guard.glob("[0-9]*.json"))[-1]
        checkpoint.rename(self.base / "missing")
        self.cli("integrity", "--finish-publication", error="outcome_unknown")
        self.assertFalse(checkpoint.exists())
        self.experiment("resume", self.e, error="outcome_unknown")
        self.assertFalse((self.home / "records").exists())

    def test_complete_matrix_uses_frozen_inputs_and_exclusions(self):
        self.cli("catalog", "register", EX / "catalog/definitions.json")
        self.inputs[0] = EX / "catalog/preview.json"
        self.start()
        self.resume()
        view = self.show()
        self.assertEqual(len(view["operations"]), 18)
        self.assertEqual(len({o["id"] for o in view["operations"]}), 18)
        self.assertEqual(len({a["id"] for a in view["assignments"]}), 18)
        self.assertEqual(len({r["planned"] for r in view["runs"]}), 6)
        self.assertTrue(all(r["state"] == "completed" for r in view["runs"]))
        self.assertTrue(all(a["state"] == "completed" for a in view["activities"]))
        self.assertEqual(view["open_deliverables"], [])
        self.experiment("conclude", self.e, "--findings", "All included coordinates exercised")

    def test_lost_published_evidence_withholds_assessment_and_export(self):
        self.start()
        self.resume("--steps", "2")
        mirror = self.home / "published" / self.run_id / "submission.json"
        mirror.chmod(0o600)
        mirror.write_bytes(b"changed")
        mirror.chmod(0o400)
        self.resume()
        v = self.show()
        self.assertEqual(v["runs"][0]["outcome"], "inconclusive")
        self.assertEqual(v["runs"][0]["gap"], "evidence_unavailable")
        self.assertEqual(v["activities"][0]["state"], "completed")
        self.assertEqual([o["action"] for o in v["operations"]], ["execute"])
        self.cli("export", self.run_id, self.base / "bad", "--include-protected",
                 error="published submission unavailable")

    def test_direct_receipt_cannot_be_reused_as_experiment(self):
        command = "7" * 32
        raw = ["run", *self.inputs, "--command-id", command, "--steps", "0"]
        result = self.cli(*raw)
        self.profile.rename(self.base / "moved")
        self.assertEqual(self.cli(*raw), result)
        self.assertEqual(self.cli("command", "get", command)["references"]["run"], result["run"])
        self.experiment("start", *self.inputs, "--command-id", command, error="command_conflict")

    def test_copied_checkpoint_directory_cannot_redirect_authority(self):
        self.start()
        other = self.base / "copy"
        shutil.copytree(self.guard, other)
        self.env["ISOBENCH_CHECKPOINTS"] = str(other)
        self.experiment("resume", self.e, error="outcome_unknown")
        self.assertFalse((self.home / "records").exists())

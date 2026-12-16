"""Controller contract tests over local synthetic data and isolated method instances."""
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import struct
import subprocess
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

    def test_lifecycle_and_late_charge(self):
        start = self.start("--work-funding", "compute", "--evaluation-funding", "review")
        self.assertEqual(self.cli("command", "get", start["command_id"]), start)
        self.experiment("conclude", self.e, "--findings", "early", error="required_activity_open")
        v = self.show()
        self.assertEqual([a["funding"] for a in v["activities"]], ["compute", "review"])
        self.assertEqual(v["operations"], [])
        self.assertEqual(v["dependencies"][0]["predecessor"], v["runs"][0]["activity"])
        self.assertEqual(v["runs"][0]["state"], "pending")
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
        subprocess.run(["python", "-I", "-B", ROOT / "tools/audit_method.py", out,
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

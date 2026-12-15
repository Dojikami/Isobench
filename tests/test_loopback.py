"""Exercise real CLI and HTTP process boundaries with a scripted local endpoint."""
import http.server
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
APP = ROOT / "target/debug" / ("isobench.exe" if os.name == "nt" else "isobench")
ADAPTER = ROOT / "adapters/loopback.py"
PLAN = ROOT / "examples/review.json"


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        if self.path != "/v1/chat/completions":
            self.send_error(404)
            return
        data = json.loads(self.rfile.read(int(self.headers["content-length"])))
        self.server.requests.append(data)
        self.server.started.set()
        self.server.release.wait(10)
        if self.server.refuse:
            self.send_error(503)
            return
        messages = data["messages"]
        result = "billing"
        if len(messages) == 4:
            text = messages[1]["content"]
            if "password" in text:
                result = "access"
            if "delivery" in text:
                result = "shipping"
        body = json.dumps({
            "model": data["model"],
            "usage": {"prompt_tokens": 20, "completion_tokens": 2},
            "choices": [{"finish_reason": "stop", "message": {"content": result}}],
        }).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        try:
            self.end_headers()
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError):
            # The timed-out client has already exited.
            pass


class Loopback(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.server = http.server.HTTPServer(("127.0.0.1", 0), Handler)
        self.server.requests = []
        self.server.refuse = False
        self.server.release = threading.Event()
        self.server.release.set()
        self.server.started = threading.Event()
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.addCleanup(self.server.release.set)
        profile = self.root / "profile.json"
        profile.write_text(json.dumps({
            "schema": "adapter/1", "program": sys.executable,
            "args": ["-I", "-B", str(ADAPTER), str(self.server.server_port),
                     "example-model", "scripted", "loopback", str(self.root / "journal")],
            "dependencies": [str(ADAPTER)],
        }))
        self.home = self.root / "state"
        self.cli = [str(APP), "--home", str(self.home), "--adapter", str(profile)]

    def command(self, *args):
        return json.loads(subprocess.check_output([*self.cli, *args], stderr=subprocess.PIPE, timeout=25))

    def test_review_protocol(self):
        result = self.command("run", PLAN)
        self.assertEqual(len(self.server.requests), 18)
        self.assertTrue(result["complete_coverage"])
        self.assertEqual(result["variants"][1]["reported_generated_tokens"], 24)
        self.assertTrue(self.command("select", result["experiment_id"])["validated_gain"])
        self.assertEqual(self.command("verify", result["experiment_id"])["integrity"], "verified")
        self.assertTrue(all(r["max_tokens"] == 128 for r in self.server.requests))
        self.assertNotIn('"expected"', json.dumps(self.server.requests))

    def test_offline_service_does_not_earn_a_score(self):
        self.server.refuse = True
        result = self.command("run", PLAN)
        run = self.command("show", result["experiment_id"])["experiment"]["runs"][0]
        self.assertEqual(run["workload"], "infrastructure_failed")
        self.assertEqual(run["evaluation"], "blocked")
        self.assertIsNone(run["accepted"])
        self.assertEqual(len(self.server.requests), 1)
        self.assertEqual(result["state"], "active")

    def test_independent_audit_rejects_resealed_false_verdict(self):
        experiment = self.command("run", PLAN)["experiment_id"]
        directory = self.root / "audit"
        seal = self.command("export", experiment, directory)["export_sha"]
        auditor = [sys.executable, "-I", "-B", str(ROOT / "tools/audit_export.py"),
                   str(directory), "--expect"]
        report = json.loads(subprocess.check_output([*auditor, seal]))
        self.assertEqual(report["accepted_by_run"], [2, 6])

        def replace(path, value):
            data = json.dumps(value).encode()
            path.write_bytes(data)
            return hashlib.sha256(data).hexdigest()

        # Re-hash every changed file so only semantic verification can catch the lie.
        record_path = directory / "records/experiment.json"
        record = json.loads(record_path.read_bytes())
        run = record["runs"][0]
        op = run["operations"][1]
        receipt = json.loads((directory / "objects" / op["receipt_sha"]).read_bytes())
        receipt["outcome"]["verdicts"][0]["pass"] = True
        run["accepted"] += 1
        scratch = directory / "new"
        op["receipt_sha"] = replace(scratch, receipt)
        scratch.rename(directory / "objects" / op["receipt_sha"])
        manifest_path = directory / "export.json"
        manifest = json.loads(manifest_path.read_bytes())
        manifest["record_sha"] = replace(record_path, record)
        changed = replace(manifest_path, manifest)
        for checker in [auditor, [*self.cli, "check", directory, "--expect"]]:
            rejected = subprocess.run([*checker, changed], capture_output=True, timeout=10)
            self.assertNotEqual(rejected.returncode, 0)
            self.assertTrue(b"incorrect assessment" in rejected.stderr
                            or b"verdict disagrees" in rejected.stderr, rejected.stderr)

    def test_timeout_holds_reservation_without_replay(self):
        self.server.release.clear()
        plan = json.loads(PLAN.read_bytes())
        plan["timeout_s"] = 1
        path = self.root / "slow.json"
        path.write_text(json.dumps(plan))
        failed = subprocess.run([*self.cli, "run", path], capture_output=True, timeout=10)
        self.server.release.set()
        self.assertNotEqual(failed.returncode, 0)
        self.assertIn(b"unsettled operation", failed.stderr)
        exp = self.command("list")[0]["id"]
        for args in [("resume", exp), ("cancel", exp), ("verify", exp), ("run", PLAN)]:
            with self.assertRaises(subprocess.CalledProcessError):
                self.command(*args)
        self.assertEqual(len(self.server.requests), 1)

    def test_controller_loss_during_inference(self):
        self.server.release.clear()
        proc = subprocess.Popen([*self.cli, "run", PLAN], stdout=subprocess.DEVNULL,
                                stderr=subprocess.DEVNULL)
        try:
            self.assertTrue(self.server.started.wait(10))
        finally:
            proc.kill()
            proc.wait(timeout=5)
            self.server.release.set()
        exp = self.command("list")[0]["id"]
        until = time.monotonic() + 12
        while time.monotonic() < until:
            if list(self.home.glob("operations/*/receipt.json")):
                break
            time.sleep(0.05)
        self.assertEqual(len(self.server.requests), 6)
        self.assertTrue(self.command("resume", exp)["complete_coverage"])
        self.assertEqual(len(self.server.requests), 18)
        self.assertEqual(self.command("resume", exp)["state"], "concluded")
        self.assertEqual(len(self.server.requests), 18)


if __name__ == "__main__":
    unittest.main()

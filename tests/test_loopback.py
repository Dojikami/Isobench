"""Exercise real CLI and HTTP process boundaries with a scripted local endpoint."""
import http.server
import hashlib
import json
import os
import sqlite3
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
PANEL = ROOT / "examples/panel.json"
ABLATION = ROOT / "examples/ablation.json"
REPORT = ROOT / "tools/ablation_report.py"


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
        instruction = messages[0]["content"]
        if instruction.startswith(("First reader", "Peer reader", "Resolve")):
            text = messages[1]["content"]
            if instruction.startswith("Resolve"):
                text = json.loads(text)[0]
            if "delivery" in text:
                result = "shipping"
            if "password" in text and not instruction.startswith("First reader"):
                result = "access"
            if getattr(self.server, "invalid_drafts", False) and not instruction.startswith("Resolve"):
                result = 'unknown "label"'
            if getattr(self.server, "bad_arbiter", False) and instruction.startswith("Resolve"):
                result = "shipping"
        if len(self.server.requests) in getattr(self.server, "overrides", {}):
            result = self.server.overrides[len(self.server.requests)]
        if len(messages) == 4 or getattr(self.server, "strong", False):
            text = messages[1]["content"]
            if "password" in text:
                result = "access"
            if "delivery" in text:
                result = "shipping"
        if hasattr(self.server, "model"):
            result = self.server.model(messages)
        body = json.dumps({
            "model": data["model"],
            "usage": None if getattr(self.server, "omit_usage", False) else {
                "prompt_tokens": 20, "completion_tokens": 2},
            "choices": [{"finish_reason": getattr(self.server, "finish", "stop"),
                         "message": {"content": result}}],
        }).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        try:
            self.end_headers()
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError):
            # The timed-out client has already exited.
            pass


class Harness(unittest.TestCase):
    adapter = ADAPTER
    dependencies = [ADAPTER]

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
            "args": ["-I", "-B", str(self.adapter), str(self.server.server_port),
                     "example-model", "scripted", "loopback", str(self.root / "journal")],
            "dependencies": list(map(str, self.dependencies)),
        }))
        self.home = self.root / "state"
        self.cli = [str(APP), "--home", str(self.home), "--adapter", str(profile)]

    def command(self, *args):
        return json.loads(subprocess.check_output([*self.cli, *args], stderr=subprocess.PIPE, timeout=25))


class Loopback(Harness):
    def test_review_protocol(self):
        result = self.command("run", PLAN)
        self.assertEqual(len(self.server.requests), 18)
        self.assertTrue(result["complete_coverage"])
        self.assertEqual(result["variants"][1]["reported_generated_tokens"], 24)
        self.assertTrue(self.command("select", result["experiment_id"])["validated_gain"])
        self.assertEqual(self.command("verify", result["experiment_id"])["integrity"], "verified")
        self.assertTrue(all(r["max_tokens"] == 128 for r in self.server.requests))
        self.assertNotIn('"expected"', json.dumps(self.server.requests))

    def test_matched_reader_rotation_and_recovery(self):
        preview = self.command("plan", ABLATION)
        self.assertEqual(preview["budget"], dict(calls=90, runs=9, requested_tokens=11520))
        names = ["panel", "first_only", "peer_only"]
        self.assertEqual(preview["order"], [names[i:] + names[:i] for i in range(3)])
        key = "b" * 32
        args = ["run", ABLATION, "--expect", preview["plan_sha"], "--command-id", key, "--steps", "3"]
        paused = self.command(*args)
        self.assertEqual(paused, self.command(*args))
        self.assertEqual(paused["ablation"]["status"], "inconclusive")
        self.assertEqual(paused["ablation"]["contrasts"], [])
        self.assertEqual(len(self.server.requests), 20)
        identifier = paused["experiment_id"]
        result = self.command("resume", identifier)
        self.assertEqual([a["variant"] for a in result["activities"]], sum(preview["order"], []))
        self.assertEqual(len(self.server.requests), 78)
        self.assertEqual(self.server.requests[0], self.server.requests[14])
        self.assertEqual(self.server.requests[1], self.server.requests[20])
        report = result["ablation"]
        self.assertEqual(report["status"], "measured")
        self.assertTrue(report["order_balanced"])
        self.assertEqual(report["frontier"], ["peer_only"])
        left, right = report["contrasts"]
        self.assertEqual(left["paired"]["accuracy_delta"], dict(numerator=6, denominator=18))
        self.assertEqual(left["paired"]["task_wins"], 2)
        self.assertEqual(right["paired"]["task_ties"], 6)
        self.assertEqual(right["paired"]["call_delta"], 24)
        self.assertEqual(right["reader_output_changes"], 0)
        self.assertEqual(self.command("verify", identifier)["summary"]["ablation"], report)
        with self.assertRaises(subprocess.CalledProcessError):
            self.command("select", identifier)
        with self.assertRaises(subprocess.CalledProcessError):
            self.command("run", ABLATION)
        self.assertEqual(len(self.server.requests), 78)
        archive = self.check_ablation_export(identifier, report)
        text = (archive / "private.md").read_text(encoding="utf-8")
        self.assertIn("| `first_only` | 6 | 0 | +0 | +6 | +24 |", text)
        self.assertIn("6 distinct tasks across 3 repetitions", text)
        manifest = archive / "export.json"
        changed = json.loads(manifest.read_bytes())
        changed["ablation"]["frontier"] = ["panel"]
        self.reject_ablation_edit(archive, changed, "ablation report drift")

    def check_ablation_export(self, identifier, report):
        archive = self.root / identifier
        receipt = self.command("export", identifier, archive)
        seal = receipt["export_sha"]
        checked = self.command("check", archive, "--expect", seal)
        self.assertEqual(checked["summary"]["ablation"], report)
        independent = subprocess.check_output([sys.executable, "-I", "-B",
                                               str(ROOT / "tools/audit_export.py"),
                                               archive, "--expect", seal])
        self.assertEqual(json.loads(independent)["ablation"], report)
        output = archive / "private.md"
        command = [sys.executable, "-I", "-B", REPORT, archive, "--expect", seal, "--output", output]
        subprocess.run(command, check=True, timeout=10)
        text = output.read_text(encoding="utf-8")
        self.assertIn(seal, text)
        self.assertNotIn("password", text)
        self.assertNotIn("billing", text)
        self.assertNotEqual(subprocess.run(command, capture_output=True, timeout=10).returncode, 0)
        self.assertEqual(text, output.read_text(encoding="utf-8"))
        return archive

    def reject_ablation_edit(self, archive, changed, message):
        data = json.dumps(changed).encode()
        (archive / "export.json").write_bytes(data)
        seal = hashlib.sha256(data).hexdigest()
        for verifier in [[*self.cli, "check"], [sys.executable, "-I", "-B",
                                               str(ROOT / "tools/audit_export.py")]]:
            proc = subprocess.run([*verifier, archive, "--expect", seal],
                                  capture_output=True, timeout=10)
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn(message.encode(), proc.stderr)
        output = archive / "unverified.md"
        proc = subprocess.run([sys.executable, "-I", "-B", REPORT, archive,
                               "--expect", seal, "--output", output], capture_output=True, timeout=10)
        self.assertNotEqual(proc.returncode, 0)
        self.assertFalse(output.exists())

    def ablation_file(self):
        plan = json.loads(ABLATION.read_bytes())
        plan["repetitions"] = 1
        path = self.root / "reader-controls.json"
        path.write_bytes(json.dumps(plan).encode())
        return path

    def test_independent_calls_can_change_despite_matched_messages(self):
        path = self.ablation_file()
        self.server.omit_usage = True
        # The last arm predicts the first password item incorrectly even
        # though its prompt is identical to the peer's original prompt.
        self.server.overrides = {21: "billing"}
        result = self.command("run", path)
        report = result["ablation"]
        peer = report["contrasts"][1]
        self.assertEqual(self.server.requests[1], self.server.requests[20])
        self.assertEqual(peer["reader_output_changes"], 1)
        self.assertEqual(peer["paired"]["task_wins"], 1)
        self.assertIsNone(peer["paired"]["generated_token_delta"])
        self.assertEqual(report["frontier"], ["panel", "peer_only"])
        self.assertFalse(report["order_balanced"])
        archive = self.check_ablation_export(result["experiment_id"], report)
        text = (archive / "private.md").read_text(encoding="utf-8")
        self.assertIn("| `peer_only` | 0 | 0 | +1 | +1 | +8 |", text)
        self.assertIn("unknown", text)
        record = archive / "records/experiment.json"
        exp = json.loads(record.read_bytes())
        exp["runs"][0], exp["runs"][1] = exp["runs"][1], exp["runs"][0]
        data = json.dumps(exp).encode()
        record.write_bytes(data)
        changed = json.loads((archive / "export.json").read_bytes())
        changed["record_sha"] = hashlib.sha256(data).hexdigest()
        self.reject_ablation_edit(archive, changed, "wrong")
        replica = self.command("reproduce", result["experiment_id"])
        self.assertEqual(replica["ablation"]["parent"], result["experiment_id"])
        self.assertEqual(replica["ablation"]["frontier"], ["peer_only"])
        self.check_ablation_export(replica["experiment_id"], replica["ablation"])

    def test_ablation_reservations_survive_cancellation(self):
        path = self.ablation_file()
        active = self.command("run", path, "--steps", "0")
        design = json.loads(ABLATION.read_bytes())
        design["tasks"][0]["text"] = "  I WANT to update   my password today "
        design["tasks"][0]["id"] = "renamed"
        design["benchmark"] = "another"
        path.write_bytes(json.dumps(design).encode())
        with self.assertRaises(subprocess.CalledProcessError):
            self.command("run", path)
        other = json.loads(PLAN.read_bytes())
        other["examples"][0]["text"] = design["tasks"][0]["text"]
        path.write_bytes(json.dumps(other).encode())
        with self.assertRaises(subprocess.CalledProcessError):
            self.command("run", path)
        ended = self.command("cancel", active["experiment_id"])
        self.assertEqual(ended["ablation"]["status"], "inconclusive")
        self.assertEqual(ended["ablation"]["frontier"], [])
        with self.assertRaises(subprocess.CalledProcessError):
            self.command("run", ABLATION)
        # No standalone run can silently lose its material ownership.
        with sqlite3.connect(self.home / "controller.sqlite") as db:
            db.execute("DELETE FROM ablation_cases WHERE experiment=?", (active["experiment_id"],))
        db.close()
        with self.assertRaises(subprocess.CalledProcessError):
            self.command("verify", active["experiment_id"])
        self.assertEqual(self.server.requests, [])

    def test_ablation_with_abnormal_stops_withholds_comparisons(self):
        self.server.finish = "length"
        result = self.command("run", self.ablation_file())
        self.assertTrue(result["complete_coverage"])
        self.assertEqual(result["ablation"]["status"], "inconclusive")
        self.assertEqual(result["ablation"]["contrasts"], [])
        self.check_ablation_export(result["experiment_id"], result["ablation"])

    def test_ablation_admission_upgrades_closed_v2_history(self):
        legacy = self.command("run", PLAN, "--steps", "0")
        self.command("cancel", legacy["experiment_id"])
        db_path = self.home / "controller.sqlite"
        with sqlite3.connect(db_path) as db:
            db.executescript("DROP TABLE ablation_cases; PRAGMA user_version=2;")
        self.assertEqual(self.command("verify", legacy["experiment_id"])["integrity"], "verified")
        self.assertEqual(db.execute("PRAGMA user_version").fetchone(), (2,))
        plan = json.loads(ABLATION.read_bytes())
        plan["tasks"][0]["text"] = "  DELIVERY   TRACKING  missing  "
        path = self.root / "reused.json"
        path.write_bytes(json.dumps(plan).encode())
        rejected = subprocess.run([*self.cli, "run", path], capture_output=True, timeout=10)
        self.assertNotEqual(rejected.returncode, 0)
        self.assertIn(b"ablation task already used", rejected.stderr)
        self.assertEqual(db.execute("PRAGMA user_version").fetchone(), (3,))
        db.close()
        fresh = self.command("run", ABLATION, "--steps", "0")
        self.assertEqual(len(self.command("list")), 2)
        self.assertEqual(self.command("cancel", fresh["experiment_id"])["state"], "cancelled")
        self.assertFalse(self.server.requests)

    def token_study(self):
        self.server.strong = True
        plan = json.loads(PLAN.read_bytes())
        plan["variants"].reverse()
        plan["criteria"] = dict(min_accuracy_bps=9000, max_p95_us=5000000, max_calls_per_task=2)
        path = self.root / "study.json"
        path.write_text(json.dumps(dict(schema="study/1", goal="minimize_tokens", plan=plan)))
        return path

    def test_panel_study_context_cost_and_audit(self):
        preview = self.command("study", "plan", PANEL)
        self.assertEqual(preview["budget_ceiling"], dict(runs=4, calls=36, requested_tokens=4608))
        frozen = self.command("study", "run", PANEL, "--search-only")
        self.assertEqual(len(self.server.requests), 16)
        self.assertEqual(frozen["choice"]["candidate"], "conditional")
        result = self.command("study", "resume", frozen["study_id"])
        self.assertEqual(len(self.server.requests), 32)
        self.assertEqual(result["decision"]["outcome"], "confirmed")
        self.assertEqual(result["decision"]["paired"]["call_delta"], -2)
        short, full = result["decision"]["metrics"]
        self.assertEqual([short["calls"], full["calls"]], [7, 9])
        panel = short["panel"]
        self.assertEqual((panel["agreements"], panel["arbitrations"]), (2, 1))
        self.assertEqual((panel["corrected"], panel["regressed"]), (1, 0))
        self.assertEqual(panel["roles"]["peer"]["correct"], 3)
        self.assertEqual(panel["roles"]["arbitrate"]["reported_generated_tokens"], 2)
        self.assertEqual(full["panel"]["arbitrations"], 3)
        for request in self.server.requests:
            system, user = request["messages"]
            self.assertEqual(user["role"], "user")
            if system["content"].startswith("Resolve"):
                self.assertEqual(len(json.loads(user["content"])), 3)
            else:
                self.assertFalse(user["content"].startswith("["))
            self.assertNotIn('"expected"', json.dumps(request))
        directory = self.root / "panel"
        seal = self.command("study", "export", result["study_id"], directory)["study_sha"]
        auditor = [sys.executable, "-I", "-B", str(ROOT / "tools/audit_study.py")]
        record = json.loads(subprocess.check_output([*auditor, directory, "--expect", seal]))
        self.assertEqual(record["recommended"], "conditional")
        self.assertEqual(self.command("study", "check", directory, "--expect", seal)["integrity"],
                         "verified")
        manifest = directory / "study.json"
        changed = json.loads(manifest.read_bytes())
        changed["decision"]["metrics"][0]["panel"]["corrected"] += 1
        data = json.dumps(changed).encode()
        manifest.write_bytes(data)
        new_seal = hashlib.sha256(data).hexdigest()
        for checker in [auditor, [*self.cli, "study", "check"]]:
            result = subprocess.run([*checker, directory, "--expect", new_seal],
                                    capture_output=True, timeout=10)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"drift", result.stderr)

    def test_panel_regression_and_resealed_peer_context(self):
        design = json.loads(PANEL.read_bytes())
        plan = design["plan"]
        plan["variants"] = plan["variants"][:1]
        path = self.root / "forced.json"
        path.write_bytes(json.dumps(plan).encode())
        self.server.bad_arbiter = True
        self.server.omit_usage = True
        result = self.command("run", path)
        panel = result["variants"][0]["panel"]
        self.assertEqual(panel["regressed"], 2)
        self.assertEqual(panel["corrected"], 0)
        self.assertIsNone(panel["roles"]["peer"]["reported_generated_tokens"])
        directory = self.root / "export"
        seal = self.command("export", result["experiment_id"], directory)["export_sha"]
        auditor = [sys.executable, "-I", "-B", str(ROOT / "tools/audit_export.py"),
                   str(directory), "--expect"]
        report = json.loads(subprocess.check_output([*auditor, seal]))
        self.assertEqual(report["panels"]["full"], panel)

        # Rebind all dependent digests, including the evaluation target. The
        # proposal, final output, and verdict are unchanged.
        def encode(obj):
            data = json.dumps(obj).encode()
            return data, hashlib.sha256(data).hexdigest()

        def change_object(operation, field, change):
            objects = directory / "objects"
            value = json.loads((objects / operation[field]).read_bytes())
            change(value)
            data, sha = encode(value)
            (objects / sha).write_bytes(data)
            operation[field] = sha

        record_path = directory / "records/experiment.json"
        record = json.loads(record_path.read_bytes())
        work, score = record["runs"][0]["operations"]
        change_object(work, "receipt_sha", lambda d: d["outcome"]["calls"][1].update(
            messages_sha=d["outcome"]["calls"][0]["messages_sha"]))
        change_object(score, "request_sha", lambda d: d["job"].update(target=work["receipt_sha"]))
        change_object(score, "receipt_sha", lambda d: d["outcome"].update(target=work["receipt_sha"]))
        manifest_path = directory / "export.json"
        manifest = json.loads(manifest_path.read_bytes())
        data, manifest["record_sha"] = encode(record)
        record_path.write_bytes(data)
        data, seal = encode(manifest)
        manifest_path.write_bytes(data)
        for checker in [auditor, [*self.cli, "check", directory, "--expect"]]:
            failed = subprocess.run([*checker, seal], capture_output=True, timeout=10)
            self.assertNotEqual(failed.returncode, 0)
            self.assertIn(b"panel context mismatch", failed.stderr)

    def test_invalid_agreement_requires_arbiter_and_checks_peak(self):
        plan = json.loads(PANEL.read_bytes())["plan"]
        plan["variants"] = plan["variants"][1:]
        plan["criteria"]["max_calls_per_task"] = 2
        plan["examples"][0]["text"] = 'débit "card" 多言語'
        path = self.root / "panel.json"
        path.write_bytes(json.dumps(plan).encode())
        result = self.command("run", path)
        self.assertEqual(result["variants"][0]["calls"], 14)
        row = self.command("qualify", result["experiment_id"])["results"][0]
        self.assertEqual(row["calls_per_task"], 3)
        self.assertEqual(row["status"], "fail")
        self.server.invalid_drafts = True
        retry = self.command("reproduce", result["experiment_id"])
        panel = retry["variants"][0]["panel"]
        self.assertEqual(panel["agreements"], 0)
        self.assertEqual(panel["arbitrations"], 6)
        self.assertEqual(panel["corrected"], 6)

    def interrupt_controller(self, receipts, *args):
        self.server.release.clear()
        self.server.started.clear()
        proc = subprocess.Popen([*self.cli, *args],
                                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            self.assertTrue(self.server.started.wait(10))
        finally:
            proc.kill()
            proc.wait(timeout=5)
            self.server.release.set()
        until = time.monotonic() + 12
        while time.monotonic() < until:
            if len(list(self.home.glob("operations/*/receipt.json"))) == receipts:
                return
            time.sleep(0.05)
        self.fail("supervisor did not finish the original operation")

    def test_interrupted_reader_is_not_dispatched_twice(self):
        paused = self.command("run", self.ablation_file(), "--steps", "2")
        key = paused["experiment_id"]
        self.assertEqual(len(self.server.requests), 14)
        self.interrupt_controller(3, "resume", key)
        self.assertEqual(len(self.server.requests), 20)
        for args in [("cancel", key), ("verify", key)]:
            with self.assertRaises(subprocess.CalledProcessError):
                self.command(*args)
        done = self.command("resume", key)
        self.assertEqual(len(self.server.requests), 26)
        self.assertEqual(done["ablation"]["frontier"], ["peer_only"])
        self.assertEqual(self.command("resume", key), done)
        self.assertEqual(len(self.server.requests), 26)

    def test_fresh_confirmation_waits_for_committed_choice(self):
        path = self.token_study()
        self.interrupt_controller(1, "study", "run", path, "--search-only")
        study = self.command("study", "list")[0]["id"]
        frozen = self.command("study", "resume", study, "--search-only")
        self.assertEqual(len(self.server.requests), 9)
        self.assertNotIn("lost password", json.dumps(self.server.requests))
        self.assertEqual(frozen["choice"]["candidate"], "chat")
        self.assertIsNone(frozen["decision"])
        self.interrupt_controller(5, "study", "resume", frozen["study_id"])
        done = self.command("study", "resume", frozen["study_id"])
        self.assertEqual(done["choice"], frozen["choice"])
        self.assertEqual(done["decision"]["outcome"], "confirmed")
        self.assertEqual(done["decision"]["paired"]["generated_token_delta"], -6)
        self.assertEqual(len(self.server.requests), 18)
        self.assertEqual(self.command("study", "resume", frozen["study_id"]), done)
        self.assertEqual(len(self.server.requests), 18)
        archive = self.root / "export"
        export = self.command("study", "export", done["study_id"], archive)
        auditor = [sys.executable, "-I", "-B", str(ROOT / "tools/audit_study.py"),
                   str(archive), "--expect"]
        audit = json.loads(subprocess.check_output([*auditor, export["study_sha"]]))
        self.assertEqual(audit["recommended"], "chat")
        manifest = archive / "study.json"
        changed = json.loads(manifest.read_bytes())
        changed["decision"]["recommended"] = "review"
        data = json.dumps(changed).encode()
        manifest.write_bytes(data)
        seal = hashlib.sha256(data).hexdigest()
        for command in [auditor, [*self.cli, "study", "check", archive, "--expect"]]:
            result = subprocess.run([*command, seal], capture_output=True, timeout=10)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"decision drift", result.stderr)

    def test_missing_usage_prevents_token_optimization(self):
        self.server.omit_usage = True
        result = self.command("study", "run", self.token_study())
        self.assertEqual(result["decision"]["outcome"], "inconclusive")
        self.assertIsNone(result["confirmation_id"])
        self.assertEqual(len(self.server.requests), 9)

    def test_call_optimization_does_not_require_token_telemetry(self):
        self.server.omit_usage = True
        path = self.token_study()
        design = json.loads(path.read_bytes())
        design["goal"] = "minimize_calls"
        path.write_text(json.dumps(design))
        result = self.command("study", "run", path)
        self.assertEqual(result["decision"]["outcome"], "confirmed")
        paired = result["decision"]["paired"]
        self.assertEqual(paired["call_delta"], -3)
        self.assertIsNone(paired["generated_token_delta"])
        self.assertEqual(paired["task_ties"], 3)
        self.assertEqual(paired["exact_sign_test"], {"numerator": 1, "denominator": 1})
        self.assertEqual(len(self.server.requests), 18)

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

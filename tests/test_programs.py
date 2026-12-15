"""Integrated program experiments via real controller, adapter and HTTP."""
import copy
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_loopback import Harness, ROOT, ADAPTER

PLAN = ROOT / "examples/program.json"
SALES = [["derive", "mul", 1, 2], ["group", 0, "sum", 3], ["sort", 1, "desc"], ["take", 2]]
STOCK = [["derive", "sub", 2, 1], ["where", 3, "gt", 0], ["sort", 3, "desc"], ["select", 0, 3]]


def scripted(messages):
    task = json.loads(messages[1]["content"])["id"]
    steps = SALES if task == "sales" else STOCK
    if "One turn." in messages[0]["content"]:
        # Overfit to the two shortages in the visible sample.
        return json.dumps(["submit", *steps, *([["take", 2]] if task == "stock" else [])])
    if len(messages) == 2:
        return json.dumps(["preview", *steps] if task == "sales" else ["test", ["select", 9]])
    if task == "stock" and len(messages) == 4:
        return json.dumps(["test", *steps])
    return json.dumps(["submit", *steps])


class Programs(Harness):
    adapter = ROOT / "adapters/programs.py"
    dependencies = [adapter, ADAPTER]

    def setUp(self):
        super().setUp()
        self.server.model = scripted

    def single(self):
        plan = json.loads(PLAN.read_bytes())
        plan.update(repetitions=1, variants=plan["variants"][1:], problems=plan["problems"][:1])
        path = self.root / "one.json"
        path.write_text(json.dumps(plan))
        return path

    def audit(self, directory, seal):
        return json.loads(subprocess.check_output(
            [sys.executable, "-I", "-B", ROOT / "tools/audit_export.py",
             directory, "--expect", seal], timeout=10))

    def test_feedback_and_held_out_execution(self):
        preview = self.command("plan", PLAN)
        self.assertEqual(preview["budget"], dict(runs=4, calls=20, requested_tokens=10240))
        self.assertEqual(preview["order"], [["direct", "interactive"], ["interactive", "direct"]])
        first = self.command("run", PLAN, "--steps", "1", "--expect", preview["plan_sha"])
        key = first["experiment_id"]
        self.assertFalse(first["complete_coverage"])
        self.assertEqual(len(self.server.requests), 2)
        result = self.command("resume", key)
        self.assertEqual(len(self.server.requests), 14)
        self.assertEqual(result["variants"][0]["validation"], dict(correct=2, assessed=4))
        self.assertEqual(result["variants"][1]["validation"], dict(correct=4, assessed=4))
        self.assertEqual(result, self.command("resume", key))
        self.assertNotIn("702", json.dumps(self.server.requests))
        self.assertNotIn("hidden", json.dumps(self.server.requests))
        self.assertEqual(json.loads(self.server.requests[5]["messages"][-1]["content"]),
                         [["invalid"], 3])
        self.assertEqual(json.loads(self.server.requests[6]["messages"][-1]["content"]),
                         [["test", True, [[8, 5], [2, 2]]], 2])
        q = self.command("qualify", key)
        self.assertEqual([row["status"] for row in q["results"]], ["fail", "pass"])
        archive = self.root / "portable"
        out = self.command("export", key, archive)
        self.assertEqual(out, self.command("check", archive, "--expect", out["export_sha"]))
        audit = self.audit(archive, out["export_sha"])
        report = result["programs"]
        self.assertEqual(audit["programs"], report)
        self.assertEqual(report["status"], "measured")
        self.assertEqual(report["arms"][0]["outcomes"]["sample_only"], 2)
        self.assertEqual(report["arms"][1]["outcomes"]["repaired"], 2)
        self.assertEqual(report["contrasts"][0]["paired"]["task_wins"], 1)
        self.assertEqual(report["arms"][1]["input_tokens"], 200)
        path = self.root / "results.md"
        render = [sys.executable, "-I", "-B", ROOT / "tools/program_report.py",
                  archive, "--expect", out["export_sha"], "--output", path]
        subprocess.run(render, check=True, timeout=10)
        text = path.read_text(encoding="utf8")
        self.assertIn("sample only (1 call)", text)
        self.assertIn("| 1 | 0 | 1 | 2/2 |", text)
        self.assertNotIn("702", text.split("## Per-problem results")[-1])
        self.assertNotIn("shortage", text)
        self.assertNotEqual(subprocess.run(render, capture_output=True).returncode, 0)
        fresh = self.root / "extra.json"
        fresh.write_text("[[1, 5, 9],[2, 1, 1],[3, 0, 5]]")
        args = ["trace", archive, "--expect", out["export_sha"], "--variant", "interactive",
                "--task", "stock", "--repetition", "2", "--rows", fresh]
        trace = self.command(*args)
        self.assertEqual(trace["ungraded"], {"rows": [[3, 5], [1, 4]]})
        self.assertEqual(trace["trials"][0]["results"][0]["actual"], {"error": "invalid"})
        self.assertEqual(trace["conversation"]["messages"][:-1], self.server.requests[11]["messages"])
        self.assertTrue(trace["accepted"])
        fresh.write_text("[[1,2]]")
        with self.assertRaises(subprocess.CalledProcessError):
            self.command(*args)
        self.assertEqual(len(self.server.requests), 14)

    def test_exhaustion_never_credits_a_preview(self):
        self.server.model = lambda _: json.dumps(["preview", *SALES])
        result = self.command("run", self.single())
        self.assertEqual(len(self.server.requests), 4)
        self.assertEqual(result["variants"][0]["validation"], dict(correct=0, assessed=1))
        self.assertTrue(result["complete_coverage"])
        row = result["programs"]["arms"][0]["outcomes"]
        self.assertEqual((row["submitted"], row["lost"]), (0, 1))

    def test_abnormal_turn_and_unknown_usage(self):
        self.server.finish = "length"
        self.server.omit_usage = True
        self.server.model = lambda _: json.dumps(["submit", *SALES])
        result = self.command("run", self.single())
        report = result["programs"]
        self.assertEqual(report["status"], "inconclusive")
        self.assertEqual(report["arms"][0]["qualification"], "fail")
        self.assertIsNone(report["arms"][0]["input_tokens"])
        self.assertIsNone(report["arms"][0]["generated_tokens"])
        self.assertEqual(report["contrasts"], [])
        archive = self.root / "archive"
        out = self.command("export", result["experiment_id"], archive)
        self.assertEqual(self.audit(archive, out["export_sha"])["programs"], report)

    def test_resealed_draft_grade_and_report(self):
        result = self.command("run", self.single())
        archive = self.root / "bundle"
        self.command("export", result["experiment_id"], archive)
        index = archive / "export.json"
        manifest = json.loads(index.read_bytes())
        history = archive / "records/experiment.json"
        record = json.loads(history.read_bytes())

        def replace(path, obj):
            data = json.dumps(obj).encode()
            path.write_bytes(data)
            return hashlib.sha256(data).hexdigest()

        def reject(reason):
            seal = replace(index, manifest)
            for args in [[*self.cli, "check"], [sys.executable, "-I", "-B", ROOT / "tools/audit_export.py"]]:
                proc = subprocess.run([*args, archive, "--expect", seal], capture_output=True)
                self.assertNotEqual(proc.returncode, 0)
                self.assertIn(reason, proc.stderr)

        outcomes = manifest["programs"]["arms"][0]["outcomes"]
        outcomes["repaired"] += 1
        reject(b"program report drift")
        outcomes["repaired"] -= 1
        for stage in (1, 0):
            op = record["runs"][0]["operations"][stage]
            original = op["receipt_sha"]
            receipt = json.loads((archive / "objects" / original).read_bytes())
            if stage:
                receipt["outcome"]["scores"][0]["trials"][0][1] = "invalid"
            else:
                receipt["outcome"]["calls"][1]["messages_sha"] = "0" * 64
            scratch = archive / "new"
            op["receipt_sha"] = replace(scratch, receipt)
            scratch.rename(archive / "objects" / op["receipt_sha"])
            manifest["record_sha"] = replace(history, record)
            reject(b"program observations" if stage else b"tool history")
            op["receipt_sha"] = original

    def test_interruption_and_cancellation(self):
        plan = self.single()
        paused = self.command("run", plan, "--steps", "1")
        key = paused["experiment_id"]
        cancelled = self.command("cancel", key)
        self.assertFalse(cancelled["complete_coverage"])
        self.assertEqual(self.command("qualify", key)["results"][0]["status"], "inconclusive")
        fresh = self.command("reproduce", key)
        self.assertTrue(fresh["complete_coverage"])
        self.assertEqual(len(self.server.requests), 4)
        with self.assertRaises(subprocess.CalledProcessError):
            self.command("compare", key, fresh["experiment_id"])

    def test_controller_lost_after_first_tool_response(self):
        plan = self.single()

        def pause(messages):
            if len(messages) == 2:
                self.server.release.clear()
            return scripted(messages)

        self.server.model = pause
        child = subprocess.Popen([*self.cli, "run", plan], stdout=subprocess.DEVNULL,
                                 stderr=subprocess.DEVNULL)
        try:
            until = time.monotonic() + 10
            while len(self.server.requests) < 2 and time.monotonic() < until:
                time.sleep(0.05)
            self.assertEqual(len(self.server.requests), 2)
        finally:
            child.kill()
            child.wait(timeout=5)
            self.server.release.set()
        key = self.command("list")[0]["id"]
        until = time.monotonic() + 12
        while not list(self.home.glob("operations/*/receipt.json")) and time.monotonic() < until:
            time.sleep(0.05)
        result = self.command("resume", key)
        self.assertEqual(result["programs"]["arms"][0]["outcomes"]["accepted"], 1)
        self.assertEqual(len(self.server.requests), 2)
        fresh = self.command("reproduce", key)
        comparison = self.command("compare", key, fresh["experiment_id"])
        self.assertTrue(comparison["same_outputs"])
        self.assertEqual(len(self.server.requests), 4)

    def test_interpreters_agree_across_valid_and_malformed_drafts(self):
        path = self.single()
        plan = json.loads(path.read_bytes())
        base = plan["problems"].pop()
        for i in range(8):
            p = copy.deepcopy(base)
            p["brief"]["id"] = str(i)
            p["brief"]["text"] += f" Case {i}."
            plan["problems"].append(p)
        path.write_text(json.dumps(plan))
        steps = ([["where", 1, op, 1] for op in ("eq", "ne", "gt", "lt", "ge", "le")]
                 + [["group", 1, op, 0] for op in ("min", "max", "count", "sum")]
                 + [["derive", op, 0, 1] for op in ("add", "sub", "mul")]
                 + [["take", 5], ["select", 2, 0], ["sort", 0, "desc"],
                    ["where", 0, "ne", False], ["select", -1], ["take", 1.0],
                    ["group", 0, [], 2], ["derive", "add", 0], [], None, ["select", 3]])
        outputs = []
        for i in range(8):
            outputs.extend(json.dumps(["test", step]) for step in steps[i*3:i*3+3])
            # Overflow in a valid program on a subset of the inputs.
            outputs.append(json.dumps(["submit", *[["derive", "mul", c, c] for c in (0, 3, 4, 5, 6)]]))
        self.server.model = lambda _: outputs[len(self.server.requests)-1]
        result = self.command("run", path)
        archive = self.root / "crosscheck"
        out = self.command("export", result["experiment_id"], archive)
        audit = self.audit(archive, out["export_sha"])
        stats = audit["programs"]["arms"][0]["outcomes"]
        self.assertEqual(stats["invalid_trials"], 8)
        self.assertEqual(stats["overflow_trials"], 8)
        self.assertEqual(stats["accepted"], 0)


if __name__ == "__main__":
    unittest.main()

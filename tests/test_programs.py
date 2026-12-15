"""Integrated program experiments via real controller, adapter and HTTP."""
import json
from pathlib import Path
import subprocess
import sys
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

    def test_exhaustion_never_credits_a_preview(self):
        self.server.model = lambda _: json.dumps(["preview", *SALES])
        result = self.command("run", self.single())
        self.assertEqual(len(self.server.requests), 4)
        self.assertEqual(result["variants"][0]["validation"], dict(correct=0, assessed=1))
        self.assertTrue(result["complete_coverage"])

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


if __name__ == "__main__":
    unittest.main()

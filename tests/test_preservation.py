"""Protected handoffs from real isolated roles and supervised local fixtures."""
import hashlib
import json
import os
import subprocess
import sys
import unittest

import test_lifecycle
from test_agent import AgentFixture
from test_inference import ServiceFixture


def manifest(folder):
    path, = (folder / "manifests").iterdir()
    return path, json.loads(path.read_bytes())


def replace(path, data):
    path.chmod(0o600)
    path.write_bytes(data)
    path.chmod(0o400)


class Handoffs(unittest.TestCase):
    setUp = test_lifecycle.Lifecycle.setUp
    cli = test_lifecycle.Lifecycle.cli
    experiment = test_lifecycle.Lifecycle.experiment
    start = test_lifecycle.Lifecycle.start
    resume = test_lifecycle.Lifecycle.resume
    show = test_lifecycle.Lifecycle.show

    def test_complete_set_and_external_provenance(self):
        self.start()
        self.resume()
        out = self.base / "copy"
        self.cli("export", self.run_id, out, error="include-protected")
        self.assertFalse(out.exists())
        seal = self.cli("export", self.run_id, out, "--include-protected")["record_sha"]
        path, m = manifest(out)
        self.assertEqual(m["access"], "restricted")
        self.assertEqual(m["retention"], "operator_managed")
        self.assertEqual(m["execution"], self.show()["operations"][0]["id"])
        self.assertEqual(len(m["entries"]), 2)
        self.assertNotIn(m["manifest"], json.dumps(self.show()))
        for entry in m["entries"]:
            data = (out / "objects" / entry["artifact"]).read_bytes()
            self.assertEqual(hashlib.sha256(data).hexdigest(), entry["sha256"])
            self.assertEqual(len(data), entry["length"])
        audit = [sys.executable, "-I", "-B", test_lifecycle.ROOT / "tools/audit_method.py",
                 out, "--expect", seal]

        def blocked():
            self.cli("check", out, "--expect", seal, error="Error")
            self.assertNotEqual(subprocess.run(audit, capture_output=True).returncode, 0)

        raw = path.read_bytes()
        first = out / "objects" / m["entries"][0]["artifact"]
        original = first.read_bytes()
        replace(first, bytes([original[0] ^ 1]) + original[1:])
        blocked()
        replace(first, original)
        held = self.base / "held"
        first.rename(held)
        blocked()
        # All remaining objects agree with this shortened manifest.
        short = dict(m, entries=m["entries"][1:], attempts=m["attempts"][1:])
        replace(path, json.dumps(short, sort_keys=True, separators=(",", ":")).encode())
        blocked()
        held.rename(first)
        for field, value in (("actor", "other"), ("run", "c"*32),
                             ("instance_sha", "e"*64), ("access", "public")):
            replace(path, json.dumps(dict(m, **{field: value}), sort_keys=True, separators=(",", ":")).encode())
            blocked()
        replace(path, raw)
        extra = out / "objects" / ("0"*64)
        extra.write_bytes(b"unexpected")
        blocked()
        extra.unlink()
        self.cli("check", out, "--expect", seal)
        subprocess.run(audit, check=True, capture_output=True)

    def test_linked_artifact_blocks_evaluation_and_export(self):
        self.start()
        self.resume("--steps", "2")
        directory = self.home / "published" / self.run_id
        entry = next((directory / "objects").iterdir())
        entry.chmod(0o600)
        try:
            os.link(entry, self.base / "alias")
        finally:
            entry.chmod(0o400)
        self.resume()
        state = self.show()
        self.assertEqual(state["runs"][0]["state"], "completed")
        self.assertEqual(state["runs"][0]["gap"], "evidence_unavailable")
        self.assertEqual(len(state["operations"]), 1)
        self.cli("export", self.run_id, self.base / "copy", "--include-protected",
                 error="published submission unavailable")

    def test_unsafe_names_and_impossible_coverage(self):
        plan = json.loads(self.inputs[0].read_bytes())
        for outputs in [[".."], ["../x"], ["NUL.txt"], ["safe."], ["A", "a"], ["x:stream"]]:
            plan["tasks"][0]["outputs"] = outputs
            path = self.base / "bad"
            path.write_text(json.dumps(plan))
            self.experiment("start", path, error="Error")
        profile = json.loads(self.profile.read_bytes())
        profile["preservation"] = dict(boundary="tool_then_submission", selection="all")
        self.profile.write_text(json.dumps(profile))
        self.experiment("start", *self.inputs, error="attempt coverage unavailable")
        self.assertFalse((self.home / "published").exists())

    def test_limit_rejects_without_exposure(self):
        profile = json.loads(self.profile.read_bytes())
        profile["preservation"] = dict(boundary="submission", selection="final", max_artifact_bytes=1)
        self.profile.write_text(json.dumps(profile))
        self.start()
        self.resume()
        state = self.show()
        self.assertEqual(state["publications"], [])
        self.assertEqual([g["reason"] for g in state["capture_gaps"]], ["restricted"]*2)
        self.assertEqual(state["runs"][0]["outcome"], "inconclusive")
        self.assertEqual(len(state["operations"]), 1)
        self.assertFalse((self.home / "published").exists())


class Restricted(ServiceFixture):
    def test_credential_response_keeps_metering_only(self):
        canary = "Bearer synthetic-only-value"
        self.server.result["choices"][0]["message"]["content"] = canary
        self.start()
        self.cli(*self.resume)
        state = self.show()
        self.assertEqual(state["capture_gaps"][0]["reason"], "restricted")
        self.assertEqual(state["inference_budget"]["consumed"], 1)
        self.assertEqual(state["inference_budget"]["committed"], 0)
        self.assertEqual(state["publications"], [])
        self.assertNotIn(canary, json.dumps(self.cli("show", self.run_id)))
        for path in self.home.rglob("*"):
            if path.is_file():
                self.assertNotIn(canary.encode(), path.read_bytes())
        self.cli("integrity")


class Attempts(AgentFixture):
    def test_submission_scope_failure_with_all_attempts(self):
        from test_measurement import work
        self.actions = ["TEST\nSELECT 1", "SUBMIT"]
        state = self.run_policy("all")
        self.assertEqual([a["verdict"] for a in state["assessments"]],
                         ["inconclusive", "inconclusive", "fail"])
        self.assertEqual(state["diagnostic_passing_tasks"], [])

        def measure(schema, **fields):
            path = self.root / "measure.json"
            path.write_text(json.dumps(dict(schema=schema+"/1", **fields)))
            return self.cli("experiment", "measure", self.e, path)["references"]

        for unit, name in (("requests", "inference_budget"), ("calls", "tool_budget")):
            balances = [b for b in state["balances"] if b["unit"] == unit]
            self.assertTrue(any(b["returned"] for b in balances))
            for b in balances:
                self.assertEqual(b["allocated"], b["original"] - b["returned"])
                self.assertEqual(b["available"], b["allocated"] - b["committed"] - b["consumed"])
                if b["scope"] == self.e:
                    for field in ("allocated", "consumed", "committed", "available"):
                        self.assertEqual(state[name][field], b[field])
        for name, criteria, expected in [
            ("single", ["repair.1"], "fail"),
            ("both", ["repair.1", "missing"], "inconclusive"),
        ]:
            measure("metric", metric=dict(work(criteria=criteria), name=name))
            key = measure("compute", name=name, revision=1)["measurement"]
            result = self.cli("experiment", "measurement", self.e, key, "--replay")
            group, = result["output"]["groups"]
            self.assertEqual((group["tasks"], group["count"]), ({"latest": expected}, "0"))

    def run_policy(self, selection, milestones=()):
        self.binding["preservation"] = dict(boundary="tool_then_submission", selection=selection,
                                             milestones=list(milestones))
        self.start()
        self.cli(*self.run_agent)
        self.cli(*self.resume)
        return self.show()

    def test_selected_intermediate_and_final_outputs(self):
        state = self.run_policy("milestones", [2])
        attempts = state["attempts"]
        self.assertEqual([(a["number"], a["selected"]) for a in attempts], [(1, 0), (2, 1), (3, 0), (4, 1)])
        self.assertEqual(state["capture_gaps"], [])
        self.assertEqual([a["number"] for a in state["assessments"]], [2, 4])
        self.assertEqual(state["assessments"][0]["limitation"], "no_matching_finding")
        self.assertEqual(state["assessments"][0]["verdict"], "inconclusive")
        self.assertEqual(state["assessments"][1]["verdict"], "pass")
        self.assertEqual(len(state["credited_tasks"]), 1)
        self.assertEqual(state["diagnostic_passing_tasks"], state["credited_tasks"])
        self.assertIn("diagnostic", state["credited_tasks_semantics"])
        out = self.root / "copy"
        seal = self.cli("export", self.run_id, out, "--include-protected")["record_sha"]
        _, m = manifest(out)
        self.assertEqual(m["actor"], "coder")
        self.assertEqual([a["source"] for a in m["attempts"]], [a["source"] for a in attempts])
        self.assertEqual([o["journal_sequence"] for o in m["observations"]], list(range(6, 22, 3)))
        early, last = m["entries"]
        self.assertEqual((early["attempt"], last["attempt"]), (2, 4))
        self.assertEqual((out / "objects" / early["artifact"]).read_bytes(),
                         (self.journal / attempts[1]["source"] / "response").read_bytes())
        subprocess.run([sys.executable, "-I", "-B", test_lifecycle.ROOT / "tools/audit_method.py",
                        out, "--expect", seal, "--journal", self.journal], check=True, capture_output=True)
        # Even a valid final answer cannot supply a lost earlier observation.
        replace(out / "objects" / early["artifact"], (out / "objects" / last["artifact"]).read_bytes())
        self.cli("check", out, "--expect", seal, error="Error")

    def test_missing_milestone_is_not_the_final_submission(self):
        state = self.run_policy("milestones", [4])
        self.assertEqual(state["capture_gaps"][0]["reason"], "missing_milestone")
        self.assertEqual(state["runs"][0]["gap"], "missing_attempt")
        self.assertEqual(state["assessments"][0]["limitation"], "missing_attempt")
        self.assertEqual(state["credited_tasks"], [])
        self.assertEqual(state["runs"][0]["outcome"], "inconclusive")
        self.assertEqual(state["runs"][0]["state"], "completed")
        self.assertFalse(any(o["action"] in ("assess", "check") for o in state["operations"]))
        _, m = manifest(self.home / "published" / self.run_id)
        self.assertEqual(m["gaps"][0]["boundary"], "tool")
        self.assertEqual(m["attempts"][-1]["boundary"], "submission")

    def test_assignment_cannot_cover_policy(self):
        self.binding["preservation"] = dict(boundary="tool_then_submission", selection="milestones", milestones=[3])
        self.binding["admission"] = dict(actors={"coder": {"calls": 2}})
        self.start()
        self.cli(*self.run_agent, error="attempt coverage unavailable")
        self.assertEqual(self.show()["operations"], [])
        self.assertFalse(self.server.requests)

    def test_all_attempts_and_replay(self):
        state = self.run_policy("all")
        self.assertEqual([a["selected"] for a in state["attempts"]], [1]*4)
        self.cli(*self.resume)
        self.assertEqual(state["attempts"], self.show()["attempts"])
        self.assertEqual(len(self.server.requests), 3)
        self.assertEqual(len(manifest(self.home / "published" / self.run_id)[1]["entries"]), 4)

    def test_lost_tool_observation_preserves_liability_and_gap(self):
        self.binding["tool"]["args"][-1:] = ["-c", "raise SystemExit(23)"]
        state = self.run_policy("all")
        self.assertEqual(len(state["attempts"]), 1)
        self.assertEqual(state["attempts"][0]["selected"], 0)
        self.assertEqual(state["capture_gaps"][0]["reason"], "observation_unavailable")
        self.assertEqual(state["tool_budget"]["committed"], 1)
        self.assertEqual(state["publications"], [])
        self.assertEqual(state["accounting"], "outstanding")
        self.cli("integrity")

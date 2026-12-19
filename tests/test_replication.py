"""Fresh executions of a local frozen plan with independent authorization."""
import json
import unittest

import test_governance as gov
import test_inference
import test_recovery


def replicate(source, preview):
    return ["experiment", "replicate", source, "--expect", preview,
            "--work-funding", "repeat-work", "--evaluation-funding", "repeat-check"]


class Replication(unittest.TestCase):
    def setUp(self):
        self.g = gov.Governance("test_role_representation_and_command_replay")
        self.addCleanup(self.g.doCleanups)
        self.g.setUp()
        self.cli = self.g.cli

    def test_matrix_retries_and_lineage_after_restore(self):
        self.cli("catalog", "register", gov.EX / "catalog/definitions.json")
        self.g.inputs[0] = gov.EX / "catalog/preview.json"
        refs = self.g.start()["references"]
        parent = refs["experiment"]
        self.cli("experiment", "resume", parent)
        self.cli("experiment", "retry", parent, refs["runs"][0])
        self.cli("experiment", "cancel", parent)
        original = self.cli("experiment", "show", parent)
        self.assertEqual(len(original["runs"]), 7)

        cmd = replicate(parent, refs["preview_sha"])
        cmd.extend(["--command-id", "b" * 32])
        receipt = self.cli(*cmd)
        child = receipt["references"]["experiment"]
        self.assertNotIn(parent, json.dumps(receipt))
        self.assertEqual(receipt["references"]["preview_sha"], refs["preview_sha"])
        self.assertEqual(self.cli(*cmd), receipt)
        self.cli(*cmd[:-4], "--evaluation-funding", "changed", *cmd[-2:], error="command_conflict")
        state = self.cli("experiment", "show", child)
        self.assertEqual(state["operations"], [])
        self.assertEqual(len(state["runs"]), 6)
        self.assertTrue(all(r["predecessor"] is None and r["state"] == "pending"
                            for r in state["runs"]))
        self.assertEqual({a["funding"] for a in state["activities"]}, {"repeat-work", "repeat-check"})
        for key in ("run", "planned", "activity", "evaluation", "evaluation_activity"):
            self.assertTrue({r[key] for r in state["runs"]}.isdisjoint(
                {r[key] for r in original["runs"]}))
        lineage = self.cli("experiment", "lineage", child)
        self.assertEqual(lineage["source"], parent)
        self.assertEqual(lineage["source_plan_revision"], 1)
        self.assertEqual(lineage["preview_sha"], refs["preview_sha"])
        self.assertEqual(lineage["coordinates"], [
            dict(combination=p["combination"], repetition=p["repetition"],
                 source_planned=p["planned"], planned=c["planned"],
                 source_run=p["run"], run=c["run"])
            for p, c in zip(original["runs"][:6], state["runs"], strict=True)])
        self.cli("experiment", "lineage", parent, error="replication_missing")

        args = test_recovery.backup(self.cli, self.g.root / "copy")
        restore = test_recovery.review(self.cli, args)
        test_recovery.lose(self.g.home, "controller.sqlite")
        self.cli(*restore)
        self.assertEqual(lineage, self.cli("experiment", "lineage", child))
        self.assertEqual(receipt, self.cli(*cmd))
        self.cli("experiment", "resume", child)
        self.assertEqual(len(self.cli("experiment", "show", child)["operations"]), 18)
        self.assertEqual(original["runs"], self.cli("experiment", "show", parent)["runs"])

    def test_scoped_reuse_receipt_and_lineage(self):
        refs = self.g.start()["references"]
        parent = refs["experiment"]
        who = "researcher"
        self.g.actor(who)
        read = self.g.grant(who, "read", parent)
        request = dict(command_id="f" * 32, on_behalf_of=who, request=dict(
            schema="experiment.replicate/1", source=parent, expect=refs["preview_sha"],
            work_funding="repeat-work", evaluation_funding="repeat-check"))
        self.assertEqual(self.g.submit(request)["code"], "grant_denied")
        self.g.grant(who, "start")
        self.assertEqual(self.g.submit(request)["code"], "grant_denied")
        self.g.grant(who, "export", self.g.start()["references"]["experiment"])
        self.assertEqual(self.g.submit(request)["code"], "grant_denied")
        grant = self.g.grant(who, "export", parent)
        receipt = self.g.submit(request)
        child = receipt["references"]["experiment"]
        self.g.revoke(grant)
        self.assertEqual(self.g.submit(request)["code"], "grant_denied")
        lineage = ["experiment", "lineage", child]
        self.cli(*lineage, actor=who, error="grant_denied")
        self.g.grant(who, "read", child)
        self.assertEqual(self.cli(*lineage, actor=who)["source"], parent)
        self.g.revoke(read)
        self.cli(*lineage, actor=who, error="grant_denied")
        # Child receipts contain no source references or protected inputs.
        self.assertEqual(self.g.submit(request), receipt)
        self.assertEqual(self.g.submit(request | {"command_id": "e"*32})["code"], "grant_denied")
        self.cli("experiment", "resume", child, actor=who, error="grant_denied")
        self.assertEqual(self.cli("experiment", "show", child)["operations"], [])

    def test_plan_and_binding_drift_refused(self):
        refs = self.g.start()["references"]
        parent = refs["experiment"]
        self.cli(*replicate(parent, "0"*64), error="plan_changed")
        binding = json.loads(self.g.profile.read_bytes())
        binding["checker_key"] = False
        self.g.profile.write_text(json.dumps(binding))
        self.cli(*replicate(parent, refs["preview_sha"]), error="installation_changed")
        self.assertEqual(len(self.cli("experiment", "list")["experiments"]), 1)


class ReplicatedService(test_inference.ServiceFixture):
    def test_independent_admission_requests_and_charges(self):
        self.start()
        self.cli(*self.resume)
        original = self.show()
        self.assertEqual(original["inference_budget"]["consumed"], 1)
        child = self.cli(*replicate(self.e, original["preview_sha"]))["references"]["experiment"]
        self.assertEqual(len(self.server.requests), 1)
        pending = self.cli("experiment", "show", child)
        self.assertEqual(pending["inference_budget"]["available"], 1)
        self.assertEqual(pending["charges"], [])
        self.assertEqual(pending["admissions"], [])
        self.cli("experiment", "resume", child)
        result = self.cli("experiment", "show", child)
        self.assertEqual(len(self.server.requests), 2)
        self.assertEqual(result["inference_budget"]["consumed"], 1)
        self.assertEqual(self.show()["charges"], original["charges"])
        for table in ("admissions", "charges"):
            self.assertTrue(result[table])
            self.assertTrue({r["operation"] for r in result[table]}.isdisjoint(
                {r["operation"] for r in original[table]}))

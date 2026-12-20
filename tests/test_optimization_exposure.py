"""Pre-search and late disclosures in disposable, independently governed homes."""
from copy import deepcopy
import hashlib
import json
import subprocess
import unittest

import test_governance as gov
import test_optimization as opt
from test_recovery import backup, review


def workload(suffix):
    plan = deepcopy(opt.PLAN)
    for task in plan["tasks"]:
        task["input"]["text"] += " " + suffix
    return plan


class Exposure(unittest.TestCase):
    def setUp(self):
        self.s = opt.Search("test_promotion")
        self.addCleanup(self.s.doCleanups)
        self.s.setUp()
        self.g = self.s.g

    def register(self, suffix, actor=None):
        definitions = json.loads((gov.EX / "catalog/definitions.json").read_bytes())
        work = next(d for d in definitions if d["body"]["kind"] == "workload")
        work["body"]["tasks"] = workload(suffix)["tasks"]
        self.g.cli("catalog", "register", self.g.save(definitions), actor=actor)
        return work["id"]

    def check_disclosure(self, view, suffix):
        access = self.g.cli("governance", "audit", "--actor", "reader")["access"]
        inputs = [json.dumps(task["input"], sort_keys=True, separators=(",", ":")).encode()
                  for task in workload(suffix)["tasks"]]
        expected = {hashlib.sha256(value).hexdigest() for value in inputs}
        for entry in access:
            decision = entry["record"]["decision"]
            context = decision.get("context") or {}
            if context.get("view") != view or set(context["members"]) != expected:
                continue
            self.assertEqual(decision["actor"], "reader")
            self.assertTrue(decision["allowed"])
            self.assertIsNotNone(entry["transaction"])
            self.assertEqual(context["schema"], "material.view/1")
            self.assertEqual(context["disclosure"], "possibly_delivered")
            self.assertRegex(context["revision"], "^[0-9a-f]{64}$")
            self.assertNotIn("forgot my password", json.dumps(context))
            return self.g.guard / "access" / (entry["digest"] + ".json")
        self.fail(f"Missing {view} disclosure of {suffix} for reader")

    def import_run(self, suffix, summary=False):
        source = gov.Governance("test_evaluation_report_requires_current_evaluator_grant")
        self.addCleanup(source.doCleanups)
        source.setUp()
        run = source.cli("run", source.save(workload(suffix)), "--key", source.inputs[2])
        self.assertEqual(run["stage"], "agreed")
        recipient = self.g.cli("integrity")["installation"]
        package = source.root / "sealed"
        issued = source.cli("portable", "export", run["run"], package,
                            "--recipient", recipient, "--summary" if summary else "--include-protected")
        imported = self.g.cli("portable", "import", package, "--origin", source.guard,
                              "--sender", issued["sender"], "--expect", issued["manifest_sha"],
                              "--release", issued["release"])
        self.assertFalse(imported["authority"])
        return imported

    def compare(self):
        self.s.open()
        comp = self.s.freeze()
        val = self.s.score(self.s.trial("validate", comp, "validation"))
        self.assertTrue(val["accepted"])
        return comp, val["trial"]

    def promote(self, comp, val, suffix):
        conf = self.s.score(self.s.trial("confirm", comp, suffix))
        self.assertTrue(self.s.decide(comp, val, conf["trial"])["promoted"])

    def test_catalog_inspection_before_open_excludes_confirmation(self):
        name = self.register("pre-disclosed")
        self.g.actor("reader")
        grant = self.g.grant("reader", "catalog_read")
        view = self.g.cli("catalog", "inspect", name, actor="reader")
        self.assertIn("pre-disclosed", json.dumps(view))
        self.g.revoke(grant)
        comp, val = self.compare()
        self.s.trial("confirm", comp, "pre-disclosed", error="previously_exposed_material")
        proof = self.check_disclosure("catalog.inspect", "pre-disclosed")
        moved = proof.rename(self.g.root / "missing")
        self.s.trial("confirm", comp, "fresh", error="outcome_unknown")
        moved.rename(proof)
        self.promote(comp, val, "fresh")

    def test_represented_registration_is_prior_knowledge(self):
        self.g.actor("reader")
        self.g.grant("reader", "catalog_write")
        self.register("submitted", actor="reader")
        comp, _ = self.compare()
        self.s.trial("confirm", comp, "submitted", error="previously_exposed_material")
        self.check_disclosure("catalog.register", "submitted")

    def test_indirect_read_with_lost_reply_survives_restore_and_renaming(self):
        self.register("inspected")
        self.g.actor("reader")
        self.g.grant("reader", "catalog_read")
        # The recipient never acknowledges the dependency closure. The controller
        # must nevertheless treat the referenced workload as possibly visible.
        subprocess.run([*self.g.app, "--on-behalf-of", "reader", "catalog", "inspect", "example@1"],
                       env=self.g.env, stdout=subprocess.DEVNULL, check=True, timeout=45)
        cut = backup(self.g.cli, self.g.root / "snapshot")
        self.g.home.rename(self.g.root / "original")
        self.assertFalse(self.g.cli(*review(self.g.cli, cut))["dispatch"])
        self.s.open(independent=False)
        comp = self.s.freeze()
        mixed = workload("new")
        mixed["tasks"][0] = dict(workload("inspected")["tasks"][0], id="renamed")
        self.s.apply("trial", phase="validate", selection=comp, source="alias",
                     input=mixed, key={"renamed": "billing", "second": "billing"},
                     error="previously_exposed_material")
        self.check_disclosure("catalog.inspect", "inspected")
        self.s.score(self.s.trial("validate", comp, "fresh"))

    def test_resolved_and_direct_previews_exclude_equivalent_cases(self):
        self.register("resolved")
        self.g.actor("reader")
        self.g.grant("reader", "catalog_read")
        for doc in [gov.EX / "catalog/preview.json", self.g.save(workload("direct"))]:
            preview = self.g.cli("plan", doc, "--key", self.g.inputs[2], actor="reader")
            self.assertEqual(preview["tasks"], 2)
        comp, val = self.compare()
        for suffix in ["resolved", "direct"]:
            with self.subTest(suffix=suffix):
                self.s.trial("confirm", comp, suffix, error="previously_exposed_material")
                self.check_disclosure("plan", suffix)
        self.promote(comp, val, "fresh")

    def test_denied_catalog_inspection_does_not_disclose(self):
        name = self.register("private")
        self.g.actor("reader")
        self.g.cli("catalog", "inspect", name, actor="reader", error="grant_denied")
        comp, val = self.compare()
        self.promote(comp, val, "private")

    def test_direct_preview_requires_current_authority(self):
        self.g.actor("reader")
        self.g.cli("plan", *self.g.inputs, actor="reader", error="grant_denied")
        self.g.grant("reader", "catalog_read")
        self.s.open()
        self.g.cli("plan", *self.g.inputs, actor="reader", error="protected_search")

    def test_previously_executed_import_excludes_confirmation(self):
        self.import_run("imported")
        comp, val = self.compare()
        self.s.trial("confirm", comp, "imported", error="previously_exposed_material")
        self.promote(comp, val, "fresh")

    def test_import_after_scoring_blocks_promotion_but_preserves_rejection(self):
        comp, val = self.compare()
        conf = self.s.score(self.s.trial("confirm", comp, "late"))
        self.assertTrue(conf["accepted"])
        self.import_run("late")
        self.s.decide(comp, val, conf["trial"], error="previously_exposed_material")
        retained = self.s.decide(comp, val, conf["trial"], promote=False)
        self.assertFalse(retained["accepted"])
        self.assertFalse(retained["promoted"])
        self.assertEqual(retained["baseline"], self.s.root["baseline"])
        self.assertEqual(retained["confirmation_exposure"], "exposed")

    def test_unknown_import_can_never_certify_a_promotion(self):
        comp, val = self.compare()
        conf = self.s.score(self.s.trial("confirm", comp, "private"))
        self.import_run("unknown", summary=True)
        self.s.decide(comp, val, conf["trial"], error="independence_unknown")
        result = self.s.decide(comp, val, conf["trial"], promote=False)
        self.assertFalse(result["accepted"])
        self.assertEqual(result["confirmation_exposure"], "unknown")

    def test_opaque_membership_allows_only_declared_non_independent_validation(self):
        self.import_run("unknown", summary=True)
        comp, val = self.compare()
        self.s.trial("confirm", comp, "private", error="independence_unknown")
        self.s.decide(comp, val, promote=False)
        self.s.open(independent=False)
        comp = self.s.freeze()
        pair = self.s.score(self.s.trial("validate", comp, "separate"))
        self.assertTrue(self.s.decide(comp, pair["trial"])["promoted"])

    def test_nested_setting_and_export_cannot_disclose_pending_confirmation(self):
        s = self.s
        s.open()
        branch = s.apply("fork", reason="Probe a separate strategy")["search"]

        def offer(suffix, **kw):
            case = workload(suffix)["tasks"][1]["input"]
            return s.apply("offer", search=branch, strategy=dict(name="probe", revision=opt.REV,
                           settings={"examples": [case]}), **kw)

        receipt = offer("copied", command="8"*32)
        self.assertEqual(receipt, offer("copied", command="8"*32))
        s.apply("propose", search=branch, offer=receipt["event"], candidate="nearest",
                reason="Branch participant has seen the example")
        comp = s.freeze()
        val = s.score(s.trial("validate", comp, "validation"))
        s.trial("confirm", comp, "copied", error="previously_exposed_material")
        trial = s.trial("confirm", comp, "protected")
        offer("protected", error="reserved_material")
        conf = s.score(trial)
        for arm in (trial, trial["reference"]):
            dest = self.g.root / arm["experiment"]
            self.g.cli("export", arm["runs"][0], dest, "--include-protected", error="confirmation_pending")
            self.assertFalse(dest.exists())
        self.assertTrue(s.decide(comp, val["trial"], conf["trial"])["promoted"])
        offer("protected", error="reserved_material")

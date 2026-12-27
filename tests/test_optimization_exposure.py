"""Pre-search and late disclosures in disposable, independently governed homes."""
from copy import deepcopy
import hashlib
import json
import subprocess
import unittest

import test_governance as gov
import test_optimization as opt
from test_catalog import definition
from test_recovery import backup, review


def workload(suffix):
    plan = deepcopy(opt.PLAN)
    for task in plan["tasks"]:
        task["input"]["text"] += " " + suffix
    return plan


def model(suffix):
    case = workload(suffix)["tasks"][0]["input"]
    return definition("model@1", "model", artifact_sha="a"*64,
                      settings={"examples": [{"item": dict(reversed(case.items()))}]})


class Exposure(unittest.TestCase):
    def setUp(self):
        self.s = opt.Search("test_promotion")
        self.addCleanup(self.s.doCleanups)
        self.s.setUp()
        self.g = self.s.g
        self.source_scores = {}

    def register(self, suffix, actor=None):
        definitions = json.loads((gov.EX / "catalog/definitions.json").read_bytes())
        work = next(d for d in definitions if d["body"]["kind"] == "workload")
        work["body"]["tasks"] = workload(suffix)["tasks"]
        self.g.cli("catalog", "register", self.g.save(definitions), actor=actor)
        return work["id"]

    def check_disclosure(self, view, suffix, count=2):
        access = self.g.cli("governance", "audit", "--actor", "reader")["access"]
        inputs = [json.dumps(task["input"], sort_keys=True, separators=(",", ":")).encode()
                  for task in workload(suffix)["tasks"]]
        expected = {hashlib.sha256(value).hexdigest() for value in inputs[:count]}
        self.assertNotIn("forgot my password", json.dumps(access))
        self.assertNotIn("invoice copy", json.dumps(access))
        for entry in access:
            decision = entry["record"]["decision"]
            context = decision.get("context") or {}
            if context.get("view") != view or not expected.issubset(context["members"]):
                continue
            self.assertEqual(decision["actor"], "reader")
            self.assertGreater(decision["time"], 0)
            self.assertTrue(decision["allowed"])
            self.assertIsNotNone(entry["transaction"])
            self.assertEqual(context["schema"], "material.view/3")
            self.assertEqual(context["disclosure"], "possibly_delivered")
            self.assertRegex(context["revision"], "^[0-9a-f]{64}$")
            for member in context["members"]:
                self.assertRegex(member, "^[0-9a-f]{64}$")
            return self.g.guard / "access" / (entry["digest"] + ".json")
        self.fail(f"Missing {view} disclosure of {suffix} for reader")

    def import_run(self, suffix, summary=False, nested=False):
        source = gov.Governance("test_evaluation_report_requires_current_evaluator_grant")
        self.addCleanup(source.doCleanups)
        source.setUp()
        if nested:
            definitions = json.loads((gov.EX / "catalog/definitions.json").read_bytes())
            definitions[-1]["dependencies"] = ["model@1"]
            source.cli("catalog", "register", source.save([model(suffix), *definitions]))
            run = source.cli("run", gov.EX / "catalog/preview.json", "--key", source.inputs[2],
                             "--combination", "1", "--repetition", "1")
        else:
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
        # Only the aggregate is given to the strategy. Its source is the
        # original agreed run, identified by the local import receipt.
        self.source_scores[imported["receipt"]] = sum(v == "pass" for _, v in run["assessment"])
        return imported

    def use_import(self, imported, purpose="selection", **kw):
        return self.s.apply("result", purpose=purpose, source={"import": imported["receipt"]}, **kw)

    def compare(self, **policy):
        self.s.open(**policy)
        comp = self.s.freeze()
        val = self.s.score(self.s.trial("validate", comp, "validation"))
        self.assertTrue(val["accepted"])
        return comp, val["trial"]

    def promote(self, comp, val, suffix):
        reservation = self.s.trial("confirm", comp, suffix)
        self.assertEqual(reservation["confirmation_exposure"], "clear")
        conf = self.s.score(reservation)
        decision = self.s.decide(comp, val, conf["trial"])
        self.assertTrue(decision["promoted"])
        self.assertEqual(decision["confirmation_exposure"], "clear")
        return conf

    def ordinary(self, suffix):
        value = self.g.cli("run", self.g.save(workload(suffix)), "--key", self.g.inputs[2])
        self.assertEqual(value["stage"], "agreed")
        self.assertNotIn("confirmation_exposure", value)
        return value

    def test_unrelated_families_confirm_identical_tasks_and_ignore_unrelated_history(self):
        # Same database, method, Task inputs, strategy and source strings.
        # The two families have separate validation ceilings.
        comp, val = self.compare(reuse=1)
        self.promote(comp, val, "shared")
        first = self.s.search
        self.ordinary("shared")
        self.import_run("unrelated", summary=True)
        self.import_run("shared")
        comp, val = self.compare(reuse=1)
        self.assertNotEqual(first, self.s.search)
        self.promote(comp, val, "shared")

    def choose_from_score(self, score):
        s = self.s
        offer = s.apply("offer", strategy=dict(name="probe", revision=opt.REV, settings={"passes": score}))
        self.assertNotIn("forgot my password", json.dumps(offer["input"]))
        candidate = "nearest" if offer["input"]["strategy"]["settings"]["passes"] == 2 else "common"
        reply = s.apply("propose", offer=offer["event"], candidate=candidate, reason="Reuse prior score")
        s.score(s.trial("explore", reply["proposal"], "new exploration"))
        return s.apply("freeze", candidate=candidate, expected=s.root["baseline"],
                       reason="Check the selected configuration")["comparison"]

    def test_aggregate_score_guiding_selection_and_isolated_reporting(self):
        s = self.s
        comp, val = self.compare()
        original = self.promote(comp, val, "shared")
        source = {"trial": original["trial"]}
        score = original["scores"][0]["metrics"]["passes"]
        self.assertEqual(score, 2)
        comp, val = self.compare()
        report = s.apply("result", purpose="reporting", source=source)
        self.assertEqual(report["disclosure"], "reporting_only")
        self.promote(comp, val, "shared")

        s.open()
        args = dict(purpose="selection", source=source, command="6"*32)
        linked = s.apply("result", **args)
        self.assertEqual(s.apply("result", **args), linked)
        self.assertEqual(linked["recipient"], s.search)
        self.assertEqual(linked["disclosure"], "possibly_delivered")
        self.assertTrue(linked["complete"])
        self.assertNotIn("forgot my password", json.dumps(linked))
        self.assertNotIn("scores", linked)
        # A later reporting-only use cannot erase the selection link.
        s.apply("result", purpose="reporting", source=source)
        comp = self.choose_from_score(score)
        val = s.score(s.trial("validate", comp, "other"))["trial"]
        before = self.g.cli("experiment", "search", s.search)
        s.trial("confirm", comp, "shared", error="previously_exposed_material")
        self.assertEqual(self.g.cli("experiment", "search", s.search), before)
        self.ordinary("shared")
        s.decide(comp, val, error="acceptance_failed")
        self.promote(comp, val, "never used")

    def test_fork_retry_and_restoration_keep_family_history(self):
        s = self.s
        comp, val = self.compare()
        conf = s.score(s.trial("confirm", comp, "confirmed"))
        s.decide(comp, val, conf["trial"], promote=False)
        branch = s.apply("fork", reason="Revisit after restoration")["search"]
        s.search = branch
        comp = s.freeze()
        val = s.score(s.trial("validate", comp, "second validation"))["trial"]
        args = backup(self.g.cli, self.g.root / "snapshot")
        self.g.home.rename(self.g.root / "prior")
        self.assertFalse(self.g.cli(*review(self.g.cli, args))["dispatch"])
        before = self.g.cli("experiment", "search", branch)
        for suffix in ("explore", "validation", "confirmed", "second validation"):
            for attempt in range(2):
                with self.subTest(suffix=suffix, attempt=attempt):
                    s.trial("confirm", comp, suffix, error="previously_exposed_material")
        self.assertEqual(self.g.cli("experiment", "search", branch), before)
        self.promote(comp, val, "permitted")

    def test_selector_disclosure_after_reservation_and_reporter_isolation(self):
        self.g.cli("catalog", "register", self.g.save(model("late")))
        for actor in ("reader", "reporter"):
            self.g.actor(actor)
            self.g.grant(actor, "catalog_read")
        self.g.cli("catalog", "inspect", "model@1", actor="reporter")
        comp, val = self.compare(selectors=["reader"])
        reserved = self.s.trial("confirm", comp, "late")
        self.assertEqual(reserved["confirmation_exposure"], "clear")
        conf = self.s.score(reserved)
        self.g.cli("catalog", "inspect", "model@1", actor="reader")
        self.check_disclosure("catalog.inspect", "late", count=1)
        self.s.decide(comp, val, conf["trial"], error="previously_exposed_material")
        retained = self.s.decide(comp, val, conf["trial"], promote=False)
        self.assertEqual(retained["confirmation_exposure"], "exposed")
        self.ordinary("late")

    def test_import_score_link_inherited_by_fork_and_preserved_on_restore(self):
        imported = self.import_run("score")
        self.s.open()
        link = self.use_import(imported, command="7"*32)
        self.assertEqual(link["source_revision"], imported["manifest_sha"])
        self.assertNotIn("forgot my password", json.dumps(link))
        self.s.search = self.s.apply("fork", reason="Use only the score")["search"]
        comp = self.choose_from_score(self.source_scores[imported["receipt"]])
        val = self.s.score(self.s.trial("validate", comp, "valid"))["trial"]
        args = backup(self.g.cli, self.g.root / "score-snapshot")
        self.g.home.rename(self.g.root / "prior")
        self.assertFalse(self.g.cli(*review(self.g.cli, args))["dispatch"])
        self.assertEqual(self.g.cli("command", "get", "7"*32)["references"], link)
        self.s.trial("confirm", comp, "score", error="previously_exposed_material")
        self.ordinary("score")
        self.promote(comp, val, "other")

    def test_unknown_source_blocks_confirmation_but_allows_ordinary_evaluation(self):
        self.s.apply("open", policy=opt.policy(selectors=["absent"]), error="invalid_selector")
        self.g.actor("reader")
        comp, val = self.compare(selectors=["reader"])
        args = dict(source={"untraced": "9"*64}, purpose="selection")
        self.s.apply("result", **args, actor="reader", error="role_denied")
        link = self.s.apply("result", **args)
        self.assertFalse(link["complete"])
        self.s.trial("confirm", comp, "gap", error="independence_unknown")
        self.s.decide(comp, val, error="acceptance_failed")
        self.g.cli("run", self.g.save(workload("gap")), "--key", self.g.inputs[2],
                   actor="reader", error="grant_denied")
        self.ordinary("gap")

    def test_reporting_source_subsequently_guides_selection(self):
        run = self.ordinary("bridge")
        self.g.actor("reader")
        self.g.grant("reader", "read", run["run"])
        self.g.cli("report", run["run"], actor="reader")
        audit = self.g.cli("governance", "audit", "--actor", "reader")["access"]
        receipt = next(row["digest"] for row in audit
                       if (row["record"]["decision"].get("context") or {}).get("view") == "report")
        comp, val = self.compare()
        self.s.apply("result", purpose="reporting", source={"run": run["run"]})
        conf = self.s.score(self.s.trial("confirm", comp, "bridge"))
        self.s.apply("result", purpose="selection", source={"view": receipt})
        self.s.decide(comp, val, conf["trial"], error="previously_exposed_material")
        self.s.decide(comp, val, conf["trial"], promote=False)
        comp, _ = self.compare()
        self.s.apply("result", purpose="selection", source={"run": run["run"]})
        self.s.trial("confirm", comp, "bridge", error="previously_exposed_material")

    def test_ordinary_selector_submission_and_authorized_result_access_are_separate(self):
        self.g.actor("reader")
        self.g.grant("reader", "start")
        comp, _ = self.compare(selectors=["reader"])
        started = self.g.cli("experiment", "start", self.g.save(workload("submitted")),
                             "--key", self.g.inputs[2], actor="reader")["references"]
        self.g.cli("experiment", "show", started["experiment"], actor="reader", error="grant_denied")
        self.s.trial("confirm", comp, "submitted", error="previously_exposed_material")
        self.check_disclosure("start.input", "submitted")

    def test_unrelated_family_cannot_claim_permission_from_selector_declaration(self):
        self.g.actor("reader")
        comp, val = self.compare(selectors=["reader"])
        reserved = self.s.trial("confirm", comp, "concurrent")
        self.g.cli("experiment", "show", reserved["experiment"], actor="reader", error="protected_search")
        first, root = self.s.search, self.s.root
        other_comp, other_val = self.compare()
        self.promote(other_comp, other_val, "concurrent")
        self.s.search, self.s.root = first, root
        scored = self.s.score(reserved)
        result = self.s.decide(comp, val, scored["trial"])
        self.assertTrue(result["promoted"])
        self.assertEqual(result["confirmation_exposure"], "clear")

    def test_nested_model_inspection_before_reservation(self):
        self.g.cli("catalog", "register", self.g.save(model("nested")))
        self.g.actor("reader")
        self.g.grant("reader", "catalog_read")
        view = self.g.cli("catalog", "inspect", "model@1", actor="reader")
        self.assertIn("forgot my password nested", json.dumps(view))
        comp, val = self.compare(selectors=["reader"])
        before = self.g.cli("experiment", "search", self.s.search)
        self.s.trial("confirm", comp, "nested", command="a"*32, error="previously_exposed_material")
        self.g.cli("command", "get", "a"*32, error="receipt_missing")
        self.assertEqual(self.framed_confirmation(comp, "nested")["code"], "previously_exposed_material")
        self.assertEqual(self.g.cli("experiment", "search", self.s.search), before)
        self.check_disclosure("catalog.inspect", "nested", count=1)
        self.promote(comp, val, "nested extra")

    def framed_confirmation(self, comp, suffix):
        change = dict(schema="search.trial/1", search=self.s.search, phase="confirm",
                      selection=comp, source="corpus", input=workload(suffix), key=opt.KEY)
        return self.g.submit(dict(command_id="b"*32,
                                  request=dict(schema="optimization.apply/1", change=change)))

    def test_private_model_preparation_and_denied_view_are_clear(self):
        self.g.cli("catalog", "register", self.g.save(model("private")))
        self.g.cli("catalog", "inspect", "model@1")
        self.g.actor("reader")
        self.g.cli("catalog", "inspect", "model@1", actor="reader", error="grant_denied")
        self.g.grant("reader", "catalog_read")
        self.g.cli("catalog", "list", actor="reader")
        comp, val = self.compare(selectors=["reader"])
        self.promote(comp, val, "private")

    def test_nested_model_import_after_reservation(self):
        comp, val = self.compare()
        reservation = self.s.trial("confirm", comp, "late-model")
        self.assertEqual(reservation["confirmation_exposure"], "clear")
        conf = self.s.score(reservation)
        self.use_import(self.import_run("late-model", nested=True))
        # A separate gap must not hide a known match.
        self.use_import(self.import_run("other", summary=True))
        before = self.g.cli("experiment", "search", self.s.search)
        self.s.decide(comp, val, conf["trial"], error="previously_exposed_material")
        self.assertEqual(self.g.cli("experiment", "search", self.s.search), before)
        retained = self.s.decide(comp, val, conf["trial"], promote=False)
        self.assertEqual(retained["confirmation_exposure"], "exposed")
        self.assertEqual(retained["baseline"], self.s.root["baseline"])

    def test_catalog_inspection_before_open_excludes_confirmation(self):
        name = self.register("pre-disclosed")
        self.g.actor("reader")
        grant = self.g.grant("reader", "catalog_read")
        view = self.g.cli("catalog", "inspect", name, actor="reader")
        self.assertIn("pre-disclosed", json.dumps(view))
        self.g.revoke(grant)
        comp, val = self.compare(selectors=["reader"])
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
        self.g.cli("catalog", "register", self.g.save(model("submitted-model")), actor="reader")
        self.g.cli("catalog", "register", self.g.save(model("conflict")), actor="reader",
                   error="immutable revision conflict")
        comp, _ = self.compare(selectors=["reader"])
        self.s.trial("confirm", comp, "submitted", error="previously_exposed_material")
        self.s.trial("confirm", comp, "submitted-model", error="previously_exposed_material")
        self.s.trial("confirm", comp, "conflict", error="previously_exposed_material")
        self.check_disclosure("catalog.register", "submitted")
        self.check_disclosure("catalog.register", "submitted-model", count=1)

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
        comp, _ = self.compare(selectors=["reader"])
        mixed = workload("new")
        mixed["tasks"][0] = dict(workload("inspected")["tasks"][0], id="renamed")
        self.s.apply("trial", phase="confirm", selection=comp, source="alias",
                     input=mixed, key={"renamed": "billing", "second": "billing"},
                     error="previously_exposed_material")
        self.check_disclosure("catalog.inspect", "inspected")
        self.s.score(self.s.trial("confirm", comp, "fresh"))

    def test_resolved_and_direct_previews_exclude_equivalent_cases(self):
        self.register("resolved")
        self.g.actor("reader")
        self.g.grant("reader", "catalog_read")
        for doc in [gov.EX / "catalog/preview.json", self.g.save(workload("direct"))]:
            preview = self.g.cli("plan", doc, "--key", self.g.inputs[2], actor="reader")
            self.assertEqual(preview["tasks"], 2)
        comp, val = self.compare(selectors=["reader"])
        for suffix in ["resolved", "direct"]:
            with self.subTest(suffix=suffix):
                self.s.trial("confirm", comp, suffix, error="previously_exposed_material")
                self.check_disclosure("plan", suffix)
        self.promote(comp, val, "fresh")

    def test_denied_catalog_inspection_does_not_disclose(self):
        name = self.register("private")
        self.g.actor("reader")
        self.g.cli("catalog", "inspect", name, actor="reader", error="grant_denied")
        comp, val = self.compare(selectors=["reader"])
        self.promote(comp, val, "private")

    def test_direct_preview_requires_current_authority(self):
        self.g.actor("reader")
        self.g.cli("plan", *self.g.inputs, actor="reader", error="grant_denied")
        self.g.grant("reader", "catalog_read")
        self.s.open(selectors=["reader"])
        self.g.cli("plan", *self.g.inputs, actor="reader")
        self.g.policy("catalog_read", "deny", actor="reader")
        self.g.cli("plan", *self.g.inputs, actor="reader", error="policy_denied")

    def test_previously_executed_import_excludes_confirmation(self):
        imported = self.import_run("imported")
        comp, val = self.compare()
        self.use_import(imported)
        path = self.g.home / "imports" / imported["namespace"]
        missing = path.rename(self.g.root / "missing")
        self.s.trial("confirm", comp, "fresh", error="independence_unknown")
        # The search still names the receipt even when both copies are missing.
        proof = self.g.guard / "access" / (imported["receipt"] + ".json")
        moved = proof.rename(self.g.root / "unavailable")
        self.s.trial("confirm", comp, "fresh", error="independence_unknown")
        moved.rename(proof)
        missing.rename(path)
        inventory = self.g.guard / "forward" / ("import-" + imported["namespace"])
        saved = inventory.rename(self.g.root / "held")
        self.s.trial("confirm", comp, "fresh", error="independence_unknown")
        self.s.trial("confirm", comp, "imported", error="previously_exposed_material")
        saved.rename(inventory)
        self.s.trial("confirm", comp, "imported", error="previously_exposed_material")
        self.promote(comp, val, "fresh")

    def test_executed_json_output_and_represented_evidence(self):
        # The input contains only a string. The sealed label is a JSON
        # document containing the exact object under another field.
        plan = workload("ordinary")
        case = workload("output")["tasks"][0]["input"]
        for example in plan["config"]["examples"]:
            example["label"] = json.dumps({"generated": [case]})
        run = self.g.cli("run", self.g.save(plan), "--key", self.g.inputs[2])
        self.g.actor("reader")
        self.g.grant("reader", "read", run["run"])
        report = self.g.cli("report", run["run"], actor="reader")
        audit = self.g.cli("governance", "audit", "--actor", "reader")["access"]
        delivered = [entry for entry in audit
                     if (entry["record"]["decision"].get("context") or {}).get("view") == "report"]
        self.assertEqual(len(delivered), 1)
        self.assertIsNotNone(delivered[0]["transaction"])
        context = delivered[0]["record"]["decision"]["context"]
        data = json.dumps(report["view"]["data"], sort_keys=True, separators=(",", ":")).encode()
        self.assertIn(hashlib.sha256(data).hexdigest(), context["members"])
        self.assertNotIn("forgot my password", json.dumps(audit))
        comp, _ = self.compare(selectors=["reader"])
        self.s.trial("confirm", comp, "ordinary", error="previously_exposed_material")
        self.g.grant("reader", "export", run["run"])
        self.g.cli("export", run["run"], self.g.root / "output", "--include-protected", actor="reader")
        self.s.trial("confirm", comp, "output", error="previously_exposed_material")

    def test_completed_decision_is_not_reinterpreted(self):
        self.g.actor("reader")
        self.g.grant("reader", "catalog_read")
        self.g.cli("catalog", "register", self.g.save(model("then-private")))
        comp, val = self.compare(selectors=["reader"])
        conf = self.s.score(self.s.trial("confirm", comp, "then-private"))
        args = (comp, val, conf["trial"])
        decision = self.s.decide(*args, command="d"*32)
        self.assertTrue(decision["promoted"])
        self.assertEqual(decision["confirmation_exposure"], "clear")
        before = self.g.cli("experiment", "search", self.s.search)
        self.g.cli("catalog", "inspect", "model@1", actor="reader")
        self.check_disclosure("catalog.inspect", "then-private", count=1)
        self.import_run("then-private", nested=True)
        self.assertEqual(self.s.decide(*args, command="d"*32), decision)
        self.assertEqual(self.g.cli("command", "get", "d"*32)["references"], decision)
        self.assertEqual(self.g.cli("experiment", "search", self.s.search), before)

    def test_import_after_scoring_blocks_promotion_but_preserves_rejection(self):
        comp, val = self.compare()
        conf = self.s.score(self.s.trial("confirm", comp, "late"))
        self.assertTrue(conf["accepted"])
        self.use_import(self.import_run("late"))
        self.s.decide(comp, val, conf["trial"], error="previously_exposed_material")
        retained = self.s.decide(comp, val, conf["trial"], promote=False)
        self.assertFalse(retained["accepted"])
        self.assertFalse(retained["promoted"])
        self.assertEqual(retained["baseline"], self.s.root["baseline"])
        self.assertEqual(retained["confirmation_exposure"], "exposed")

    def test_unknown_import_can_never_certify_a_promotion(self):
        comp, val = self.compare()
        reservation = self.s.trial("confirm", comp, "private")
        self.assertEqual(reservation["confirmation_exposure"], "clear")
        conf = self.s.score(reservation)
        self.use_import(self.import_run("unknown", summary=True))
        self.s.decide(comp, val, conf["trial"], error="independence_unknown")
        result = self.s.decide(comp, val, conf["trial"], promote=False)
        self.assertFalse(result["accepted"])
        self.assertEqual(result["baseline"], self.s.root["baseline"])
        self.assertEqual(result["confirmation_exposure"], "unknown")

    def test_opaque_membership_allows_only_declared_non_independent_validation(self):
        imported = self.import_run("unknown", summary=True)
        comp, val = self.compare()
        self.use_import(imported)
        self.s.trial("confirm", comp, "private", error="independence_unknown")
        self.assertEqual(self.framed_confirmation(comp, "private")["code"], "independence_unknown")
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


class HistoricalExposure(unittest.TestCase):
    def test_unverifiable_confirmation_preserves_original_decision(self):
        import os
        from pathlib import Path
        from unittest.mock import patch

        from test_replay import database

        name = "ISOBENCH_PRE_EI01"
        if name not in os.environ:
            self.skipTest("supply pinned material.view/1 controller via " + name)
        fixture = Exposure("test_nested_model_inspection_before_reservation")
        self.addCleanup(fixture.doCleanups)
        with patch.object(gov, "BIN", Path(os.environ[name])):
            fixture.setUp()
        s, g = fixture.s, fixture.g
        g.cli("catalog", "register", g.save(model("nested")))
        g.actor("reader")
        g.grant("reader", "catalog_read")
        g.cli("catalog", "inspect", "model@1", actor="reader")
        comp, val = fixture.compare()
        conf = s.score(s.trial("confirm", comp, "nested"))
        decision = s.decide(comp, val, conf["trial"], command="d"*32)
        self.assertTrue(decision["promoted"])
        self.assertEqual(decision["confirmation_exposure"], "clear")

        show = ("experiment", "search", s.search)
        command = ("command", "get", "d"*32)
        history, receipt = g.cli(*show), g.cli(*command)
        checkpoint = g.cli("integrity")
        db = g.home / "controller.sqlite"
        rows = database(db)
        g.app[0] = gov.BIN
        current = g.cli(*show)
        event = next(e for e in current["events"] if e["id"] == decision["decision"])
        self.assertEqual(event.pop("historical_independence"), "unknown")
        self.assertEqual(current, history)
        self.assertEqual(g.cli(*command), receipt)
        self.assertEqual(g.cli("integrity"), checkpoint)
        self.assertEqual(database(db), rows)
        s.apply("open", policy=opt.policy(), error="independence_unknown")

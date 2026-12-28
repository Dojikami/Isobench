"""Result availability and automatic advancement in synthetic, governed homes."""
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
    question = workload(suffix)["tasks"][0]["input"]
    return definition("model@1", "model", artifact_sha="a"*64,
                      settings={"examples": [{"item": dict(reversed(question.items()))}]})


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

    def check_disclosure(self, view, *suffixes):
        access = self.g.cli("governance", "audit", "--actor", "reader")["access"]
        inputs = [json.dumps(task["input"], sort_keys=True, separators=(",", ":")).encode()
                  for suffix in suffixes for task in workload(suffix)["tasks"]]
        expected = {hashlib.sha256(value).hexdigest() for value in inputs}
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
            self.assertEqual(context["schema"], "material.view/6")
            self.assertEqual(set(context["members"]), expected)
            self.assertEqual(context["disclosure"], "possibly_delivered")
            self.assertRegex(context["revision"], "^[0-9a-f]{64}$")
            for member in context["members"]:
                self.assertRegex(member, "^[0-9a-f]{64}$")
            return self.g.guard / "access" / (entry["digest"] + ".json")
        self.fail(f"Missing {view} disclosure of {suffixes} for reader")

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

    def readable_experiment(self, suffix):
        g = self.g
        refs = g.cli("experiment", "start", g.save(workload(suffix)), "--key", g.inputs[2])["references"]
        g.grant("reader", "read", refs["experiment"])
        return refs["experiment"]

    def work_measurement(self, suffix):
        from test_measurement import work

        g = self.g
        exp = self.readable_experiment(suffix)
        g.cli("experiment", "resume", exp)
        g.cli("experiment", "measure", exp, g.save(dict(schema="metric/1", metric=work())))
        compute = dict(schema="compute/1", name="credit", revision=1)
        cut = g.cli("experiment", "measure", exp, g.save(compute))["references"]["measurement"]
        return exp, cut

    def collection(self, suffix):
        g = self.g
        exp = self.readable_experiment(suffix)
        g.grant("meter", "collect", exp)
        g.grant("meter", "read", exp)
        profile = dict(schema="collection/1", maximum=100000, reserve=1024)
        source = dict(id="sensor", collector="meter", priority="essential", clock="ticks",
                      accuracy_ns="1", resource="board", kinds={"reading": None})
        for change in (profile, dict(schema="source/1", registration=source)):
            g.cli("experiment", "measure", exp, g.save(change))
        return exp

    def observe(self, exp):
        event = dict(schema="observation/1", source="sensor", seq="2", event="reading",
                     clock="ticks", t_ns="1", resource="board")
        self.g.cli("experiment", "ingest", exp, "sensor", self.g.save(event), actor="meter")

    def test_measurement_inventory_and_empty_detail_stay_clear(self):
        g = self.g
        g.actor("reader")
        g.actor("meter")
        exp = self.collection("inventory")
        args = ("experiment", "measurements", exp)
        empty = g.cli(*args, "--detail", actor="reader")
        self.assertIsNone(empty["sources"][0]["previous"])
        self.assertEqual(empty["sources"][0]["coverage"]["high"], "0")
        inventory = g.cli(*args, actor="reader")
        self.assertEqual(set(inventory["collection"]), {"experiment", "maximum", "reserve"})
        self.assertEqual(set(inventory["sources"][0]), {"id", "collector", "registration"})
        self.observe(exp)
        self.assertEqual(g.cli(*args, actor="reader"), inventory)
        comp, val = self.compare(selectors=["reader"])
        self.promote(comp, val, "inventory")

    def test_collection_detail_before_measurement_blocks_reservation_and_late_promotion(self):
        g = self.g
        g.actor("reader")
        g.actor("meter")
        early = self.collection("coverage")
        self.observe(early)
        detail = g.cli("experiment", "measurements", early, "--detail", actor="reader")
        self.assertEqual(detail["measurements"], [])
        source, = detail["sources"]
        self.assertEqual(source["coverage"]["missing"], [["1", "1"]])
        self.assertEqual(source["batches"], 1)
        self.assertGreater(source["retained_bytes"], 0)
        self.assertEqual(source["retained_bytes"], detail["collection"]["used"])
        self.assertGreaterEqual(source["prepare_us"], 0)
        self.check_disclosure("experiment.measurements", "coverage")

        late = self.collection("loss")
        gap = dict(schema="gap/1", source="sensor", first="1", last="1", reason="lost")
        g.cli("experiment", "measure", late, g.save(gap), actor="meter")
        inventory = g.cli("experiment", "measurements", late, actor="reader")
        self.assertNotIn("blocked", inventory["collection"])
        comp, val = self.compare(selectors=["reader"])
        self.s.trial("confirm", comp, "coverage", error="previously_exposed_material")
        reserved = self.s.trial("confirm", comp, "loss")
        self.assertEqual(reserved["confirmation_exposure"], "clear")
        conf = self.s.score(reserved)
        detail = g.cli("experiment", "measurements", late, "--detail", actor="reader")
        self.assertEqual(detail["collection"]["used"], 0)
        self.assertEqual(detail["collection"]["blocked"], "essential_loss")
        self.check_disclosure("experiment.measurements", "loss")
        self.s.decide(comp, val, conf["trial"], error="previously_exposed_material")

    def test_analysis_and_impact_include_peer_tasks(self):
        from test_analysis import specification

        g = self.g
        g.actor("reader", "evaluator")
        left, first = self.work_measurement("left")
        right, second = self.work_measurement("peer")
        doc = specification(first, value="count", tolerance="0",
                            comparison=dict(experiment=right, measurement=second))
        key = g.cli("experiment", "analyze", left, g.save(doc))["references"]["analysis"]
        for exp in (left, right):
            g.grant("reader", "analyze", exp)
            g.grant("reader", "evaluate", exp)
        # The summary reveals both cohorts' outcomes without giving the selector the peer ID.
        summary = g.cli("experiment", "analysis", left, key, actor="reader")
        self.assertNotIn(right, json.dumps(summary))
        self.assertEqual([v["outcomes"] for v in summary["finding"]["cohorts"]], [{"pass": 2}] * 2)
        self.check_disclosure("experiment.analysis", "left", "peer")
        comp, val = self.compare(selectors=["reader"])
        for suffix in ("left", "peer"):
            self.s.trial("confirm", comp, suffix, error="previously_exposed_material")
        impact = g.cli("experiment", "impact", right, "measurement", second, actor="reader")
        self.assertEqual(impact["analyses"][0]["analysis"], key)
        self.check_disclosure("experiment.impact", "left", "peer")
        self.promote(comp, val, "unrelated")

    def test_measurement_and_evaluation_report_require_authorized_delivery(self):
        g = self.g
        g.actor("reader", "evaluator")
        exp, cut = self.work_measurement("measured")
        g.cli("experiment", "measurement", exp, cut, actor="reader", error="grant_denied")
        g.grant("reader", "evaluate", exp)
        result = g.cli("experiment", "measurement", exp, cut, actor="reader")
        self.assertEqual(result["output"]["groups"][0]["count"], "2")
        self.check_disclosure("experiment.measurement", "measured")
        for suffix in ("denied", "reported"):
            exp = self.readable_experiment(suffix)
            g.cli("experiment", "resume", exp)
            evaluation, = g.cli("experiment", "show", exp)["evaluations"]
            args = ("experiment", "evaluation-report", exp, evaluation["id"])
            if suffix == "denied":
                g.cli(*args, actor="reader", error="grant_denied")
            else:
                g.grant("reader", "evaluate", exp)
                self.assertEqual(len(g.cli(*args, actor="reader")["judgments"]), 2)
                self.check_disclosure("experiment.evaluation-report", suffix)
        comp, val = self.compare(selectors=["reader"])
        for suffix in ("measured", "reported"):
            self.s.trial("confirm", comp, suffix, error="previously_exposed_material")
        self.promote(comp, val, "denied")

    def test_resident_obligations_disclosure_survives_shutdown(self):
        from test_runtime import Resident

        g = self.g
        g.actor("reader")
        exp = self.readable_experiment("resident")
        proc = subprocess.Popen([*g.app[:3], "serve"], env=g.env,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.addCleanup(Resident.retire, proc)
        self.assertTrue(json.loads(proc.stdout.readline())["ready"])
        g.app.insert(1, "--connect")
        args = ("experiment", "obligations", exp)
        self.assertEqual(g.cli(*args, actor="reader")["publications"], [])
        comp, val = self.compare(selectors=["reader"])
        reserved = self.s.trial("confirm", comp, "resident")
        self.assertEqual(reserved["confirmation_exposure"], "clear")
        conf = self.s.score(reserved)
        g.cli("experiment", "resume", exp)
        self.assertEqual(g.cli(*args, actor="reader")["publications"][0]["state"], "verified")
        self.assertTrue(g.cli("shutdown")["shutdown"])
        self.assertEqual(proc.wait(10), 0)
        g.app.remove("--connect")
        self.check_disclosure("experiment.obligations", "resident")
        self.s.decide(comp, val, conf["trial"], error="previously_exposed_material")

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

    def test_aggregate_with_two_sources_excludes_both_populations(self):
        local = self.ordinary("local")
        imported = self.import_run("elsewhere")
        self.s.open()
        # Record each contributor. Only the combined number reaches the strategy.
        self.s.apply("result", purpose="selection", source={"run": local["run"]})
        self.use_import(imported)
        passes = sum(v == "pass" for _, v in local["assessment"])
        score = (passes + self.source_scores[imported["receipt"]]) // 2
        self.assertEqual(score, 2)
        comp = self.choose_from_score(score)
        val = self.s.score(self.s.trial("validate", comp, "other"))
        for suffix in ("local", "elsewhere"):
            self.s.trial("confirm", comp, suffix, error="previously_exposed_material")
        self.promote(comp, val["trial"], "disjoint")

    def retry(self, feedback):
        s = self.s
        offer = s.offer()
        self.assertEqual([row["phase"] for row in offer["input"]["feedback"]],
                         ["explore"] + ([] if feedback == "none" else ["validate"]))
        proposal = s.apply("propose", offer=offer["event"], candidate="nearest", reason="Repeat")
        s.score(s.trial("explore", proposal["proposal"], "explore"))
        comp = s.apply("freeze", candidate="nearest", expected=s.root["baseline"],
                       reason="Repeat after fresh exploration")["comparison"]
        val = s.score(s.trial("validate", comp, "second validation"))
        return comp, val["trial"]

    def test_private_confirmation_reused_in_the_same_search(self):
        s = self.s
        comp, val = self.compare(reuse=2, feedback="none")
        first = s.trial("confirm", comp, "shared")
        self.assertEqual(first["confirmation_exposure"], "clear")
        conf = s.score(first)
        self.assertTrue(conf["accepted"])
        retained = s.decide(comp, val, conf["trial"], promote=False)
        self.assertEqual(retained["confirmation_exposure"], "clear")
        self.assertFalse(retained["promoted"])
        previous = s.search
        comp, val = self.retry("none")
        self.assertEqual(previous, s.search)
        self.promote(comp, val, "shared")
        self.assertEqual(self.g.cli("experiment", "search", previous)["remaining"]["validations"], 0)

    def test_reuse_limit_survives_a_blinded_confirmation(self):
        s = self.s
        comp, val = self.compare(reuse=1)
        conf = s.score(s.trial("confirm", comp, "held"))
        s.decide(comp, val, conf["trial"], promote=False)
        comp, val = self.retry("none")
        s.trial("confirm", comp, "held", error="material_limit")
        self.promote(comp, val, "permitted")

    def test_validation_screens_the_current_candidate_without_feedback(self):
        comp, val = self.compare(feedback="none", reuse=2)
        before = self.g.cli("experiment", "search", self.s.search)
        self.s.trial("confirm", comp, "validation", error="previously_exposed_material")
        self.assertEqual(self.g.cli("experiment", "search", self.s.search), before)
        self.promote(comp, val, "private")

    def test_failed_validation_screens_other_candidates_after_restore(self):
        s = self.s
        space = opt.policy()["space"]
        space["alternate"] = deepcopy(opt.PLAN["config"])
        space["alternate"]["examples"][1]["text"] = "invoice copy"
        s.open(space=space, feedback="none", reuse=3)
        comp = s.freeze()
        pair = s.apply("trial", phase="validate", selection=comp, source="sample",
                       input=workload("screen"), key=opt.KEY | {"second": "access"})
        failed = s.score(pair)
        self.assertFalse(failed["accepted"])
        s.decide(comp, failed["trial"], promote=False)
        s.search = s.apply("fork", reason="Try a different candidate")["search"]
        offer = s.offer()
        self.assertEqual(offer["input"]["feedback"], [])
        proposal = s.apply("propose", offer=offer["event"], candidate="alternate", reason="New candidate")
        s.score(s.trial("explore", proposal["proposal"], "new exploration"))
        comp = s.apply("freeze", candidate="alternate", expected=s.root["baseline"],
                       reason="Compare the alternate")["comparison"]
        val = s.score(s.trial("validate", comp, "different"))
        self.assertTrue(val["accepted"])
        args = backup(self.g.cli, self.g.root / "snapshot")
        self.g.home.rename(self.g.root / "prior")
        self.assertFalse(self.g.cli(*review(self.g.cli, args))["dispatch"])
        for _ in range(2):
            s.trial("confirm", comp, "screen", error="previously_exposed_material")
        self.promote(comp, val["trial"], "fresh")

    def test_private_advancement_in_an_unrelated_family_stays_clear(self):
        comp, val = self.compare(feedback="none", reuse=2)
        self.s.decide(comp, val, promote=False)
        first = self.s.search
        self.s.open(feedback="none", reuse=2)
        self.assertNotEqual(first, self.s.search)
        comp = self.s.freeze()
        val = self.s.score(self.s.trial("validate", comp, "different"))
        self.promote(comp, val["trial"], "validation")

    def test_earlier_validation_excluded_with_or_without_feedback(self):
        for mode in ("none", "verdict", "aggregate"):
            with self.subTest(feedback=mode):
                s = self.s
                comp, val = self.compare(feedback=mode)
                s.decide(comp, val, promote=False)
                comp, val = self.retry(mode)
                s.trial("confirm", comp, "validation", error="previously_exposed_material")
                self.promote(comp, val, "other")

    def test_reversal_before_next_offer_reveals_confirmation(self):
        s = self.s
        comp, val = self.compare(feedback="none", reuse=2)
        conf = s.score(s.trial("confirm", comp, "reversed"))
        win = s.decide(comp, val, conf["trial"])
        initial = s.root["baseline"]
        restored = s.apply("reverse", expected=win["baseline"], restore=initial,
                           reason="Restore before any offer")
        s.root["baseline"] = restored["baseline"]
        offer = s.offer()
        self.assertEqual(offer["input"]["baseline"], "common")
        self.assertNotEqual(offer["input"]["revision"], initial)
        self.assertNotIn(conf["event"], json.dumps(offer["input"]))
        reply = s.apply("propose", offer=offer["event"], candidate="nearest", reason="New evidence")
        s.score(s.trial("explore", reply["proposal"], "explore"))
        comp = s.apply("freeze", candidate="nearest", expected=restored["baseline"],
                       reason="Compare again")["comparison"]
        val = s.score(s.trial("validate", comp, "other"))
        s.trial("confirm", comp, "reversed", error="previously_exposed_material")
        self.promote(comp, val["trial"], "fresh")

    def test_observable_promotion_discloses_both_pairs(self):
        s = self.s
        comp, val = self.compare(feedback="none")
        conf = self.promote(comp, val, "promoted")
        # The strategy receives the promoted baseline, without any pair scores.
        offer = s.offer()
        self.assertEqual(offer["input"]["baseline"], "nearest")
        self.assertEqual([f["phase"] for f in offer["input"]["feedback"]], ["explore"])
        self.assertNotIn(conf["event"], json.dumps(offer["input"]))
        # Return to the original configuration for a new comparison.
        restored = s.apply("reverse", expected=offer["input"]["revision"], restore=s.root["baseline"],
                reason="Return to original")
        s.apply("propose", offer=offer["event"], candidate="common", reason="Stale")
        s.search = s.apply("fork", reason="Repeat in a branch")["search"]
        s.root["baseline"] = restored["baseline"]
        comp = s.freeze()
        val = s.score(s.trial("validate", comp, "other"))["trial"]
        for suffix in ("validation", "promoted"):
            s.trial("confirm", comp, suffix, error="previously_exposed_material")
        self.promote(comp, val, "new")

    def test_fork_retry_and_restoration_keep_family_history(self):
        s = self.s
        comp, val = self.compare()
        conf = s.score(s.trial("confirm", comp, "blinded"))
        s.decide(comp, val, conf["trial"], promote=False)
        s.search = s.apply("fork", reason="Revisit after restoration")["search"]
        comp = s.freeze()
        val = s.score(s.trial("validate", comp, "second validation"))["trial"]
        args = backup(self.g.cli, self.g.root / "snapshot")
        self.g.home.rename(self.g.root / "prior")
        self.assertFalse(self.g.cli(*review(self.g.cli, args))["dispatch"])
        before = self.g.cli("experiment", "search", s.search)
        for _ in range(2):
            s.trial("confirm", comp, "explore", error="previously_exposed_material")
        self.assertEqual(self.g.cli("experiment", "search", s.search), before)
        self.promote(comp, val, "blinded")

    def test_selector_disclosure_after_reservation_and_reporter_isolation(self):
        run = self.ordinary("late")["run"]
        for actor in ("reader", "reporter"):
            self.g.actor(actor)
            self.g.grant(actor, "read", run)
        self.g.cli("report", run, actor="reporter")
        comp, val = self.compare(selectors=["reader"])
        reserved = self.s.trial("confirm", comp, "late")
        self.assertEqual(reserved["confirmation_exposure"], "clear")
        conf = self.s.score(reserved)
        self.g.cli("report", run, actor="reader")
        self.check_disclosure("report", "late")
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
        comp, val = self.compare(selectors=["reader"])
        started = self.g.cli("experiment", "start", self.g.save(workload("submitted")),
                             "--key", self.g.inputs[2], actor="reader")["references"]
        self.g.cli("experiment", "show", started["experiment"], actor="reader", error="grant_denied")
        self.g.grant("reader", "read", started["experiment"])
        self.g.cli("experiment", "show", started["experiment"], actor="reader")
        self.promote(comp, val, "submitted")

    def test_outcome_diagnostics_disclose_only_after_execution(self):
        self.g.actor("reader")
        exp = self.g.cli("experiment", "start", self.g.save(workload("diagnostic")),
                         "--key", self.g.inputs[2])["references"]["experiment"]
        self.g.grant("reader", "read", exp)
        self.g.cli("experiment", "show", exp, actor="reader")
        self.g.cli("experiment", "resume", exp)
        comp, val = self.compare(selectors=["reader"])
        trial = self.s.trial("confirm", comp, "diagnostic")
        self.assertEqual(trial["confirmation_exposure"], "clear")
        conf = self.s.score(trial)
        self.g.cli("experiment", "show", exp, actor="reader")
        self.check_disclosure("experiment.show", "diagnostic")
        self.s.decide(comp, val, conf["trial"], error="previously_exposed_material")

    def test_exported_stage_reveals_source_result_without_question_text(self):
        run = self.ordinary("stage")["run"]
        self.g.actor("reader")
        for action in ("read", "export"):
            self.g.grant("reader", action, run)
        package = self.g.root / "summary"
        self.g.cli("portable", "export", run, package, "--recipient", "f"*32,
                   "--summary", actor="reader")
        self.assertNotIn(b"forgot my password", (package / "records/run.jsonl").read_bytes())
        self.check_disclosure("portable.export", "stage")
        comp, val = self.compare(selectors=["reader"])
        self.s.trial("confirm", comp, "stage", error="previously_exposed_material")
        self.promote(comp, val, "separate")

    def test_portable_export_pins_each_selection_before_writing(self):
        g = self.g
        g.actor("reader", "evaluator")
        exp, first = self.work_measurement("portable")
        run = g.cli("experiment", "show", exp)["runs"][0]["run"]
        compute = dict(schema="compute/1", name="credit", revision=1)
        second = g.cli("experiment", "measure", exp, g.save(compute))["references"]["measurement"]
        cuts = g.cli("experiment", "measurements", exp, actor="reader")["measurements"]
        artifacts = {cut["id"]: cut["artifact"] for cut in cuts}
        for action in ("export", "evaluate"):
            g.grant("reader", action, exp)
        comp, val = self.compare(selectors=["reader"])
        reserved = self.s.trial("confirm", comp, "portable")
        self.assertEqual(reserved["confirmation_exposure"], "clear")
        conf = self.s.score(reserved)

        def export(name, *ids, error=None):
            return g.cli("portable", "export", run, g.root / name, "--recipient", "f"*32,
                         "--include-protected", *[a for i in ids for a in ("--measurement", i)],
                         actor="reader", error=error)

        # A duplicate fails during selection. An occupied destination stops
        # the package writer after disclosure, before it can issue a release.
        export("duplicate", first, first, error="duplicate measurement")
        stopped = g.root / "stopped"
        stopped.mkdir()
        export("stopped", first, second, error="destination exists")
        self.assertEqual(list(stopped.iterdir()), [])
        snapshot = backup(g.cli, g.root / "snapshot")
        g.home.rename(g.root / "prior")
        self.assertFalse(g.cli(*review(g.cli, snapshot))["dispatch"])
        self.check_disclosure("portable.export", "portable")
        self.s.decide(comp, val, conf["trial"], error="previously_exposed_material")
        for name, cut in (("one", first), ("two", second)):
            self.assertEqual(export(name, cut)["measurements"], [cut])
        audit = g.cli("governance", "audit", "--actor", "reader")["access"]
        views = [entry["record"]["decision"].get("context") or {} for entry in audit]
        self.assertEqual(sum(v.get("schema") == "release/1" for v in views), 2)
        exports = [v for v in views if v.get("view") == "portable.export"]
        self.assertEqual(len(exports), 3)
        self.assertEqual(len({v["revision"] for v in exports}), 3)
        for view in exports:
            selection = json.dumps(view["selection"], sort_keys=True, separators=(",", ":")).encode()
            self.assertEqual(view["revision"], hashlib.sha256(selection).hexdigest())
        revision = json.loads((g.root / "one/export.json").read_bytes())["revision"]
        self.assertCountEqual([v["selection"] for v in exports], [
            {"run_revision": revision, "measurements": {i: artifacts[i] for i in ids}}
            for ids in ((first,), (second,), (first, second))])
        g.cli("integrity")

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
        self.promote(comp, val, "nested")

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

    def test_imported_settings_are_not_result_membership(self):
        comp, val = self.compare()
        link = self.use_import(self.import_run("nested", nested=True))
        self.assertTrue(link["complete"])
        self.promote(comp, val, "nested")

    def test_catalog_knowledge_and_late_preview_remain_clear(self):
        name = self.register("known")
        self.g.actor("reader")
        self.g.grant("reader", "catalog_read")
        self.g.cli("catalog", "inspect", name, actor="reader")
        comp, val = self.compare(selectors=["reader"])
        trial = self.s.trial("confirm", comp, "known")
        self.assertEqual(trial["confirmation_exposure"], "clear")
        for doc in [gov.EX / "catalog/preview.json", self.g.save(workload("known"))]:
            self.g.cli("plan", doc, "--key", self.g.inputs[2], actor="reader")
        conf = self.s.score(trial)
        decision = self.s.decide(comp, val, conf["trial"])
        self.assertTrue(decision["promoted"])
        self.assertEqual(decision["confirmation_exposure"], "clear")

    def test_rejected_submission_and_registration_have_no_result(self):
        self.g.actor("reader")
        self.g.grant("reader", "catalog_write")
        self.g.grant("reader", "start")
        self.g.cli("catalog", "register", self.g.save(model("submitted")), actor="reader")
        self.g.cli("catalog", "register", self.g.save(model("rejected")), actor="reader",
                   error="immutable revision conflict")
        self.g.cli("experiment", "start", self.g.save(workload("rejected")), "--key", self.g.inputs[2],
                   "--expect", "0"*64, actor="reader", error="plan_changed")
        comp, val = self.compare(selectors=["reader"])
        self.promote(comp, val, "rejected")

    def test_result_before_search_lost_reply_revocation_restore_and_renaming(self):
        run = self.ordinary("inspected")["run"]
        self.g.actor("reader")
        grant = self.g.grant("reader", "read", run)
        # Possible delivery counts even if no one uses or acknowledges it.
        subprocess.run([*self.g.app, "--on-behalf-of", "reader", "report", run],
                       env=self.g.env, stdout=subprocess.DEVNULL, check=True, timeout=45)
        self.g.revoke(grant)
        cut = backup(self.g.cli, self.g.root / "snapshot")
        self.g.home.rename(self.g.root / "original")
        self.assertFalse(self.g.cli(*review(self.g.cli, cut))["dispatch"])
        comp, val = self.compare(selectors=["reader"])
        mixed = workload("new")
        mixed["tasks"][0] = dict(workload("inspected")["tasks"][0], id="renamed")
        self.s.apply("trial", phase="confirm", selection=comp, source="alias",
                     input=mixed, key={"renamed": "billing", "second": "billing"},
                     error="previously_exposed_material")
        self.assertEqual(self.framed_confirmation(comp, "inspected")["code"], "previously_exposed_material")
        proof = self.check_disclosure("report", "inspected")
        moved = proof.rename(self.g.root / "missing")
        self.s.trial("confirm", comp, "fresh", error="outcome_unknown")
        moved.rename(proof)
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

    def test_selected_import_excludes_confirmation_even_when_proof_is_lost(self):
        imported = self.import_run("imported")
        comp, val = self.compare()
        self.use_import(imported)
        path = self.g.home / "imports" / imported["namespace"]
        missing = path.rename(self.g.root / "missing")
        self.s.trial("confirm", comp, "fresh", error="independence_unknown")
        self.s.trial("confirm", comp, "imported", error="previously_exposed_material")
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
        # An output contains an exact copy of another Task input. Receiving
        # this Run's Result exposes only the population that produced it.
        plan = workload("ordinary")
        other_input = workload("output")["tasks"][0]["input"]
        for example in plan["config"]["examples"]:
            example["label"] = json.dumps({"generated": [other_input]})
        run = self.g.cli("run", self.g.save(plan), "--key", self.g.inputs[2])
        self.g.actor("reader")
        self.g.grant("reader", "read", run["run"])
        self.g.cli("report", run["run"], actor="reader")
        self.check_disclosure("report", "ordinary")
        comp, val = self.compare(selectors=["reader"])
        self.s.trial("confirm", comp, "ordinary", error="previously_exposed_material")
        self.g.grant("reader", "export", run["run"])
        self.g.cli("export", run["run"], self.g.root / "output", "--include-protected", actor="reader")
        self.check_disclosure("export", "ordinary")
        self.promote(comp, val, "output")

    def test_completed_decision_is_not_reinterpreted(self):
        self.g.actor("reader")
        run = self.ordinary("then-private")["run"]
        self.g.grant("reader", "read", run)
        comp, val = self.compare(selectors=["reader"])
        conf = self.s.score(self.s.trial("confirm", comp, "then-private"))
        args = (comp, val, conf["trial"])
        decision = self.s.decide(*args, command="d"*32)
        self.assertTrue(decision["promoted"])
        self.assertEqual(decision["confirmation_exposure"], "clear")
        before = self.g.cli("experiment", "search", self.s.search)
        self.g.cli("report", run, actor="reader")
        self.check_disclosure("report", "then-private")
        self.assertEqual(self.s.decide(*args, command="d"*32), decision)
        self.assertEqual(self.g.cli("command", "get", "d"*32)["references"], decision)
        self.assertEqual(self.g.cli("experiment", "search", self.s.search), before)

    def test_import_after_scoring_blocks_promotion_but_preserves_rejection(self):
        comp, val = self.compare()
        conf = self.s.score(self.s.trial("confirm", comp, "late"))
        self.assertTrue(conf["accepted"])
        self.use_import(self.import_run("late"))
        # A separate incomplete source cannot hide a known overlap.
        self.use_import(self.import_run("unknown", summary=True))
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

    def test_task_in_proposal_and_settings_allowed_but_pending_result_protected(self):
        s = self.s
        s.open()
        branch = s.apply("fork", reason="Probe a separate strategy")["search"]

        def offer(suffix, **kw):
            task_input = workload(suffix)["tasks"][1]["input"]
            return s.apply("offer", search=branch, strategy=dict(name="probe", revision=opt.REV,
                           settings={"examples": [task_input], "expected": opt.KEY}), **kw)

        receipt = offer("copied", command="8"*32)
        self.assertEqual(receipt, offer("copied", command="8"*32))
        s.apply("propose", search=branch, offer=receipt["event"], candidate="nearest",
                reason="Branch participant has seen the example")
        comp = s.freeze()
        val = s.score(s.trial("validate", comp, "validation"))
        trial = s.trial("confirm", comp, "copied")
        self.assertEqual(trial["confirmation_exposure"], "clear")
        offer("copied")
        conf = s.score(trial)
        for arm in (trial, trial["reference"]):
            dest = self.g.root / arm["experiment"]
            self.g.cli("export", arm["runs"][0], dest, "--include-protected", error="confirmation_pending")
            self.assertFalse(dest.exists())
        self.assertTrue(s.decide(comp, val["trial"], conf["trial"])["promoted"])

    def test_abandoned_trial_traces_both_arms_without_releasing_them(self):
        s, g = self.s, self.g
        s.open()
        frozen = s.freeze()
        unused = s.trial("validate", frozen, "unused")
        for arm in (unused, unused["reference"]):
            g.cli("experiment", "cancel", arm["experiment"])
        s.apply("release", trial=unused["trial"], reason="Never started")
        pair = s.trial("validate", frozen, "abandoned")
        g.cli("experiment", "resume", pair["experiment"])
        other = pair["reference"]["experiment"]
        g.cli("experiment", "cancel", other)
        s.apply("abandon", trial=pair["trial"], reason="Only one arm completed")
        comp, val = self.compare()
        s.apply("result", purpose="selection", source={"trial": unused["trial"]}, error="trial_missing")
        s.apply("result", purpose="selection", source={"run": pair["runs"][0]}, error="frozen_trial")
        source = {"trial": pair["trial"]}
        g.policy("evaluate", "deny", target=other)
        s.apply("result", purpose="selection", source=source, error="policy_denied")
        g.policy("evaluate", "allow", target=other)
        link = s.apply("result", purpose="selection", source=source)
        self.assertTrue(link["complete"])
        s.trial("confirm", comp, "abandoned", error="previously_exposed_material")
        self.promote(comp, val, "unused")

    def test_partial_run_links_survive_resume(self):
        s, g = self.s, self.g
        comp, val = self.compare()
        run = g.cli("run", g.save(workload("partial")), "--key", g.inputs[2], "--steps", 0)["run"]
        source = {"run": run}
        s.apply("result", purpose="selection", source=source, error="result_unavailable")
        for stage in ("sealed", "assessed"):
            result = g.cli("resume", run, "--steps", 1)
            self.assertEqual(result["stage"], stage)
            link = s.apply("result", purpose="selection", source=source)
            self.assertEqual(link["source_revision"], result["record_sha"])
        self.assertEqual(g.cli("resume", run)["stage"], "agreed")
        s.trial("confirm", comp, "partial", error="previously_exposed_material")
        self.promote(comp, val, "fresh")

    def historical_trial(self, correction):
        import time

        s, g = self.s, self.g
        original = g.profile.read_bytes()
        profile = json.loads(original)
        plan = g.root / "earlier.json"
        plan.write_text(json.dumps(workload("earlier")))
        inputs = [plan, "--key", g.inputs[2]]
        proof = g.root / "qualification"
        proof.write_bytes(b"Synthetic comparison")
        policy = dict(revision="earlier.1", criterion="classification.1", scope="submission",
                      scope_sha=g.cli("plan", *inputs)["evaluation_scope"], rule="latest_checked",
                      issuer="reviewer", limitations="Synthetic only",
                      evidence_sha=hashlib.sha256(proof.read_bytes()).hexdigest(),
                      assessor_sha=profile["roles"]["assessor"]["sha256"],
                      checker_sha=profile["roles"]["checker"]["sha256"], checker_key=True)
        profile["evaluation"] = dict(file=str(proof), approval=policy)
        s.open()
        prior = s.root
        proposal = s.propose()
        policy["expires"] = g.until if correction else int(time.time()) + 12
        g.profile.write_text(json.dumps(profile))
        score = s.score(s.trial("explore", proposal, "earlier"))
        source = {"trial": score["trial"]}
        g.profile.write_bytes(original)
        comp, val = self.compare()
        first = s.apply("result", purpose="selection", source=source)
        if correction:
            # Another Experiment commissions a correction to that method.
            g.profile.write_text(json.dumps(profile))
            refs = g.cli("experiment", "start", *inputs)["references"]
            e = refs["experiment"]
            g.cli("experiment", "resume", e)
            ev, = g.cli("experiment", "show", e)["evaluations"]
            policy.update(revision="corrected.2", corrects=ev["method_sha"])
            g.profile.write_text(json.dumps(profile))
            g.cli("experiment", "reassess", e, refs["runs"][0], "--previous", ev["id"],
                  "--target", ev["target"], "--kind", "correction", "--funding", "audit",
                  "--reason", "Synthetic correction")
            g.profile.write_bytes(original)
            error = "method_under_correction"
        else:
            time.sleep(max(0, policy["expires"] - time.time() + 0.05))
            error = "expired evaluation approval"
        # Current eligibility and the original Task association are separate.
        s.apply("freeze", search=prior["search"], candidate="nearest", expected=prior["baseline"],
                reason="Try to rank using the old method", error=error)
        later = s.apply("result", purpose="selection", source=source)
        self.assertEqual(later["source_revision"], first["source_revision"])
        s.trial("confirm", comp, "earlier", error="previously_exposed_material")
        self.promote(comp, val, "fresh")

    def test_trial_attribution_survives_method_correction(self):
        self.historical_trial(correction=True)

    def test_trial_attribution_survives_approval_expiry(self):
        self.historical_trial(correction=False)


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

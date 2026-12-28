"""Frozen decisions through real controller commands and sealed pairs."""
from copy import deepcopy
import json
import subprocess
import unittest

import test_optimization as opt


class Decisions(unittest.TestCase):
    def setUp(self):
        self.s = opt.Search("test_promotion")
        self.addCleanup(self.s.doCleanups)
        self.s.setUp()
        self.g = self.s.g

    def pair(self, phase, comp, suffix, *, loses=False, size=2, **kw):
        plan = deepcopy(opt.PLAN)
        plan["tasks"] = plan["tasks"][:size]
        for task in plan["tasks"]:
            task["input"]["text"] += " " + suffix
        key = {t["id"]: opt.KEY[t["id"]] for t in plan["tasks"]}
        if loses:
            key["second"] = "access"
        return self.s.apply("trial", phase=phase, selection=comp, source="sample",
                            input=plan, key=key, **kw)

    def freeze(self, **kw):
        return self.s.apply("freeze", candidate="nearest", expected=self.s.root["baseline"],
                            reason="Re-evaluate after new evidence", **kw)

    def explore(self, suffix="explore", candidate="nearest", **kw):
        view = self.s.offer(**kw)["input"]
        p = self.s.apply("propose", offer=view["id"], candidate=candidate,
                         reason="Collect more observations", **kw)
        return self.s.trial("explore", p["proposal"], suffix, **kw)

    def target(self):
        self.s.open(objectives=[dict(metric="passes", direction="max", tolerance=0, target=2)])
        return self.s.freeze()

    def test_failed_validation_unblocks_branch_and_family(self):
        s = self.s
        comp = self.target()
        val = s.score(self.pair("validate", comp, "v", loses=True))
        self.assertEqual([r["metrics"]["passes"] for r in val["scores"]], [1, 2])
        self.assertFalse(val["accepted"])
        self.assertFalse(s.decide(comp, val["trial"], promote=False)["accepted"])
        fork = s.apply("fork", reason="Alternate sweep")["search"]
        self.assertEqual(s.offer(search=fork)["input"]["remaining"]["iterations"], 7)
        self.assertEqual(s.offer()["input"]["remaining"]["iterations"], 6)

    def test_failed_confirmation_unblocks_exploration(self):
        s = self.s
        comp = self.target()
        val = s.score(s.trial("validate", comp, "v"))
        conf = s.score(self.pair("confirm", comp, "c", loses=True))
        self.assertFalse(conf["accepted"])
        s.decide(comp, val["trial"], conf["trial"], error="acceptance_failed")
        s.decide(comp, val["trial"], conf["trial"], promote=False)
        s.score(self.explore())

    def test_confirmed_target_fences_forks_until_reversal(self):
        s = self.s
        comp = self.target()
        val = s.score(s.trial("validate", comp, "v"))
        conf = s.score(s.trial("confirm", comp, "c"))
        decision = s.decide(comp, val["trial"], conf["trial"])
        s.offer(error="target_reached")
        fork = s.apply("fork", reason="Check shared head")["search"]
        s.offer(search=fork, error="target_reached")
        s.apply("reverse", expected=decision["baseline"], restore=s.root["baseline"],
                reason="Roll back accepted configuration")
        s.offer()
        self.assertTrue(decision["target_met"])

    def rejected(self, feedback):
        s = self.s
        s.open(feedback=feedback)
        comp = s.freeze()
        val = s.score(s.trial("validate", comp, "v-" + feedback))
        conf = s.score(self.pair("confirm", comp, "c-" + feedback, loses=True))
        result = s.decide(comp, val["trial"], conf["trial"], promote=False)
        self.assertFalse(result["accepted"])
        return result, val, conf

    def test_confirmation_never_in_proposal_feedback(self):
        s = self.s
        for mode in ("verdict", "aggregate", "none"):
            with self.subTest(mode=mode):
                decision, val, conf = self.rejected(mode)
                receipt = s.offer()
                view = receipt["input"]
                self.assertEqual(set(view["remaining"]), {"iterations", "proposal_units"})
                self.assertEqual(receipt["remaining"]["validations"], 2)
                self.assertEqual(receipt["remaining"]["trials"], 11)
                self.assertEqual([f["phase"] for f in view["feedback"]],
                                 ["explore"] + ([] if mode == "none" else ["validate"]))
                for private in [conf["trial"], conf["event"], decision["decision"]]:
                    self.assertNotIn(private, json.dumps(view))
                if mode != "none":
                    last = view["feedback"][-1]
                    self.assertEqual(last["result"], val["event"])
                    self.assertEqual("metrics" in last, mode == "aggregate")
                    self.assertEqual("accepted" in last, mode == "verdict")
                self.assertEqual(receipt["disclosure"], "possibly_delivered")
                self.assertEqual(receipt["recipient"], view["strategy"])
                self.assertIn(decision["decision"], json.dumps(receipt["indirect"]))

    def test_rejection_requires_new_challenger_evidence(self):
        s = self.s
        decision, _, _ = self.rejected("verdict")
        self.freeze(error="new_exploration_required")
        s.score(self.explore(candidate="common"))
        self.freeze(error="new_exploration_required")
        trial = self.explore()
        s.score(trial)
        renewed = self.freeze()
        self.assertEqual(renewed["continuation"]["decision"], decision["decision"])
        self.assertEqual(renewed["continuation"]["trial"], trial["trial"])
        val = s.score(s.trial("validate", renewed["comparison"], "v-verdict"))
        s.trial("confirm", renewed["comparison"], "v-verdict", error="previously_exposed_material")
        conf = s.score(s.trial("confirm", renewed["comparison"], "c-verdict"))
        self.assertTrue(s.decide(renewed["comparison"], val["trial"], conf["trial"])["promoted"])
        self.assertEqual(self.g.cli("experiment", "search", s.search)["remaining"]["validations"], 0)

    def test_abandoned_exploration_is_retained(self):
        s = self.s
        s.open()
        trial = self.explore("failed")
        self.g.cli("experiment", "cancel", trial["experiment"])
        abandoned = s.apply("abandon", trial=trial["trial"], reason="Failed observation")
        s.score(self.explore())
        selection = self.freeze()["selection"]
        self.assertIn(trial["trial"], [r["id"] for r in selection["inputs"]])
        excluded = next(r for r in selection["excluded"] if r["id"] == trial["trial"])
        self.assertEqual(excluded["outcome"], abandoned["event"])
        self.assertIn("abandon", excluded["reason"])

    def test_undeclared_shrinkage_is_rejected(self):
        self.s.open()
        self.pair("validate", self.s.freeze(), "v", size=1, error="sample_size_mismatch")

    def test_frozen_unequal_phase_sizes(self):
        s = self.s
        s.open(samples=dict(validate=2, confirm=1))
        comp = s.freeze()
        self.pair("validate", comp, "v", size=1, error="sample_size_mismatch")
        val = s.score(s.trial("validate", comp, "v"))
        self.pair("confirm", comp, "c", size=2, error="sample_size_mismatch")
        conf = s.score(self.pair("confirm", comp, "c", size=1))
        self.assertFalse(conf["accepted"])
        self.assertFalse(s.decide(comp, val["trial"], conf["trial"], promote=False)["promoted"])

    def test_invalid_policy_and_missing_objective(self):
        s = self.s
        for changes in [dict(samples={"validate": 0}), dict(samples={"confirm": 65}),
                        dict(samples={"unlisted": 2}), dict(semantics="unknown")]:
            s.apply("open", policy=opt.policy(**changes), error="invalid_search_policy")
        s.open(objectives=[dict(metric="tokens", direction="min", tolerance=0)])
        t = s.score(self.explore())
        self.assertIsNone(t["scores"][0]["metrics"]["tokens"])
        self.freeze(error="no_feasible_candidate")

    def test_declared_small_confirmation_can_promote_without_stopping(self):
        s = self.s
        s.open(samples=dict(confirm=1), objectives=[
            dict(metric="passes", direction="max", tolerance=0, target=2)])
        comp = s.freeze()
        val = s.score(s.trial("validate", comp, "v"))
        plan = deepcopy(opt.PLAN)
        plan["tasks"] = plan["tasks"][1:]
        plan["tasks"][0]["input"]["text"] += " held"
        args = dict(phase="confirm", selection=comp, source="sample", key={"second": "billing"})
        s.apply("trial", input=dict(plan, objective="different"), error="criteria_mismatch", **args)
        conf = s.score(s.apply("trial", input=plan, **args))
        result = s.decide(comp, val["trial"], conf["trial"])
        self.assertTrue(result["promoted"])
        self.assertFalse(result["target_met"])
        self.assertEqual(s.offer()["input"]["baseline"], "nearest")

    def test_prepared_fork_cannot_repeat_a_rejected_comparison(self):
        s = self.s
        s.open()
        peer = s.apply("fork", reason="Independent nomination")["search"]
        comp = s.freeze()
        trial = self.explore(search=peer)
        self.g.cli("experiment", "resume", trial["experiment"])
        s.apply("score", search=peer, trial=trial["trial"])
        self.freeze(search=peer, error="comparison_pending")
        val = s.score(self.pair("validate", comp, "v", loses=True))
        s.trial("confirm", comp, "c", error="validation_required")
        s.decide(comp, val["trial"], promote=False)
        self.freeze(search=peer, error="new_exploration_required")
        s.apply("stop", search=peer, reason="No new evidence")
        self.assertEqual(self.g.cli("experiment", "search", peer)["remaining"]["validations"], 3)

    def test_infeasible_released_and_invalid_nominations_are_auditable(self):
        s = self.s
        s.open(objectives=[dict(metric="passes", direction="max", tolerance=0, minimum=2)])
        offer = s.offer()["input"]
        invalid = s.apply("propose", offer=offer["id"], candidate="other", reason="Reject me")
        trial = self.explore("cancelled")
        self.g.cli("experiment", "cancel", trial["experiment"])
        released = s.apply("release", trial=trial["trial"], reason="No dispatch")
        low = s.score(self.explore(candidate="common"))
        good = s.score(self.explore())
        selection = self.freeze()["selection"]
        self.assertEqual(len(selection["inputs"]), 4)
        self.assertEqual(selection["winning_trial"], good["trial"])
        by_reason = {row["reason"]: row for row in selection["excluded"]}
        self.assertEqual(by_reason["outside_space"]["reply"], invalid["event"])
        self.assertEqual(by_reason["released"]["released"], released["event"])
        self.assertEqual(by_reason["infeasible"]["outcome"], low["event"])

    def test_cancelled_pair_cannot_be_retried_by_abandonment(self):
        s = self.s
        s.open()
        comp = s.freeze()
        pair = s.trial("validate", comp, "abandoned")
        for arm in (pair, pair["reference"]):
            self.g.cli("experiment", "cancel", arm["experiment"])
        s.apply("abandon", trial=pair["trial"], reason="Abandon instead of releasing")
        self.freeze(error="new_exploration_required")
        s.score(self.explore())
        next_comp = self.freeze()["comparison"]
        s.trial("validate", next_comp, "abandoned", error="reserved_material")
        self.assertEqual(self.g.cli("experiment", "search", s.search)["remaining"]["validations"], 3)

    def test_distinct_challengers_contend_for_one_confirmation(self):
        s = self.s
        space = opt.policy()["space"]
        alt = space["alternate"] = deepcopy(opt.PLAN["config"])
        alt["examples"][1]["text"] = "invoice copy"
        s.open(space=space)
        peer = s.apply("fork", reason="Different candidate")["search"]
        root_comp = s.freeze()
        trial = self.explore(candidate="alternate", search=peer)
        self.g.cli("experiment", "resume", trial["experiment"])
        s.apply("score", search=peer, trial=trial["trial"])
        peer_comp = s.apply("freeze", search=peer, expected=s.root["baseline"],
                            candidate="alternate", reason="Other comparison")["comparison"]
        template = deepcopy(opt.PLAN)
        for task in template["tasks"]:
            task["input"]["text"] += " reserved"
        jobs = []
        for i, (branch, comp) in enumerate([(s.search, root_comp), (peer, peer_comp)]):
            pair = s.trial("validate", comp, "validation-" + str(i), search=branch)
            for arm in (pair, pair["reference"]):
                self.g.cli("experiment", "resume", arm["experiment"])
            score = s.apply("score", trial=pair["trial"], search=branch)
            self.assertTrue(score["accepted"])
            request = dict(schema="search.trial/1", search=branch, phase="confirm",
                           selection=comp, source="source" + str(i), input=template, key=opt.KEY)
            path = self.g.root / f"confirm-{i}.json"
            path.write_text(json.dumps(request))
            jobs.append([*self.g.app, "experiment", "optimize", path, "--command-id", str(i+1)*32])
        processes = [subprocess.Popen(job, env=self.g.env, stdout=subprocess.PIPE,
                                      stderr=subprocess.PIPE) for job in jobs]
        results = [p.communicate(timeout=45) for p in processes]
        self.assertEqual(sum(p.returncode == 0 for p in processes), 1, results)
        winner = next(i for i, p in enumerate(processes) if p.returncode == 0)
        replay = subprocess.check_output(jobs[winner], env=self.g.env, timeout=45, stderr=subprocess.PIPE)
        self.assertEqual(json.loads(replay), json.loads(results[winner][0]))
        denied = subprocess.run(jobs[1-winner], env=self.g.env, capture_output=True, timeout=45)
        self.assertNotEqual(denied.returncode, 0)
        self.assertIn(b"reserved_material", denied.stderr)
        history = self.g.cli("experiment", "search", s.search)
        self.assertEqual(history["remaining"]["validations"], 1)
        self.assertEqual(sum(t["phase"] == "confirm" for t in history["trials"]), 1)
        self.g.cli("integrity")

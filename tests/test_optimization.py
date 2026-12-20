"""Exercise the proposal boundary and paired trials against sealed controller work."""
import hashlib
import json
import subprocess
import sys
import unittest

import test_governance as gov

STRATEGY = gov.ROOT / "tools/propose.py"
REV = hashlib.sha256(STRATEGY.read_bytes()).hexdigest()
PLAN = json.loads((gov.EX / "labels/plan.json").read_bytes())
KEY = json.loads((gov.EX / "labels/key.json").read_bytes())


def policy(**kw):
    return dict(name="routing", method="classification.1", funding="example",
                baseline="common", provenance="First declared classifier",
                space=dict(common=PLAN["config"] | dict(policy="majority"), nearest=PLAN["config"]),
                objectives=[dict(metric="passes", direction="max", tolerance=0)],
                iterations=8, trials=16, validations=4, reuse=2,
                feedback="none", independent=True) | kw


class Search(unittest.TestCase):
    def setUp(self):
        self.g = gov.Governance("test_evaluation_report_requires_current_evaluator_grant")
        self.addCleanup(self.g.doCleanups)
        self.g.setUp()

    def apply(self, op, error=None, command=None, actor=None, **data):
        args = [] if command is None else ["--command-id", command]
        if op != "open":
            data.setdefault("search", self.search)
        path = self.g.save(dict(schema="search."+op+"/1", **data))
        result = self.g.cli("experiment", "optimize", path, *args, actor=actor, error=error)
        if result:
            return result["references"]

    def open(self, **changes):
        self.root = self.apply("open", policy=policy(**changes))
        self.search = self.root["search"]

    def offer(self, strategy="sweep", **kw):
        return self.apply("offer", strategy=dict(name=strategy, revision=REV,
                          settings=dict(order=["nearest","common"])), **kw)

    def propose(self, name="sweep"):
        view = self.offer(name)["input"]
        reply = json.loads(subprocess.check_output([sys.executable, "-I", "-B", STRATEGY],
                           input=json.dumps(view).encode()))
        path = self.g.save(reply)
        result = self.g.cli("experiment", "propose", path)["references"]
        self.assertTrue(result["accepted"])
        return result["proposal"]

    def trial(self, phase, selection, suffix, **kw):
        plan = json.loads(json.dumps(PLAN))
        for task in plan["tasks"]:
            task["input"]["text"] += " " + suffix
        return self.apply("trial", phase=phase, selection=selection, source="corpus",
                          input=plan, key=KEY, **kw)

    def score(self, t):
        for arm in (t,t["reference"]):
            if arm:
                self.g.cli("experiment", "resume", arm["experiment"])
        return self.apply("score", trial=t["trial"])

    def freeze(self):
        self.score(self.trial("explore", self.propose(), "explore"))
        return self.apply("freeze", candidate="nearest", expected=self.root["baseline"],
                          reason="Require the held-out pair")["comparison"]

    def decide(self, comp, val, conf=None, promote=True, **kw):
        return self.apply("decide", expected=self.root["baseline"], comparison=comp,
                          validation=val, confirmation=conf, rule=self.root["rule"],
                          promote=promote, reason="Check preregistered rule", **kw)

    def test_promotion(self):
        self.open()
        comp = self.freeze()
        val = self.score(self.trial("validate", comp, "validation"))
        self.assertTrue(val["accepted"])
        self.decide(comp, val["trial"], error="acceptance_failed")
        self.trial("confirm", comp, "validation", error="material_not_independent")
        conf = self.score(self.trial("confirm", comp, "confirmation"))
        self.assertTrue(conf["accepted"])
        args = (comp, val["trial"], conf["trial"])
        cmd = "d"*32
        result = self.decide(*args, command=cmd)
        self.assertEqual(self.decide(*args, command=cmd), result)
        self.decide(*args, error="baseline_changed")
        self.assertEqual(self.offer("hits")["input"]["baseline"], "nearest")
        rev = self.apply("reverse", expected=result["baseline"], restore=self.root["baseline"],
                         reason="Operational rollback")
        view = self.g.cli("experiment", "search", self.search)
        self.assertEqual(view["baseline"], rev["baseline"])
        self.assertEqual(view["candidate"], "common")
        self.assertEqual(len(view["revisions"]), 3)
        self.g.cli("integrity")

    def test_untrusted_strategy_and_reserved_inputs(self):
        self.open(independent=False)
        comp = self.freeze()
        t = self.trial("validate", comp, "hidden-evaluation")
        self.apply("score", trial=t["trial"], error="unsettled_trial")
        self.g.cli("experiment", "retry", t["experiment"], t["runs"][0], error="frozen_trial")
        self.score(t)
        self.decide(comp, t["trial"], promote=False)
        view = self.offer("hits")["input"]
        self.assertEqual([r["phase"] for r in view["feedback"]], ["explore"])
        for secret in ("hidden-evaluation", "invoice", "access", t["trial"], t["experiment"]):
            self.assertNotIn(secret, json.dumps(view))
        offer = view["id"]
        self.apply("propose", offer=offer, candidate="nearest", reason="invalid", promote=True,
                   error="unknown field")
        path = self.g.save(dict(schema="search.reverse/1", search=self.search))
        self.g.cli("experiment", "propose", path, error="expected strategy proposal")
        self.g.actor("strategy")
        self.g.grant("strategy", "read")
        self.g.grant("strategy", "analyze")
        self.g.cli("experiment", "search", self.search, actor="strategy", error="role_denied")
        self.apply("reverse", expected=self.root["baseline"], restore=self.root["baseline"],
                   actor="strategy", reason="forbidden", error="role_denied")
        self.apply("propose", offer=offer, candidate="nearest", reason="new attempt")
        self.trial("explore", offer, "hidden-evaluation", error="reserved_material")
        self.apply("propose", offer=offer, candidate="nearest", reason="replay", error="proposal_closed")
        # Duplicating just one task under a new name does not bypass the boundary.
        alt = json.loads(json.dumps(PLAN))
        alt["tasks"][0]["input"]["text"] += " hidden-evaluation"
        alt["tasks"][0]["id"] = "renamed"
        self.g.cli("experiment", "start", self.g.save(alt), error="reserved_material")

    def test_broad_grants_cannot_disclose_trial_material(self):
        self.g.actor("reader")
        for action in ("read", "export", "analyze", "catalog_read", "start"):
            self.g.grant("reader", action)
        ordinary = self.g.start()["references"]
        self.g.cli("catalog", "list", actor="reader")
        self.open()
        t = self.trial("validate", self.freeze(), "private")
        self.score(t)
        self.g.cli("experiment", "show", ordinary["experiment"], actor="reader")
        for arm in (t, t["reference"]):
            run = arm["runs"][0]
            dest = self.g.root / run
            for args in [("experiment", "show", arm["experiment"]), ("show", run),
                         ("report", run), ("export", run, dest, "--include-protected")]:
                with self.subTest(route=args[0], arm=run):
                    self.g.cli(*args, actor="reader", error="protected_search")
            self.assertFalse(dest.exists())
            self.g.cli("show", run)
        for args in [("list",), ("experiment", "list"), ("catalog", "list"),
                     ("catalog", "inspect", "secret@1"), ("experiment", "start", *self.g.inputs)]:
            with self.subTest(route=args[:2]):
                self.g.cli(*args, actor="reader", error="protected_search")
        self.g.cli("integrity")

    def test_forks_share_funding_and_rejections_count(self):
        self.open(iterations=4, proposal_tariffs={"hits":2}, proposal_budget=3)
        fork = self.apply("fork", reason="Try another proposal")["search"]
        self.offer(error="unfunded_strategy")
        a = self.offer("hits", command="3"*32)
        self.assertEqual(self.offer("hits", command="3"*32), a)
        self.assertFalse(self.apply("propose", offer=a["event"], candidate="unlisted",
                                    reason="Outside the allowlist")["accepted"])
        self.offer("hits", search=fork, error="proposal_budget_exhausted")
        v = self.g.cli("experiment", "search", fork)
        self.assertEqual(v["remaining"]["proposal_units"], 1)
        self.assertEqual(v["proposal_charges"][0]["units"], 2)
        self.assertEqual(len(v["proposal_charges"]), 1)
        self.open(resources={"admissions": 0})
        self.trial("explore", self.propose(), "unfunded", error="search_resource_exhausted")
        self.assertFalse(self.g.cli("experiment", "search", self.search)["trials"])

    def test_completed_trial_is_never_refundable(self):
        self.open(validations=1)
        comp = self.freeze()
        t = self.trial("validate", comp, "pair")
        self.apply("release", trial=t["trial"], reason="late", error="nonstart_unproven")
        self.apply("abandon", trial=t["trial"], reason="late", error="trial_active")
        for arm in (t, t["reference"]):
            self.g.cli("experiment", "cancel", arm["experiment"])
        self.apply("release", trial=t["trial"], reason="pre-dispatch cancellation")
        other = self.trial("validate", comp, "pair")
        self.g.cli("experiment", "resume", other["experiment"])
        self.g.cli("experiment", "cancel", other["reference"]["experiment"])
        self.apply("release", trial=other["trial"], reason="late", error="nonstart_unproven")
        self.apply("abandon", trial=other["trial"], reason="Partially executed")
        self.assertEqual(self.g.cli("experiment", "search", self.search)["remaining"]["validations"], 0)
        self.offer("hits")

    def test_stop_rules_constraints_and_tampered_evidence(self):
        self.open(objectives=[dict(metric="passes", direction="max", tolerance=0, target=2)])
        arm = self.trial("explore", self.propose(), "seen")
        self.score(arm)
        self.offer(error="target_reached")
        self.apply("stop", reason="target reached")
        self.offer(error="search_stopped")
        self.open(objectives=[dict(metric="passes", direction="max", tolerance=0, minimum=3)])
        self.score(self.trial("explore", self.propose(), "seen"))
        self.apply("freeze", candidate="nearest", expected=self.root["baseline"], reason="infeasible",
                   error="no_feasible_candidate")
        self.open(independent=False)
        comp = self.freeze()
        t = self.trial("validate", comp, "new")
        self.score(t)
        self.g.policy("evaluate", "deny", target=t["experiment"])
        self.decide(comp, t["trial"], error="policy_denied")
        self.g.policy("evaluate", "allow", target=t["experiment"])
        path = self.g.home / "records" / t["runs"][0] / "2.json"
        path.write_bytes(b"{}")
        self.decide(comp, t["trial"], error="Error")
        self.assertEqual(self.g.cli("experiment", "search", self.search)["baseline"], self.root["baseline"])

    def test_prior_exposure_and_verdict_only(self):
        plan = json.loads(json.dumps(PLAN))
        for t in plan["tasks"]:
            t["input"]["text"] += " prior"
        self.g.cli("run", self.g.save(plan), "--key", self.g.inputs[2])
        self.open(independent=False, feedback="verdict", reuse=1)
        comp = self.freeze()
        self.trial("validate", comp, "prior", error="previously_exposed_material")
        t = self.trial("validate", comp, "held")
        self.score(t)
        self.decide(comp, t["trial"], promote=False)
        view = self.offer("hits")["input"]
        self.assertEqual(set(view["feedback"][-1]), {"phase","accepted","result","candidate"})
        self.assertTrue(view["feedback"][-1]["accepted"])
        self.apply("propose", offer=view["id"], candidate="common", reason="review")
        comp = self.apply("freeze", candidate="nearest", expected=self.root["baseline"],
                          reason="repeat under the same rule")["comparison"]
        self.trial("validate", comp, "held", error="material_limit")

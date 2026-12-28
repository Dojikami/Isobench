"""Exercise the proposal boundary and paired trials against sealed controller work."""
import hashlib
import json
import subprocess
import sys
import time
import unittest

import test_governance as gov
from test_agent import AgentFixture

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
                feedback="none", independent=True, resources={"admissions":48}) | kw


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
        self.trial("confirm", comp, "explore", error="previously_exposed_material")
        # Validation gated confirmation even though feedback was withheld.
        self.trial("confirm", comp, "validation", error="previously_exposed_material")
        conf = self.score(self.trial("confirm", comp, "fresh"))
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
        self.trial("explore", offer, "hidden-evaluation")
        self.apply("propose", offer=offer, candidate="nearest", reason="replay", error="proposal_closed")
        # An ordinary Evaluation can reuse the Task without reading the trial.
        alt = json.loads(json.dumps(PLAN))
        alt["tasks"][0]["input"]["text"] += " hidden-evaluation"
        alt["tasks"][0]["id"] = "renamed"
        key = self.g.root / "renamed-key.json"
        key.write_text(json.dumps({"renamed": "access", "second": "billing"}))
        self.g.cli("experiment", "start", self.g.save(alt), "--key", key)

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
        for args in [("list",), ("experiment", "list")]:
            with self.subTest(route=args[:2]):
                self.g.cli(*args, actor="reader", error="protected_search")
        self.g.cli("catalog", "list", actor="reader")
        self.g.cli("experiment", "start", *self.g.inputs, actor="reader")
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
        self.assertTrue(self.score(arm)["target_met"])
        # An exploratory hit is advisory. Only a validated head stops the family.
        self.assertEqual(self.offer()["input"]["remaining"]["iterations"], 7)
        self.apply("stop", reason="End exploration without promotion")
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
        t = self.trial("validate", comp, "prior")
        self.score(t)
        self.decide(comp, t["trial"], promote=False)
        view = self.offer("hits")["input"]
        self.assertEqual(set(view["feedback"][-1]), {"phase","accepted","result","candidate"})
        self.assertTrue(view["feedback"][-1]["accepted"])
        p = self.apply("propose", offer=view["id"], candidate="nearest", reason="review")
        self.apply("freeze", candidate="nearest", expected=self.root["baseline"],
                   reason="No new evidence", error="new_exploration_required")
        self.score(self.trial("explore", p["proposal"], "explore"))
        comp = self.apply("freeze", candidate="nearest", expected=self.root["baseline"],
                          reason="repeat under the same rule")["comparison"]
        self.trial("validate", comp, "prior", error="material_limit")


class ProtectedAgent(AgentFixture):
    def test_scoped_executor_can_run_a_trial_without_reading_it(self):
        def apply(schema, error=None, **data):
            path = self.root / "change.json"
            path.write_text(json.dumps(dict(schema=schema, **data)))
            if schema.startswith("search."):
                result = self.cli("experiment", "optimize", path, error=error)
                if result:
                    return result["references"]
                return None
            return self.cli("governance", "apply", path)

        self.profile.write_text(json.dumps(self.binding))
        opened = apply("search.open/1", policy=policy(
            method="repair.1", resources=dict(admissions=3, requests=6, calls=6), baseline="full", space={
                "full": {"limit": {"value": 768, "unit": "tokens"}},
                "reduced": {"limit": {"value": 640, "unit": "tokens"}},
            }))
        search = opened["search"]
        offer = apply("search.offer/1", search=search,
                      strategy=dict(name="sweep", revision=REV, settings={}))
        proposal = apply("search.propose/1", search=search, offer=offer["event"], candidate="reduced",
                         reason="Explore a lower limit")["proposal"]
        request = dict(search=search, phase="explore", selection=proposal, source="example",
                       input=json.loads((self.example / "preview.json").read_bytes()),
                       key=json.loads((self.example / "key.json").read_bytes()))
        # A mandatory third tool turn cannot fit in a two-call assignment.
        tight = dict(self.binding, preservation=dict(boundary="tool_then_submission",
                     selection="milestones", milestones=[3]),
                     admission=dict(limits=dict(calls=dict(total=6, activity=6, assignment=2))))
        self.profile.write_text(json.dumps(tight))
        apply("search.trial/1", error="insufficient_arm_budget calls", **request)
        self.assertFalse(self.server.paths)
        self.profile.write_text(json.dumps(self.binding))
        trial = apply("search.trial/1", **request)
        experiment = trial["experiment"]
        until = int(time.time()) + 3600
        apply("actor.create/1", actor="executor", kind="agent", roles=["researcher"])
        apply("representation.issue/1", actor="executor", action="*", target="*", expires=until)

        def grant(action, target):
            return apply("grant.issue/1", subject="executor", action=action, target=target, expires=until)

        for action in ("resume", "execute", "read"):
            grant(action, "*")
        grant("inference", "local-chat")
        grant("tool", "development-db")
        agent = ("--on-behalf-of", "executor")
        resume = (*agent, "experiment", "resume", experiment)
        self.cli(*resume, "--steps", "1", error="protected_search")
        resume_grant = grant("resume", experiment)
        self.cli(*resume, "--steps", "1", error="protected_search")
        grant("execute", experiment)
        self.cli(*resume, "--steps", "2", error="protected_search")
        command = "7" * 32
        receipt = self.cli(*resume, "--steps", "1", "--command-id", command)
        self.assertEqual(self.cli(*agent, "command", "get", command), receipt)
        self.assertEqual(self.cli(*resume, "--steps", "1", "--command-id", command), receipt)
        self.cli(*agent, "experiment", "show", experiment, error="protected_search")
        apply("grant.revoke/1", grant=resume_grant["grant"], revision=resume_grant["revision"])
        self.cli(*agent, "command", "get", command, error="protected_search")
        self.cli("experiment", "resume", experiment)
        outcome = apply("search.score/1", search=search, trial=trial["trial"])
        self.assertEqual(outcome["scores"][0]["metrics"]["passes"], 1)
        self.assertEqual(len(self.server.requests), 3)
        history = self.cli("experiment", "search", search)
        state = self.cli("experiment", "show", experiment)
        self.assertEqual([c["action"] for c in state["agent_calls"]], ["tool", "inference"] * 3)
        self.assertEqual(history["final_totals"], dict(admissions=3, requests=3, calls=3))
        for unit, total in history["final_totals"].items():
            self.assertEqual(history["resources"][unit]["settled"], total)
            self.assertEqual(history["resources"][unit]["consumed"], total)
            self.assertEqual(history["resources"][unit]["committed"], 0)

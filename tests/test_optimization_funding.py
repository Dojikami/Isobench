"""Family reservations against real experiment balances in disposable homes."""
from copy import deepcopy
import json
import subprocess
import unittest

import test_admission
import test_optimization as opt
from test_inference import ServiceFixture
from test_replay import database, earlier, recover


class Funding(unittest.TestCase):
    def setUp(self):
        self.s = opt.Search("test_promotion")
        self.addCleanup(self.s.doCleanups)
        self.s.setUp()
        self.g = self.s.g

    def history(self):
        return self.g.cli("experiment", "search", self.s.search)

    def test_finite_admissions_and_attribution(self):
        s = self.s
        s.open(resources={"admissions": 100}, funding="study")
        proposal = s.propose()
        arm = s.trial("explore", proposal, "first", command="3"*32)
        self.assertEqual(s.trial("explore", proposal, "first", command="3"*32), arm)
        self.assertEqual(arm["allocation"], {"admissions": 3})
        self.assertEqual(arm["funding"], "study")
        pending = self.history()["resources"]["admissions"]
        self.assertEqual((pending["available"], pending["retained"], pending["consumed"]), (97, 3, 0))
        s.score(arm)
        history = self.history()
        self.assertEqual(history["resources"]["admissions"], dict(
            ceiling=100, allocated=3, available=97, settled=3, consumed=3, committed=0,
            unresolved=0, retained=0))
        self.assertEqual(history["final_totals"], {"admissions": 3})
        self.assertEqual([c["funding"] for c in history["charges"]], ["study"] * 3)
        self.assertEqual(history["events"][1]["record"]["result"]["funding"], "study")
        # A label is never spending authority, even with the same spelling.
        s.open(resources={"admissions": 2}, funding="study")
        s.trial("explore", s.propose(), "second", error="search_resource_exhausted admissions")
        self.assertEqual(self.history()["resources"]["admissions"]["available"], 2)

    def test_invalid_ceiling_and_insufficient_profile_are_not_exhaustion(self):
        s = self.s
        s.apply("open", policy=opt.policy(resources={}), error="unbounded_search_resource admissions")
        s.apply("open", policy=opt.policy(resources={"admissions": 1 << 53}), error="wide or fractional")
        for amounts in (dict(admissions=-1), dict(admissions=3, watts=1)):
            s.apply("open", policy=opt.policy(resources=amounts), error="invalid_search_policy")
        for unit in ("requests", "calls", "tokens", "service_ms", "usd_micros"):
            s.open(resources={"admissions": 3, unit: 9})
            s.trial("explore", s.propose(), "unsupported", error="unsupported_search_resource " + unit)
            self.assertEqual(self.history()["trials"], [])
        profile = json.loads(self.g.profile.read_bytes())
        for total, activity in [(2, 2), (3, 1), (100, 2)]:
            profile["admission"] = dict(limits=dict(admissions=dict(
                total=total, activity=activity, assignment=1)))
            self.g.profile.write_text(json.dumps(profile))
            s.open(resources={"admissions": 3})
            if total == 100:
                arm = s.trial("explore", s.propose(), "bounded")
                s.score(arm)
                self.assertEqual(self.history()["final_totals"]["admissions"], 3)
            else:
                s.trial("explore", s.propose(), "tight", error="insufficient_arm_budget admissions")
                self.assertFalse(self.history()["trials"])

    def test_pair_rejection_is_atomic_and_nonstart_requires_both_arms(self):
        s = self.s
        s.open(resources=dict(admissions=8))
        comp = s.freeze()
        before = self.history()
        def snapshot():
            db = database(self.g.home / "controller.sqlite")
            return {k: db[k] for k in ("search_trials", "trial_members", "experiments", "plans",
                                      "activities", "balances", "receipts", "search_events")}

        point = snapshot()
        s.trial("validate", comp, "pair", error="search_resource_exhausted admissions")
        # The denied command itself remains auditable.
        self.assertEqual(snapshot(), point)
        self.assertEqual(self.history(), before)
        s.open(resources=dict(admissions=9))
        comp = s.freeze()
        pair = s.trial("validate", comp, "pair")
        self.g.cli("experiment", "cancel", pair["experiment"])
        s.apply("release", trial=pair["trial"], reason="Partial", error="nonstart_unproven")
        self.assertEqual(self.history()["resources"]["admissions"]["available"], 0)
        self.g.cli("experiment", "cancel", pair["reference"]["experiment"])
        release = dict(trial=pair["trial"], reason="Both cancelled", command="b"*32)
        self.assertEqual(s.apply("release", **release), s.apply("release", **release))
        self.assertEqual(self.history()["resources"]["admissions"]["available"], 6)
        s.score(s.trial("validate", comp, "pair"))
        history = self.history()
        self.assertEqual(history["final_totals"]["admissions"], 9)
        reference = [c for c in history["charges"] if c["arm"] == "reference"]
        self.assertEqual(len(reference), 3)
        self.assertEqual({c["experiment"] for c in reference},
                         {history["trials"][-1]["reference"]})
        self.assertEqual({c["actor"] for c in reference}, {"local"})

    def test_competing_branches_share_last_allocation(self):
        s = self.s
        s.open(resources=dict(admissions=3))
        peer = s.apply("fork", reason="Parallel strategy")["search"]
        jobs = []
        for i, branch in enumerate([s.search, peer]):
            proposal = s.offer(search=branch)["event"]
            s.apply("propose", search=branch, offer=proposal, candidate="nearest", reason="Try it")
            template = deepcopy(opt.PLAN)
            for task in template["tasks"]:
                task["input"]["text"] += str(i)
            path = self.g.root / f"arm{i}.json"
            path.write_text(json.dumps(dict(schema="search.trial/1", search=branch, phase="explore",
                selection=proposal, source="sample", input=template, key=opt.KEY)))
            jobs.append([*self.g.app, "experiment", "optimize", path, "--command-id", str(i+1)*32])
        procs = [subprocess.Popen(job, env=self.g.env, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE) for job in jobs]
        results = [p.communicate(timeout=45) for p in procs]
        self.assertEqual(sum(p.returncode == 0 for p in procs), 1, results)
        winner = next(i for i, p in enumerate(procs) if p.returncode == 0)
        retry = subprocess.run(jobs[1-winner], capture_output=True, env=self.g.env, timeout=45)
        self.assertIn(b"search_resource_exhausted admissions", retry.stderr)
        self.assertEqual(len(self.history()["trials"]), 1)
        arm = json.loads(results[winner][0])["references"]
        self.g.cli("experiment", "cancel", arm["experiment"])
        s.apply("release", search=arm["search"], trial=arm["trial"], reason="Never started")
        subprocess.run(jobs[1-winner], capture_output=True, env=self.g.env, timeout=45, check=True)
        self.assertEqual(self.history()["resources"]["admissions"]["available"], 0)


class ServiceFunding(test_admission.Reviewed, ServiceFixture):
    def apply(self, op, error=None, **fields):
        if op != "open":
            fields.setdefault("search", self.search)
        path = self.root / "change.json"
        path.write_text(json.dumps(dict(schema=f"search.{op}/1", **fields)))
        answer = self.cli("experiment", "optimize", path, error=error)
        if answer:
            return answer["references"]

    def open(self, **resources):
        space = {k: dict(limit=dict(value=n, unit="tokens")) for k, n in
                 (("cheap", 32), ("quality", 64))}
        self.search = self.apply("open", policy=opt.policy(
            method=self.method, space=space, baseline="cheap", resources=resources))["search"]

    def reserve(self, error=None):
        offer = self.apply("offer", strategy=dict(name="test", revision=opt.REV, settings={}))
        self.apply("propose", offer=offer["event"], candidate="quality", reason="Compare settings")
        return self.apply("trial", phase="explore", selection=offer["event"], source="sample",
                          input=dict(schema="resolve/1", source="text@1", profile="single@1"),
                          key="BLUE", error=error)

    def start(self):
        self.open(admissions=6, requests=1)
        self.arm = self.reserve()
        self.e = self.arm["experiment"]
        self.run_id = self.arm["runs"][0]
        self.resume = ["experiment", "resume", self.e]

    def history(self):
        return self.cli("experiment", "search", self.search)

    def test_service_limits_are_required_and_supported(self):
        self.open(admissions=3)
        self.reserve(error="unbounded_search_resource requests")
        for unit in ("calls", "tokens", "service_ms", "usd_micros"):
            self.open(admissions=3, requests=1, **{unit: 5})
            self.reserve(error="unsupported_search_resource " + unit)
        self.open(admissions=3, requests=0)
        self.reserve(error="search_resource_exhausted requests")
        self.assertFalse(self.server.paths)
        self.assertFalse(self.history()["trials"])

    def test_reviewed_units_are_reserved_and_charged_once(self):
        self.binding["admission"] = test_admission.priced()
        self.review(1, overrides=dict(limit=dict(value=64, unit="tokens")))
        self.open(admissions=3, requests=1)
        self.reserve(error="unbounded_search_resource service_ms")
        self.open(admissions=3, requests=1, tokens=8192, service_ms=60000, usd_micros=39999)
        self.reserve(error="search_resource_exhausted usd_micros")
        self.assertFalse(self.server.paths)
        self.open(admissions=3, requests=1, tokens=8192, service_ms=60000, usd_micros=40000)
        arm = self.reserve()
        self.cli("experiment", "resume", arm["experiment"])
        self.apply("score", trial=arm["trial"])
        history = self.history()
        for unit, budget in history["resources"].items():
            self.assertEqual(budget["consumed"], history["final_totals"][unit])
            self.assertEqual(budget["available"], budget["ceiling"] - budget["settled"])
        self.assertEqual(history["final_totals"]["tokens"], 3)
        self.assertEqual(history["final_totals"]["usd_micros"], 24)

    def test_reference_must_fit_its_own_assignment_limit(self):
        definitions = json.loads((self.example / "definitions.json").read_bytes())
        held = next(d for d in definitions if d["body"]["kind"] == "workload")
        held["id"] = "validation@1"
        held["body"]["tasks"][0]["input"] = "Respond with BLUE."
        path = self.root / "held-out.json"
        path.write_text(json.dumps(held))
        self.cli("catalog", "register", path)
        self.binding["admission"] = dict(location="fixture", limits=dict(
            tokens=test_admission.limit(128, 128, 64)))
        space = {k: dict(limit=dict(value=n, unit="tokens")) for k, n in
                 (("full", 128), ("quality", 64))}
        records = []
        for source, candidate in (("text@1", "quality"), ("validation@1", "quality"),
                                  ("validation@1", "full")):
            self.review(1, source=source, overrides=space[candidate])
            records.extend(self.binding["reviews"])
        self.binding["reviews"] = records
        self.profile.write_text(json.dumps(self.binding))
        root = self.apply("open", policy=opt.policy(method=self.method, space=space, baseline="full",
                          resources=dict(admissions=9, requests=3, tokens=384)))
        self.search = root["search"]
        trial = self.reserve()
        self.cli("experiment", "resume", trial["experiment"])
        self.apply("score", trial=trial["trial"])
        comparison = self.apply("freeze", candidate="quality", expected=root["baseline"],
                                reason="Require a matched reference")
        before = self.history()
        self.apply("trial", phase="validate", selection=comparison["comparison"], source="sample",
                   input=dict(schema="resolve/1", source="validation@1", profile="single@1"),
                   key="BLUE", error="insufficient_arm_budget tokens")
        self.assertEqual(self.history(), before)
        self.assertEqual(len(self.server.requests), 1)

    def test_unused_service_allocation_returns_only_after_score(self):
        self.binding["inference"]["requests"] = 3
        self.profile.write_text(json.dumps(self.binding))
        self.open(admissions=6, requests=4)
        arm = self.reserve()
        self.cli("experiment", "resume", arm["experiment"])
        before = self.history()["resources"]["requests"]
        self.assertEqual((before["available"], before["settled"], before["retained"]), (1, 1, 2))
        self.apply("score", trial=arm["trial"])
        self.assertEqual(self.history()["resources"]["requests"]["available"], 3)
        self.reserve()
        self.assertEqual(self.history()["resources"]["requests"]["available"], 0)

    def test_unresolved_effect_survives_abandonment_and_replay(self):
        initial, args = earlier(self.cli, self.root / "anchor")
        operation = self.hold_reply(True)
        self.apply("release", trial=self.arm["trial"], reason="Cancelled", error="nonstart_unproven")
        self.apply("abandon", trial=self.arm["trial"], reason="Interrupted")
        self.reserve(error="search_resource_exhausted requests")
        before = self.history()
        unit = before["resources"]["requests"]
        self.assertEqual((unit["available"], unit["settled"], unit["committed"], unit["unresolved"]),
                         (0, 0, 1, 1))
        _, _, positions = recover(self, initial, args, "records", "supervisor", "recovery")
        self.assertEqual(positions["optimization"]["families"][0]["resources"], before["resources"])
        self.assertTrue(positions["held"])
        self.assertEqual(self.history(), before)
        command = ("experiment", "reconcile", self.e, operation, "--command-id", "9"*32)
        self.assertEqual(self.cli(*command), self.cli(*command))
        after = self.history()["resources"]["requests"]
        self.assertEqual((after["available"], after["settled"], after["committed"], after["unresolved"]),
                         (0, 1, 0, 0))
        self.assertEqual(len(self.server.requests), 1)

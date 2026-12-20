"""Authenticated assessment, protected publication and independent review."""
import json
import os
import sqlite3
import subprocess
import time
import unittest
from contextlib import closing

import test_methods as fixture


class Evaluations(unittest.TestCase):
    setUp = fixture.Methods.setUp
    tearDown = fixture.Methods.tearDown
    bind = fixture.Methods.bind
    cli = fixture.Methods.cli

    @classmethod
    def setUpClass(cls):
        fixture.Methods.setUpClass.__func__(cls)
        # A separate target directory keeps the original role bytes frozen.
        build = fixture.ROOT / "target" / "review-fixture"
        subprocess.run(["cargo", "build", "--manifest-path", "tests/fixture/Cargo.toml",
                        "--target-dir", build, "--release", "--target", "wasm32-unknown-unknown",
                        "--locked", "--offline", "--features", "review"], cwd=fixture.ROOT,
                       env=dict(os.environ, FIXTURE_CANARY=str(cls.canary),
                                FIXTURE_ENDPOINT="127.0.0.1:%s" % cls.endpoint.getsockname()[1]),
                       check=True)
        cls.second = build / "wasm32-unknown-unknown/release/method_fixture.wasm"

    @classmethod
    def tearDownClass(cls):
        fixture.Methods.tearDownClass.__func__(cls)

    def prepare(self, fault=None, missing=False):
        jobs = [fixture.task("left", {"out": [1]}), fixture.task("right", {"out": [2]})]
        keys = fixture.keys(left=[[1]], right=[[2]])
        if missing:
            del keys["digests"]["right"]
        self.inputs = [fixture.save(self.root / "plan", fixture.fixture(jobs, fault=fault)),
                       "--key", fixture.save(self.root / "key", keys)]
        self.scope = self.cli("plan", *self.inputs)["evaluation_scope"]
        self.original = self.profile.read_bytes()

    def approve(self, **overrides):
        p = json.loads(self.original)
        module = dict(file=str(self.second), sha256=fixture.sha(self.second.read_bytes()))
        self.assertNotEqual(p["roles"]["assessor"]["sha256"], module["sha256"])
        p["roles"].update(assessor=module, checker=module)
        proof = self.root / "review"
        proof.write_bytes(b"bounded synthetic fixture comparison")
        policy = dict(revision="direct.2", criterion="fixture.1", scope="submission",
                      scope_sha=self.scope, rule="latest_checked", issuer="reviewer",
                      limitations="Synthetic data only", evidence_sha=fixture.sha(proof.read_bytes()),
                      expires=int(time.time())+600, assessor_sha=module["sha256"],
                      checker_sha=module["sha256"], checker_key=True)
        p["evaluation"] = dict(file=str(proof), approval=policy | overrides)
        fixture.save(self.profile, p)
        return p

    def start(self, steps=4):
        refs = self.cli("experiment", "start", *self.inputs)["references"]
        self.e, self.run = refs["experiment"], refs["runs"][0]
        self.action("resume", "--steps", str(steps))
        return self.show()

    def action(self, name, *args, **options):
        return self.cli("experiment", name, self.e, *args, **options)

    def show(self):
        return self.action("show")

    def commission(self, prior, kind, ok=True, *more):
        result = self.action("reassess", self.run, "--previous", prior["id"],
                             "--target", prior["target"], "--kind", kind, "--funding", "audit",
                             "--reason", "compare sealed digests", *more, ok=ok)
        if result:
            return result["references"]["evaluation"]

    def test_independent_qualification_is_report_bound(self):
        from test_measurement import work, proof
        self.prepare()
        self.approve()
        first, = self.start()["evaluations"]
        def doc(schema, **kw):
            return fixture.save(self.root / "change", dict(schema=schema+"/1", **kw))
        def govern(schema, **kw):
            self.cli("governance", "apply", doc(schema, **kw))
        def review(ev, ok, **kw):
            args = dict(evaluation=ev["id"], report_sha=ev["report_sha"],
                        method_sha=ev["method_sha"], proof=proof("auditor")) | kw
            self.cli("--on-behalf-of", "auditor", "experiment", "measure", self.e,
                     doc("qualification", **args), ok=ok)
        def compute():
            key = self.action("measure", doc("compute", name="credit", revision=1))["references"]["measurement"]
            return key, self.action("measurement", key, "--replay")["output"]["groups"][0]
        self.action("measure", doc("metric", metric=work(criteria=["fixture.1"], eligibility="independent",
                                                        perspective="retrospective")))
        until = int(time.time())+600
        # The named issuer of this evaluation policy cannot also supply
        # independent qualification, even with every required action grant.
        govern("actor.create", actor="reviewer", roles=["evaluator"], kind="human")
        govern("representation.issue", actor="reviewer", action="*", target="*", expires=until)
        for action in ["read", "evaluate", "qualify"]:
            govern("grant.issue", subject="reviewer", action=action, target=self.e,
                   parent=None, delegable=False, expires=until)
        self.cli("--on-behalf-of", "reviewer", "experiment", "measure", self.e,
                 doc("qualification", evaluation=first["id"], report_sha=first["report_sha"],
                     method_sha=first["method_sha"], proof=proof("reviewer")), ok=False)
        self.assertEqual(self.show()["evaluations"][0]["report_sha"], first["report_sha"])
        self.assertEqual(compute()[1]["status"], "unsupported")
        govern("actor.create", actor="auditor", roles=["evaluator"], kind="human")
        govern("representation.issue", actor="auditor", action="*", target="*", expires=until)
        for action in ["read", "evaluate", "qualify"]:
            if action == "qualify":
                review(first, False)
            govern("grant.issue", subject="auditor", action=action, target=self.e,
                   parent=None, delegable=False, expires=until)
        review(first, False, report_sha="f"*64)
        review(first, False, proof=proof("other"))
        self.assertEqual(compute()[1]["status"], "unsupported")
        review(first, True)
        key, approved = compute()
        self.assertEqual((approved["status"], approved["count"]), ("measured", "2"))
        ev = self.commission(first, "repeat")
        self.action("evaluate", ev)
        second = self.show()["evaluations"][-1]
        self.assertEqual(compute()[1]["status"], "unsupported")
        review(second, False, report_sha=first["report_sha"])
        review(second, True)
        self.assertEqual(compute()[1]["count"], "2")
        # A separately qualified passing retry supplies another target for
        # each task, while both runs share one planned repetition.
        retry = self.action("retry", self.run)["references"]["run"]
        self.action("resume")
        after = self.show()
        third, = [ev for ev in after["evaluations"] if ev["source_run"] == retry]
        self.assertNotEqual(third["target"], second["target"])
        review(third, True)
        latest, group = compute()
        self.assertEqual(group["count"], "2")
        rows = self.action("measurement", latest, "--replay")["input"]["data"]["results"]
        self.assertEqual({r["evaluation"] for r in rows}, {second["id"], third["id"]})
        self.assertEqual(len(rows), 4)
        self.assertTrue(all(r["eligible"] and r["verdict"] == "pass" for r in rows))
        self.assertEqual(self.action("measurement", key, "--replay")["output"]["groups"], [approved])

    def test_renew_expired_qualification_keeps_measurement_cutoffs(self):
        from test_measurement import work, proof
        self.prepare()
        self.approve()
        before = self.start()
        first, = before["evaluations"]
        def doc(schema, **kw):
            return fixture.save(self.root / "change", dict(schema=schema+"/1", **kw))
        def govern(schema, **kw):
            return self.cli("governance", "apply", doc(schema, **kw))
        def qualify(actor, evidence, command, ok=True, **kw):
            args = dict(evaluation=first["id"], report_sha=first["report_sha"],
                        method_sha=first["method_sha"], proof=evidence) | kw
            return self.cli("--on-behalf-of", actor, "experiment", "measure", self.e,
                            doc("qualification", **args), "--command-id", command*32, ok=ok)
        def compute():
            key = self.action("measure", doc("compute", name="credit", revision=1))["references"]["measurement"]
            return key, self.action("measurement", key, "--replay")
        def check(result, revision, issuer, count):
            self.assertEqual(result["output"]["groups"][0]["count"], count)
            rows = result["input"]["data"]["results"]
            self.assertEqual(len(rows), 2)
            for row in rows:
                self.assertEqual(row["reviewer"], issuer)
                self.assertEqual(row["qualification"]["revision"], revision)
                self.assertEqual(row["reviewed"], first["report_sha"])

        self.action("measure", doc("metric", metric=work(criteria=["fixture.1"], eligibility="independent")))
        until = int(time.time())+600
        for actor in ["auditor", "successor"]:
            govern("actor.create", actor=actor, roles=["evaluator"], kind="human")
            govern("representation.issue", actor=actor, action="*", target="*", expires=until)
            for action in ["read", "evaluate", "qualify"]:
                grant = govern("grant.issue", subject=actor, action=action, target=self.e,
                               parent=None, delegable=False, expires=until)
        expires = int(time.time())+4
        prior = dict(proof("auditor"), expires=expires)
        first_receipt = qualify("auditor", prior, "1")
        self.assertEqual(first_receipt["references"]["revision"], 1)
        key, original = compute()
        check(original, 1, "auditor", "2")
        while int(time.time()) < expires:
            time.sleep(.05)
        expired_key, expired = compute()
        check(expired, 1, "auditor", "0")
        self.assertEqual(expired["output"]["groups"][0]["status"], "unsupported")
        renewal = proof("successor")
        qualify("successor", renewal, "2", False, method_sha="0"*64)
        qualify("successor", prior, "3", False)
        govern("grant.revoke", grant=grant["grant"], revision=grant["revision"])
        qualify("successor", renewal, "4", False)
        govern("grant.issue", subject="successor", action="qualify", target=self.e,
               parent=None, delegable=False, expires=until)
        receipt = qualify("successor", renewal, "5")
        self.assertEqual(receipt["references"]["revision"], 2)
        self.assertEqual(qualify("successor", renewal, "5"), receipt)
        self.assertEqual(qualify("auditor", prior, "1"), first_receipt)
        check(compute()[1], 2, "successor", "2")
        rows = self.action("measurements")["qualifications"]
        self.assertEqual([(r["revision"], r["reviewer"]) for r in rows], [(1,"auditor"), (2,"successor")])
        for k, result in [(key, original), (expired_key, expired)]:
            self.assertEqual(self.action("measurement", k, "--replay"), result)
        after = self.show()
        for field in ("evaluations", "operations", "assessments", "result_revisions", "charges", "reservations"):
            self.assertEqual(after[field], before[field])
        self.cli("integrity")

    def test_missing_required_criterion_prevents_failure(self):
        from test_measurement import work
        self.prepare()
        fixture.save(self.root / "key", fixture.keys(left=[[9]], right=[[2]]))
        self.scope = self.cli("plan", *self.inputs)["evaluation_scope"]
        self.approve()
        self.assertEqual({a["verdict"] for a in self.start()["assessments"]}, {"pass","fail"})
        for n, criteria in enumerate([["fixture.1"], ["fixture.1", "missing"]], 1):
            path = self.root / "change"
            self.action("measure", fixture.save(path, dict(schema="metric/1",
                        metric=dict(work(criteria=criteria), revision=n))))
            key = self.action("measure", fixture.save(path, dict(schema="compute/1",
                              name="credit",revision=n)))["references"]["measurement"]
            row, = self.action("measurement", key, "--replay")["output"]["groups"]
            self.assertEqual(row["tasks"], {"left":"fail","right":"pass"} if n==1 else
                             {"left":"inconclusive","right":"inconclusive"})
            self.assertEqual(row["count"], "1" if n==1 else "0")

    def test_correct_repeat_explore_and_preserve(self):
        self.prepare(fault="misgrade")
        before = self.start()
        first, = before["evaluations"]
        self.assertEqual(first["outcome"], "disputed")
        self.assertEqual({a["limitation"] for a in before["assessments"]}, {"checker_disagreement"})
        self.assertEqual(before["credited_tasks"], [])
        self.assertEqual(before["runs"][0]["state"], "completed")
        report = self.action("evaluation-report", first["id"])
        self.assertFalse(report["events"][-1]["agrees"])
        original = self.cli("show", self.run)["record_sha"]
        self.action("charge", before["operations"][0]["id"], "--unit", "ticks", "--amount", "11",
                    "--report-id", "unrelated")
        self.action("conclude", "--findings", "original comparison")
        self.commission(first, "correction", False)
        self.approve(corrects=first["method_sha"])
        self.commission(dict(first, target="0"*64), "correction", False)
        args = [first, "correction", True, "--command-id", "a"*32]
        second = self.commission(*args)
        self.assertEqual(second, self.commission(*args))
        self.commission(first, "correction", False)
        self.action("evaluate", second, "--steps", "1")
        self.assertEqual(self.show()["activities"][-1]["state"], "finalizing")
        cmd = ["evaluate", second, "--command-id", "b"*32]
        self.assertEqual(self.action(*cmd), self.action(*cmd))
        revised = self.show()
        self.assertEqual(len(revised["credited_tasks"]), 2)
        self.assertEqual(revised["assessments"][:2], before["assessments"])
        self.assertEqual(revised["evaluations"][0], first)
        self.assertEqual(revised["result_revisions"][:2], before["result_revisions"])
        for new, old in zip(revised["result_revisions"][2:], before["result_revisions"]):
            self.assertEqual(new["predecessor"], old["id"])
            self.assertEqual(new["target"], old["target"])
            self.assertEqual(new["perspective"], "retrospective")
        self.assertEqual(revised["activities"][-1]["funding"], "audit")
        self.assertEqual(revised["evaluations"][-1]["input_sha"], first["input_sha"])
        self.assertNotEqual(revised["evaluations"][-1]["method_sha"], first["method_sha"])
        self.assertEqual(self.action("evaluation-report", first["id"]), report)
        self.assertEqual(self.action("evaluation-report", second)["inputs"], report["inputs"])
        self.assertEqual([j["verdict"] for j in report["judgments"]], ["inconclusive"]*2)
        self.assertEqual(report["qualification"], "unverified")
        self.assertEqual(self.action("evaluation-report", second)["qualification"], "operator_evidence")
        self.approve()
        repeat = self.commission(revised["evaluations"][-1], "repeat")
        self.action("evaluate", repeat)
        prior = self.show()["evaluations"][-1]
        self.approve(criterion="new.1", corrects=prior["method_sha"])
        self.commission(prior, "correction", False)
        self.approve(criterion="new.1")
        self.commission(prior, "repeat", False)
        exploratory = self.commission(prior, "exploratory")
        self.action("evaluate", exploratory)
        after = self.show()
        self.assertEqual(after["result_revisions"][-1]["perspective"], "exploratory")
        self.assertEqual(after["runs"], before["runs"])
        self.assertEqual(after["attempts"], before["attempts"])
        self.assertEqual(after["credited_tasks"], revised["credited_tasks"])
        self.assertEqual([o["action"] for o in after["operations"]], ["execute"]+["assess","check"]*4)
        self.assertEqual(after["accounting"], "outstanding")
        self.assertEqual(after["findings"], "original comparison")
        self.assertEqual(after["state"], "concluded")
        self.assertEqual(self.cli("show", self.run)["record_sha"], original)
        self.assertTrue(all(a["state"] == "closed" for a in after["assignments"]))
        self.cli("integrity")

    def expired_review(self, steps):
        self.prepare()
        initial = self.start()
        first, = initial["evaluations"]
        source = self.cli("show", self.run)["record_sha"]
        report = self.action("evaluation-report", first["id"])
        self.action("charge", initial["operations"][0]["id"], "--unit", "ticks", "--amount", "11",
                    "--report-id", "unrelated")
        self.action("conclude", "--findings", "retained conclusion")
        until = int(time.time()) + 5
        self.approve(expires=until, corrects=first["method_sha"])
        ev = self.commission(first, "correction")
        if steps:
            self.action("evaluate", ev, "--steps", "1")
        before = self.show()
        activity = before["activities"][-1]
        self.assertEqual(activity["state"], "finalizing" if steps else "pending")
        evidence = self.home / "records" / ev
        events = {p: p.read_bytes() for p in evidence.glob("*.json")}
        if steps:
            self.assertTrue(activity["evidence"])
            self.assertEqual(len(events), 2)
        time.sleep(max(0, until - time.time() + 0.05))
        self.action("evaluate", ev, ok=False)
        self.approve()
        self.commission(before["evaluations"][-1], "repeat", False)
        self.profile.unlink()
        command = ["cancel-evaluation", ev, "--command-id", "c"*32]
        receipt = self.action(*command)
        self.assertEqual(receipt["references"]["state"], "cancelled")
        self.assertEqual(self.action(*command), receipt)
        self.action("cancel-evaluation", ev, ok=False)
        after = self.show()
        self.assertEqual(after["state"], "concluded")
        self.assertEqual(after["findings"], "retained conclusion")
        self.assertEqual(after["accounting"], "outstanding")
        self.assertEqual(after["obligations"][0]["amount"], "11")
        self.assertEqual(after["activities"][-1]["evidence"], activity["evidence"])
        self.assertEqual(after["evaluations"][-1]["gap"], "owner_cancelled")
        self.assertIsNone(after["evaluations"][-1]["report_sha"])
        self.assertEqual(events, {p: p.read_bytes() for p in evidence.glob("*.json")})
        for k in ("operations", "assignments", "charges", "reservations", "obligations", "attempts", "runs"):
            self.assertEqual(after[k], before[k], k)
        for k in ("assessments", "result_revisions", "credited_tasks"):
            self.assertEqual(after[k], initial[k], k)
        for view, held in [(before, steps), (after, 0)]:
            balance, = [b for b in view["balances"] if b["level"] == "experiment" and b["unit"] == "admissions"]
            self.assertEqual((balance["consumed"], balance["committed"]), (3+steps, held))
        self.assertEqual(self.action("evaluation-report", first["id"]), report)
        self.action("evaluation-report", ev, ok=False)
        self.assertEqual(self.cli("show", self.run)["record_sha"], source)
        self.approve()
        self.action("evaluate", ev, ok=False)
        successor = self.commission(after["evaluations"][-1], "repeat")
        self.assertEqual(self.action(*command), receipt)
        self.action("evaluate", successor)
        final = self.show()
        self.assertEqual(final["evaluations"][-1]["predecessor"], ev)
        self.assertEqual([r["predecessor"] for r in final["result_revisions"][2:]],
                         [r["id"] for r in initial["result_revisions"]])
        self.assertEqual(final["obligations"], after["obligations"])
        self.cli("integrity")

    def test_expiry_before_assessment_after_conclusion(self):
        self.expired_review(0)

    def test_expiry_between_roles_after_conclusion(self):
        self.expired_review(1)

    def test_failed_correction_changes_method_but_cannot_select_a_result(self):
        self.prepare()
        initial = self.start()
        first, = initial["evaluations"]
        self.approve(corrects=first["method_sha"])
        ev = self.commission(first, "correction")
        (self.home / "reports" / (ev + ".json")).write_bytes(b"conflict")
        self.action("evaluate", ev)
        failed = self.show()
        latest = failed["evaluations"][-1]
        self.assertNotEqual(latest["method_sha"], first["method_sha"])
        self.assertIsNone(latest["report_sha"])
        self.assertEqual(latest["gap"], "report_publication_failed")
        self.action("cancel-evaluation", ev, ok=False)
        self.approve(revision="direct.3", corrects=first["method_sha"])
        self.commission(latest, "correction", False)
        self.approve()
        successor = self.commission(latest, "repeat")
        self.action("evaluate", successor, "--steps", "1")
        for view in (failed, self.show()):
            for k in ("assessments", "result_revisions", "credited_tasks"):
                self.assertEqual(view[k], initial[k])
        self.action("evaluate", successor)
        final = self.show()
        self.assertEqual(final["evaluations"][-1]["method_sha"], latest["method_sha"])
        self.assertEqual([r["predecessor"] for r in final["result_revisions"][2:]],
                         [r["id"] for r in initial["result_revisions"]])
        self.cli("integrity")

    def test_swapped_attempts_under_valid_manifest_rejected(self):
        self.prepare(fault="swap")
        self.approve(scope="attempts")
        state = self.start()
        self.assertEqual(len(state["assessment_targets"]), 2)
        self.assertEqual(state["operations"][-1]["state"], "failed")
        self.assertEqual(state["runs"][0]["state"], "completed")
        self.assertEqual(state["assessments"], [])
        self.assertEqual(state["operations"][-1]["action"], "assess")
        self.assertEqual(self.cli("show", self.run)["failure"]["reason"], "invalid_reply")

    def test_exact_attempt_keys_and_inconclusive(self):
        self.prepare(missing=True)
        self.approve(scope="attempts")
        state = self.start()
        self.assertEqual([a["verdict"] for a in state["assessments"]], ["pass", "inconclusive"])
        self.assertEqual(len(state["credited_tasks"]), 1)
        first, second = state["assessments"]
        with closing(sqlite3.connect(self.home / "controller.sqlite")) as db:
            db.execute("PRAGMA foreign_keys=ON")
            with self.assertRaises(sqlite3.IntegrityError):
                db.execute("UPDATE assessments SET task=? WHERE id=?", (second["task"],first["id"]))
            db.rollback()
        self.cli("integrity")

    def test_scoped_run_and_evidence_loss(self):
        self.prepare()
        self.approve(scope="run")
        state = self.start()
        finding, = state["assessments"]
        self.assertIsNone(finding["task"])
        self.assertEqual(finding["verdict"], "pass")
        self.assertEqual(state["credited_tasks"], [])
        prior, = state["evaluations"]
        second = self.commission(prior, "repeat")
        root = self.home / "published" / self.run
        item = next((root / "objects").iterdir())
        item.rename(self.root / "removed")
        self.action("evaluate", second)
        after = self.show()
        self.assertEqual(state["operations"], after["operations"])
        self.assertEqual(after["assessments"][-1]["verdict"], "inconclusive")
        self.assertEqual(after["assessments"][-1]["limitation"], "evidence_unavailable")
        self.assertEqual(after["runs"], state["runs"])
        self.assertEqual(self.action("evaluation-report", second)["events"], [])

    def test_approval_freeze_and_report_tamper(self):
        self.prepare()
        first, = self.start()["evaluations"]
        self.approve(scope_sha="f"*64)
        self.commission(first, "exploratory", False)
        self.approve(expires=1)
        self.commission(first, "exploratory", False)
        self.approve()
        (self.root / "review").write_bytes(b"different evidence")
        self.commission(first, "exploratory", False)
        profile = self.approve()
        second = self.commission(first, "exploratory")
        self.approve(revision="changed")
        self.action("evaluate", second, ok=False)
        self.assertEqual(len(self.show()["operations"]), 3)
        fixture.save(self.profile, profile)
        self.action("evaluate", second)
        path = self.home / "reports" / (second + ".json")
        path.rename(self.root / "authentic")
        path.write_bytes(b"{}")
        self.action("evaluation-report", second, ok=False)
        self.assertEqual(self.show()["evaluations"][0], first)

    def test_evaluation_cannot_draw_new_money_from_a_different_installation(self):
        self.prepare()
        profile = json.loads(self.original)
        profile["admission"] = dict(limits=dict(admissions=dict(total=3, activity=2, assignment=1)))
        fixture.save(self.profile, profile)
        before = self.start()
        first, = before["evaluations"]
        self.approve()
        self.commission(first, "exploratory", False)
        after = self.show()
        for key in ("activities", "operations", "assignments", "assessments", "balances", "charges"):
            self.assertEqual(before[key], after[key])

    def test_cancel_review_preserves_source_and_returns_unused_share(self):
        self.prepare()
        before = self.start()
        self.approve()
        second = self.commission(before["evaluations"][0], "exploratory")
        self.action("evaluate", second, "--steps", "1")
        self.action("cancel")
        after = self.show()
        self.assertEqual(after["activities"][-1]["state"], "cancelled")
        self.assertEqual(after["attempts"], before["attempts"])
        self.assertEqual(after["assessments"], before["assessments"])
        self.assertEqual(after["evaluations"][0], before["evaluations"][0])
        self.assertEqual(after["operations"][-1]["action"], "assess")
        self.assertTrue(all(r["released_by"] for r in after["reservations"]))
        self.action("evaluate", second, ok=False)
        self.cli("integrity")

    def test_conflicting_report_is_never_selected(self):
        self.prepare()
        state = self.start(3)
        ev, = state["evaluations"]
        folder = self.home / "reports"
        folder.mkdir(exist_ok=True)
        (folder / (ev["id"]+".json")).write_bytes(b"wrong")
        self.action("resume")
        after = self.show()
        self.assertEqual(after["activities"][-1]["reason"], "report_publication_failed")
        self.assertEqual(after["result_revisions"], [])
        self.assertIsNone(after["evaluations"][0]["report_sha"])
        self.assertEqual(after["runs"][0]["state"], "completed")
        self.assertEqual(len(after["operations"]), 3)

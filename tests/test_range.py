"""Eligibility today and reproducibility of prior inference measurements."""
import hashlib
import json
import os
import subprocess
import time
from unittest.mock import patch

import test_inference
from test_load import Fixture, events, proof
from test_streaming import SseHandler


class Freshness(Fixture):
    def measure_original(self):
        self.begin()
        self.cli(*self.resume)
        self.window("ram", self.times())
        historical = self.compute()
        self.assertEqual(self.query()["point"]["status"], "qualified")
        return historical

    def test_essential_loss_outside_selected_chain(self):
        old = self.measure_original()
        self.apply("source", registration=self.source("other"))
        self.apply("gap", source="other", first="1", last="1", reason="lost")
        self.assertEqual(self.action("measurements", "--detail")["collection"]["blocked"], "essential_loss")
        self.assertEqual(self.action("measurement", self.cut, "--replay"), old)
        self.query(error="stale or unavailable")
        self.assertFalse(self.compute(2)["output"]["covered"])

    def test_later_retry_invalidates_current_range(self):
        old = self.measure_original()
        self.action("retry", self.run_id)
        self.assertEqual(self.action("measurement", self.cut, "--replay"), old)
        self.query(error="stale or unavailable")
        self.cli(*self.resume)
        point, = self.compute(2)["output"]["points"]
        self.assertIn("retry_changed_load", point["gaps"])
        self.assertEqual(point["reliability"]["planned"], 1)
        self.assertEqual(point["reliability"]["positions"], 2)

    def test_cross_point_discovery_drift_with_essential_meter(self):
        class Drift(SseHandler):
            def do_GET(self):
                self.respond({"data": [{"id": self.server.model}, {"id": str(len(self.server.requests))}]})
        self.server.RequestHandlerClass = Drift
        self.begin(axes=[dict(field="limit", values=[dict(value=v, unit="tokens") for v in (32, 64)])])
        for _ in range(2):
            self.cli(*self.resume)
        self.window("ram", self.times())
        output = self.compute()["output"]
        self.assertEqual(output["covered"], [])
        self.assertEqual(len(output["points"]), 2)
        self.assertEqual(len({p["models_sha"][0] for p in output["points"]}), 2)
        self.assertTrue(all(p["gaps"] == ["discovery_changed"] for p in output["points"]))
        self.assertEqual(output["meter"]["windows"][0]["priority"], "essential")

    def test_optional_meter_cannot_prove_required_limit(self):
        self.begin()
        self.cli(*self.resume)
        self.window("ram", self.times(), priority="optional")
        self.apply("metric", metric=self.definition(), error="essential hardware")


class Corrected(Fixture):
    def configure(self, *args, **kw):
        super().configure(*args, **kw)
        preview = self.cli("plan", self.example / "preview.json", "--key", self.example / "key.json")
        self.scope = preview["evaluation_scope"]
        self.until = int(time.time()) + 600
        self.approve("original")

    def approve(self, revision, corrects=None):
        file = self.root / "review"
        file.write_bytes(b"synthetic chat evaluation " + revision.encode())
        roles = self.binding["roles"]
        approval = dict(revision=revision, criterion="chat.1", scope="submission", scope_sha=self.scope,
                        rule="latest_checked", issuer="reviewer", limitations="Synthetic check only",
                        evidence_sha=hashlib.sha256(file.read_bytes()).hexdigest(), expires=self.until,
                        assessor_sha=roles["assessor"]["sha256"], checker_sha=roles["checker"]["sha256"],
                        checker_key=True, corrects=corrects)
        self.binding["evaluation"] = dict(file=str(file), approval=approval)
        self.profile.write_text(json.dumps(self.binding))

    def review(self, ev, **changes):
        change = dict(schema="qualification/1", evaluation=ev["id"], report_sha=ev["report_sha"],
                      method_sha=ev["method_sha"], proof=proof("auditor") | changes)
        self.cli("--on-behalf-of", "auditor", "experiment", "measure", self.e, self.save(change))

    def original(self, eligibility="independent"):
        self.begin(eligibility=eligibility)
        self.cli(*self.resume)
        self.window("ram", self.times())

        def govern(schema, **fields):
            self.cli("governance", "apply", self.save(dict(schema=schema+"/1", **fields)))
        govern("actor.create", actor="auditor", roles=["evaluator"], kind="human")
        govern("representation.issue", actor="auditor", action="*", target="*", expires=self.until)
        for action in ("read", "evaluate", "qualify"):
            govern("grant.issue", subject="auditor", action=action, target=self.e,
                   parent=None, delegable=False, expires=self.until)
        ev, = self.show()["evaluations"]
        self.review(ev)
        return ev

    def definition(self, rev=1, perspective="original", eligibility="independent", **kw):
        metric = super().definition(rev, **kw)
        metric["work"].update(eligibility=eligibility, perspective=perspective)
        return metric

    def commission(self, ev):
        self.approve("corrected", ev["method_sha"])
        return self.action("reassess", self.run_id, "--previous", ev["id"], "--target", ev["target"],
                           "--kind", "correction", "--funding", "review",
                           "--reason", "correct synthetic scoring")["references"]["evaluation"]

    def test_proof_renewal_shortens_validity_without_rewriting_replay(self):
        ev = self.original()
        old = self.compute()
        first = self.cut
        self.assertEqual(self.query()["expires"], self.until)
        command = [*self.cmd, "experiment", "measurement", self.e, first, "--replay"]
        before = subprocess.check_output(command, env=self.env, timeout=45)
        expires = int(time.time()) + 7
        self.review(ev, expires=expires, limitations="short window")
        with self.subTest(stage="superseded"):
            self.query(error="qualification_changed")
        fresh = self.compute(2)
        selected, = fresh["input"]["data"]["results"]
        self.assertEqual(selected["qualification"]["revision"], 2)
        self.assertEqual(self.query()["expires"], expires)
        time.sleep(max(0, expires - time.time()) + .1)
        self.query(error="stale or unavailable")
        self.assertFalse(self.compute(3)["output"]["covered"])
        self.cut = first
        self.assertGreater(old["output"]["expires"], time.time())
        self.assertEqual(subprocess.check_output(command, env=self.env, timeout=45), before)
        self.assertEqual(self.action("measurement", first, "--replay"), old)
        self.assertEqual(len(self.server.requests), 1)
        self.query(error="qualification_changed")

    def test_proof_renewal_extension_and_changed_conditions_require_fresh_cut(self):
        ev = self.original()
        self.review(ev, expires=self.until - 100)
        self.compute()
        self.assertEqual(self.query()["expires"], self.until - 100)
        self.review(ev, expires=self.until - 50)
        with self.subTest(stage="extension"):
            self.query(error="qualification_changed")
        self.compute(2)
        self.assertEqual(self.query()["expires"], self.until - 50)
        self.review(ev, expires=self.until - 50, conditions="changed conditions")
        with self.subTest(stage="conditions"):
            self.query(error="qualification_changed")
        fresh = self.compute(3)
        result, = fresh["input"]["data"]["results"]
        self.assertEqual(result["qualification"]["conditions"], "changed conditions")
        self.assertEqual(self.query()["expires"], self.until - 50)
        self.assertEqual(len(self.server.requests), 1)

    def test_diagnostic_cut_does_not_depend_on_proof_renewal(self):
        ev = self.original(eligibility="diagnostic")
        old = self.compute(eligibility="diagnostic")
        before = self.query()
        self.review(ev, expires=self.until - 100)
        self.assertEqual(self.query(), before)
        self.assertEqual(self.action("measurement", self.cut, "--replay"), old)
        self.assertEqual(len(self.server.requests), 1)

    def test_commission_supersession_and_qualified_correction(self):
        ev = self.original()
        old = self.compute()
        old_id = self.cut
        self.assertEqual(self.query()["point"]["status"], "qualified")
        revised = self.commission(ev)
        self.query(error="stale or unavailable")
        self.assertIn("method_under_correction", self.compute(2)["output"]["points"][0]["gaps"])
        self.action("evaluate", revised)
        new = self.show()["evaluations"][-1]
        self.assertEqual(new["id"], revised)
        stale = self.compute(3)
        self.assertFalse(stale["output"]["covered"])
        self.assertIn("newer_result", stale["output"]["points"][0]["gaps"])
        unsupported = self.compute(4, perspective="retrospective")
        self.assertFalse(unsupported["output"]["covered"])
        self.assertFalse(unsupported["input"]["data"]["results"][0]["eligible"])
        self.review(new)
        fresh = self.compute(5, perspective="retrospective")
        result, = fresh["input"]["data"]["results"]
        self.assertEqual(result["evaluation"], revised)
        self.assertTrue(result["eligible"])
        self.assertEqual(self.query()["point"]["status"], "qualified")
        self.assertEqual(fresh["output"]["expires"], self.until)
        self.review(ev, limitations="renewal of the unselected original")
        self.assertEqual(self.query()["point"], fresh["output"]["points"][0])
        old_links = self.action("impact", "method", ev["method_sha"])["measurements"]
        self.assertIn(old_id, old_links)
        self.assertNotIn(self.cut, old_links)
        self.assertIn(self.cut, self.action("impact", "result", result["id"])["measurements"])
        self.cut = old_id
        self.query(error="stale or unavailable")
        self.assertEqual(self.action("measurement", old_id, "--replay"), old)
        self.assertEqual(len(self.server.requests), 1)

    def test_shared_method_defect_does_not_disclose_other_experiment(self):
        original = self.original()
        historical = self.compute()
        experiment = self.e
        peer = self.cli("experiment", "start", self.input, "--key", self.example / "key.json",
                        "--expect", self.preview)["references"]
        self.e = peer["experiment"]
        self.run_id, = peer["runs"]
        self.action("resume")
        ev, = self.show()["evaluations"]
        self.assertEqual(ev["method_sha"], original["method_sha"])
        review = self.commission(ev)
        self.e = experiment
        self.assertEqual(self.action("measurement", self.cut, "--replay"), historical)
        self.query(error="stale or unavailable")
        fresh = self.compute(2, perspective="retrospective")
        self.assertEqual(fresh["output"]["points"][0]["gaps"], ["method_under_correction"])
        for private in (peer["experiment"], self.run_id, ev["id"], review):
            self.assertNotIn(private, json.dumps(fresh))

    def test_expired_report_review_cannot_support_current_or_fresh_range(self):
        ev = self.original()
        revised = self.commission(ev)
        self.action("evaluate", revised)
        report = self.show()["evaluations"][-1]
        expires = int(time.time()) + 5
        self.review(report, expires=expires)
        old = self.compute(perspective="retrospective")
        self.assertEqual(self.query()["expires"], expires)
        time.sleep(max(0, expires - time.time()) + .1)
        self.query(error="stale or unavailable")
        self.assertEqual(self.action("measurement", self.cut, "--replay"), old)
        self.assertFalse(self.compute(2, perspective="retrospective")["output"]["covered"])

    def test_negative_corrected_verdict_is_not_a_pass(self):
        def incorrect(n):
            reply = events(self.server.model)
            reply[2]["choices"][0]["delta"]["content"] = "GR"
            return reply
        self.server.events = incorrect
        ev = self.original()
        self.action("evaluate", self.commission(ev))
        self.review(self.show()["evaluations"][-1])
        measured = self.compute(perspective="retrospective")
        result, = measured["input"]["data"]["results"]
        self.assertTrue(result["eligible"])
        self.assertEqual(result["verdict"], "fail")
        self.assertIn("quality_not_established", measured["output"]["points"][0]["gaps"])
        self.query(error="outside qualified")


class Historical(Fixture):
    def setUp(self):
        binary = os.environ.get("ISOBENCH_M18")
        if not binary:
            self.skipTest("supply pinned controller via ISOBENCH_M18")
        self.assertEqual(subprocess.check_output([binary, "--version"], text=True).strip(), "isobench 0.18.0")
        with patch.object(test_inference, "BIN", binary):
            super().setUp()

    def test_legacy_cut_replays_without_current_eligibility(self):
        self.begin()
        self.cli(*self.resume)
        self.window("ram", self.times())
        old = self.compute()
        self.assertEqual(old["output"]["schema"], "operating-range/1")
        self.assertEqual(self.query()["point"]["reliability"]["issued"], 1)
        checkpoint = self.cli("integrity")
        self.stop()
        self.cmd = [test_inference.BIN, *self.offline[1:]]
        self.assertEqual(self.action("measurement", self.cut, "--replay"), old)
        self.query(error="stale or unavailable")
        self.apply("metric", metric=self.definition(2), error="schema 1700 requires integrity --upgrade")
        self.assertEqual(self.cli("integrity"), checkpoint)
        self.cli("integrity", "--upgrade")
        self.assertEqual(self.action("measurement", self.cut, "--replay"), old)
        self.query(error="stale or unavailable")
        fresh = self.compute(2)
        self.assertEqual(fresh["output"]["schema"], "operating-range/2")
        self.assertEqual(self.query()["point"]["reliability"]["dispatched"], 1)
        self.assertEqual(len(self.server.requests), 1)

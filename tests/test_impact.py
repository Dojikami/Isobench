"""Reverse references at distinct measurement and analysis cutoffs."""
import json
import os
import subprocess
import unittest
from unittest.mock import patch

import test_analysis as analysis
import test_governance as gov
import test_measurement as meter


class Links:
    make = analysis.Analysis.make
    inspect = analysis.Analysis.inspect

    def expect_links(self, kind, ref, cuts, findings, **kw):
        with self.subTest(kind=kind, reference=ref):
            result = self.m.action("impact", kind, ref, **kw)
            self.assertEqual(result["unverified_legacy_cuts"], [])
            self.assertCountEqual(result["measurements"], cuts)
            self.assertCountEqual([r["analysis"] for r in result["analyses"]], findings)

    def work_finding(self):
        spec = analysis.specification(self.m.last, value="count", tolerance="0")
        return self.make(spec)["references"]["analysis"]


class Impact(Links, unittest.TestCase):
    setUp = analysis.Analysis.setUp

    def test_run_source_and_later_analysis_context(self):
        m = self.m
        m.setup_meter(resume=False, run=m.run)
        m.close(0)
        m.compute(meter.metric())
        cut = m.action("measurement", m.last)["input"]["data"]
        self.assertEqual(cut["operations"], [])
        self.assertEqual(cut["sources"][0]["registration"]["run"], m.run)
        doc = analysis.specification(m.last)
        early = self.make(doc)["references"]["analysis"]
        m.action("resume")
        late = self.make(doc | dict(revision=2, previous=early))["references"]["analysis"]

        def context(key):
            item, = self.inspect(key, "--detail", "--replay")["revision_record"]["inputs"]
            run, = item["runs"]
            return run

        before, after = context(early), context(late)
        self.assertEqual(before["original"], after["original"])
        self.expect_links("planned", before["planned"], [m.last], [early, late])
        self.expect_links("run", m.run, [m.last], [early, late])
        self.expect_links("evaluation", before["original"], [], [early, late])
        for kind, field in [("manifest", "manifest_sha"), ("operation", "operation")]:
            self.assertIsNone(before[field])
            self.assertTrue(after[field])
            self.expect_links(kind, after[field], [], [late])

        # Authority to see observation context does not grant judgment traces.
        self.g.actor("observer")
        for action in ("read", "analyze"):
            self.g.grant("observer", action, self.e)
        m.action("impact", "evaluation", after["original"], actor="observer", error="role_denied")
        self.expect_links("operation", after["operation"], [], [late], actor="observer")

    def test_original_without_selected_results(self):
        m = self.m
        m.action("resume")
        evaluation, = m.action("show")["evaluations"]
        m.compute(meter.work(criteria=["unavailable.1"]))
        cut = m.action("measurement", m.last)["input"]["data"]
        self.assertEqual(cut["reports"], {})
        self.assertEqual(cut["results"], [])
        self.assertEqual(cut["runs"][0]["original"], evaluation["id"])
        key = self.work_finding()
        self.assertFalse(self.inspect(key)["usable"])
        self.g.change(dict(schema="actor.create/1", actor="reviewer", kind="human",
                           roles=["researcher", "evaluator"]))
        self.g.represent("reviewer")
        for action in ("read", "analyze"):
            self.g.grant("reviewer", action, self.e)
        grant = self.g.grant("reviewer", "evaluate", self.e)
        for kind, ref in [("evaluation", evaluation["id"]), ("method", evaluation["method_sha"]),
                          ("report", evaluation["report_sha"]), ("operation", cut["attempts"][0]["source"]),
                          ("criterion", "unavailable.1"), ("target", cut["attempts"][0]["target"])]:
            self.assertTrue(ref)
            self.expect_links(kind, ref, [m.last], [key], actor="reviewer")
        self.g.revoke(grant)
        m.action("impact", "evaluation", evaluation["id"], actor="reviewer", error="grant_denied")
        m.action("impact", "run", m.run, actor="reviewer", error="grant_denied")

    def test_pending_cut_cannot_acquire_a_later_report(self):
        m = self.m
        m.compute(meter.work())
        cut = m.last
        key = self.work_finding()
        m.action("resume")
        ev, = m.action("show")["evaluations"]
        m.calculate(meter.work())
        self.expect_links("evaluation", ev["id"], [cut, m.last], [key])
        self.expect_links("report", ev["report_sha"], [m.last], [])
        self.expect_links("method", ev["method_sha"], [m.last], [])
        self.assertIn("execution_history_changed", self.inspect(key)["current_limitations"])

    def test_revision_context_requires_current_access_to_both_sides(self):
        m = self.m
        m.setup_meter(resume=False)
        m.close(0)
        m.compute(meter.metric())
        left = m.last
        peer = analysis.Analysis.peer(self)
        m.setup_meter(resume=False)
        m.close(0)
        m.compute(meter.metric())
        m.action("resume")
        item = m.action("show")["operations"][0]["id"]
        doc = analysis.specification(left, comparison=dict(experiment=peer, measurement=m.last))
        key = self.make(doc)["references"]["analysis"]
        self.g.actor("observer")
        for exp in (peer, self.e):
            self.g.grant("observer", "read", exp)
            grant = self.g.grant("observer", "analyze", exp)
        self.expect_links("operation", item, [], [key], actor="observer")
        self.g.revoke(grant)
        m.action("impact", "operation", item, actor="observer", error="grant_denied")

    def test_retrospective_selection_keeps_original_evaluation(self):
        m = self.m
        m.action("resume")
        original, = m.action("show")["evaluations"]
        approval = m.action("evaluation-report", original["id"])["approval"]
        record = self.g.root / "review"
        record.write_bytes(b"synthetic repeat")
        approval.update(issuer="reviewer", expires=self.g.until,
                        evidence_sha=meter.digest(record.read_bytes()))
        profile = json.loads(self.g.profile.read_bytes())
        profile["evaluation"] = dict(file=str(record), approval=approval)
        self.g.profile.write_text(json.dumps(profile))
        reply = m.action("reassess", m.run, "--previous", original["id"],
                         "--target", original["target"], "--kind", "repeat",
                         "--funding", "repeat", "--reason", "review sealed inputs")
        repeat = reply["references"]["evaluation"]
        m.action("evaluate", repeat)
        m.compute(meter.work(perspective="retrospective"))
        cut = m.action("measurement", m.last)["input"]["data"]
        self.assertEqual(cut["runs"][0]["original"], original["id"])
        self.assertEqual({r["evaluation"] for r in cut["results"]}, {repeat})
        key = self.work_finding()
        for evaluation in (original["id"], repeat):
            self.expect_links("evaluation", evaluation, [m.last], [key])


class HistoricalImpact(Links, unittest.TestCase):
    def test_accepted_scope_and_impact_survive_inference_extension(self):
        original = self.prepare("ISOBENCH_M171", "0.17.1")
        key = self.work_finding()
        old = self.inspect(key, "--detail", "--replay")
        cut = self.m.action("measurement", self.m.last, "--replay")
        point = self.cli("integrity")
        self.g.app[0] = gov.BIN
        self.expect_links("evaluation", original["id"], [self.m.last], [key])
        self.expect_links("criterion", "unavailable.1", [self.m.last], [key])
        self.assertEqual(self.inspect(key, "--detail", "--replay")["revision_record"],
                         old["revision_record"])
        self.assertEqual(self.m.action("measurement", self.m.last, "--replay"), cut)
        self.assertEqual(self.cli("integrity"), point)

    def prepare(self, source, version):
        binary = os.environ.get(source)
        if not binary:
            self.skipTest("supply pinned controller via " + source)
        self.assertEqual(subprocess.check_output([binary, "--version"], text=True).strip(),
                         "isobench " + version)
        with patch.object(gov, "BIN", binary):
            analysis.Analysis.setUp(self)
        self.m.action("resume")
        self.m.compute(meter.work(criteria=["unavailable.1"]))
        evaluation, = self.m.action("show")["evaluations"]
        return evaluation

    def test_unindexed_work(self):
        original = self.prepare("ISOBENCH_M164", "0.16.4")
        m = self.m
        before = m.action("measurement", m.last, "--replay")
        self.g.app[0] = gov.BIN
        self.cli("integrity", "--upgrade")
        key = self.work_finding()
        self.expect_links("evaluation", original["id"], [m.last], [key])
        self.expect_links("method", original["method_sha"], [m.last], [key])
        self.assertEqual(m.action("measurement", m.last, "--replay"), before)
        (m.home / "measurements" / before["artifact"]).rename(m.root / "lost")
        impact = m.action("impact", "evaluation", original["id"])
        self.assertEqual(impact["unverified_legacy_cuts"], [m.last])

    def test_original_partial_index(self):
        original = self.prepare("ISOBENCH_M17", "0.17.0")
        key = self.work_finding()
        old = self.inspect(key, "--detail", "--replay")
        point = self.cli("integrity")
        self.g.app[0] = gov.BIN
        self.expect_links("evaluation", original["id"], [self.m.last], [key])
        self.expect_links("criterion", "unavailable.1", [self.m.last], [key])
        self.assertEqual(self.inspect(key, "--detail", "--replay")["revision_record"],
                         old["revision_record"])
        self.assertEqual(self.cli("integrity"), point)
        # The partial index can still prove positive links if the underlying
        # cut goes missing. It cannot prove that an unindexed link is absent.
        artifact = old["revision_record"]["inputs"][0]["artifact"]
        (self.m.home / "measurements" / artifact).rename(self.m.root / "lost")
        self.expect_links("run", self.m.run, [self.m.last], [key])
        gap = self.m.action("impact", "evaluation", original["id"])
        self.assertEqual(gap["unverified_legacy_cuts"], [self.m.last])
        self.assertEqual([a["analysis"] for a in gap["analyses"]], [key])

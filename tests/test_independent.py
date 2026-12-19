"""Independent held-out checks on preserved synthetic submissions."""
import json
import subprocess
import unittest

import test_governance as gov
import test_methods as fixture
from test_measurement import work


class HeldOut(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        build = gov.ROOT / "target" / "holdout"
        output = build / "wasm32-unknown-unknown/release"
        cargo = ["cargo", "build", "--manifest-path", "tests/fixture/Cargo.toml",
                 "--target-dir", build, "--target", "wasm32-unknown-unknown",
                 "--release", "--locked", "--offline"]
        subprocess.run([*cargo, "--example", "affine_assessor", "--features", "narrow"],
                       cwd=gov.ROOT, check=True)
        cls.assessor = output / "examples/affine_assessor.wasm"
        cls.narrow = cls.assessor.read_bytes()
        subprocess.run([*cargo, "--lib", "--examples"], cwd=gov.ROOT, check=True)
        cls.executor = output / "method_fixture.wasm"
        cls.checker = output / "examples/affine_checker.wasm"

    def setUp(self):
        self.g = gov.Governance("test_framed_authority_and_revocation")
        self.addCleanup(self.g.doCleanups)
        self.g.setUp()
        self.cli = self.g.cli
        self.g.actor("auditor", "evaluator")
        self.evaluation_grants = {}
        self.metric = work(criteria=["heldout.1"], eligibility="independent",
                           perspective="retrospective")

    def freeze(self, last):
        # Both rules fit the single public example. The executor sees neither
        # the held-out inputs nor their answers, even on a failing submission.
        plan = fixture.fixture([fixture.task("first", {"rule": [3, 1]}),
                                fixture.task("second", {"rule": [4, 1]})])
        plan["config"] = dict(development=[[0, 1]], events=[], fault=None)
        self.cases = dict(first=[[5, 16], [last, 3 * last + 1]],
                          second=[[11, 23], [12, 25]])
        key = dict(cases=self.cases, marker="hidden-fixture-token")
        self.g.inputs = [fixture.save(self.g.root / "plan", plan), "--key",
                         fixture.save(self.g.root / "key", key)]
        self.profile = self.cli("bind", "fixture.1", self.executor, "--checker-key")
        fixture.save(self.g.profile, self.profile)
        self.scope = self.cli("plan", *self.g.inputs)["evaluation_scope"]
        self.assertEqual(self.scope, fixture.digest(["evaluation-scope/1", plan, key]))
        original = self.g.root / "original.wasm"
        original.write_bytes(self.narrow)
        self.approve(original)

    def approve(self, assessor, corrects=None):
        roles = self.profile["roles"]
        for role, path in (("assessor", assessor), ("checker", self.checker)):
            roles[role] = dict(file=str(path), sha256=fixture.sha(path.read_bytes()))
        self.assertEqual(len({roles[r]["sha256"] for r in ("executor", "assessor", "checker")}), 3)
        record = fixture.save(self.g.root / assessor.stem, dict(
            scope=self.scope, direct=roles["assessor"]["sha256"], inverse=roles["checker"]["sha256"]))
        approval = dict(revision="affine.2" if corrects else "affine.1", criterion="heldout.1",
                        issuer="operator", rule="latest_checked", scope="submission",
                        limitations="Only synthetic two-byte rules on this holdout",
                        scope_sha=self.scope, assessor_sha=roles["assessor"]["sha256"],
                        checker_sha=roles["checker"]["sha256"], checker_key=True,
                        evidence_sha=fixture.sha(record.read_bytes()), expires=self.g.until,
                        corrects=corrects)
        self.profile["evaluation"] = dict(approval=approval, file=str(record))
        fixture.save(self.g.profile, self.profile)

    def start(self):
        exp = self.g.start()["references"]["experiment"]
        self.g.grant("auditor", "read", exp)
        self.g.grant("auditor", "qualify", exp)
        self.evaluation_grants[exp] = self.g.grant("auditor", "evaluate", exp)
        self.cli("experiment", "resume", exp)
        self.cli("experiment", "measure", exp, self.g.save(dict(schema="metric/1", metric=self.metric)))
        state = self.cli("experiment", "show", exp)
        original, = state["evaluations"]
        # Independently bind the actual executor request to the public plan only.
        execute = state["operations"][0]
        plan = json.loads(self.g.inputs[0].read_bytes())
        request = fixture.request_hash(dict(run=original["source_run"], definition=dict(plan=plan)),
                                       dict(operation=execute["id"], role="executor"), plan)
        self.assertEqual(execute["request_sha"], request)
        self.assertNotIn("hidden-fixture-token", json.dumps(state))
        return exp, original

    def correct(self, exp, original):
        self.approve(self.assessor, original["method_sha"])
        ref = self.cli("experiment", "reassess", exp, original["source_run"],
                       "--previous", original["id"], "--target", original["target"],
                       "--funding", "audit", "--kind", "correction",
                       "--reason", "Retest without truncating predictions")["references"]
        self.cli("experiment", "evaluate", exp, ref["evaluation"])
        state = self.cli("experiment", "show", exp)
        first, second = state["evaluations"]
        self.assertEqual(first, original)
        self.assertEqual(second["input_sha"], first["input_sha"])
        self.assertNotEqual(second["method_sha"], first["method_sha"])
        self.assertEqual([o["action"] for o in state["operations"]],
                         ["execute", "assess", "check", "assess", "check"])
        return second

    def qualify(self, exp, ev):
        report = self.cli("experiment", "evaluation-report", exp, ev["id"], actor="auditor")
        self.assertEqual(fixture.digest(report), ev["report_sha"])
        self.assertEqual(report["approval"]["scope_sha"], self.scope)
        self.assertEqual(report["independence"], "not_established")
        self.assertTrue(report["events"][-1]["agrees"])
        # Only the owner can export the answer key for this synthetic audit.
        folder = self.g.root / ev["id"]
        export = ["export", ev["source_run"], folder, "--include-protected"]
        self.cli(*export, actor="auditor", error="grant_denied")
        self.assertFalse(folder.exists())
        seal = self.cli(*export)["record_sha"]
        record = (folder / "record.json").read_bytes()
        self.assertEqual(fixture.sha(record), seal)
        cases = json.loads(record)["definition"]["key"]["cases"]
        self.assertEqual(cases, self.cases)
        manifest = (folder / "manifests" / (report["inputs"]["manifest"] + ".json")).read_bytes()
        self.assertEqual(fixture.sha(manifest), report["inputs"]["manifest_sha"])
        expected = {}
        for entry in json.loads(manifest)["entries"]:
            rule = (folder / "objects" / entry["artifact"]).read_bytes()
            self.assertEqual(fixture.sha(rule), entry["sha256"])
            m, b = rule
            task = entry["task"]
            matches = all(sum([m] * x, b) == y for x, y in cases[task])
            expected[task] = "pass" if matches else "fail"
        self.assertEqual(expected, {"first": "pass", "second": "fail"})
        self.assertEqual({j["task"]: j["verdict"] for j in report["judgments"]}, expected)
        evidence = json.dumps(dict(checked=expected, subject=ev["input_sha"], record=seal,
                                   scope=self.scope, report=ev["report_sha"]))
        proof = dict(issuer="auditor", conditions="Python replay of both held-out tasks",
                     limitations="Synthetic cases and represented actor", expires=self.g.until,
                     evidence=evidence, evidence_sha=fixture.sha(evidence.encode()))
        doc = dict(schema="qualification/1", evaluation=ev["id"], proof=proof,
                   report_sha=ev["report_sha"], method_sha=ev["method_sha"])
        self.cli("experiment", "measure", exp, self.g.save(doc), actor="auditor")

    def measure(self, exp, ev, eligible):
        compute = self.g.save(dict(schema="compute/1", name="credit", revision=1))
        cut = self.cli("experiment", "measure", exp, compute)["references"]["measurement"]
        result = self.cli("experiment", "measurement", exp, cut, "--replay")
        data = result["input"]["data"]
        self.assertEqual(data["reports"][ev["id"]]["method_sha"], ev["method_sha"])
        self.assertEqual(len(data["results"]), 2)
        for row in data["results"]:
            self.assertEqual(row["evaluation"], ev["id"])
            self.assertEqual(row["reviewed"], ev["report_sha"] if eligible else None)
            self.assertEqual(row["eligible"], eligible)
        group, = result["output"]["groups"]
        self.assertEqual(group["count"], "1" if eligible else "0")
        self.assertEqual(group["status"], "measured" if eligible else "unsupported")
        return cut

    def test_dispute_correction_and_evidence(self):
        self.freeze(254)
        alternate = json.loads(self.g.inputs[2].read_bytes())
        alternate["cases"]["first"].pop()
        self.cli("experiment", "start", self.g.inputs[0], "--key",
                 fixture.save(self.g.root / "subset", alternate), error="evaluation scope mismatch")
        exp, ev = self.start()
        original = self.cli("experiment", "evaluation-report", exp, ev["id"])
        self.assertEqual(ev["outcome"], "disputed")
        self.assertFalse(original["events"][-1]["agrees"])
        self.assertEqual([j["verdict"] for j in original["judgments"]], ["inconclusive"] * 2)
        first = self.measure(exp, ev, False)
        corrected = self.correct(exp, ev)
        self.measure(exp, corrected, False)
        self.qualify(exp, corrected)
        self.measure(exp, corrected, True)
        old = self.cli("experiment", "measurement", exp, first, "--replay")
        self.assertEqual(old["output"]["groups"][0]["status"], "unsupported")
        self.assertEqual(self.cli("experiment", "evaluation-report", exp, ev["id"]), original)
        self.cli("integrity")

    def test_method_change_requires_consistent_review(self):
        # This holdout stays within the original arithmetic range. Both reports
        # agreed, but the defect in that evaluator still requires review.
        self.freeze(7)
        left, original = self.start()
        right, peer = self.start()
        self.assertEqual(original["method_sha"], peer["method_sha"])
        self.qualify(left, original)
        self.qualify(right, peer)
        first = self.measure(left, original, True)
        other = self.measure(right, peer, True)

        def compare(a, b, **updates):
            doc = dict(schema="analysis/1", name="work", revision=1, measurement=a,
                       reason="Check held-out credit against a fresh execution",
                       value="count", tolerance="0", treatments=[],
                       comparison=dict(experiment=right, measurement=b)) | updates
            ref = self.cli("experiment", "analyze", left, self.g.save(doc))["references"]
            return ref["analysis"]

        def replay(key):
            return self.cli("experiment", "analysis", left, key, "--replay")

        baseline = compare(first, other)
        before = replay(baseline)
        self.assertEqual(before["finding"]["status"], "comparable", before["finding"])
        for cohort in before["finding"]["cohorts"]:
            self.assertEqual(cohort["outcomes"], {"pass": 1, "fail": 1})
        changed = self.correct(left, original)
        self.measure(left, changed, False)
        diagnostic = work(criteria=["heldout.1"], perspective="retrospective")
        diagnostic["name"] = "diagnosis"
        self.cli("experiment", "measure", left, self.g.save(dict(schema="metric/1", metric=diagnostic)))
        request = dict(schema="compute/1", name="diagnosis", revision=1)
        cut = self.cli("experiment", "measure", left, self.g.save(request))["references"]["measurement"]
        doc = dict(schema="analysis/1", name="diagnosis", revision=1, value="count", tolerance="0",
                   reason="Check authority after correction", treatments=[], measurement=cut)
        analysis = self.cli("experiment", "analyze", left, self.g.save(doc))["references"]["analysis"]
        self.assertIn("correction_requires_independent_review", replay(analysis)["finding"]["offending_fields"])
        self.qualify(left, changed)
        revised = self.measure(left, changed, True)
        impact = self.cli("experiment", "impact", left, "method", original["method_sha"])
        self.assertIn(baseline, {row["analysis"] for row in impact["analyses"]})
        self.assertIn(first, impact["measurements"])
        self.assertNotIn(revised, impact["measurements"])
        target, = impact["evaluations"]
        self.assertEqual(target["evaluation"], original["id"])
        self.assertEqual(len(target["targets"]), 2)
        historical = replay(baseline)
        self.assertEqual(historical["finding"], before["finding"])
        self.assertFalse(historical["usable"])
        self.assertIn("method_under_correction", historical["current_limitations"])
        mixed = replay(compare(revised, other, name="mixed"))["finding"]
        self.assertEqual(mixed["status"], "incomparable")
        self.assertTrue(any(field.startswith("evaluation.") for field in mixed["offending_fields"]))
        fixed = self.correct(right, peer)
        self.qualify(right, fixed)
        updated = self.measure(right, fixed, True)
        final = compare(revised, updated, revision=2, previous=baseline)
        self.assertNotEqual(final, baseline)
        corrected = replay(final)
        self.assertTrue(corrected["usable"])
        self.assertEqual(corrected["finding"]["status"], "comparable")
        self.assertEqual(replay(baseline)["finding"], before["finding"])
        for exp in (left, right):
            self.g.grant("auditor", "analyze", exp)
        detail = ["experiment", "analysis", left, final, "--detail"]
        trace = ["experiment", "impact", left, "method", original["method_sha"]]
        visible = self.cli(*detail, actor="auditor")
        self.assertNotIn("hidden-fixture-token", json.dumps(visible))
        self.assertIn(baseline, {r["analysis"] for r in self.cli(*trace, actor="auditor")["analyses"]})
        self.g.revoke(self.evaluation_grants[right])
        for command in (detail, trace):
            self.cli(*command, actor="auditor", error="grant_denied")
        self.cli("integrity")

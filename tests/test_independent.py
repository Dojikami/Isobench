"""Independent held-out checks on preserved synthetic submissions."""
import json
import os
import subprocess
import unittest
from unittest.mock import patch

import test_governance as gov
import test_methods as fixture
import test_replay as replay
from test_catalog import definition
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

    def freeze(self, last):
        self.g = gov.Governance("test_framed_authority_and_revocation")
        self.addCleanup(self.g.doCleanups)
        self.g.setUp()
        self.cli = self.g.cli
        self.g.actor("auditor", "evaluator")
        self.evaluation_grants = {}
        self.metric = work(criteria=["heldout.1"], eligibility="independent",
                           perspective="retrospective")

        # Both rules fit the single public example. The executor sees neither
        # the held-out inputs nor their answers, even on a failing submission.
        plan = fixture.fixture([fixture.task("first", {"rule": [3, 1]}),
                                fixture.task("second", {"rule": [4, 1]})])
        plan["config"] = dict(development=[[0, 1]], events=[])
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

    def execute(self):
        exp = self.g.start()["references"]["experiment"]
        self.g.grant("auditor", "read", exp)
        self.g.grant("auditor", "qualify", exp)
        self.evaluation_grants[exp] = self.g.grant("auditor", "evaluate", exp)
        self.cli("experiment", "resume", exp)
        self.cli("experiment", "measure", exp, self.g.save(dict(schema="metric/1", metric=self.metric)))
        return exp, self.cli("experiment", "show", exp)

    def start(self):
        exp, state = self.execute()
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

    def qualify(self, exp, ev, conditions="Python replay of both held-out tasks"):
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
        proof = dict(issuer="auditor", conditions=conditions,
                     limitations="Synthetic cases and represented actor", expires=self.g.until,
                     evidence=evidence, evidence_sha=fixture.sha(evidence.encode()))
        doc = dict(schema="qualification/1", evaluation=ev["id"], proof=proof,
                   report_sha=ev["report_sha"], method_sha=ev["method_sha"])
        self.cli("experiment", "measure", exp, self.g.save(doc), actor="auditor")
        return doc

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

    def compare(self, left, a, right, b, **updates):
        doc = dict(schema="analysis/1", name="work", revision=1, measurement=a,
                   reason="Check held-out credit against a fresh execution",
                   value="count", tolerance="0", treatments=[],
                   comparison=dict(experiment=right, measurement=b)) | updates
        return self.cli("experiment", "analyze", left, self.g.save(doc))["references"]["analysis"]

    def test_qualification_scope_and_renewal(self):
        self.freeze(7)
        left, original = self.start()
        right, peer = self.start()
        self.qualify(left, original)
        review = self.qualify(right, peer)
        first = self.measure(left, original, True)
        self.g.actor("successor", "evaluator")
        for action in ("read", "evaluate", "qualify"):
            self.g.grant("successor", action, right)

        def renew(name, **changes):
            evidence = json.dumps(dict(previous=review["proof"]["evidence_sha"],
                                       verified=peer["report_sha"], revision=name))
            proof = review["proof"] | dict(issuer="successor", expires=self.g.until + 100,
                                           evidence=evidence, evidence_sha=fixture.sha(evidence.encode()))
            doc = review | dict(proof=proof | changes)
            self.cli("experiment", "measure", right, self.g.save(doc), actor="successor")
            cut = self.measure(right, peer, True)
            key = self.compare(left, first, right, cut, name=name)
            return self.cli("experiment", "analysis", left, key, "--detail", "--replay")

        same = renew("renewal")
        self.assertEqual(same["finding"]["status"], "comparable")
        self.assertTrue(same["usable"])
        for field, text in (("conditions", "Restricted to the first synthetic task"),
                            ("limitations", "Unreviewed outside a narrow subset")):
            with self.subTest(field=field):
                result = renew(field, **{field: text})
                self.assertNotIn(text, json.dumps(result))
                finding = result["finding"]
                self.assertEqual(finding["status"], "incomparable", finding)
                self.assertFalse(result["usable"])
                key = "evaluation.qualification." + field
                self.assertEqual(finding["offending_fields"], [key])
                self.assertIs(result["revision_record"]["inputs"][1]["conditions"][key], False)
                self.assertIs(same["revision_record"]["inputs"][1]["conditions"][key], True)
                self.assertEqual(finding["summaries"], [])
        prior = self.cli("experiment", "analysis", left, same["analysis"], "--detail", "--replay")
        self.assertEqual(prior["revision_record"], same["revision_record"])

    def test_qualification_scope_follows_repetition(self):
        self.freeze(7)
        plan = json.loads(self.g.inputs[0].read_bytes())
        fields = {k: dict(type="list", default=v) for k, v in plan["config"].items()}
        self.cli("catalog", "register", self.g.save([
            definition("rules@1", "method", fields=fields,
                       operation=dict(name="fixture.1", contract="method/1", input="workload/2")),
            definition("pairs@1", "workload", method="rules@1", objective=plan["objective"],
                       tasks=plan["tasks"], metrics=dict(credit="count/1"), criteria=dict(rule="heldout.1"),
                       preservation="sealed", collection=dict(events=True)),
            definition("audit@1", "profile", method="rules@1", settings={}),
        ]))
        self.g.inputs[0] = fixture.save(self.g.root / "resolve", dict(
            schema="resolve/1", source="pairs@1", profile="audit@1", repetitions=2))

        def repeated(conditions):
            exp, state = self.execute()
            reports = {v["source_run"]: v for v in state["evaluations"]}
            self.assertEqual([r["repetition"] for r in state["runs"]], [1, 2])
            for row, condition in zip(state["runs"], conditions, strict=True):
                self.qualify(exp, reports[row["run"]], condition)
            doc = self.g.save(dict(schema="compute/1", name="credit", revision=1))
            return exp, self.cli("experiment", "measure", exp, doc)["references"]["measurement"]

        conditions = ["Python audit on full domain", "Python audit on narrow domain"]
        left, first = repeated(conditions)
        right, other = repeated(reversed(conditions))
        key = self.compare(left, first, right, other)
        result = self.cli("experiment", "analysis", left, key, "--detail", "--replay")
        for condition in conditions:
            self.assertNotIn(condition, json.dumps(result))
        finding = result["finding"]
        self.assertEqual([r["denominator"] for r in finding["cohorts"]], [2, 2])
        self.assertEqual(finding["status"], "incomparable", finding)
        self.assertEqual(finding["offending_fields"], ["evaluation.qualification.conditions"])
        self.assertFalse(result["usable"])
        self.assertEqual(finding["summaries"], [])

    def test_qualification_scope_follows_retry(self):
        self.freeze(7)

        def retried(scope, retry_scope):
            exp, original = self.start()
            self.qualify(exp, original, scope)
            run = self.cli("experiment", "retry", exp, original["source_run"])["references"]["run"]
            self.cli("experiment", "resume", exp)
            retry, = [v for v in self.cli("experiment", "show", exp)["evaluations"]
                      if v["source_run"] == run]
            self.qualify(exp, retry, retry_scope)
            doc = self.g.save(dict(schema="compute/1", name="credit", revision=1))
            return exp, self.cli("experiment", "measure", exp, doc)["references"]["measurement"]

        left, a = retried("full", "restricted")
        right, b = retried("restricted", "full")
        key = self.compare(left, a, right, b)
        result = self.cli("experiment", "analysis", left, key, "--replay")
        self.assertEqual(result["finding"]["offending_fields"], ["evaluation.qualification.conditions"])
        self.assertFalse(result["usable"])

    def test_historical_qualification_replay_and_mixed_recovery(self):
        old = os.environ.get("ISOBENCH_M17")
        if not old:
            self.skipTest("supply pinned controller via ISOBENCH_M17")
        self.assertEqual(subprocess.check_output([old, "--version"], text=True).strip(),
                         "isobench 0.17.0")
        with patch.object(gov, "BIN", old):
            self.freeze(7)
        left, first = self.start()
        right, second = self.start()
        self.qualify(left, first)
        self.qualify(right, second, "Only a restricted synthetic domain")
        a = self.measure(left, first, True)
        b = self.measure(right, second, True)
        cmd = "4" * 32
        doc = dict(schema="analysis/1", name="work", revision=1, measurement=a,
                   reason="Review original comparison", treatments=[], value="count", tolerance="0",
                   comparison=dict(experiment=right, measurement=b))
        write = ["experiment", "analyze", left, self.g.save(doc), "--command-id", cmd]
        receipt = self.cli(*write)
        key = receipt["references"]["analysis"]
        read = ["experiment", "analysis", left, key, "--detail", "--replay"]
        before = self.cli(*read)
        self.assertTrue(before["usable"])
        self.assertEqual(before["revision_record"]["schema"], "analysis-revision/1")
        point = self.cli("integrity")
        self.g.app[0] = gov.BIN
        current = self.cli(*read)
        for field in ("revision_record", "finding", "sha"):
            self.assertEqual(current[field], before[field])
        self.assertFalse(current["usable"])
        self.assertIn("evaluation.qualification.conditions", current["current_limitations"])
        self.cli(*write, error="schema 1700 requires integrity --upgrade")
        self.assertEqual(self.cli("integrity"), point)
        upgraded = self.cli("integrity", "--upgrade")
        self.assertEqual(self.cli(*read), current)
        self.assertEqual(self.cli(*write), receipt)
        self.assertEqual(self.cli("integrity"), upgraded)
        weaker = self.metric | dict(revision=2, work=self.metric["work"] | dict(eligibility="diagnostic"))
        self.cli("experiment", "measure", right, self.g.save(dict(schema="metric/1", metric=weaker)))
        compute = self.g.save(dict(schema="compute/1", name="credit", revision=2))
        diagnostic = self.cli("experiment", "measure", right, compute)["references"]["measurement"]
        changed = doc | dict(previous=key, revision=2, comparison=dict(experiment=right, measurement=diagnostic))
        self.cli("experiment", "analyze", left, self.g.save(changed), error="analysis question changed")
        anchor, args = replay.earlier(self.cli, self.g.root / "base")
        updated = self.compare(left, a, right, b, previous=key, revision=2)
        revised = self.cli("experiment", "analysis", left, updated, "--detail", "--replay")
        self.assertEqual(revised["revision_record"]["schema"], "analysis-revision/2")
        self.assertEqual(revised["finding"]["status"], "incomparable")
        replay.recover(self.g, anchor, args, "measurements", "reports", "records", "supervisor")
        historical = self.cli(*read)
        self.assertEqual(historical["successor"], updated)
        self.assertEqual(historical["revision_record"], before["revision_record"])
        self.assertEqual(self.cli("experiment", "analysis", left, updated, "--detail", "--replay"), revised)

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
            return self.compare(left, a, right, b, **updates)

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

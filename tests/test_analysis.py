"""Governed analyses over real controller records and disposable evidence."""
import hashlib
import json
import unittest

import test_governance as gov
import test_inference
import test_measurement as meter
import test_recovery as recovery
import test_replay as replay
import test_runtime


def specification(cut, **changes):
    return dict(schema="analysis/1", name="comparison", revision=1,
                measurement=cut, value="value", tolerance="0.02", treatments=[],
                reason="Compare the complete preregistered populations") | changes


def evidence(value):
    return hashlib.sha256(value.encode()).hexdigest()


class Analysis(unittest.TestCase):
    def setUp(self):
        m = self.m = meter.Measurement("test_clock_pairing_coverage_and_precision")
        self.addCleanup(m.doCleanups)
        m.setUp()
        self.cli, self.g = m.cli, m.g
        self.e = m.e

    def make(self, document, *extras, actor=None, error=None):
        return self.cli("experiment", "analyze", self.e, self.g.save(document),
                        *extras, actor=actor, error=error)

    def inspect(self, key, *args, **kwargs):
        return self.cli("experiment", "analysis", self.e, key, *args, **kwargs)

    def cut(self, value, scale=2, group="experiment", operation=0):
        m = self.m
        m.setup_meter(kinds=dict(energy=meter.fmt(scale=scale)), priority="optional")
        if operation:
            m.op = m.action("show")["operations"][operation]
        m.batch(m.point(1, value=value))
        m.close(1)
        m.compute(meter.metric(output=meter.fmt(scale=scale), group=group))
        return m.last

    def peer(self):
        refs = self.g.start()["references"]
        self.m.e, self.m.run = refs["experiment"], refs["runs"][0]
        self.g.grant("meter", "read", self.m.e)
        self.g.grant("meter", "collect", self.m.e)
        return self.m.e

    def test_decimal_controls_replay_revocation_and_late_conflict(self):
        left = self.cut("9007199254740993.21")
        right = self.peer()
        peer = self.cut("9007199254740993.23")
        control = dict(field="overhead", format=meter.fmt("ms"), minimum="0.00",
                       maximum="1.00", reference="0.90", candidate="0.95",
                       tolerance="0.05", evidence_sha=evidence("calibration"))
        doc = specification(left, comparison=dict(experiment=right, measurement=peer),
                            controls=[control], baseline=dict(revision="base.1",
                            provenance_sha=evidence("baseline"), validation="reviewed",
                            decision="review.1"))
        actor = "analyst"
        self.g.actor(actor)
        self.g.grant(actor, "read", self.e)
        self.g.grant(actor, "read", right)
        self.g.grant(actor, "analyze", self.e)
        self.make(doc, actor=actor, error="grant_denied")
        grant = self.g.grant(actor, "analyze", right)
        cmd = "d" * 32
        receipt = self.make(doc, "--command-id", cmd, actor=actor)
        self.assertEqual(receipt, self.make(doc, "--command-id", cmd, actor=actor))
        self.make(doc | dict(reason="Changed"), "--command-id", cmd, actor=actor, error="command_conflict")
        key = receipt["references"]["analysis"]
        summary = self.inspect(key, actor=actor)
        for secret in (left, peer, right, self.m.run, "calibration", "fixture only", "review.1"):
            self.assertNotIn(secret, json.dumps(summary))
        finding = summary["finding"]
        self.assertEqual(finding["status"], "comparable", finding)
        result, = finding["summaries"]
        self.assertEqual(result["effect"]["mean"], "0.02")
        self.assertTrue(result["within_tolerance"])
        detailed = self.inspect(key, "--detail", "--replay")
        body = detailed["revision_record"]
        raw = json.dumps(body, separators=(",", ":"), sort_keys=True).encode()
        self.assertEqual(evidence(raw.decode()), receipt["references"]["sha"])
        self.assertEqual(body["inputs"][1]["measurement"], peer)
        self.assertEqual(body["inputs"][0]["metric"]["output"], meter.fmt())
        for side in body["inputs"]:
            self.assertIs(side["conditions"]["protected_inputs"], True)
            self.assertTrue(all(isinstance(v, bool) for v in side["settings"]["1"].values()))
        self.assertNotIn("Known samples checked", json.dumps(body))
        self.assertEqual(detailed["finding"], finding)
        self.assertTrue(detailed["usable"])
        self.g.revoke(grant)
        self.inspect(key, actor=actor, error="grant_denied")
        self.cli("command", "get", cmd, actor=actor, error="grant_denied")
        self.cli("experiment", "impact", self.e, "source", "probe", actor=actor, error="grant_denied")
        self.make(doc, error="stale analysis revision")
        updated = doc | dict(previous=key, revision=2, controls=[control | dict(candidate="1.01")])
        next_id = self.make(updated)["references"]["analysis"]
        revision = self.inspect(next_id)
        self.assertEqual(revision["finding"]["offending_fields"], ["control.overhead"])
        self.assertFalse(revision["usable"])
        self.assertEqual(self.inspect(key)["successor"], next_id)
        self.m.batch(self.m.point(1, value="1.00"))
        after = self.inspect(key, "--replay")
        self.assertEqual(after["finding"], finding)
        self.assertIn("source_coverage_changed", after["current_limitations"])
        self.assertFalse(after["usable"])
        impact = self.cli("experiment", "impact", right, "measurement", peer)
        self.assertEqual({r["analysis"] for r in impact["analyses"]}, {key, next_id})
        self.assertEqual(impact["analyses"][0]["baseline"]["decision"], "review.1")
        artifact = self.g.home / "measurements" / body["inputs"][1]["data_sha"]
        artifact.rename(self.g.root / "gone")
        self.inspect(key, error="missing")
        self.assertEqual(self.cli("experiment", "impact", right, "measurement", peer), impact)

    def test_revision_preserves_quantity_and_allows_method_correction(self):
        m = self.m
        m.setup_meter(kinds=dict(energy=meter.fmt(), backup=meter.fmt()))
        m.batch(m.point(1), m.point(2, value="2.00") | dict(event="backup"))
        m.close(2)
        m.compute(meter.metric())
        doc = specification(m.last)
        for name, metric in (("different", meter.metric(name="another")),
                             ("event", meter.metric(revision=2, event="backup")),
                             ("scope", meter.metric(revision=3, group="run"))):
            m.compute(metric)
            with self.subTest(field=name):
                first = self.make(doc | dict(name=name))["references"]["analysis"]
                self.make(doc | dict(name=name, previous=first, revision=2, measurement=m.last),
                          error="analysis question changed")
                self.assertIsNone(self.inspect(first)["successor"])
        first = self.make(doc)["references"]["analysis"]
        change = doc | dict(previous=first, revision=2, reason="Correct the measurement")
        m.compute(meter.metric(revision=4, reduction="mean"))
        second = self.make(change | dict(measurement=m.last))["references"]["analysis"]
        self.assertEqual(self.inspect(first)["successor"], second)
        self.assertEqual(self.inspect(second, "--replay")["finding"]["status"], "descriptive")

    def test_revision_preserves_selected_group(self):
        m = self.m
        m.setup_meter(resource="battery")
        m.register(name="other", resource="mains")
        for source, resource in (("probe", "battery"), ("other", "mains")):
            m.batch(m.point(1, resource=resource, source=source), source=source)
            m.close(1, source=source)
        m.compute(meter.metric(sources=["probe", "other"], group="resource", attribution="shared"))
        doc = specification(m.last, group="battery")
        key = self.make(doc)["references"]["analysis"]
        self.make(doc | dict(revision=2, previous=key, group="mains"), error="analysis question changed")
        self.assertTrue(self.inspect(key)["usable"])
        self.make(doc | dict(name="grid", group="mains"))

    def test_revision_preserves_observed_population_on_both_sides(self):
        left = self.cut("2.00")
        peer = self.peer()
        cut = self.cut("2.00")
        doc = specification(left, comparison=dict(experiment=peer, measurement=cut))
        key = self.make(doc)["references"]["analysis"]
        self.m.register(name="other", kinds=dict(energy=meter.fmt()), priority="optional")
        self.m.batch(self.m.point(1, source="other"), source="other")
        self.m.close(1, source="other")
        self.m.compute(meter.metric(sources=["probe", "other"], revision=2))
        self.make(doc | dict(previous=key, revision=2, comparison=dict(
            experiment=peer, measurement=self.m.last)), error="analysis question changed")
        self.assertIsNone(self.inspect(key)["successor"])

    def test_revision_preserves_work_population_and_criteria(self):
        self.cli("catalog", "register", gov.EX / "catalog/definitions.json")
        self.g.inputs[0] = gov.EX / "catalog/preview.json"
        self.e = self.m.e = self.g.start()["references"]["experiment"]
        self.m.action("resume")
        self.m.compute(meter.work())
        exclusion = dict(combination=1, repetition=1, rule="downtime",
                         reason="Maintenance", evidence_sha=evidence("schedule"))
        doc = specification(self.m.last, value="count", tolerance="0", exclusions=[exclusion])
        first = self.make(doc)["references"]["analysis"]
        revised = doc | dict(revision=2, previous=first)
        self.make(revised | dict(exclusions=[exclusion | dict(repetition=2)]),
                  error="analysis question changed")
        other = meter.work(criteria=["unrelated.1"])
        self.m.compute(other | dict(revision=2))
        self.make(revised | dict(measurement=self.m.last), error="analysis question changed")
        self.m.compute(meter.work(perspective="retrospective") | dict(revision=3))
        updated = self.make(revised | dict(measurement=self.m.last, exclusions=[
            exclusion | dict(reason="Reviewed outage")]))["references"]["analysis"]
        self.assertEqual(self.inspect(updated, "--replay")["finding"]["perspective"], "retrospective")

    def test_operation_mismatch_and_invalid_cut(self):
        left = self.cut("1.27")
        right = self.peer()
        other = self.cut("1.27", operation=1)
        doc = specification(left, comparison=dict(experiment=right, measurement=other))
        key = self.make(doc)["references"]["analysis"]
        finding = self.inspect(key, "--detail")["finding"]
        self.assertEqual(finding["offending_fields"], ["observation.operations"])
        self.m.batch(self.m.point(1, value="1.28"))
        self.m.calculate(meter.metric())
        second = doc | dict(comparison=dict(experiment=right, measurement=self.m.last),
                            previous=key, revision=2)
        invalid = self.inspect(self.make(second)["references"]["analysis"], "--detail")
        self.assertIn("sample.invalid", invalid["finding"]["offending_fields"])
        self.assertIn("source_conflict", invalid["revision_record"]["inputs"][1]["quality"]["invalid"])

    def test_incompatible_precision_and_scope(self):
        left = self.cut("2.00")
        right = self.peer()
        other = self.cut("2.000", scale=3, group="run")
        doc = specification(left, comparison=dict(experiment=right, measurement=other))
        key = self.make(doc)["references"]["analysis"]
        finding = self.inspect(key, "--replay")["finding"]
        self.assertEqual(finding["summaries"], [])
        self.assertEqual(finding["status"], "incomparable")
        for field in ("metric.group", "metric.output.scale", "numeric_interpretation",
                      "source.0.kinds.energy.scale"):
            self.assertIn(field, finding["offending_fields"])
        for change, error in [(dict(treatments=["metric.group"]), "invalid treatment"),
                              (dict(tolerance="0.001"), "fixed decimal"),
                              (dict(tolerance="-0.01"), "negative tolerance"),
                              (dict(tolerance="0.00", conversion=100), "unknown field"),
                              (dict(measurement=other), "Error"),
                              (dict(comparison=dict(experiment=self.e, measurement=left)),
                               "invalid analysis specification")]:
            self.make(doc | dict(name="bad") | change, error=error)

    def test_verified_count_distinguishes_uncertainty_from_a_gap(self):
        key = self.g.save({"first": "access"})
        self.g.inputs[2] = key
        refs = self.g.start()["references"]
        self.e = self.m.e = refs["experiment"]
        self.m.action("resume")
        self.m.compute(meter.work())
        doc = specification(self.m.last, value="count", tolerance="0")
        first = self.make(doc)["references"]["analysis"]
        finding = self.inspect(first, "--replay")["finding"]
        self.assertEqual(finding["cohorts"][0]["outcomes"], {"pass": 1, "inconclusive": 1})
        self.assertIn("inconclusive_without_credit", finding["limitations"])
        self.assertEqual(finding["summaries"][0]["reference"]["mean"], "1.000")

        self.g.inputs[2] = gov.EX / "labels/key.json"
        refs = self.g.start()["references"]
        self.e = self.m.e = refs["experiment"]
        self.m.action("resume", "--steps", "1")
        conflict = self.g.home / "published" / refs["runs"][0] / "submission.json"
        conflict.parent.mkdir(parents=True)
        conflict.write_bytes(b"conflict")
        self.m.action("resume")
        self.m.compute(meter.work())
        second = self.make(doc | dict(measurement=self.m.last))["references"]["analysis"]
        finding = self.inspect(second, "--replay")["finding"]
        self.assertIn("task.inconclusive", finding["offending_fields"])
        self.assertEqual(finding["summaries"], [])

    def test_missing_failed_and_excluded_plan_rows(self):
        self.cli("catalog", "register", gov.EX / "catalog/definitions.json")
        self.g.inputs[0] = gov.EX / "catalog/preview.json"
        refs = self.g.start()["references"]
        self.e = self.m.e = refs["experiment"]
        self.m.action("resume", "--steps", "4")
        self.m.compute(meter.work())
        doc = specification(self.m.last, value="count", tolerance="0")
        initial = self.make(doc)["references"]["analysis"]
        first = self.inspect(initial, "--detail")
        self.assertIn("unfinished_plan", first["finding"]["offending_fields"])
        self.assertEqual(first["finding"]["cohorts"][0]["denominator"], 6)
        selection, = first["revision_record"]["inputs"]
        self.assertEqual(len(selection["samples"]), 6)
        self.assertEqual(len(selection["plan_exclusions"]), 1)
        self.assertIn(initial, {r["analysis"] for r in self.m.action("impact", "run", refs["runs"][-1])["analyses"]})
        self.m.action("cancel")
        self.m.calculate(meter.work())
        later = self.make(doc | dict(name="later", measurement=self.m.last))["references"]["analysis"]
        cancelled = self.inspect(later)
        self.assertEqual(cancelled["finding"]["status"], "incomparable")
        self.assertGreater(cancelled["finding"]["cohorts"][0]["executions"]["cancelled"], 0)
        self.assertEqual(self.inspect(initial, "--replay")["finding"], first["finding"])
        self.assertIn("execution_history_changed", self.inspect(initial)["current_limitations"])
        rule = dict(rule="hardware_window", reason="Scheduled downtime",
                    evidence_sha=evidence("scheduled maintenance"))
        exclusions = [rule | dict(combination=c, repetition=n) for c in (2, 3) for n in (1, 2)]
        kept = self.make(doc | dict(name="reduced", measurement=self.m.last,
                                    exclusions=exclusions))["references"]["analysis"]
        cohort, = self.inspect(kept)["finding"]["cohorts"]
        self.assertEqual((cohort["planned"], cohort["excluded"], cohort["denominator"]), (6, 4, 2))
        self.make(doc | dict(exclusions=[exclusions[0]] * 2), error="invalid exclusion")
        self.make(doc | dict(exclusions=[rule | dict(combination=4, repetition=1)]),
                  error="exclusion outside plan")

    def test_forward_replay_of_new_cuts_and_revisions(self):
        initial, args = replay.earlier(self.cli, self.g.root / "early")
        self.m.action("resume")
        self.m.compute(meter.work())
        doc = specification(self.m.last, value="count", tolerance="0")
        one = self.make(doc)["references"]["analysis"]
        two = self.make(doc | dict(previous=one, revision=2, reason="Check sensitivity"))["references"]["analysis"]
        before = self.inspect(two, "--detail", "--replay")
        replay.recover(self.g, initial, args, "reports", "measurements", "records", "supervisor")
        self.assertEqual(before, self.inspect(two, "--detail", "--replay"))
        self.assertEqual(self.inspect(one)["successor"], two)
        self.assertEqual({r["analysis"] for r in self.m.action("impact", "measurement", self.m.last)["analyses"]},
                         {one, two})

    def test_recovered_analysis_and_unauthorized_work(self):
        m = self.m
        m.action("resume")
        m.compute(meter.work())
        doc = specification(m.last, value="count", tolerance="0")
        receipt = self.make(doc)
        key = receipt["references"]["analysis"]
        before = self.inspect(key, "--detail", "--replay")
        self.assertEqual(before["finding"]["status"], "descriptive", before)
        self.assertIn("diagnostic_only", before["finding"]["limitations"])
        method = before["revision_record"]["inputs"][0]["selected"][0]["method_sha"]
        self.g.actor("reader")
        self.g.grant("reader", "read", self.e)
        self.g.grant("reader", "analyze", self.e)
        self.inspect(key, actor="reader", error="role_denied")
        self.cli("experiment", "impact", self.e, "method", method, actor="reader", error="role_denied")
        checkpoint = self.cli("integrity")
        args = recovery.backup(self.cli, self.g.root / "base")
        restore = recovery.review(self.cli, args)
        recovery.lose(self.g.home, "controller.sqlite", "reports", "measurements")
        sidecar = self.g.home / "controller.sqlite-wal"
        if not sidecar.exists():
            sidecar.write_bytes(b"unresolved")
        self.cli(*restore, error="unresolved SQLite sidecar")
        recovery.lose(self.g.home, *(p.name for p in self.g.home.glob("controller.sqlite-*")))
        self.cli(*restore)
        self.assertEqual(self.cli("integrity"), checkpoint)
        self.assertEqual(before, self.inspect(key, "--detail", "--replay"))
        self.assertEqual(self.cli("command", "get", receipt["command_id"]), receipt)
        impact = self.cli("experiment", "impact", self.e, "method", method)
        self.assertEqual(impact["measurements"], [m.last])
        self.assertEqual(impact["analyses"][0]["analysis"], key)
        self.assertEqual(len(impact["evaluations"][0]["targets"]), 2)

    def test_tampered_revision_blocks_use(self):
        from contextlib import closing
        import sqlite3

        cut = self.cut("2.41")
        key = self.make(specification(cut))["references"]["analysis"]
        with closing(sqlite3.connect(self.g.home / "controller.sqlite")) as db:
            body, = db.execute("SELECT body FROM analysis_revisions WHERE id=?", (key,)).fetchone()
            changed = body.replace(b'"descriptive"', b'"comparable"')
            self.assertNotEqual(changed, body)
            db.execute("UPDATE analysis_revisions SET body=?,sha=? WHERE id=?",
                       (changed, hashlib.sha256(changed).hexdigest(), key))
            db.commit()
        self.inspect(key, error="Error")
        self.cli("integrity", error="Error")


class ResidentAnalysis(test_runtime.Resident, test_inference.ServiceFixture):
    def test_resident_replication_rate_and_receipt(self):
        self.start()
        self.cli(*self.resume)
        preview = self.show()["preview_sha"]
        child = self.cli("experiment", "replicate", self.e, "--expect", preview,
                         "--work-funding", "fresh", "--evaluation-funding", "review")["references"]["experiment"]
        self.assertEqual(self.cli("experiment", "lineage", child)["source"], self.e)
        self.cli("experiment", "resume", child)
        cuts = []
        for e in [self.e, child]:
            definition = meter.work(criteria=[self.method])
            self.input.write_text(json.dumps(dict(schema="metric/1", metric=definition)))
            self.cli("experiment", "measure", e, self.input)
            self.input.write_text(json.dumps(dict(schema="compute/1", name="credit", revision=1)))
            cuts.append(self.cli("experiment", "measure", e, self.input)["references"]["measurement"])
        spec = specification(cuts[0], value="rate", tolerance="0.000",
                             comparison=dict(experiment=child, measurement=cuts[1]))
        self.input.write_text(json.dumps(spec))
        receipt = self.cli("experiment", "analyze", self.e, self.input)
        key = receipt["references"]["analysis"]
        record = self.cli("experiment", "analysis", self.e, key, "--detail", "--replay")
        self.assertEqual(record["finding"]["status"], "comparable", record["finding"])
        self.assertEqual(record["finding"]["perspective"], "original")
        self.assertIn("diagnostic_only", record["finding"]["limitations"])
        self.assertEqual(record["finding"]["source_format"]["unit"], "tasks_per_hour")
        impact = self.cli("experiment", "impact", child, "experiment", child)
        self.assertEqual(impact["analyses"][0]["analysis"], key)
        self.stop()
        self.serve()
        self.assertEqual(self.cli("command", "get", receipt["command_id"]), receipt)
        self.assertEqual(self.cli("experiment", "analysis", self.e, key, "--detail", "--replay"), record)
        self.assertEqual(len(self.server.requests), 2)
        self.stop()


class Backend(test_inference.ServiceFixture):
    def measure(self, repetitions=1):
        self.binding["inference"]["requests"] = 3
        self.profile.write_text(json.dumps(self.binding))
        self.start(repetitions)
        self.cli(*self.resume)
        def apply(schema, **fields):
            self.input.write_text(json.dumps(dict(schema=schema+"/1", **fields)))
            return self.cli("experiment", "measure", self.e, self.input)["references"]
        apply("collection", maximum=32768, reserve=4096)
        tokens = meter.fmt("tokens", 0)
        sources = []
        for i, row in enumerate(self.show()["runs"]):
            source = f"probe{i}"
            sources.append(source)
            apply("source", registration=dict(id=source, collector="local", clock="sequence",
                  priority="essential", kinds=dict(completion_tokens=tokens), accuracy_ns="0",
                  qualification=meter.proof(), run=row["run"], capture="completion_tokens",
                  action="inference"))
            apply("capture", source=source)
        apply("metric", metric=meter.metric(name="tokens", sources=sources,
              group="run", event="completion_tokens", output=tokens))
        return dict(experiment=self.e, measurement=apply("compute", name="tokens", revision=1)["measurement"])

    def test_backend_difference_and_uncontrolled_change(self):
        left = self.measure(2)
        peer = test_inference.ServiceFixture()
        self.addCleanup(peer.doCleanups)
        peer.setUp()
        peer.server.result["usage"]["completion_tokens"] = 5
        self.binding["inference"]["args"][4] = str(peer.server.server_port)
        right = self.measure(2)
        def compare(name, treatments):
            doc = specification(left["measurement"], name=name, treatments=treatments,
                                tolerance="0", comparison=right)
            self.input.write_text(json.dumps(doc))
            key = self.cli("experiment", "analyze", left["experiment"], self.input)["references"]["analysis"]
            return self.cli("experiment", "analysis", left["experiment"], key, "--replay")["finding"]
        treatment = "pins.inference.adapter_sha"
        denied = compare("undeclared", [])
        self.assertEqual(denied["offending_fields"], [treatment])
        allowed = compare("declared", [treatment])
        self.assertEqual(allowed["status"], "comparable", allowed)
        self.assertEqual(allowed["planned_differences"], [treatment])
        self.assertEqual(allowed["summaries"][0]["effect"], dict(n=2, mean="2", observed_range=["2","2"]))
        self.binding["inference"]["timeout_ms"] = 6500
        right = self.measure(2)
        result = compare("uncontrolled", [treatment])
        self.assertEqual(result["status"], "incomparable")
        self.assertIn("pins.inference.timeout_ms", result["offending_fields"])
        self.assertEqual(len(self.server.requests), 2)
        self.assertEqual(len(peer.server.requests), 4)
        detail = self.cli("experiment", "measurement", left["experiment"], left["measurement"])
        run = detail["input"]["data"]["sources"][0]["registration"]["run"]
        seal = self.cli("show", run)["record_sha"]
        export = self.root / "protected"
        self.cli("export", run, export, "--include-protected")
        self.assertEqual(seal, recovery.sha(export / "record.json"))
        path, = (export / "manifests").glob("*.json")
        manifest = recovery.sha(path)
        impact = self.cli("experiment", "impact", left["experiment"], "manifest", manifest)
        self.assertIn(left["measurement"], impact["measurements"])
        self.assertEqual(len(impact["analyses"]), 3)

"""Synthetic catalog revisions. No service bindings, deployments or external effects."""
from copy import deepcopy
import hashlib
import json
from pathlib import Path
import os
import re
import sqlite3
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
APP = ROOT / "target/release" / ("isobench.exe" if os.name == "nt" else "isobench")
EXAMPLES = ROOT / "examples/catalog"


def definition(key, kind, **kwargs):
    return dict(schema="definition/1", id=key, provenance=dict(source="example", revision="1"),
                body=dict(kind=kind, **kwargs))


class Catalog(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.home = self.root / "data"
        self.defs = json.loads((EXAMPLES / "definitions.json").read_bytes())

    def cli(self, *args, error=None):
        result = subprocess.run([APP, "--home", self.home, *args], capture_output=True,
                                timeout=30, cwd=self.root, text=True)
        if error is not None:
            self.assertNotEqual(result.returncode, 0, (args, result.stdout))
            self.assertIn(error, result.stderr)
            return result.stderr
        self.assertEqual(result.returncode, 0, (args, result.stderr))
        return json.loads(result.stdout)

    def save(self, name, data):
        path = self.root / name
        path.write_text(json.dumps(data), encoding="utf8")
        return path

    def register(self, defs, **kw):
        return self.cli("catalog", "register", self.save("register.json", defs), **kw)

    def snapshot(self):
        return {p.relative_to(self.home): (p.stat().st_mtime_ns, hashlib.sha256(p.read_bytes()).digest())
                for p in self.home.rglob("*") if p.is_file() and p.parent != self.home / "checkpoints/access"
                and p.name not in ("controller.sqlite-wal", "controller.sqlite-shm")}

    def test_exact_configuration_domain(self):
        fields = self.defs[0]["body"]["fields"]
        fields["rate"] = dict(type="decimal", default="0.7", options=["0.7", "1"])
        for value in [0.7, {"nested": [2**53]}]:
            fields["rate"]["default"] = value
            self.register(self.defs, error="decimal strings")
        fields["rate"]["default"] = "0.7"
        self.register(self.defs)
        self.assertEqual(self.cli("catalog", "inspect", "labels@1")["revision"], "labels@1")

    def test_catalog_queries_are_read_only(self):
        self.home = self.root / "with # and %23"
        self.register(self.defs)
        before = self.snapshot()
        self.cli("catalog", "list")
        self.cli("catalog", "inspect", "example@1")
        self.assertEqual(self.snapshot(), before)
        self.assertTrue(any((self.home / "checkpoints/access").glob("*.json")))
        (self.home / "controller.sqlite-wal").write_bytes(b"pending")
        self.cli("catalog", "inspect", "example@1", error="writer recovery")

    def test_immutable_closure_and_provision(self):
        op = dict(name="serve", contract="inference/1", input="request/1")
        model = definition("model@2", "model", artifact_sha=hashlib.sha256(b"example").hexdigest(), settings={})
        engine = definition("engine@3", "engine", operations=[op], settings={"slots": 1})
        tool = definition("tool@4", "tool", operations=[dict(op, name="format")], settings={})
        profile = self.defs[-1]
        profile["body"]["components"] = ["engine@3", "tool@4"]
        engine["dependencies"] = ["model@2"]
        docs = [model, engine, tool, *self.defs]
        registered = self.register(docs)
        self.assertEqual(self.register(docs), registered)
        rows = self.cli("catalog", "list")["definitions"]
        self.assertEqual({r["id"]: r["sha"] for r in rows}, registered["registered"])
        closure = self.cli("catalog", "inspect", "offline@1")["definitions"]
        self.assertEqual(set(closure), {"model@2", "engine@3", "tool@4", "offline@1", "labels@1"})
        self.assertEqual(closure["engine@3"]["pins"]["model@2"], registered["registered"]["model@2"])
        self.assertEqual(closure["model@2"]["definition"]["provenance"], model["provenance"])
        model["body"]["settings"]["modified"] = True
        self.register(model, error="immutable revision conflict")
        self.cli("catalog", "inspect", "model", error="exact")
        con = sqlite3.connect(self.home / "controller.sqlite")
        self.addCleanup(con.close)
        for stmt in ["UPDATE definitions SET sha=sha", "DELETE FROM definitions"]:
            with self.assertRaises(sqlite3.IntegrityError):
                con.execute(stmt)

    def test_rollback_invalid_dependency_and_typed_metadata(self):
        doc = deepcopy(self.defs[0])
        doc["id"] = "other@1"
        doc["dependencies"] = ["unknown@1"]
        self.register([*self.defs, doc], error="missing definition")
        self.assertFalse(self.cli("catalog", "list")["definitions"])
        doc["dependencies"] = ["other@1"]
        self.register(doc, error="cyclic")
        self.register([self.defs[0], dict(self.defs[-1], body=dict(self.defs[-1]["body"], file="x"))],
                      error="unknown field")
        self.register(dict(self.defs[0], provenance={"source": "", "revision": "1"}), error="provenance")
        self.register(dict(self.defs[0], id="bad@01"), error="invalid revision")
        self.register([*self.defs, definition("bad@1", "benchmark", workload="labels@1", defaults={})],
                      error="expected workload")
        self.assertFalse(self.cli("catalog", "list")["definitions"])

    def install(self, name="classification"):
        module = ROOT / "target/wasm32-unknown-unknown/release" / f"method_{name}.wasm"
        self.binding = self.cli("bind", f"{name}.1", module, "--checker-key")
        self.profile = self.save("roles.json", self.binding)
        self.key = ROOT / "examples" / ("labels" if name == "classification" else "tables") / "key.json"
        self.request = dict(schema="resolve/1", source="example@1", profile="offline@1")

    def prepare(self, req=None, *extra, action="plan", **kw):
        return self.cli("--profile", self.profile, action, self.save("request.json", req or self.request),
                        "--key", self.key, *extra, **kw)

    def test_layers_replacement_origins_preconditions_and_direct_execution(self):
        self.install()
        self.defs[0]["body"]["fields"]["instructions"]["default"] = ["old"]
        self.register(self.defs)
        before = self.snapshot()
        p = self.prepare()
        self.assertEqual(p, self.prepare(dict(reversed(list(self.request.items())))))
        first = p["combinations"][0]
        self.assertEqual(first["settings"]["policy"], "nearest")
        self.assertEqual(first["origins"], dict(always="schema", policy="benchmark",
                                                examples="schema", instructions="profile"))
        self.assertEqual(first["settings"]["instructions"], [])
        direct = self.prepare(dict(self.request, source="routing@1"))
        self.assertEqual(direct["combinations"][0]["settings"]["policy"], "majority")
        override = dict(self.request, overrides=dict(policy="majority"))
        self.assertEqual(self.prepare(override)["combinations"][0]["origins"]["policy"], "override")
        self.prepare(override, "--expect", p["fingerprint"], action="run", error="plan_changed")
        self.assertEqual(before, self.snapshot())
        newer = deepcopy(self.defs[2])
        newer["id"] = "example@2"
        newer["body"]["defaults"]["policy"] = "majority"
        self.register(newer)
        self.assertEqual(self.prepare(), p)
        req = dict(self.request, source="example@2")
        self.assertEqual(self.prepare(req)["combinations"][0]["settings"]["policy"], "majority")
        self.prepare(req, "--expect", p["fingerprint"], action="run", error="plan_changed")
        self.assertFalse((self.home / "records").exists())
        self.assertEqual(self.prepare(dict(self.request, source="routing@1"), "--expect",
                                      direct["fingerprint"], action="run")["stage"], "agreed")

    def test_default_drift_under_same_revision_in_another_installation(self):
        self.install()
        self.register(self.defs)
        p = self.prepare()
        self.home = self.root / "elsewhere"
        # Even a shadowed default must affect identity, not just the effective values.
        self.defs[0]["body"]["fields"]["policy"]["default"] = "nearest"
        self.register(self.defs)
        q = self.prepare()
        self.assertEqual(p["combinations"][0]["settings"], q["combinations"][0]["settings"])
        self.assertNotEqual(p["fingerprint"], q["fingerprint"])
        self.prepare(None, "--expect", p["fingerprint"], action="run", error="plan_changed")
        self.key = self.save("changed-key.json", {"first": "x", "second": "y"})
        self.prepare(None, "--expect", q["fingerprint"], action="run", error="plan_changed")
        self.assertFalse((self.home / "records").exists())

    def test_matrix_order_exclusions_and_portable_selection(self):
        self.install()
        self.register(self.defs)
        req = json.loads((EXAMPLES / "preview.json").read_bytes())
        before = self.snapshot()
        p = self.prepare(req)
        rows = p["combinations"]
        self.assertEqual([(r["settings"]["policy"], len(r["settings"]["examples"])) for r in rows],
                         [("nearest", 2), ("nearest", 1), ("majority", 2), ("majority", 1)])
        self.assertEqual([r["repetitions"] for r in rows], [[1, 2]] * 3 + [[]])
        self.assertEqual(rows[3]["excluded"], ["Omit single-example majority"])
        self.assertEqual(rows[0]["origins"]["policy"], "axis")
        self.prepare(req, action="run", error="select --combination")
        self.prepare(req, "--combination", "1", action="run", error="select --repetition")
        for c, r in [("4", "2"), ("3", "3")]:
            self.prepare(req, "--combination", c, "--repetition", r, action="run", error="excluded or unknown")
        self.assertEqual(before, self.snapshot())
        args = ["--combination", "3", "--repetition", "2", "--expect", p["fingerprint"]]
        run = self.prepare(req, *args, "--steps", "1", action="run")
        self.assertEqual(run["selection"]["preview_sha"], p["fingerprint"])
        self.assertEqual(run["stage"], "sealed")
        done = self.cli("--profile", self.profile, "resume", run["run"])
        self.assertEqual(done["stage"], "agreed")
        self.assertEqual(self.prepare(req), p)
        out = self.root / "export"
        self.cli("export", done["run"], out, "--include-protected")
        self.home = self.root / "no-registry"
        path = out / "record.json"
        doc = json.loads(path.read_bytes())
        self.assertEqual(doc["definition"]["plan"]["config"], rows[2]["settings"])
        self.assertEqual(doc["definition"]["selection"]["resolution"]["combinations"], rows)
        self.assertNotIn("wasm32-unknown-unknown", path.read_text())
        seal = done["record_sha"]
        self.cli("--profile", self.profile, "check", out, "--expect", seal)
        audit = subprocess.check_output([sys.executable, "-I", "-B", ROOT / "tools/audit_method.py",
                                        out, "--expect", seal], cwd=self.root)
        self.assertEqual(json.loads(audit)["verification"], "independent_reference_replay")
        self.assertFalse(self.home.exists())
        doc["definition"]["selection"]["resolution"]["combinations"][0]["origins"]["always"] = "override"
        path.write_text(json.dumps(doc, separators=(",", ":")), encoding="utf8")
        self.cli("check", out, "--expect", hashlib.sha256(path.read_bytes()).hexdigest(), error="resolution drift")

    def test_settings_and_limits(self):
        self.install()
        self.defs[0]["body"]["fields"]["budget"] = dict(type="integer", unit="ms")
        self.register(self.defs)
        self.prepare(error="required setting budget")
        for overrides, error in [({"budget": {"value": 20, "unit": "s"}}, "incompatible unit"),
                                 ({"name": "a"}, "unknown setting"), ({"policy": "missing"}, "invalid choice"),
                                 ({"instructions": "text"}, "invalid type")]:
            self.prepare(dict(self.request, overrides=overrides), error=error)
        self.prepare(dict(self.request, axes=[dict(field="always", values=[True, True])]), error="duplicate option")
        self.prepare(dict(self.request, repetitions=0), error="repetition")
        self.prepare(dict(self.request, command="no"), error="unknown field")
        self.prepare(dict(self.request, axes=[dict(field="always", values=[False])],
                          overrides={"always": True}), error="ambiguous axis")
        self.assertFalse((self.home / "records").exists())

    def test_declaration_probe_and_scoped_evidence(self):
        self.install()
        self.register(self.defs)
        before = self.snapshot()
        cmd = ["--profile", self.profile]
        desc = self.cli(*cmd, "describe")
        self.assertEqual(desc["schema"], "describe/1")
        self.assertNotIn("healthy", desc)
        reading = self.cli(*cmd, "probe")
        self.assertTrue(reading["healthy"])
        self.assertIsNone(reading["available_capacity"])
        self.assertEqual(reading["inventory_revision"], desc["target"])
        self.assertEqual(reading["qualification"], "unverified")
        self.assertEqual(reading, self.cli(*cmd, "probe", "--check", self.save("reading", reading)))
        reading.update(observed_at=1, expires_at=31)
        self.cli(*cmd, "probe", "--check", self.save("reading", reading), error="stale")
        p = self.prepare()
        self.assertEqual(p["qualification"], "unverified")
        self.assertEqual(self.snapshot(), before)
        capability = desc["capabilities"][0]
        record = self.root / "synthetic-evidence"
        record.write_bytes(b"synthetic coverage for contract matching only")
        review = dict(schema="qualification/1", target=desc["target"],
                      configuration=p["combinations"][0]["configuration"], capability=capability,
                      issuer="fixture", evidence_sha=hashlib.sha256(record.read_bytes()).hexdigest(),
                      limitations="Synthetic scope matching only")
        self.binding["reviews"] = [dict(file=record.name, review=review)]
        self.save(self.profile, self.binding)
        with_review = self.prepare()
        self.assertEqual(with_review["reviews"], [review])
        self.assertNotEqual(with_review["fingerprint"], p["fingerprint"])
        self.assertEqual(with_review["deployment"], "unqualified")
        self.assertEqual(self.prepare(dict(self.request, overrides={"policy": "majority"}))["reviews"], [])
        self.prepare(None, "--expect", p["fingerprint"], action="run", error="plan_changed")
        self.defs[-1]["body"]["requires"] = dict(capabilities=[deepcopy(capability)])
        self.defs[-1]["id"] = "needs@1"
        self.register(self.defs[-1])
        req = dict(self.request, profile="needs@1")
        self.prepare(req, action="run", error="capability_unverified")
        # Unrelated or forged scope cannot inherit coverage.
        review["capability"]["scope"] = "other"
        self.save(self.profile, self.binding)
        self.prepare(error="out-of-scope")
        review["capability"]["scope"] = "invocation"
        review["target"] = "0" * 64
        self.save(self.profile, self.binding)
        self.prepare(error="out-of-scope")
        review["target"] = desc["target"]
        self.save(self.profile, self.binding)
        record.write_bytes(b"changed")
        self.prepare(error="qualification evidence mismatch")
        self.assertFalse((self.home / "records").exists())

    def test_requirements_and_mechanisms_fail_closed(self):
        self.install()
        self.register(self.defs)
        for i, (req, msg) in enumerate([
                (dict(operations=[dict(name="generate", contract="inference/1", input="tokens/1")]), "missing operation"),
                (dict(operations=[dict(name="classification.1", contract="method/2",
                                       input="workload/2")]), "incompatible operation"),
                (dict(operations=[dict(name="classification.1", contract="method/1",
                                       input="workload/3")]), "incompatible operation"),
                (dict(capabilities=[dict(operation="generate", name="cancellation", scope="request",
                                         conditions={"control_channel": "disconnected"})]), "capability_unverified"),
                (dict(capabilities=[dict(operation="invoke", name="physical_stop", scope="session",
                                         conditions={"state": "attached"})]), "capability_unverified"),
                (dict(capabilities=[dict(operation="generate", name="isolation", scope="agent",
                                         conditions={"level": "isolated"})]), "isolation_unverified"),
                (dict(capabilities=[dict(operation="invoke", name="cost_attribution", scope="call",
                                         conditions={"result": "interrupted"})]), "capability_unverified")]):
            key = "required@" + str(i + 1)
            self.register(definition(key, "profile", method="labels@1", settings={}, requires=req))
            self.prepare(dict(self.request, profile=key), action="run", error=msg)
        self.binding["mechanism"] = "native/1"
        self.save(self.profile, self.binding)
        self.prepare(action="run", error="unknown variant")
        self.binding["mechanism"] = "restricted-wasm/1"
        self.binding["roles"]["executor"]["sha256"] = "0" * 64
        self.save(self.profile, self.binding)
        self.assertFalse(self.cli("--profile", self.profile, "probe")["healthy"])
        self.prepare(action="run", error="installed module changed")
        self.assertFalse((self.home / "records").exists())

    def test_profile_mismatch_and_second_registered_method(self):
        self.install()
        plan = json.loads((ROOT / "examples/tables/plan.json").read_bytes())
        fields = {k: dict(type="boolean" if isinstance(v, bool) else "text", default=v)
                  for k, v in plan["config"].items()}
        method = definition("build@1", "method", fields=fields,
                            operation=dict(name=plan["method"], contract="method/1", input="workload/2"))
        work = definition("program@1", "workload", method="build@1", tasks=plan["tasks"],
                          objective=plan["objective"], metrics={"passed": "exact"}, criteria={"all": True},
                          collection={"events": True}, preservation="sealed")
        profile = definition("builder@1", "profile", method="build@1", settings={})
        self.register(self.defs + [method, work, profile])
        req = dict(self.request, source="program@1")
        self.prepare(req, action="run", error="incompatible profile")
        req["profile"] = "builder@1"
        self.prepare(req, action="run", error="missing operation")
        self.assertFalse((self.home / "records").exists())
        self.install("table")
        frozen = self.prepare(req)
        self.assertEqual(self.prepare(req, "--expect", frozen["fingerprint"], action="run")["stage"], "agreed")

    def test_constraints_precede_repetition_and_validation(self):
        self.install()
        self.defs[-1]["body"]["constraints"] = {"policy": ["nearest", "review"]}
        self.register(self.defs)
        req = dict(self.request, axes=[dict(field="policy", values=["majority", "review", "nearest"])])
        p = self.prepare(req)
        self.assertEqual([r["repetitions"] for r in p["combinations"]], [[], [], [1]])
        self.assertEqual(p["combinations"][0]["excluded"], ["profile constraint on policy"])
        self.assertEqual(p["combinations"][1]["excluded"], ["benchmark constraint on policy"])
        self.prepare(dict(self.request, overrides={"policy": "majority"}), error="all combinations excluded")
        self.prepare(dict(self.request, axes=[dict(field="always", values=[False, True])]),
                     action="run", error="failed validation")
        self.assertFalse((self.home / "records").exists())

    def test_mandatory_exact_review_and_resume(self):
        self.install()
        desc = self.cli("--profile", self.profile, "describe")
        self.assertEqual(desc["mechanism"], "restricted-wasm/1")
        cap = desc["capabilities"][0]
        self.defs[2]["body"]["requires"] = {"capabilities": [cap]}
        self.register(self.defs)
        error = self.prepare(error="capability_unverified")
        configuration = re.search(r"configuration ([0-9a-f]{64})", error)[1]
        evidence = self.root / "example-observation"
        evidence.write_bytes(b"local synthetic review fixture")
        review = dict(schema="qualification/1", target=desc["target"], configuration=configuration,
                      capability=cap, issuer="fixture", evidence_sha=hashlib.sha256(evidence.read_bytes()).hexdigest(),
                      limitations="Coverage confined to this test")
        self.binding["reviews"] = [dict(file=evidence.name, review=review)]
        self.save(self.profile, self.binding)
        p = self.prepare()
        self.assertEqual(p["reviews"], [review])
        self.prepare(dict(self.request, overrides={"policy": "majority"}), error="capability_unverified")
        result = self.prepare(None, "--expect", p["fingerprint"], "--steps", "0", action="run")
        self.save(self.profile, dict(self.binding, reviews=[]))
        self.cli("--profile", self.profile, "resume", result["run"], error="qualification changed")
        self.assertEqual(self.cli("show", result["run"])["stage"], "pending")
        self.save(self.profile, self.binding)
        done = self.cli("--profile", self.profile, "resume", result["run"])
        self.assertEqual(done["stage"], "agreed")
        self.assertEqual(done["deployment"], "unqualified")

    def test_distinct_binary_does_not_prove_independence(self):
        self.install()
        self.register(self.defs)
        original = self.prepare()
        checker = self.binding["roles"]["checker"]
        # Add an inert custom section to a byte-for-byte copy of the code.
        module = self.root / "other.wasm"
        module.write_bytes(Path(checker["file"]).read_bytes() + b"\x00\x02\x01z")
        checker.update(file=module.name, sha256=hashlib.sha256(module.read_bytes()).hexdigest())
        self.save(self.profile, self.binding)
        self.prepare(None, "--expect", original["fingerprint"], action="run", error="plan_changed")
        run = self.prepare(action="run")
        self.assertFalse(run["same_assessor_checker_binary"])
        self.assertEqual(run["recorded_semantics"], "agreed")
        self.assertEqual(run["implementation_independence"], "not_established")

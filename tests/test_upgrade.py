"""Rehearse a verified upgrade with the pinned offline controller on synthetic stores."""
import hashlib
import json
import os
import sqlite3
import subprocess
from contextlib import closing
from pathlib import Path
from unittest.mock import patch

import test_inference
from test_agent import AgentFixture
from test_inference import ServiceFixture
from test_workspace_retirement import Custody


class Upgrade:
    source = "ISOBENCH_RC21"
    version = "isobench 0.9.4-consolidation.2.1"

    def setUp(self):
        self.original = os.environ.get(self.source)
        if not self.original:
            self.skipTest("supply pinned controller via " + self.source)
        binary = Path(self.original)
        digest = hashlib.sha256(binary.read_bytes()).hexdigest()
        self.addCleanup(lambda: self.assertEqual(hashlib.sha256(binary.read_bytes()).hexdigest(), digest))
        version = subprocess.check_output([self.original, "--version"], text=True).strip()
        self.assertEqual(version, self.version)
        print(f"{self.source} {version} SHA-256 {digest}")
        with patch.object(test_inference, "BIN", self.original):
            super().setUp()

    def upgrade(self):
        before = self.show()
        snapshot = self.root / "snapshot"
        self.cli("integrity", "--snapshot", snapshot)
        self.cmd[0] = str(test_inference.BIN)
        self.assertEqual(self.show(), before)
        self.cli("governance", "init", error="requires integrity --upgrade")
        self.cli("integrity", "--upgrade")
        self.cli("integrity")
        with closing(sqlite3.connect(self.home / "controller.sqlite")) as db:
            self.assertEqual(db.execute("PRAGMA user_version").fetchone(), (2100,))
            self.assertEqual(db.execute("PRAGMA foreign_key_check").fetchall(), [])
            self.assertEqual(db.execute("SELECT subject,target FROM grants WHERE action='analyze'").fetchall(),
                             [("local", "*")])
        after = self.show()
        for key in ("operations", "runs", "tasks", "assignments", "activities", "accounting",
                    "inference_budget", "tool_budget", "tool_evidence", "inference_evidence"):
            self.assertEqual(before.get(key), after.get(key), key)
        for key in ("inference_calls", "agent_calls"):
            self.assertEqual(before.get(key), after.get(key))
        if self.source == "ISOBENCH_M10":
            self.assertEqual(before["admissions"], [{k:v for k,v in r.items() if k!="instance_sha"} for r in after["admissions"]])
            for field in ("balances", "charges"):
                self.assertEqual(before[field], after[field])
            historical = [{k: v for k, v in row.items() if k != "physical"} for row in after["reservations"]]
            self.assertEqual(before["reservations"], historical)
        return after


class InferenceUpgrade(Upgrade, ServiceFixture):
    def test_held_with_outstanding_charge(self):
        op = self.hold_reply(True)
        view = self.upgrade()
        held, = [x for x in view["reservations"] if x["kind"] == "inference"]
        self.assertEqual(held["operation"], op)
        self.assertIsNone(held["released_by"])
        charge, = [x for x in view["charges"] if x["unit"] == "requests"]
        self.assertIsNone(charge["final"])
        old = self.e
        self.start()
        self.cli(*self.resume, error="inference_capacity_unavailable")
        self.cli("experiment", "reconcile", old, op)
        self.assertEqual(len(self.server.requests), 1)
        self.cli("integrity")

    def test_sealed_record_and_verified_usage(self):
        self.start()
        self.cli(*self.resume)
        seal = self.cli("show", self.run_id)["record_sha"]
        folder = self.root / "export"
        self.cli("export", self.run_id, folder, "--include-protected")
        self.cli("check", folder, "--expect", seal)
        view = self.upgrade()
        self.assertEqual(view["charges"][0]["verified"], 1)
        self.assertEqual(self.cli("show", self.run_id)["record_sha"], seal)
        self.cli("check", folder, "--expect", seal)


class ToolUpgrade(Upgrade, AgentFixture):
    def test_released_with_outstanding_charge(self):
        op = self.hold_reply(True, "tool")
        call = self.show()["agent_calls"][0]
        report = {k: call[k] for k in ("operation", "offer_sha", "parameters_sha")}
        report.update(schema="resource.available/1", destination="development-db",
                      source_sha="b"*64, available=True)
        path = self.root / "held.status"
        path.write_text(json.dumps(report))
        args = ["experiment", "reconcile", self.e, op]
        receipt = self.cli(*args, "--command-id", "7"*32)
        view = self.upgrade()
        self.assertEqual(self.cli(*args, "--command-id", "7"*32), receipt)
        slot, = [x for x in view["reservations"] if x["kind"] == "tool" and x["operation"] == op]
        self.assertTrue(slot["released_by"])
        charge, = [x for x in view["charges"] if x["unit"] == "calls"]
        self.assertIsNone(charge["final"])
        self.assertEqual(view["tool_budget"]["committed"], 1)
        path.unlink()
        self.cli(*args)
        self.assertEqual(self.show()["tool_budget"]["consumed"], 1)
        self.assertEqual(len(self.show()["agent_calls"]), 1)
        self.cli("integrity")


class FromAdmission:
    source = "ISOBENCH_M10"
    version = "isobench 0.10.0"


class M10InferenceUpgrade(FromAdmission, InferenceUpgrade):
    pass


class M10ToolUpgrade(FromAdmission, ToolUpgrade):
    pass


class FromM192:
    source = "ISOBENCH_M192"
    version = "isobench 0.19.3"
    schema = 1700

    def upgrade(self):
        def records(db):
            return {table: db.execute(f"SELECT * FROM {table} ORDER BY rowid").fetchall()
                    for table in ("actors", "grants", "assignments", "assignment_authority",
                                  "operations", "admissions", "reservations", "balances", "charges", "receipts")}

        store = self.home / "controller.sqlite"
        with closing(sqlite3.connect(store)) as db:
            self.assertEqual(db.execute("PRAGMA user_version").fetchone(), (self.schema,))
            prior = db.execute("SELECT * FROM history ORDER BY seq").fetchall()
            retained = records(db)
            teams = {}
            if self.schema >= 2000:
                for table in ("teams", "seats", "exchanges"):
                    teams[table] = db.execute(f"SELECT * FROM {table} ORDER BY rowid").fetchall()
        view = super().upgrade()
        with closing(sqlite3.connect(store)) as db:
            history = db.execute("SELECT * FROM history ORDER BY seq").fetchall()
            self.assertEqual(history[:-1], prior)
            self.assertEqual(json.loads(history[-1][1])["decision"], f"schema.upgrade {self.schema} 2100")
            self.assertEqual(records(db), retained)
            for table in ("teams", "seats", "exchanges"):
                rows = db.execute(f"SELECT * FROM {table} ORDER BY rowid").fetchall()
                untouched = teams.get(table, [])
                if table == "exchanges" and self.schema == 2000:
                    untouched = [row + (None,)*8 for row in untouched]
                self.assertEqual(rows, untouched)
        return view


class M192InferenceUpgrade(FromM192, InferenceUpgrade):
    pass


class M192ToolUpgrade(FromM192, ToolUpgrade):
    pass


class M192GuestUpgrade(FromM192, Upgrade, Custody):
    def test_held_guest_requires_original_retirement_before_upgrade(self):
        self.execute(self.run_id, "1"*64)
        self.preserve()
        checkpoint = self.cli("integrity")
        self.stop()
        resident = self.cmd
        self.cmd = [test_inference.BIN, *self.offline[1:]]
        self.cli("integrity", "--upgrade", error="reconcile with the pinned controller")
        self.assertEqual(self.cli("integrity"), checkpoint)
        self.cmd = resident
        self.serve()
        self.refused(self.fact, "retirement_mismatch")
        self.release()
        retired = self.show()
        self.stop()
        self.cmd = self.offline.copy()
        view = self.upgrade()
        for field in ("reservations", "execution_evidence"):
            self.assertEqual(view[field], retired[field])


class FromM20RC1(FromM192):
    source = "ISOBENCH_M20RC1"
    version = "isobench 0.20.0"
    schema = 2000


class M20InferenceUpgrade(FromM20RC1, InferenceUpgrade):
    pass


class M20ToolUpgrade(FromM20RC1, ToolUpgrade):
    pass


class M20GuestUpgrade(FromM20RC1, M192GuestUpgrade):
    pass


class FromM201(FromM192):
    source = "ISOBENCH_M201"
    version = "isobench 0.20.1"
    schema = 2001


class M201InferenceUpgrade(FromM201, InferenceUpgrade):
    pass


class M201ToolUpgrade(FromM201, ToolUpgrade):
    pass


class M201GuestUpgrade(FromM201, M192GuestUpgrade):
    pass


class FromVT3:
    source = "ISOBENCH_VT3"
    version = "isobench 0.11.1"


class VT3InferenceUpgrade(FromVT3, InferenceUpgrade):
    pass


class VT3ToolUpgrade(FromVT3, ToolUpgrade):
    pass


class FromVT31:
    source = "ISOBENCH_VT31"
    version = "isobench 0.11.2"


class VT31InferenceUpgrade(FromVT31, InferenceUpgrade):
    def test_original_publication_remains_readable(self):
        self.start()
        self.cli(*self.resume)
        before = self.cli("export", self.run_id, self.root / "before", "--include-protected")
        view = self.upgrade()
        self.assertEqual(view["publications"], [])
        after = self.cli("export", self.run_id, self.root / "after", "--include-protected")
        self.assertEqual(before["record_sha"], after["record_sha"])
        self.assertEqual((self.root / "before/record.json").read_bytes(),
                         (self.root / "after/record.json").read_bytes())


class VT31ToolUpgrade(FromVT31, ToolUpgrade):
    pass


class FromM12:
    source = "ISOBENCH_M12"
    version = "isobench 0.12.0"


class M12InferenceUpgrade(FromM12, InferenceUpgrade):
    def test_reassess_published_source_after_adapter_removal(self):
        import time
        def digest(value):
            return hashlib.sha256(json.dumps(value, separators=(",", ":"), ensure_ascii=False).encode()).hexdigest()
        self.start()
        self.cli(*self.resume)
        copy = self.root / "source"
        sha = self.cli("export", self.run_id, copy, "--include-protected")["record_sha"]
        definition = json.loads((copy / "record.json").read_bytes())["definition"]
        before = self.upgrade()
        first, = before["evaluations"]
        self.assertIsNone(first["report_sha"])
        self.binding.pop("inference")
        proof = self.root / "approval"
        proof.write_bytes(b"synthetic replay")
        policy = dict(revision=self.method, criterion=self.method, scope="submission",
                      scope_sha=digest(["evaluation-scope/1", definition["plan"], definition["key"]]),
                      rule="latest_checked", issuer="reviewer", limitations="Loopback only",
                      evidence_sha=hashlib.sha256(proof.read_bytes()).hexdigest(), expires=int(time.time())+600,
                      assessor_sha=self.binding["roles"]["assessor"]["sha256"],
                      checker_sha=self.binding["roles"]["checker"]["sha256"], checker_key=True)
        self.binding["evaluation"] = dict(file=str(proof), approval=policy)
        self.profile.write_text(json.dumps(self.binding))
        result = self.cli("experiment", "reassess", self.e, self.run_id, "--previous", first["id"],
                          "--target", first["target"], "--kind", "repeat", "--reason", "migration",
                          "--funding", "offline")["references"]
        self.cli("experiment", "evaluate", self.e, result["evaluation"])
        after = self.show()
        self.assertEqual(self.cli("show", self.run_id)["record_sha"], sha)
        self.assertEqual(after["evaluations"][0], first)
        self.assertEqual(after["assessments"][0]["verdict"], "pass")
        self.assertEqual(after["attempts"], before["attempts"])
        self.assertEqual(after["inference_budget"], before["inference_budget"])
        self.assertEqual(len(self.server.requests), 1)
        self.cli("integrity")


class M12ToolUpgrade(FromM12, ToolUpgrade):
    pass


class FromM131:
    source = "ISOBENCH_M131"
    version = "isobench 0.13.1"


class M131InferenceUpgrade(FromM131, InferenceUpgrade):
    def test_original_result_without_fabricated_observations(self):
        self.start()
        self.cli(*self.resume)
        before = self.show()
        view = self.upgrade()
        for field in ("evaluations", "assessments", "inference_budget", "publications"):
            self.assertEqual(view[field], before[field])
        self.cli("experiment", "evaluation-report", self.e, view["evaluations"][0]["id"])
        inventory = self.cli("experiment", "measurements", self.e)
        for field in ("sources", "measurements", "qualifications"):
            self.assertEqual(inventory[field], [])


class M131ToolUpgrade(FromM131, ToolUpgrade):
    pass


class FromM14:
    source = "ISOBENCH_M14"
    version = "isobench 0.14.0"


class M14InferenceUpgrade(FromM14, InferenceUpgrade):
    def test_preserve_evidence_and_apply_missing_essential_holds(self):
        cases = []
        path = self.root / "change"
        def apply(schema, **kw):
            path.write_text(json.dumps(dict(schema=schema+"/1", **kw)))
            self.cli("experiment", "measure", self.e, path)
        for priority, cause in [("essential", "conflict"), ("essential", "break"),
                                ("optional", "conflict"), ("optional", "break")]:
            self.start()
            apply("collection", maximum=4096, reserve=512)
            src = dict(id="meter", collector="local", clock="ticks", resource="board",
                       accuracy_ns="1", priority=priority, kinds={"sample":None})
            apply("source", registration=src)
            if cause=="break":
                apply("source", registration=dict(src, id="next", previous="meter",
                      break_reason="restart", priority="optional" if priority=="essential" else "essential"))
            else:
                for ts in ["1","2"]:
                    path.write_text(json.dumps(dict(schema="observation/1", source="meter", clock="ticks",
                        event="sample", resource="board", seq="1", t_ns=ts)))
                    self.cli("experiment","ingest", self.e,"meter",path)
            old = self.cli("experiment", "measurements", self.e)
            self.assertIsNone(old["collection"]["blocked"])
            cases.append((self.e, priority, old))
            self.cli("experiment", "cancel", self.e)
        self.upgrade()
        for exp, priority, old in cases:
            new = self.cli("experiment", "measurements", exp, "--detail")
            self.assertEqual(new["sources"], old["sources"])
            self.assertEqual(new["collection"]["blocked"], "essential_loss" if priority=="essential" else None)
            self.assertEqual(self.cli("experiment", "show", exp)["operations"], [])
        self.cli("integrity")


class M14ToolUpgrade(FromM14, ToolUpgrade):
    pass


class VT4Work(Upgrade, AgentFixture):
    source = "ISOBENCH_VT4"
    version = "isobench 0.14.1"

    def test_preserve_old_failure_interpretation_on_new_controller(self):
        from test_measurement import work
        self.binding["preservation"] = dict(boundary="tool_then_submission", selection="all")
        self.actions = ["TEST\nSELECT 1", "SUBMIT"]
        self.start()
        self.cli(*self.run_agent)
        self.cli(*self.resume)
        path = self.root / "work.json"

        def apply(schema, **fields):
            path.write_text(json.dumps(dict(schema=schema+"/1", **fields)))
            return self.cli("experiment", "measure", self.e, path)["references"]

        def read(key):
            return self.cli("experiment", "measurement", self.e, key, "--replay")

        apply("metric", metric=work(criteria=["repair.1"]))
        first = apply("compute", name="credit", revision=1)["measurement"]
        old = read(first)
        self.assertEqual(old["output"]["groups"][0]["tasks"]["latest"], "inconclusive")
        self.cmd[0] = str(test_inference.BIN)
        self.assertEqual(read(first), old)
        self.cli("integrity", "--migrate-locks")
        self.cli("integrity", "--upgrade")
        fresh = read(apply("compute", name="credit", revision=1)["measurement"])
        self.assertEqual(fresh["output"]["groups"][0]["tasks"]["latest"], "fail")
        self.assertEqual([r["applicable"] for r in fresh["input"]["data"]["results"]], [False, False, True])
        self.assertEqual(read(first), old)
        self.assertEqual(len(self.server.requests), 2)
        self.cli("integrity")


class CompletionUpgrade(Upgrade, ServiceFixture):
    source = "ISOBENCH_M164"
    version = "isobench 0.16.4"

    def test_idle_standalone_work_still_needs_the_original_controller(self):
        module = test_inference.MODULE.with_name("method_classification.wasm")
        labels = test_inference.EX.parent / "labels"
        self.profile.write_text(json.dumps(self.cli("bind", "classification.1", module, "--checker-key")))
        pending = self.cli("run", labels / "plan.json", "--key", labels / "key.json", "--steps", "0")
        point = self.cli("integrity")
        self.cmd[0] = str(test_inference.BIN)
        self.cli("integrity", "--upgrade", error="reconcile with the pinned controller")
        self.cmd[0] = self.original
        self.assertEqual(self.cli("integrity"), point)
        self.cli("cancel", pending["run"])
        cancelled = self.cli("show", pending["run"])
        self.cmd[0] = str(test_inference.BIN)
        self.cli("integrity", "--upgrade")
        self.assertEqual(self.cli("show", pending["run"]), cancelled)

    def test_idle_upgrade_preserves_exact_work_cut_and_history(self):
        from test_measurement import work
        self.start()
        point = self.cli("integrity")
        self.cmd[0] = str(test_inference.BIN)
        self.cli("integrity", "--upgrade", error="reconcile with the pinned controller")
        self.cmd[0] = self.original
        self.assertEqual(self.cli("integrity"), point)
        self.cli(*self.resume)
        path = self.root / "work.json"
        path.write_text(json.dumps(dict(schema="metric/1", metric=work(criteria=[self.method]))))
        self.cli("experiment", "measure", self.e, path)
        path.write_text(json.dumps(dict(schema="compute/1", name="credit", revision=1)))
        receipt = self.cli("experiment", "measure", self.e, path)
        key = receipt["references"]["measurement"]
        read = ("experiment", "measurement", self.e, key, "--replay")
        cut = self.cli(*read)
        self.assertEqual(cut["schema"], "measurement/2")
        self.assertTrue(cut["input"]["data"]["results"])
        summary = self.cli("experiment", "measurements", self.e)
        seal = self.cli("show", self.run_id)["record_sha"]
        with closing(sqlite3.connect(self.home / "controller.sqlite")) as db:
            prior = db.execute("SELECT * FROM history ORDER BY seq").fetchall()
        self.upgrade()
        self.assertEqual(self.cli(*read), cut)
        self.assertEqual(self.cli("experiment", "measurements", self.e, "--detail"), summary)
        self.assertEqual(self.cli("show", self.run_id)["record_sha"], seal)
        self.assertEqual(self.cli("command", "get", receipt["command_id"]), receipt)
        result = cut["input"]["data"]["results"][0]["id"]
        affected = self.cli("experiment", "impact", self.e, "result", result)
        self.assertEqual(affected["measurements"], [key])
        self.assertEqual(affected["analyses"], [])
        self.assertEqual(affected["unverified_legacy_cuts"], [])
        with closing(sqlite3.connect(self.home / "controller.sqlite")) as db:
            history = db.execute("SELECT * FROM history ORDER BY seq").fetchall()
            self.assertEqual(history[:-1], prior)
            self.assertEqual(json.loads(history[-1][1])["decision"], "schema.upgrade 1401 2100")
            for table in ("replications", "analysis_revisions", "analysis_inputs"):
                self.assertEqual(db.execute(f"SELECT count(*) FROM {table}").fetchone(), (0,))
        checkpoint = self.cli("integrity")
        self.cli("integrity", "--upgrade", error="expected earlier schema")
        self.cmd[0] = self.original
        self.cli("governance", "init", error="incompatible controller schema")
        self.cmd[0] = str(test_inference.BIN)
        self.assertEqual(self.cli("integrity"), checkpoint)
        self.assertEqual(len(self.server.requests), 1)

    def test_false_schema_claim_does_not_bypass_upgrade(self):
        self.start()
        self.cli("experiment", "cancel", self.e)
        point = self.cli("integrity")
        self.cmd[0] = str(test_inference.BIN)
        with closing(sqlite3.connect(self.home / "controller.sqlite")) as db:
            db.execute("PRAGMA user_version=1700")
            self.cli("integrity", error="incompatible controller schema")
            self.cli("governance", "init", error="incompatible controller schema")
            db.execute("PRAGMA user_version=1401")
        self.assertEqual(self.cli("integrity"), point)

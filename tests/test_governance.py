"""Authority checks on the production controller and isolated synthetic roles."""
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import struct
import subprocess
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "target/release" / ("isobench.exe" if os.name == "nt" else "isobench")
EX = ROOT / "examples"


class Governance(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.home = self.root / "controller"
        self.guard = self.root / "checkpoints"
        self.env = dict(os.environ, ISOBENCH_CHECKPOINTS=str(self.guard))
        self.profile = self.root / "profile.json"
        self.app = [BIN, "--home", self.home, "--profile", self.profile]
        module = ROOT / "target/wasm32-unknown-unknown/release/method_classification.wasm"
        self.profile.write_text(json.dumps(self.cli("bind", "classification.1", module, "--checker-key")))
        self.inputs = [EX / "labels/plan.json", "--key", EX / "labels/key.json"]
        self.until = int(time.time()) + 3600
        self.principal = self.cli("governance", "init")["principal"]

    def cli(self, *args, actor=None, error=None):
        prefix = ["--on-behalf-of", actor] if actor else []
        result = subprocess.run([*self.app, *prefix, *map(str, args)], env=self.env,
                                capture_output=True, text=True, timeout=45)
        if error:
            self.assertNotEqual(result.returncode, 0, args)
            self.assertEqual(result.stdout, "")
            self.assertIn(error, result.stderr)
            return
        self.assertEqual(result.returncode, 0, (args, result.stderr))
        return json.loads(result.stdout)

    def save(self, data):
        path = self.root / "input.json"
        path.write_text(json.dumps(data))
        return path

    def change(self, data, *more, **kw):
        return self.cli("governance", "apply", self.save(data), *more, **kw)

    def actor(self, name, role="researcher", represent=True):
        self.change(dict(schema="actor.create/1", actor=name, roles=[role], kind="human"))
        if represent:
            return self.represent(name)

    def represent(self, name, action="*", target="*"):
        return self.change(dict(schema="representation.issue/1", actor=name, action=action,
                                target=target, expires=self.until))

    def grant(self, subject, action, target="*", parent=None, delegate=False, until=None, **kw):
        return self.change(dict(schema="grant.issue/1", subject=subject, action=action, target=target,
                                parent=parent, delegable=delegate, expires=until or self.until), **kw)

    def revoke(self, grant):
        return self.change(dict(schema="grant.revoke/1", grant=grant["grant"], revision=grant["revision"]))

    def policy(self, action, rule, actor="*", target="*", bound=None):
        return self.change(dict(schema="policy.set/1", actor=actor, action=action,
                                target=target, rule=rule, bound=bound))

    def start(self, *args, **kw):
        return self.cli("experiment", "start", *self.inputs, *args, **kw)

    def submit(self, cmd):
        body = json.dumps(cmd).encode()
        proc = subprocess.run([*self.app, "command", "submit"], env=self.env, timeout=30,
                              input=struct.pack(">I", len(body)) + body, capture_output=True, check=True)
        self.assertEqual(len(proc.stdout)-4, int.from_bytes(proc.stdout[:4], "big"))
        return json.loads(proc.stdout[4:])

    def test_evaluation_report_requires_current_evaluator_grant(self):
        refs = self.start()["references"]
        e = refs["experiment"]
        self.cli("experiment", "resume", e)
        evaluation, = self.cli("experiment", "show", e)["evaluations"]
        command = ["experiment", "evaluation-report", e, evaluation["id"]]
        self.actor("reviewer", "evaluator")
        self.grant("reviewer", "read", e)
        self.cli(*command, actor="reviewer", error="grant_denied")
        grant = self.grant("reviewer", "evaluate", e)
        report = self.cli(*command, actor="reviewer")
        self.assertEqual(report["source_run"], refs["runs"][0])
        self.assertEqual(len(report["judgments"]), 2)
        self.revoke(grant)
        self.cli(*command, actor="reviewer", error="grant_denied")

    def test_evaluation_cancellation_requires_current_scoped_authority(self):
        e = self.start()["references"]["experiment"]
        other = self.start()["references"]["experiment"]
        ev = self.cli("experiment", "show", e)["evaluations"][0]["id"]
        command = ["experiment", "cancel-evaluation", e, ev]
        self.cli(*command, error="evaluation not open")
        self.cli("experiment", "resume", e, "--steps", "3")
        state = self.cli("experiment", "show", e)
        self.assertEqual(state["activities"][-1]["state"], "finalizing")
        self.cli("experiment", "cancel-evaluation", other, ev, error="evaluation not open")
        self.actor("operator")
        self.grant("operator", "read", e)
        self.grant("operator", "cancel", other)
        self.cli(*command, actor="operator", error="grant_denied")
        grant = self.grant("operator", "cancel", e)
        self.revoke(grant)
        self.cli(*command, actor="operator", error="grant_denied")
        self.assertEqual(self.cli("experiment", "show", e)["activities"], state["activities"])
        grant = self.grant("operator", "cancel", e)
        body = dict(command_id="d"*32, on_behalf_of="operator",
                    request=dict(schema="evaluation.cancel/1", experiment=e, evaluation=ev))
        receipt = self.submit(body)
        self.assertEqual(receipt["references"]["state"], "cancelled")
        self.revoke(grant)
        self.assertEqual(receipt, self.cli(*command, "--command-id", "d"*32, actor="operator"))
        self.cli(*command, actor="operator", error="grant_denied")
        self.policy("read", "deny", actor="operator", target=e)
        self.assertEqual(self.submit(body)["code"], "policy_denied")
        self.cli("experiment", "resume", e)
        after = self.cli("experiment", "show", e)
        self.assertEqual(after["state"], "active")
        self.assertEqual(after["operations"], state["operations"])
        self.assertEqual(after["runs"][0]["state"], "completed")
        self.assertEqual(after["result_revisions"], [])
        self.assertEqual(self.cli("experiment", "show", other)["operations"], [])
        self.cli("experiment", "conclude", e, "--findings", "evaluation cancelled")

    def test_role_representation_and_command_replay(self):
        self.actor("alice", represent=False)
        self.grant("alice", "start")
        self.start(actor="alice", error="representation_denied")
        rep = self.represent("alice")
        original = self.start("--command-id", "a"*32, actor="alice")
        e = original["references"]["experiment"]
        self.cli("command", "get", "a"*32, error="receipt_actor_mismatch")
        self.cli("command", "get", "a"*32, actor="alice", error="grant_denied")
        read = self.grant("alice", "read", e)
        self.assertEqual(original, self.start("--command-id", "a"*32, actor="alice"))
        self.assertEqual(original, self.cli("command", "get", "a"*32, actor="alice"))
        other = self.start()["references"]["experiment"]
        self.cli("experiment", "show", other, actor="alice", error="grant_denied")
        self.cli("experiment", "list", actor="alice", error="grant_denied")
        self.revoke(read)
        self.start("--command-id", "a"*32, actor="alice", error="grant_denied")
        self.cli("command", "get", "a"*32, actor="alice", error="grant_denied")
        self.grant("alice", "read", e)
        self.revoke(rep)
        self.cli("command", "get", "a"*32, actor="alice", error="representation_denied")
        self.assertEqual(len(self.cli("experiment", "list")["experiments"]), 2)
        log = self.cli("governance", "audit", "--actor", "alice")["access"]
        self.assertTrue(all(row["record"]["source"] == self.principal for row in log))
        self.assertTrue(any(row["record"]["decision"]["allowed"] for row in log))
        self.assertTrue(any(row["transaction"] and row["transaction"]["decision"].startswith("experiment.start") for row in log))
        self.assertTrue(any(row["transaction"] is None and row["record"]["decision"]["action"] == "read" for row in log))
        self.assertTrue(any(row["transaction"] and row["transaction"]["decision"].startswith("denied") for row in log))
        self.assertTrue(any(not row["record"]["decision"]["allowed"] for row in log))

    def test_standalone_receipt_and_access_integrity(self):
        self.actor("direct")
        self.grant("direct", "start")
        read = self.grant("direct", "read")
        args = ["run", *self.inputs, "--steps", "0", "--command-id", "5"*32]
        result = self.cli(*args, actor="direct")
        self.assertEqual(result, self.cli(*args, actor="direct"))
        self.revoke(read)
        self.cli(*args, actor="direct", error="grant_denied")
        for action in ("show", "report"):
            self.cli(action, result["run"], actor="direct", error="grant_denied")
        self.cli("command", "get", "5"*32, actor="direct", error="grant_denied")
        self.assertEqual(len(self.cli("list")["runs"]), 1)
        entries = [json.loads(p.read_bytes()) for p in (self.home / "recovery").glob("*.json")]
        entry = next(x for x in entries if x["decision"] == "run.create")
        self.assertEqual((entry["caller"], entry["actor"]), (self.principal, "direct"))
        checks = [self.guard / "access" / (sha + ".json") for sha in entry["checks"]]
        self.assertEqual([json.loads(p.read_bytes())["decision"]["action"] for p in checks],
                         ["start", "read", "start"])
        access = checks[1]
        access.rename(self.root / "missing")
        self.cli("list", error="outcome_unknown")
        self.cli("integrity", "--finish-publication", error="outcome_unknown")

    def test_framed_authority_and_revocation(self):
        self.actor("caller")
        self.grant("caller", "start")
        self.grant("caller", "read")
        grant = self.grant("caller", "cancel")
        e = self.start(actor="caller")["references"]["experiment"]
        body = dict(command_id="c"*32, on_behalf_of="caller",
                    request={"schema": "experiment.cancel/1", "experiment": e})
        self.assertEqual(self.submit(dict(body, issuer="local"))["code"], "command_rejected")
        receipt = self.submit(body)
        self.assertEqual(receipt["references"]["state"], "cancelled")
        self.assertEqual(receipt, self.submit(body))
        self.assertEqual(self.submit(dict(body, on_behalf_of="other"))["code"], "command_conflict")
        self.revoke(grant)
        self.policy("read", "deny", actor="caller", target=e)
        denied = self.submit(body)
        self.assertEqual(denied, {"schema": "error/1", "code": "policy_denied"})
        self.cli("experiment", "list", actor="caller", error="policy_denied")

    def test_grant_path_limits_and_issuer(self):
        e = self.start()["references"]["experiment"]
        for name in ("one", "two", "three"):
            self.actor(name)
        self.grant("one", "read", e, until=1, error="expired_grant")
        self.grant("one", "evaluate", e, error="role_or_cycle_denied")
        parent = self.grant("one", "read", e, delegate=True)
        p = parent["grant"]
        self.grant("two", "read", e, parent=p, actor="three", error="issuer_denied")
        self.grant("two", "read", parent=p, actor="one", error="scope_escalation")
        self.grant("two", "read", e, parent=p, actor="one", until=self.until+1, error="expiry_escalation")
        self.change(dict(schema="grant.issue/1", subject="two", issuer="one", action="read",
                         target=e, expires=self.until, parent=p), actor="three", error="invalid_change")
        child = self.grant("two", "read", e, parent=p, delegate=True, actor="one")
        checks = self.cli("governance", "audit", "--actor", "one")["access"]
        linked = [x["record"]["decision"] for x in checks if x["transaction"]
                  and x["transaction"]["sequence"] == str(child["revision"])]
        self.assertCountEqual([x["action"] for x in linked], ["read", "delegate"])
        self.assertEqual(next(x for x in linked if x["action"]=="delegate")["parent"], p)
        self.grant("one", "read", e, parent=child["grant"], actor="two", error="delegation_cycle")
        leaf = self.grant("three", "read", e, parent=child["grant"], actor="two")
        self.grant("two", "read", e, parent=leaf["grant"], actor="three", error="issuer_denied")
        self.cli("experiment", "show", e, actor="three")
        self.policy("read", "deny", actor="one", target=e)
        self.cli("experiment", "show", e, actor="three", error="grant_denied")
        self.policy("read", "allow", actor="one", target=e)
        self.cli("experiment", "show", e, actor="three")
        independent = self.grant("three", "read", e)
        self.revoke(parent)
        self.cli("experiment", "show", e, actor="two", error="grant_denied")
        self.cli("experiment", "show", e, actor="three")
        self.revoke(independent)
        self.cli("experiment", "show", e, actor="three", error="grant_denied")

    def test_assignments_are_indexed_and_roles_separate(self):
        e = self.start()["references"]["experiment"]
        self.actor("lead")
        self.actor("worker")
        self.actor("judge", "evaluator")
        for actor in ("worker", "judge"):
            self.grant(actor, "resume", e)
        path = self.grant("lead", "execute", e, delegate=True)
        self.grant("worker", "execute", e, parent=path["grant"], actor="lead")
        policy = self.policy("execute", "allow", actor="worker", target=e)
        self.grant("judge", "evaluate", e)
        self.cli("experiment", "resume", e, "--steps", 2, actor="worker")
        state = self.cli("experiment", "show", e)
        self.assertEqual(state["operations"][0]["actor"], "worker")
        self.assertEqual(state["activities"][1]["state"], "pending")
        self.cli("experiment", "resume", e, actor="worker", error="role_denied")
        self.assertEqual(len(self.cli("experiment", "show", e)["operations"]), 1)
        self.cli("experiment", "resume", e, actor="judge")
        state = self.cli("experiment", "show", e)
        self.assertEqual([op["actor"] for op in state["operations"]], ["worker", "judge", "judge"])
        self.revoke(path)
        lookup = ["governance", "affected", "--grant", path["grant"], "--revision"]
        matched = self.cli(*lookup, path["revision"])
        self.assertFalse(matched["stop_verified"])
        self.assertEqual(matched["decisions"][0]["assignment"], state["operations"][0]["assignment"])
        self.assertEqual(self.cli(*lookup, path["revision"]+1)["decisions"], [])
        self.assertEqual(matched, self.cli("governance", "affected", "--policy", policy["revision"]))

    def test_catalog_configuration_and_secret_fields(self):
        self.actor("author")
        data = json.loads((EX / "catalog/definitions.json").read_bytes())
        self.cli("catalog", "register", self.save(data), actor="author", error="grant_denied")
        self.grant("author", "catalog_write")
        self.cli("catalog", "register", self.save(data), actor="author")
        self.cli("catalog", "list", actor="author", error="grant_denied")
        self.cli("plan", EX / "catalog/preview.json", "--key", self.inputs[2], actor="author", error="grant_denied")
        self.grant("author", "catalog_read")
        self.cli("catalog", "list", actor="author")
        self.policy("catalog_read", "deny", actor="*")
        self.policy("catalog_read", "allow", actor="author")
        self.cli("catalog", "inspect", "example@1", actor="author", error="policy_denied")
        data[0]["body"]["fields"]["instructions"]["default"] = [{"api_key": "forbidden"}]
        self.cli("catalog", "register", self.save(data), error="credential_field_forbidden")
        self.cli("governance", "list", actor="author", error="role_denied")
        plan = json.loads(self.inputs[0].read_bytes())
        plan["config"]["credential_ref"] = "../bad"
        self.cli("experiment", "start", self.save(plan), error="invalid_credential_reference")

    def test_copy_policies_and_backup(self):
        r = self.start()["references"]
        e, run = r["experiment"], r["runs"][0]
        self.cli("experiment", "resume", e)
        self.actor("review", "evaluator")
        self.grant("review", "read", e)
        out = self.root / "result"
        export = ["export", run, out, "--include-protected"]
        self.cli(*export, actor="review", error="grant_denied")
        self.grant("review", "export", e)
        self.policy("export", "managed_key", target=e)
        self.cli(*export, actor="review", error="managed_key_unavailable")
        self.assertFalse(out.exists())
        self.cli("integrity", "--snapshot", self.root / "backup", error="managed_key_unavailable")
        self.assertFalse((self.root / "backup").exists())
        self.policy("export", "retention_limit", target=e, bound=60)
        self.cli(*export, actor="review", error="retention_enforcement_unavailable")
        self.assertFalse(out.exists())
        self.policy("export", "allow", target=e)
        self.cli(*export, actor="review")
        self.assertTrue((out / "objects").is_dir())
        self.assertTrue((out / "manifests").is_dir())
        self.assertTrue((out / "record.json").is_file())
        self.cli("integrity", "--snapshot", self.root / "backup", actor="review", error="role_denied")
        self.policy("backup", "retention_limit", bound=60)
        self.cli("integrity", "--snapshot", self.root / "backup", error="retention_enforcement_unavailable")
        self.assertFalse((self.root / "backup").exists())
        self.policy("backup", "allow")
        self.cli("integrity", "--snapshot", out / "backup", error="copy_destination_denied")
        self.cli("integrity", "--snapshot", self.root / "backup")

    def test_authority_replay_and_live_requirement(self):
        spec = dict(schema="actor.create/1", actor="analyst", roles=["researcher"], kind="agent")
        cmd = ["--command-id", "d"*32]
        result = self.change(spec, *cmd)
        self.assertEqual(result, self.change(spec, *cmd))
        self.change(dict(spec, actor="x"), *cmd, error="command_conflict")
        self.start(*cmd, error="command_conflict")
        e = self.start()["references"]["experiment"]
        self.policy("execute", "live_revocation", target=e, bound=10)
        self.cli("experiment", "resume", e, error="live_revocation_unavailable")
        state = self.cli("experiment", "show", e)
        self.assertEqual(state["operations"], [])
        self.assertEqual(state["assignments"], [])
        self.assertFalse((self.home / "records").exists())
        decisions = self.cli("governance", "audit")["access"]
        self.assertTrue(any(x["record"]["decision"]["reason"] == "live_revocation_unavailable"
                            for x in decisions if "reason" in x["record"]["decision"]))

    def test_external_scopes_are_decisions_only(self):
        r = self.start()["references"]
        v = self.cli("experiment", "show", r["experiment"])
        for action in ("inference", "tool"):
            req = dict(schema="call.scope/1", action=action, destination="example.1",
                       run=r["runs"][0], activity=v["runs"][0]["activity"], operation=os.urandom(16).hex(),
                       parameters_sha=hashlib.sha256(b"synthetic").hexdigest(), expires=int(time.time())+25)
            result = self.cli("governance", "check", self.save(req))
            self.assertTrue(result["controller_authorized"])
            audit = self.cli("governance", "audit")["access"]
            check = next(x for x in audit if x["digest"] == result["decision"])
            self.assertEqual(check["transaction"]["decision"], "call.review")
            matching = [x for x in audit if x["transaction"] == check["transaction"]]
            self.assertCountEqual([x["record"]["decision"]["action"] for x in matching], ["execute","read",action])
            self.assertIn(result["execution_decision"], [x["digest"] for x in matching])
            self.cli("governance", "check", self.save(dict(req, destination="other")), error="operation_conflict")
            self.assertFalse(self.cli("governance", "check", self.save(req))["forwarded"])
            self.assertFalse(any(result[k] for k in ["admitted", "operational", "forwarded"]))
            self.cli("governance", "check", self.save(dict(req, expires=1)), error="invalid_or_stale_scope")
            self.cli("governance", "check", self.save(dict(req, activity=os.urandom(16).hex())),
                     error="call_scope_mismatch")
            self.policy(action, "live_revocation", bound=0)
            self.cli("governance", "check", self.save(req), error="live_revocation_unavailable")
        self.assertFalse(self.cli("experiment", "show", r["experiment"])["operations"])
        db = sqlite3.connect(self.home / "controller.sqlite")
        self.addCleanup(db.close)
        self.assertEqual(db.execute("PRAGMA foreign_key_check").fetchall(), [])

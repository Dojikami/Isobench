"""Independent synthetic lifecycle records, real exports and pinned observer."""
import hashlib
import json
import shutil
import sys

from test_inference import ADAPTER
from test_workspace import WorkspaceFixture


def sha(data):
    return hashlib.sha256(data).hexdigest()


def inventory(root):
    files = {p.relative_to(root).as_posix(): sha(p.read_bytes())
             for p in root.rglob("*") if p.is_file()}
    return sha(json.dumps(files, sort_keys=True, separators=(",", ":")).encode())


class Custody(WorkspaceFixture):
    def setUp(self):
        super().setUp()
        self.control = self.root / "authority"
        self.retained = self.root / "retained"
        self.control.mkdir()
        self.retained.mkdir()
        observer = ADAPTER.with_name("retirement.py")
        self.binding["observer"] = dict(program=sys.executable,
            dependencies=[str(observer), str(ADAPTER)],
            args=["-I", "-B", str(observer), str(self.control), str(self.retained)])
        self.start()
        runtime = {k: self.binding["session"][k]
                   for k in ("schema", "runtime", "image_sha", "context_bytes")}
        self.session_sha = sha(json.dumps(runtime, separators=(",", ":")).encode())

    def execute(self, run, instance, terminal="completed"):
        self.bind(run, instance)
        self.cli(*self.run_agent)
        self.cli(*self.resume, "--steps", "3")
        self.before = self.show()
        parent, = [p for p in self.before["operations"]
                   if p["action"] == "execute" and p["run"] == run]
        self.assertEqual(parent["reconciliation"], "unresolved")
        self.reconcile = ["experiment", "reconcile", self.e, parent["id"]]
        self.authorize = ["authorize-retirement", run, "--instance-sha", instance]
        self.folder = self.retained / instance
        self.folder.mkdir()
        self.source = self.control / (instance + ".json")
        self.fact = dict(schema="execution.ceased/2", run=run, instance_sha=instance,
                         operation=parent["id"], assignment=parent["assignment"], ownership=1,
                         request_sha=parent["request_sha"], terminal=terminal)

    def preserve(self):
        if self.fact["terminal"] == "completed":
            export = self.root / ("copy-" + self.fact["instance_sha"])
            self.cli("export", self.fact["run"], export, "--include-protected")
            decision = self.cli(*self.authorize, "--export", export)
            shutil.copytree(export, self.folder / "export")
        else:
            decision = self.cli(*self.authorize, "--reject", "execution_failed")
        (self.folder / "authorization.json").write_text(json.dumps(decision))
        evidence = self.folder / "evidence"
        evidence.mkdir()
        shutil.copyfile(self.home / "supervisor" / (self.fact["operation"] + ".log"),
                        evidence / "supervisor.log")
        for call in self.before["agent_calls"]:
            if call["parent"] == self.fact["operation"]:
                shutil.copytree(self.journal / call["operation"], evidence / call["operation"])
        self.proof = dict(authorization=decision["authorization"],
                          environment_sha=self.binding["workload"]["environment_sha"],
                          session_sha=self.session_sha, disposed=True,
                          credentials_retired=True, inventory_sha=inventory(self.folder))

    def refused(self, fact, reason="execution_evidence_unavailable"):
        self.source.write_text(json.dumps(fact))
        self.cli(*self.reconcile, error=reason)
        current = self.show()
        for field in ("reservations", "execution_evidence", "balances", "operations"):
            self.assertEqual(current[field], self.before[field])

    def release(self, busy=False):
        self.source.write_text(json.dumps(dict(self.fact, retirement=self.proof)))
        command = [*self.reconcile, "--command-id", self.fact["instance_sha"][:32]]
        receipt = self.cli(*command)
        self.assertEqual(receipt["references"]["retirement"], self.proof)
        self.assertEqual(receipt, self.cli(*command))
        self.cli(*self.reconcile, error="inference_in_progress" if busy else "reconciliation_unavailable")
        state = self.show()
        self.assertEqual(state["execution_evidence"][-1]["source_sha"], sha(self.source.read_bytes()))
        self.assertTrue(all(r["released_by"] for r in state["reservations"]))
        for field in ("charges", "balances", "agent_calls", "runs"):
            self.assertEqual(self.before[field], state[field])
        if not busy:
            self.cli("integrity")


class Retirement(Custody):
    def test_independent_custody_and_cleanup(self):
        self.execute(self.run_id, "1"*64)
        self.preserve()
        self.refused(self.fact, "retirement_mismatch")
        self.refused(dict(self.fact, schema="execution.ceased/1"))
        self.refused(dict(self.fact, instance_sha="2"*64, retirement=self.proof))
        for field in ("disposed", "credentials_retired", "environment_sha", "session_sha"):
            proof = dict(self.proof, **{field: False if self.proof[field] is True else "0"*64})
            self.refused(dict(self.fact, retirement=proof), "retirement_mismatch")
        self.refused(dict(self.fact, retirement=dict(self.proof, authorization="0"*64)))
        obj = next((self.folder / "export" / "objects").iterdir())
        saved = obj.read_bytes()
        obj.chmod(0o600)
        obj.write_bytes(b"x"*len(saved))
        self.refused(dict(self.fact, retirement=self.proof))
        # Even a freshly computed inventory over the altered object conflicts
        # with the manifest bound to the original retirement authorization.
        changed = dict(self.proof, inventory_sha=inventory(self.folder))
        self.refused(dict(self.fact, retirement=changed))
        obj.write_bytes(saved)
        obj.chmod(0o400)
        self.stop()
        self.serve()
        self.release()

    def test_rejected_attempt_and_retry_do_not_share_release(self):
        model = self.server.model
        self.server.model = "unavailable"
        self.execute(self.run_id, "1"*64, "failed")
        self.assertFalse(self.server.requests)
        self.preserve()
        earlier = dict(self.fact, retirement=self.proof)
        retry = ["experiment", "retry", self.e, self.run_id]
        self.cli(*retry, error="retry_unavailable")
        self.release()
        self.server.model = model
        run = self.cli(*retry)["references"]["run"]
        self.bind(run, "1"*64)
        self.cli(*self.run_agent, error="environment_instance_used")
        self.execute(run, "2"*64)
        self.preserve()
        self.refused(earlier)
        self.refused(dict(self.fact, retirement=earlier["retirement"]))
        self.release()
        self.assertEqual([a["instance_sha"] for a in self.show()["admissions"] if a["instance_sha"]],
                         ["1"*64, "2"*64])

    def test_disappearance_cannot_be_authorized_later(self):
        self.execute(self.run_id, "1"*64)
        self.source.write_text(json.dumps(self.fact))
        receipt = self.cli(*self.reconcile)
        self.assertEqual(receipt["references"]["reason"], "cessation_without_authorization")
        self.assertEqual(self.before["reservations"], self.show()["reservations"])
        self.cli(*self.authorize, "--export", self.folder, error="cessation_without_authorization")
        self.cli("integrity")

"""Independent synthetic lifecycle records, real exports and pinned observer."""
import hashlib
import json
import shutil
import sys
import time

import test_optimization_pairs
from test_optimization import REV, policy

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

    def preserve(self, export=None):
        if self.fact["terminal"] == "completed":
            if export is None:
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


class ConfirmationRetirement(Custody):
    apply = test_optimization_pairs.PairedFeasibility.apply

    def start(self):
        # Custody normally starts an ordinary experiment. Use search arms instead.
        self.profile.write_text(json.dumps(self.binding))

    def test_retire_without_disclosing_confirmation(self):
        self.file = self.root / "request.json"
        until = int(time.time()) + 3600

        def govern(schema, **fields):
            self.file.write_text(json.dumps(dict(schema=schema, **fields)))
            self.cli("governance", "apply", self.file)

        def grant(action, target):
            govern("grant.issue/1", subject="coder", action=action, target=target, expires=until)

        govern("actor.create/1", actor="coder", kind="agent", roles=["researcher"])
        govern("representation.issue/1", actor="coder", action="*", target="*", expires=until)
        grant("inference", "local-chat")
        grant("tool", "development-db")
        space = {name: dict(limit=dict(value=value, unit="tokens"))
                 for name, value in (("small", 512), ("full", 768))}
        self.opened = self.apply("open", policy=policy(
            method=self.method, space=space, baseline="full",
            resources=dict(admissions=15, requests=30, calls=30),
            objectives=[dict(metric="token_limit", direction="min", tolerance=0)]))
        offer = self.apply("offer", strategy=dict(name="sweep", revision=REV, settings={}))
        proposal = self.apply("propose", offer=offer["event"], candidate="small",
                              reason="Try the smaller limit")

        def score(phase, selection):
            defs = json.loads((self.example / "definitions.json").read_bytes())
            work = next(d for d in defs if d["body"]["kind"] == "workload")
            work["id"] = phase + "@1"
            work["body"]["tasks"][0]["input"]["instructions"] += "\nCase " + phase
            self.file.write_text(json.dumps(work))
            self.cli("catalog", "register", self.file)
            trial = self.apply("trial", phase=phase, selection=selection, source="synthetic",
                               input=dict(schema="resolve/1", source=work["id"], profile="editor@1"),
                               key=dict(expected="latest=51\n"))
            for arm in (trial, trial["reference"]):
                if not arm:
                    continue
                self.e = arm["experiment"]
                run, = arm["runs"]
                grant("resume", self.e)
                grant("execute", self.e)
                self.resume = ["experiment", "resume", self.e]
                self.run_agent = ["--on-behalf-of", "coder", *self.resume, "--steps", "1"]
                self.execute(run, sha(run.encode()))
                if phase == "confirm":
                    self.apply("score", trial=trial["trial"], error="unsettled_trial")
                    wrong = self.root / ("other-" + run)
                    dest = self.root / ("retirement-" + run)
                    self.cli(*self.authorize, "--export", wrong, error="confirmation_pending")
                    self.cli("export", run, dest, "--include-protected", error="confirmation_pending")
                    self.assertFalse(dest.exists() or wrong.exists())
                    govern("policy.set/1", action="export", target=self.e, actor="local", rule="deny")
                    self.cli(*self.authorize, "--export", dest, error="policy_denied")
                    self.assertFalse(dest.exists())
                    govern("policy.set/1", action="export", target=self.e, actor="local", rule="allow")
                    permit = self.cli(*self.authorize, "--export", dest)
                    self.assertEqual(permit["record_sha"], sha((dest / "record.json").read_bytes()))
                    self.stop()
                    self.serve()
                    self.assertEqual(permit, self.cli(*self.authorize, "--export", dest))
                    saved = dest.rename(wrong)
                    self.cli(*self.authorize, "--export", dest, error="unverified export")
                    self.assertFalse(dest.exists())
                    saved.rename(dest)
                    self.cli("export", run, wrong, "--include-protected", error="confirmation_pending")
                    self.assertFalse(wrong.exists())
                    self.preserve(dest)
                else:
                    self.preserve()
                self.release()
                del self.binding["instance"]
                self.profile.write_text(json.dumps(self.binding))
            return self.apply("score", trial=trial["trial"])

        score("explore", proposal["proposal"])
        head = self.opened["baseline"]
        comp = self.apply("freeze", candidate="small", expected=head, reason="Compare")["comparison"]
        val = score("validate", comp)
        conf = score("confirm", comp)
        decision = self.apply("decide", expected=head, rule=self.opened["rule"], comparison=comp,
                              validation=val["trial"], confirmation=conf["trial"], promote=True,
                              reason="Both pairs demonstrate the reduced limit")
        self.assertTrue(decision["promoted"])
        self.assertEqual(len(self.server.requests), 5)

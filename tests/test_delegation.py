"""Delegated attribution, reauthorization and independent cessation reports."""
import hashlib
import json
import shutil
import sys
import time
from pathlib import Path
import test_runtime


class Delegated(test_runtime.Resident, test_runtime.AgentFixture):
    def grant(self, action):
        return next(g for g in self.cli("governance", "list")["grants"]
                    if g["action"] == action and g["subject"] == "coder")

    def apply(self, **change):
        path = self.root / "change.json"
        path.write_text(json.dumps(change))
        return self.cli("governance", "apply", path)

    def shorter(self, seconds):
        return self.apply(schema="grant.issue/1", subject="coder", action="inference",
                          target="local-chat", expires=int(time.time())+seconds)

    def affected(self, grant):
        return self.cli("governance", "affected", "--grant", grant["grant"],
                        "--revision", str(grant["revision"]))["decisions"]

    def test_additive_grant_does_not_replace_bound_authority(self):
        self.start()
        original = self.grant("inference")
        self.server.accept.clear()
        client = self.background(*self.run_agent)
        self.assertTrue(self.server.discovered.wait(8))
        added = self.shorter(90)
        current = self.show()
        op = current["supervisor_allocation"]["latest_call"]
        self.assertTrue(any(d["operation"] == op and d["operation_state"] == "reserved"
                            for d in self.affected(original)))
        self.assertEqual(self.affected(added), [])
        self.server.accept.set()
        self.assertEqual(client.wait(10), 0, client.stderr.read())
        self.assertEqual(len(self.server.requests), 3)
        self.assertEqual(self.show()["inference_budget"]["consumed"], 3)
        self.cli("integrity")

    def test_shorter_fallback_fences_and_cannot_revive(self):
        self.start()
        original = self.grant("inference")
        self.server.accept.clear()
        client = self.background(*self.run_agent)
        self.assertTrue(self.server.discovered.wait(8))
        fallback = self.shorter(90)
        self.apply(schema="grant.revoke/1", grant=original["grant"], revision=original["revision"])
        self.shorter(7200)
        self.server.accept.set()
        self.assertEqual(client.wait(8), 0)
        view = self.show()
        self.assertFalse(self.server.requests)
        self.assertEqual(view["inference_calls"][0]["allocation"], "returned")
        self.assertEqual(view["assignments"][0]["reason"], "authority_lost")
        self.assertTrue(any(d.get("provenance") == "reassessment" and d["permitted_at_revision"]
                            for d in self.affected(fallback)))

    def test_expiry_while_discovering(self):
        self.start()
        self.shorter(4)
        self.server.accept.clear()
        client = self.background(*self.run_agent)
        self.assertTrue(self.server.discovered.wait(7))
        self.assertEqual(client.wait(6), 0, client.stderr.read())
        self.server.accept.set()
        self.assertFalse(self.server.requests)
        self.assertEqual(self.show()["inference_budget"]["committed"], 0)
        self.assertEqual(self.cli("show", self.run_id)["failure"]["reason"], "deadline")

    def test_revoked_child_visible_by_grant_revision_and_policy(self):
        self.start()
        grant = self.grant("inference")
        allow = self.apply(schema="policy.set/1", actor="coder", action="inference",
                           target="local-chat", rule="allow")
        self.server.release.clear()
        client = self.background(*self.run_agent)
        self.assertTrue(self.server.post.wait(8))
        op = self.show()["supervisor_allocation"]["latest_call"]
        self.assertIn(op, [r["operation"] for r in self.affected(grant)])
        deny = self.apply(schema="policy.set/1", actor="coder", action="inference",
                          target="local-chat", rule="deny")
        self.server.release.set()
        self.assertEqual(client.wait(8), 0)
        self.stop()
        self.serve()
        view = self.show()
        self.assertEqual(view["inference_budget"]["committed"], 1)
        self.assertEqual(len(self.server.requests), 1)
        policy = lambda p: self.cli("governance", "affected", "--policy", str(p["revision"]))["decisions"]
        for rows in (self.affected(grant), policy(allow), policy(deny)):
            children = [x for x in rows if x.get("parent")]
            self.assertTrue(children)
            for x in children:
                self.assertEqual((x["operation"], x["action"], x["target"]), (op, "inference", "local-chat"))
                self.assertEqual((x["state"], x["operation_state"], x["reconciliation"]),
                                 ("closing", "unconfirmed", "unresolved"))
                self.assertEqual(x["actor"], "coder")
        self.assertTrue(all(not d["permitted_at_revision"] for d in policy(deny)))
        self.assertEqual(self.affected(dict(grant, revision=grant["revision"]+1)), [])
        self.assertNotIn(op, [x["operation"] for x in self.affected(self.grant("tool"))])
        self.cli("integrity")

    def guest(self, skew=0, disconnect=False):
        node = shutil.which("node")
        harness = self.module.with_name("isobench_supervision.wasm")
        if not node or not harness.exists():
            self.skipTest("requires Node and the portable harness build")
        bridge = Path(__file__).resolve().parents[1] / "adapters" / "workload.mjs"
        fixture = self.root / "guest.mjs"
        script = bridge.read_text()
        if disconnect:
            script = script.replace("const result = api.turn()", "process.exit(7); const result = api.turn()")
        fixture.write_text(f"Date.now = () => {skew};\n" + script)
        def sha(path):
            return hashlib.sha256(path.read_bytes()).hexdigest()
        self.binding["workload"] = dict(program=node, harness=str(harness), bridge=str(fixture),
            dependencies=[str(self.module)], args=[str(fixture),str(harness),sha(harness),
                                                   str(self.module),sha(self.module)])
        # A pinned status-only test provider, separate from the guest.
        self.report = self.root / "fact.json"
        self.binding["observer"] = dict(program=sys.executable, dependencies=[],
            args=["-I","-B","-c","import sys;sys.stdin.readline();print(open(sys.argv[1]).read())",str(self.report)])

    def confirm(self, terminal):
        before = self.show()
        parent = before["operations"][0]
        self.assertEqual((before["assignments"][0]["state"],parent["reconciliation"]), ("closing","unresolved"))
        args = ["experiment","reconcile",self.e,parent["id"]]
        fact = dict(schema="execution.ceased/1", operation=parent["id"], assignment=parent["assignment"],
                    request_sha=parent["request_sha"], ownership=1, run=self.run_id,
                    source_sha="7"*64, terminal=terminal)
        for bad in (dict(operation="1"*32), dict(assignment="2"*32),dict(request_sha="0"*64),
                    dict(ownership=2),dict(terminal="completed" if terminal!="completed" else "failed")):
            self.report.write_text(json.dumps(dict(fact, **bad)))
            self.cli(*args, error="invalid execution evidence")
        self.assertEqual(self.show()["execution_evidence"], [])
        self.report.write_text(json.dumps(fact))
        args += ["--command-id", "8"*32]
        self.assertEqual(self.cli(*args), self.cli(*args))
        self.cli(*args[:-2], error="reconciliation_unavailable")
        after = self.show()
        self.assertEqual(after["assignments"][0]["state"], "closed")
        self.assertEqual(len(after["execution_evidence"]), 1)
        for key in ("runs","activities","agent_calls","inference_budget","tool_budget"):
            self.assertEqual(before[key], after[key])
        self.cli("integrity")

    def test_guest_clock_and_independent_cessation(self):
        self.guest(skew=1)
        self.start()
        self.cli(*self.run_agent)
        self.cli(*self.resume,"--steps","3")
        self.assertEqual(self.cli("show",self.run_id)["stage"], "agreed")
        sealed = (self.home / "published" / self.run_id / "submission.json").read_bytes()
        record = self.cli("show", self.run_id)
        # Retire the launcher and both service bindings. Only the original
        # read-only observer can attest to cessation.
        (self.root / "guest.mjs").unlink()
        for key in ("workload", "inference", "tool"):
            del self.binding[key]
        self.profile.write_text(json.dumps(self.binding))
        self.confirm("completed")
        self.assertEqual(record, self.cli("show", self.run_id))
        self.assertEqual(sealed, (self.home / "published" / self.run_id / "submission.json").read_bytes())

    def test_unexpected_guest_loss(self):
        self.guest(disconnect=True)
        self.start()
        self.cli(*self.run_agent)
        self.assertFalse(self.server.requests)
        self.confirm("failed")

    def test_guest_cancellation_and_late_cessation_keep_child(self):
        self.guest(skew=4102444800000)
        self.start()
        self.server.release.clear()
        client = self.background(*self.run_agent)
        self.assertTrue(self.server.post.wait(10))
        self.cli("experiment","cancel",self.e)
        self.server.release.set()
        self.assertEqual(client.wait(8),0)
        self.confirm("cancelled")
        view = self.show()
        self.assertEqual(view["runs"][0]["state"],"cancelled")
        self.assertEqual(view["inference_budget"]["committed"],1)
        self.assertEqual(view["inference_calls"][0]["slot"],"held")
        self.assertEqual(len(view["unresolved_operations"]),1)
        self.assertEqual(len(self.server.requests),1)

    def test_interrupted_intent_is_held_and_pinned_after_import(self):
        self.start()
        self.server.release.clear()
        client = self.background(*self.run_agent)
        self.assertTrue(self.server.post.wait(10))
        current = self.show()["supervisor_allocation"]
        self.assertEqual(current["last_event"], "call_intent")
        name = current["operation"] + ".log"
        log = self.home / "supervisor" / name
        witness = self.root / "checkpoints" / "allocations" / name
        snapshot = log.read_bytes()
        proof = witness.read_bytes()
        self.controller.kill()
        self.controller.wait(5)
        self.assertNotEqual(client.wait(5), 0)
        self.server.release.set()
        until = time.monotonic()+5
        while len(witness.read_bytes()) == len(proof):
            self.assertLess(time.monotonic(), until)
            time.sleep(0.02)
        # Simulate loss of part of the last intent witness in this synthetic
        # store even though the counting server really received a POST.
        log.write_bytes(snapshot)
        witness.write_bytes(proof[:-13])
        self.serve()
        self.assertTrue(self.show()["supervisor_allocation"]["interrupted"])
        self.cli(*self.resume)
        self.stop()
        self.serve()
        view = self.show()
        self.assertEqual(view["inference_calls"][0]["slot"],"held")
        self.assertEqual(view["inference_budget"]["committed"],1)
        self.assertEqual(view["tool_budget"]["consumed"],1)
        self.assertEqual(view["inference_calls"][0]["operation"], current["latest_call"])
        self.assertEqual(view["assignments"][0]["state"],"closing")
        self.assertEqual(len(self.server.requests),1)
        self.assertEqual(log.read_bytes(),snapshot)
        self.assertEqual(witness.read_bytes(),proof[:-13]+b"!")
        self.cli("integrity")
        self.stop()
        # Alter the quarantined portion only, retaining both file lengths.
        changed = bytearray(snapshot)
        pos = changed.rindex(b'"discovery_us":') + len(b'"discovery_us":')
        changed[pos] = ord("2") if changed[pos] != ord("2") else ord("3")
        log.write_bytes(changed)
        offset = 0
        for _ in range(current["sequence"] - 1):
            offset += 4 + int.from_bytes(changed[offset:offset+4], "big")
        replacement = hashlib.sha256(changed[offset+4:]).hexdigest().encode()
        witness.write_bytes(proof[:-64]+replacement[:-13]+b"!")
        self.cmd = self.offline
        self.cli("integrity",error="integrity check failed")

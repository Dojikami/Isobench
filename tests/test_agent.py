"""A deterministic model fixture, actual role modules, ledgers and SQL worker."""
import hashlib
import json
import subprocess
import sys
import time

from test_inference import ADAPTER, MODULE, ROOT, ServiceFixture

QUERY = """SELECT s.id, (SELECT value FROM samples
WHERE station_id=s.id AND valid=1 ORDER BY tick DESC,id DESC LIMIT 1)
FROM stations s ORDER BY s.id"""


class AgentFixture(ServiceFixture):
    example = ROOT / "examples/repair"
    method = "repair.1"
    module = MODULE.with_name("method_repair.wasm")

    def setUp(self):
        super().setUp()
        self.binding["inference"].update(requests=6, max_tokens=768)
        adapter = ADAPTER.with_name("tool.py")
        worker = self.example / "query.py"
        self.binding["tool"] = dict(program=sys.executable,
            dependencies=list(map(str, [ADAPTER, adapter, worker])),
            args=["-I", "-B", str(adapter), "development-db", str(self.journal),
                  sys.executable, "-I", "-B", str(worker)],
            destination="development-db", calls=6, timeout_ms=5000)
        self.actions = ["TEST\nSELECT 1", "TEST\n" + QUERY, "SUBMIT"]
        template = self.server.result
        self.server.result = lambda n: dict(template, id=f"request-{n}", choices=[
            dict(message=dict(role="assistant", content=self.actions[(n-1) % len(self.actions)]),
                 finish_reason="stop")])

    def start(self, repetitions=1):
        self.profile.write_text(json.dumps(self.binding))
        super().start(repetitions)

        def apply(schema, **fields):
            path = self.root / "grant.json"
            path.write_text(json.dumps(dict(schema=schema, **fields)))
            self.cli("governance", "apply", path)

        until = int(time.time()) + 3600
        grants = [("resume", self.e), ("execute", self.e), ("read", self.e)]
        if not hasattr(self, "run_agent"):
            apply("actor.create/1", actor="coder", kind="agent", roles=["researcher"])
            apply("representation.issue/1", actor="coder", action="*", target="*", expires=until)
            grants.extend([("tool", "development-db"), ("inference", "local-chat")])
        for action, target in grants:
            apply("grant.issue/1", subject="coder", action=action, target=target, expires=until)
        self.run_agent = ["--on-behalf-of", "coder", *self.resume, "--steps", "1"]


class Agent(AgentFixture):
    def check_parent(self, view):
        parent = view["operations"][0]
        raw = (self.home / "supervisor" / (parent["id"] + ".log")).read_bytes()
        while raw:
            size = int.from_bytes(raw[:4], "big")
            last = json.loads(raw[4:4+size])
            raw = raw[4+size:]
        ceased = last["event"] == "finished" and last["data"]["local_ceased"]
        self.assertEqual(parent["reconciliation"], "resolved" if ceased else "unresolved")
        self.assertEqual(view["assignments"][0]["state"], "closed" if ceased else "closing")
        method, = [r for r in view["reservations"] if r["kind"] == "method" and r["operation"] == parent["id"]]
        self.assertEqual(method["released_by"], parent["id"] if ceased else None)
        return [r for r in view["unresolved_operations"] if r["id"] != parent["id"]]

    def check_observations(self, count):
        state = self.show()
        calls = state["agent_calls"]
        for call in calls[:count]:
            self.assertEqual(call["actor"], "coder")
            self.assertEqual(call["reserved_revision"], call["activated_revision"])
            self.assertLess(call["activated_revision"], call["observed_revision"])
            self.assertIsNone(call["controller_us"])
            self.assertIsNone(call["reacquire_us"])
            folder = self.journal / call["operation"]
            for field, name in (("offer_sha", "assign"), ("result_sha", "response")):
                data = (folder / name).read_bytes()
                if name == "response" and call["action"] == "inference":
                    data = json.loads(data)["choices"][0]["message"]["content"].encode()
                self.assertEqual(call[field], hashlib.sha256(data).hexdigest())
        self.assertEqual(sum(c["observed_revision"] is not None for c in calls), count)
        for call in calls[count:]:
            self.assertIsNone(call["controller_us"])
        return calls

    def test_lost_tool_reply_keeps_capacity(self):
        self.binding["tool"]["args"][-1:] = ["-c", "raise SystemExit(23)"]
        self.start(2)
        self.cli(*self.run_agent)
        state = self.show()
        self.assertEqual(state["tool_budget"]["committed"], 1)
        self.assertEqual(state["accounting"], "outstanding")
        self.assertEqual(state["agent_calls"][0]["tool_allocation"], "unresolved")
        self.cli(*self.resume, "--steps", "1")
        self.cli("experiment", "retry", self.e, self.run_id, error="retry_unavailable")
        self.cli(*self.run_agent, error="tool_capacity_unavailable")
        self.assertEqual(self.show()["runs"][1]["state"], "pending")
        self.assertEqual(len(self.show()["agent_calls"]), 1)
        self.assertEqual(self.server.paths, [])
        self.cli("integrity")

    def test_revocation_during_discovery_prevents_post(self):
        self.start()
        self.server.accept.clear()
        with subprocess.Popen([*self.cmd, *self.run_agent], env=self.env, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as p:
            self.assertTrue(self.server.discovered.wait(10))
            self.policy("deny")
            self.server.accept.set()
            self.assertEqual(p.wait(timeout=10), 0, p.stderr.read())
        self.assertEqual(self.server.requests, [])
        self.assertEqual(self.show()["inference_calls"][0]["allocation"], "returned")
        self.assertEqual(self.cli("show", self.run_id)["failure"]["reason"], "revoked")
        self.cli("integrity")

    def test_incorrect_query_and_no_write_access(self):
        self.actions = ["TEST\nDELETE FROM samples", "SUBMIT"]
        self.start()
        self.cli(*self.run_agent)
        self.cli(*self.resume, "--steps", "3")
        state = self.show()
        result = self.journal / state["agent_calls"][2]["operation"] / "response"
        self.assertIn("error", json.loads(result.read_bytes()))
        report = self.cli("show", self.run_id)
        self.assertEqual(report["assessment"], [["latest", "fail"]])
        self.assertEqual(report["stage"], "agreed")

    def test_changed_tool_binding(self):
        self.start()
        self.binding["tool"]["calls"] += 1
        self.profile.write_text(json.dumps(self.binding))
        self.cli(*self.run_agent, error="installation_changed")
        self.assertEqual(self.show()["agent_calls"], [])
        self.assertFalse(self.journal.exists())

    def test_lost_controller_does_not_restart_harness(self):
        op = self.hold_reply(False)
        self.cli(*self.resume)
        original = self.cli("show", self.run_id)
        self.assertEqual(original["failure"]["reason"], "interrupted")
        self.check_observations(1)
        self.cli("experiment", "reconcile", self.e, op)
        self.assertEqual(self.show()["inference_budget"]["consumed"], 1)
        self.assertEqual(self.show()["tool_budget"]["consumed"], 1)
        self.assertEqual(self.cli("show", self.run_id)["record_sha"], original["record_sha"])
        self.assertEqual(len(self.server.requests), 1)
        self.assertFalse(self.check_parent(self.show()))
        self.cli("integrity")

    def test_trajectory(self):
        self.start()
        self.cli(*self.resume, error="agent_actor_required")
        cmd = [*self.run_agent, "--command-id", "d"*32]
        self.assertEqual(self.cli(*cmd), self.cli(*cmd))
        state = self.show()
        calls = self.check_observations(6)
        self.assertEqual(state["assignments"][0]["revision"], 4)
        self.assertEqual([c["action"] for c in calls], ["tool", "inference"] * 3)
        self.assertEqual([c["seq"] for c in calls], list(range(1, 7)))
        self.assertEqual({c["actor"] for c in calls}, {"coder"})
        for key in ["inference_budget", "tool_budget"]:
            self.assertEqual(state[key]["consumed"], 3)
            # The assignment returned its unused three to the finalizing
            # activity. Publication ends that activity's authority.
            self.assertEqual(state[key]["committed"], 3)
        self.assertEqual(len(self.server.requests), 3)
        self.assertIn("SELECT 1", json.loads(self.server.requests[1])["messages"][0]["content"])
        self.cli(*self.resume, "--steps", "3")
        for key in ("inference_budget", "tool_budget"):
            self.assertEqual(self.show()[key]["committed"], 0)
        self.assertEqual(self.cli("show", self.run_id)["assessment"], [["latest", "pass"]])
        folder = self.root / "export"
        seal = self.cli("export", self.run_id, folder, "--include-protected")["record_sha"]
        self.assertEqual(self.cli("check", folder, "--expect", seal)["semantic_recheck"], "agreed")
        audit = [sys.executable, "-I", "-B", ROOT / "tools/audit_method.py", folder,
                 "--expect", seal, "--journal", self.journal]
        self.assertEqual(json.loads(subprocess.check_output(audit))["events"], 6)
        (self.journal / calls[-2]["operation"] / "response").write_bytes(b"{}")
        self.assertNotEqual(subprocess.run(audit, capture_output=True).returncode, 0)
        self.cli("integrity")

    def test_denied_tool(self):
        self.start()
        self.policy("deny", "tool", "development-db")
        self.cli(*self.run_agent, error="policy_denied")
        self.assertFalse(self.journal.exists())
        view = self.show()
        self.assertEqual(view["runs"][0]["state"], "pending")
        for key in ("agent_calls", "assignments", "reservations", "charges"):
            self.assertEqual(view[key], [])
        self.assertTrue(all(b["committed"] == 0 for b in view["balances"]))

    def test_tool_budget(self):
        self.binding["tool"]["calls"] = 1
        self.start()
        self.cli(*self.run_agent)
        self.assertEqual(self.cli("show", self.run_id)["failure"]["reason"], "budget_exhausted")
        self.assertEqual(self.show()["tool_budget"]["available"], 0)
        self.assertEqual(len(self.server.requests), 1)

    def test_request_budget(self):
        self.binding["inference"]["requests"] = 1
        self.start()
        self.cli(*self.run_agent)
        self.assertEqual(self.show()["tool_budget"]["consumed"], 2)
        self.assertEqual(len(self.server.requests), 1)
        self.assertEqual(self.cli("show", self.run_id)["failure"]["reason"], "budget_exhausted")

    def test_malformed_action(self):
        self.actions = ["SUBMIT"]
        self.start()
        self.cli(*self.run_agent)
        self.assertEqual(self.cli("show", self.run_id)["failure"]["reason"], "rejected")
        self.check_observations(2)
        self.assertEqual(self.show()["inference_budget"]["consumed"], 1)
        self.assertFalse(self.show()["unresolved_operations"])

    def test_cancel_active_call(self):
        self.start()
        self.server.release.clear()
        with subprocess.Popen([*self.cmd, *self.run_agent], env=self.env, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as p:
            self.assertTrue(self.server.post.wait(10))
            self.cli(*self.run_agent, error="inference_in_progress")
            self.cli("experiment", "cancel", self.e)
            self.assertEqual(p.wait(timeout=10), 0, p.stderr.read())
        state = self.show()
        self.assertEqual(state["tool_budget"]["consumed"], 1)
        self.assertEqual(state["inference_budget"]["committed"], 1)
        self.assertEqual(state["runs"][0]["state"], "cancelled")
        self.check_observations(1)
        self.assertEqual(len(self.check_parent(state)), 1)
        self.assertEqual(len(state["unresolved_operations"]), 2)
        self.cli("integrity")

    def test_parent_revoked_before_child_activation(self):
        self.start()
        self.server.accept.clear()
        with subprocess.Popen([*self.cmd, *self.run_agent], env=self.env, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as p:
            self.assertTrue(self.server.discovered.wait(10))
            view = self.show()
            self.assertEqual(view["supervisor_allocation"]["last_event"], "reserved")
            self.assertEqual(view["supervisor_allocation"]["sequence"], 7)
            self.assertEqual(view["tool_budget"]["delegated"], 5)
            self.assertEqual(view["inference_budget"]["available"], 0)
            self.policy("deny", "execute", self.e)
            # Revocation closes admission immediately, even before the
            # adapter responds. A new grant must not revive the old lease.
            self.assertEqual(p.wait(timeout=10), 0, p.stderr.read())
            self.policy("allow", "execute", self.e)
            self.assertEqual(self.show()["assignments"][0]["state"], "closing")
            self.server.accept.set()
        self.assertEqual(self.server.requests, [])
        self.assertEqual(self.show()["inference_calls"][0]["allocation"], "returned")
        self.assertEqual(self.cli("show", self.run_id)["failure"]["reason"], "revoked")
        self.check_observations(1)
        self.cli("integrity")

    def interrupt_worker(self, how):
        started = self.root / "started"
        args = self.binding["tool"]["args"]
        # The first query and first inference finish. Stall the next worker.
        args[-1:] = ["-c", """
import runpy, sys, time
from pathlib import Path
marker = Path(sys.argv[1])
if marker.exists():
    marker.write_text("running")
    time.sleep(12)
    marker.write_text("escaped")
else:
    marker.touch()
runpy.run_path(sys.argv[2], run_name="__main__")
""", str(started), args[-1]]
        if how == "timeout":
            self.binding["tool"]["timeout_ms"] = 1500
        self.start()
        with subprocess.Popen([*self.cmd, *self.run_agent], env=self.env, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as p:
            for _ in range(500):
                if started.exists() and started.stat().st_size:
                    break
                time.sleep(.02)
            self.assertEqual(started.read_text(), "running")
            if how == "crash":
                p.kill()
            elif how == "cancel":
                self.cli("experiment", "cancel", self.e)
            elif how == "revoke":
                self.policy("deny", "tool", "development-db")
            _, err = p.communicate(timeout=10)
            if how != "crash":
                self.assertEqual(p.returncode, 0, err)
        if how == "crash":
            self.cli(*self.resume)
        op = self.check_observations(2)[-1]["operation"]
        stop = self.journal / op / "stopped"
        for _ in range(100):
            if stop.exists() and stop.stat().st_size:
                break
            time.sleep(.02)
        self.assertNotEqual(json.loads(stop.read_bytes())["exit_code"], 0)
        self.cli("experiment", "reconcile", self.e, op, error="tool_evidence_unavailable")
        view = self.show()
        self.assertEqual(view["tool_budget"]["committed"], 1)
        self.assertEqual(view["tool_budget"]["consumed"], 1)
        self.assertEqual(view["agent_calls"][-1]["tool_slot"], "held")
        self.assertEqual(view["operations"][-1]["state"], "unconfirmed")
        self.assertEqual(view["assignments"][-1]["state"], "closing")
        self.assertEqual(len(self.check_parent(view)), 1)
        # The adapter's relative lease can end before the controller timer.
        if how == "timeout":
            self.assertIn(self.cli("show", self.run_id)["failure"]["reason"], ("deadline", "unconfirmed"))
        else:
            self.assertEqual(view["runs"][0]["state"], "cancelled" if how == "cancel" else "failed")
        self.assertEqual(len(self.server.requests), 1)
        self.cli("integrity")

    def test_tool_cancel(self):
        self.interrupt_worker("cancel")

    def test_tool_crash(self):
        self.interrupt_worker("crash")

    def test_tool_timeout(self):
        self.interrupt_worker("timeout")

    def test_tool_revoke(self):
        self.interrupt_worker("revoke")

    def test_tool_late_result(self):
        counter = self.root / "calls"
        self.binding["tool"]["args"][-1:] = ["-c", """
from pathlib import Path
import sys
with Path(sys.argv[1]).open('a') as f:
    f.write('x')
print("private output")
""", str(counter)]
        op = self.hold_reply(True, "tool")
        initial = self.cli("show", self.run_id)
        self.assertEqual(initial["stage"], "cancelled")
        view = self.show()
        args = ["experiment", "reconcile", self.e, op]
        self.policy("deny", "account", self.e)
        self.cli(*args, error="policy_denied")
        self.policy("allow", "account", self.e)
        self.cli("experiment", "reconcile", "1"*32, op, error="reconciliation_unavailable")
        self.cli("experiment", "reconcile", self.e, view["operations"][0]["id"],
                 error="execution_evidence_unavailable")
        self.binding["tool"]["calls"] += 1
        self.profile.write_text(json.dumps(self.binding))
        self.cli(*args, error="installation_changed")
        self.binding["tool"]["calls"] -= 1
        self.profile.write_text(json.dumps(self.binding))
        folder = self.journal / op
        for name in ("assign", "dispatch_intent", "accepted", "response", "finished"):
            entry = folder / name
            original = entry.read_bytes()
            entry.write_bytes(original[:-1])
            self.cli(*args, error="adapter disconnected")
            entry.write_bytes(original)
        self.assertEqual(self.show()["tool_evidence"], [])
        receipt = self.cli(*args, "--command-id", "8"*32)
        self.assertEqual(receipt["references"]["reconciliation"], "resolved")
        self.assertEqual(receipt, self.cli(*args, "--command-id", "8"*32))
        self.cli(*args, error="reconciliation_unavailable")
        after = self.show()
        for field in ("state", "runs", "activities", "tasks", "attempts"):
            self.assertEqual(view[field], after[field])
        self.assertEqual(after["operations"][-1]["state"], "completed")
        self.assertEqual(after["assignments"][-1]["state"], "closed")
        self.assertEqual(after["agent_calls"][0]["result_sha"],
                         hashlib.sha256((folder / "response").read_bytes()).hexdigest())
        self.assertIsNone(after["agent_calls"][0]["observed_revision"])
        self.assertNotIn("private output", json.dumps(after))
        self.assertEqual(after["tool_budget"]["consumed"], 1)
        self.assertEqual(len(after["tool_evidence"]), 1)
        self.assertEqual(self.check_parent(after), [])
        self.assertEqual(initial["record_sha"], self.cli("show", self.run_id)["record_sha"])
        self.assertEqual(counter.read_text(), "x")
        self.cli("integrity")

    def test_tool_lost_controller_after_completion(self):
        op = self.hold_reply(False, "tool")
        self.cli(*self.resume)
        result = self.cli("show", self.run_id)
        self.assertEqual(result["failure"]["reason"], "interrupted")
        self.cli("experiment", "retry", self.e, self.run_id, error="retry_unavailable")
        self.cli("experiment", "reconcile", self.e, op)
        self.assertEqual(result["record_sha"], self.cli("show", self.run_id)["record_sha"])
        self.assertEqual(self.show()["tool_budget"]["consumed"], 1)
        self.assertEqual(len(self.show()["agent_calls"]), 1)
        self.assertFalse(self.server.requests)
        self.cli("integrity")

    def tool_report(self):
        op = self.hold_reply(True, "tool")
        call = self.show()["agent_calls"][0]
        report = {k: call[k] for k in ("operation", "offer_sha", "parameters_sha")}
        report.update(schema="tool.effect/1", destination="development-db", source_sha="a"*64,
                      terminal="completed", slot_available=False)

        def submit(error=None, **fields):
            (self.root / "held.status").write_text(json.dumps(dict(report, **fields)))
            return self.cli("experiment", "reconcile", self.e, op, error=error)
        return submit

    def test_tool_capacity_before_settlement(self):
        submit = self.tool_report()
        for key, bad in (("operation", "1"*32), ("offer_sha", "0"*64), ("parameters_sha", "1"*64),
                         ("destination", "other"), ("source_sha", "x"), ("elapsed_us", 5000001),
                         ("terminal", "idle"), ("settlement", "returned"), ("result_sha", "x")):
            submit("invalid tool evidence", **{key: bad})
        self.assertEqual(self.show()["tool_evidence"], [])
        submit()
        initial = self.show()
        self.assertEqual(initial["operations"][-1]["state"], "completed")
        self.assertEqual(initial["agent_calls"][0]["tool_slot"], "held")
        submit()
        self.assertEqual(self.show()["revision"], initial["revision"])
        submit("tool_evidence_conflict", terminal="failed", source_sha="b"*64)
        submit("tool_evidence_conflict", slot_available=True)
        submit(slot_available=True, source_sha="b"*64)
        partial = self.show()
        self.assertEqual(partial["agent_calls"][0]["tool_slot"], "released")
        self.assertEqual(partial["accounting"], "outstanding")
        self.assertEqual(partial["assignments"][-1]["state"], "closing")
        submit(settlement="consumed", source_sha="c"*64)
        view = self.show()
        self.assertEqual(view["assignments"][-1]["state"], "closed")
        self.assertEqual(view["tool_budget"]["consumed"], 1)
        self.assertEqual(len(view["tool_evidence"]), 3)
        self.cli("integrity")

    def test_tool_settlement_before_capacity(self):
        submit = self.tool_report()
        submit(settlement="consumed", result_sha="d"*64)
        view = self.show()
        self.assertEqual(view["accounting"], "no_recorded_open_charges")
        self.assertEqual(view["agent_calls"][0]["tool_slot"], "held")
        self.assertEqual(view["assignments"][-1]["state"], "closing")
        submit("tool_evidence_conflict", result_sha="e"*64, source_sha="b"*64)
        old = self.e
        self.start()
        self.cli(*self.run_agent, error="tool_capacity_unavailable")
        self.assertEqual(self.show()["agent_calls"], [])
        self.assertFalse(self.server.requests)
        self.e = old
        submit(slot_available=True, source_sha="b"*64)
        self.assertEqual(self.show()["tool_budget"]["consumed"], 1)
        self.assertEqual(self.check_parent(self.show()), [])

    def test_tool_verified_prevention(self):
        submit = self.tool_report()
        submit("invalid tool evidence", terminal="prevented", settlement="consumed")
        submit(terminal="prevented", settlement="returned", slot_available=True)
        view = self.show()
        self.assertEqual(view["operations"][-1]["state"], "cancelled")
        self.assertEqual(view["tool_budget"]["available"], 6)
        self.assertEqual(self.check_parent(view), [])

    def test_cancel_issued_tool(self):
        block = self.root / "block.py"
        ready = self.root / "offered"
        proceed = self.root / "proceed"
        block.write_text("""
import pathlib, runpy, sys, time
adapter = runpy.run_path(sys.argv[1])
activate = adapter["protocol"]["activate"]
def hold(data):
    pathlib.Path(sys.argv[2]).touch()
    while not pathlib.Path(sys.argv[3]).exists():
        time.sleep(.02)
    adapter["send"](data)
activate.__globals__["send"] = hold
adapter["run"](*sys.argv[4:])
""")
        binding = self.binding["tool"]
        binding["args"][2:3] = [str(block), binding["args"][2], str(ready), str(proceed)]
        binding["dependencies"].append(str(block))
        self.start()
        with subprocess.Popen([*self.cmd, *self.run_agent], env=self.env, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as p:
            for _ in range(250):
                if ready.exists():
                    break
                time.sleep(.02)
            try:
                self.assertTrue(ready.exists())
                view = self.show()
                self.assertEqual(view["supervisor_allocation"]["last_event"], "reserved")
                self.cli("experiment", "cancel", self.e)
            finally:
                proceed.touch()
            self.assertEqual(p.wait(timeout=10), 0, p.stderr.read())
        call, = self.check_observations(0)
        self.assertEqual((call["tool_slot"], call["tool_allocation"]), ("released", "returned"))
        self.assertIsNone(call["activated_revision"])
        self.assertFalse((self.journal / call["operation"] / "dispatch_intent").exists())
        self.cli("experiment", "reconcile", self.e, call["operation"], error="reconciliation_unavailable")

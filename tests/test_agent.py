"""A deterministic model fixture, actual role modules, ledgers and SQL worker."""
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
        apply("actor.create/1", actor="coder", kind="agent", roles=["researcher"])
        apply("representation.issue/1", actor="coder", action="*", target="*", expires=until)
        for action, target in [("resume", self.e), ("execute", self.e), ("read", self.e),
                               ("tool", "development-db"), ("inference", "local-chat")]:
            apply("grant.issue/1", subject="coder", action=action, target=target, expires=until)
        self.run_agent = ["--on-behalf-of", "coder", *self.resume, "--steps", "1"]


class Agent(AgentFixture):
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
        self.cli(*self.run_agent)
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
        self.cli("experiment", "reconcile", self.e, op)
        self.assertEqual(self.show()["inference_budget"]["consumed"], 1)
        self.assertEqual(self.show()["tool_budget"]["consumed"], 1)
        self.assertEqual(self.cli("show", self.run_id)["record_sha"], original["record_sha"])
        self.assertEqual(len(self.server.requests), 1)
        self.assertFalse(self.show()["unresolved_operations"])
        self.cli("integrity")

    def test_trajectory(self):
        self.start()
        self.cli(*self.resume, error="agent_actor_required")
        cmd = [*self.run_agent, "--command-id", "d"*32]
        self.assertEqual(self.cli(*cmd), self.cli(*cmd))
        state = self.show()
        calls = state["agent_calls"]
        self.assertEqual([c["action"] for c in calls], ["tool", "inference"] * 3)
        self.assertEqual([c["seq"] for c in calls], list(range(1, 7)))
        self.assertEqual({c["actor"] for c in calls}, {"coder"})
        for key in ["inference_budget", "tool_budget"]:
            self.assertEqual(state[key]["consumed"], 3)
            self.assertEqual(state[key]["committed"], 0)
        self.assertEqual(len(self.server.requests), 3)
        self.assertIn("SELECT 1", json.loads(self.server.requests[1])["messages"][0]["content"])
        self.cli(*self.resume, "--steps", "3")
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
        self.cli(*self.run_agent)
        self.assertFalse(self.journal.exists())
        self.assertEqual(self.show()["agent_calls"], [])
        self.assertEqual(self.cli("show", self.run_id)["failure"]["reason"], "revoked")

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
        self.assertEqual(len(state["unresolved_operations"]), 1)
        self.cli("integrity")

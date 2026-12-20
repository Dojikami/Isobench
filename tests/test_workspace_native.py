"""Adversarial native calls over the real supervisor, broker and loopback adapter."""
import hashlib
import json
import subprocess
import sys
from unittest.mock import patch

from test_inference import ADAPTER
from test_workspace import FIXTURE, SQL, WorkspaceFixture, sha


class NativeWorkspace(WorkspaceFixture):
    def setUp(self):
        super().setUp()
        self.binding["session"]["inference_format"] = "native"
        self.status = [sys.executable, "-I", "-B", str(ADAPTER), "127.0.0.1",
                       str(self.server.server_port), "local-chat", self.server.model, str(self.journal)]
        self.binding["observer"] = dict(program=sys.executable, args=self.status[1:],
                                        dependencies=[str(ADAPTER)])
        self.fn = dict(name="query", arguments=json.dumps(dict(sql=SQL)))
        call = dict(type="function", id="query_1", function=self.fn)
        self.choice = dict(finish_reason="tool_calls", message=dict(
            role="assistant", content=None, tool_calls=[call], reasoning_content="provider-only"))
        self.server.result = dict(model=self.server.model, id="completion-1", choices=[self.choice],
                                  usage=dict(prompt_tokens=19, completion_tokens=12))

    def replay(self, call, ok=True):
        query = dict(schema="chat.status/1", operation=call["operation"], offer_sha=call["offer_sha"])
        result = subprocess.run(self.status, input=json.dumps(query).encode()+b"\n",
                                timeout=5, capture_output=True)
        self.assertEqual(result.returncode == 0, ok, result.stderr)
        if ok:
            return json.loads(result.stdout)

    def accounted(self):
        state = self.show()
        call, = state["inference_calls"]
        self.assertEqual((call["allocation"], call["slot"]), ("consumed", "released"))
        budget = state["inference_budget"]
        self.assertEqual((budget["consumed"], budget["committed"]), (1, 0))
        self.assertEqual((budget["reported_prompt_tokens"], budget["reported_completion_tokens"]), (19, 12))
        self.assertEqual(call["parameters_sha"], hashlib.sha256(self.server.requests[0]).hexdigest())
        root = self.journal / call["operation"]
        receipt = self.replay(call)
        self.assertEqual(receipt, json.loads((root / "finished").read_bytes()))
        self.assertEqual(receipt["observation"]["response_sha"], sha(root / "response"))
        self.assertEqual(self.server.paths, ["/v1/models", "/v1/chat/completions"])
        self.cli("integrity")
        return receipt["text"]

    def test_governed_local_function_and_status(self):
        self.launch("native")
        self.cli(*self.run_agent)
        self.cli(*self.resume, "--steps", "3")
        text = self.accounted()
        self.assertNotIn("provider-only", text)
        request = json.loads(self.server.requests[0])
        self.assertEqual((request["max_tokens"], request["model"], request["stream"]),
                         (768, self.server.model, False))
        self.assertEqual(request["tools"][0]["function"]["name"], "query")
        self.assertEqual(self.show()["tool_budget"]["consumed"], 1)
        self.assertEqual(self.cli("show", self.run_id)["assessment"], [["edit", "pass"]])
        call, = self.show()["inference_calls"]
        (self.journal / call["operation"] / "response").write_bytes(b"{}")
        self.replay(call, ok=False)
        self.assertEqual(len(self.server.requests), 1)

    def rejected_completion(self):
        self.launch("native_retry")
        args = [*self.run_agent, "--command-id", "b"*32]
        receipt = self.cli(*args)
        self.stop()
        self.serve()
        self.assertEqual(self.cli(*args), receipt)
        self.assertEqual(self.accounted(), "")
        self.assertFalse((self.directory / "delivered").exists())
        report = self.cli("show", self.run_id)
        self.assertEqual(report["failure"]["reason"], "invalid_reply")
        self.assertEqual(report["execution"], "failed")
        state = self.show()
        self.assertEqual(len(state["agent_calls"]), 1)
        self.assertEqual(state["tool_budget"]["consumed"], 0)
        self.assertEqual(state["publications"], [])
        self.assertEqual(state["operations"][0]["reconciliation"], "unresolved")

    def test_duplicate_arguments_end_session(self):
        self.fn["arguments"] = '{"sql":"SELECT 0","sql":"SELECT 1"}'
        self.rejected_completion()

    def test_malformed_second_call_is_charged_without_partial_delivery(self):
        calls = self.choice["message"]["tool_calls"]
        calls.append(dict(calls[0], id="query_2", function=dict(self.fn, arguments="{}")))
        self.rejected_completion()

    def test_duplicate_call_id_is_charged_without_delivery(self):
        calls = self.choice["message"]["tool_calls"]
        calls.append(calls[0])
        self.rejected_completion()

    def test_ambiguous_legacy_call_ends_session(self):
        self.choice["message"]["function_call"] = {}
        self.rejected_completion()

    def test_installed_route_applies_to_discovery_and_generation(self):
        self.binding["inference"]["args"].extend(["--route", "/alternate"])
        self.launch("native")
        self.cli(*self.run_agent)
        self.assertEqual(self.server.paths, ["/alternate/v1/models", "/alternate/v1/chat/completions"])
        self.assertEqual(self.show()["inference_budget"]["consumed"], 1)

    def test_route_cannot_change_authority_or_add_query(self):
        for path in ("//outside", "/x?key", "/../../x", "/x%2F", "http://outside"):
            failure = subprocess.run([*self.status, "--route", path], input=b"", capture_output=True)
            self.assertNotEqual(failure.returncode, 0)
            self.assertIn(b"invalid adapter exchange", failure.stderr)
        self.assertEqual(self.server.paths, [])

    def test_unadvertised_function_ends_session(self):
        self.fn["name"] = "other"
        self.rejected_completion()

    def test_cutoff_ends_session_even_with_complete_arguments(self):
        self.choice["finish_reason"] = "length"
        self.rejected_completion()

    def test_provider_override_denied_before_discovery(self):
        self.launch("native_options")
        self.cli(*self.run_agent)
        self.assertEqual(self.server.paths, [])
        self.assertEqual(self.show()["agent_calls"], [])
        self.assertEqual(self.show()["publications"], [])
        self.cli("integrity")

    def test_nested_shape_refusal_proves_prevention(self):
        self.launch("native_nested")
        self.cli(*self.run_agent)
        state = self.show()
        call, = state["inference_calls"]
        self.assertEqual(state["publications"], [])
        self.assertEqual(self.replay(call)["terminal"], "prevented")
        self.cli("experiment", "reconcile", self.e, call["operation"])
        after = self.show()
        self.assertEqual(after["inference_budget"]["committed"], 0)
        self.assertEqual(after["inference_budget"]["consumed"], 0)
        self.assertEqual(after["inference_calls"][0]["allocation"], "returned")
        self.assertEqual(self.server.paths, ["/v1/models"])
        self.cli("integrity")

    def test_late_native_receipt_settles_once_without_resuming_session(self):
        self.images[sha(FIXTURE)].append("native")
        self.binding["workload"]["args"][-1] = json.dumps(self.images)
        original = self.start

        def start_bound():
            original()
            self.bind(self.run_id, "1"*64)

        with patch.object(self, "start", start_bound):
            op = self.hold_reply(True)
        before = self.cli("show", self.run_id)
        profile = json.loads(self.profile.read_bytes())
        original = profile["session"].pop("inference_format")
        self.profile.write_text(json.dumps(profile))
        self.cli("experiment", "reconcile", self.e, op, error="installation_changed")
        self.assertEqual(self.show()["inference_budget"]["committed"], 1)
        profile["session"]["inference_format"] = original
        self.profile.write_text(json.dumps(profile))
        command = ["experiment", "reconcile", self.e, op, "--command-id", "a"*32]
        self.assertEqual(self.cli(*command), self.cli(*command))
        self.accounted()
        self.assertEqual(self.cli("show", self.run_id), before)
        self.assertEqual(self.show()["publications"], [])
        self.assertEqual(self.show()["tool_budget"]["consumed"], 0)

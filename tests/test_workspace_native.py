"""Adversarial native calls over the real supervisor, broker and loopback adapter."""
import hashlib
import json
import runpy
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

    def test_filtered_completion_is_charged_without_delivery(self):
        self.choice.update(finish_reason="content_filter", message=None)
        self.rejected_completion()

    def test_legacy_terminal_is_charged_without_delivery(self):
        self.choice["finish_reason"] = "function_call"
        self.choice["message"] = dict(role="assistant", function_call=self.fn)
        self.rejected_completion()

    def test_terminal_without_usable_message_is_charged(self):
        self.choice.pop("message")
        self.rejected_completion()

    def test_filtered_missing_usage_frees_only_slot_on_reconciliation(self):
        self.choice["finish_reason"] = "content_filter"
        self.server.result.pop("usage")
        self.launch("native_retry")
        self.cli(*self.run_agent)
        call, = self.show()["inference_calls"]
        self.assertEqual(self.replay(call)["terminal"], "completed")
        self.cli("experiment", "reconcile", self.e, call["operation"])
        state = self.show()
        call, = state["inference_calls"]
        self.assertEqual((call["allocation"], call["slot"]), ("unresolved", "released"))
        self.assertEqual(state["inference_budget"]["committed"], 1)
        self.assertEqual(state["inference_budget"]["consumed"], 0)
        self.assertFalse((self.directory / "delivered").exists())
        self.assertEqual(len(self.server.requests), 1)
        self.cli("integrity")

    def uncertain(self):
        self.launch("native_retry")
        self.cli(*self.run_agent)
        call, = self.show()["inference_calls"]
        self.assertEqual(self.replay(call)["schema"], "chat.unknown/1")
        self.cli("experiment", "reconcile", self.e, call["operation"], error="inference_evidence_unavailable")
        state = self.show()
        call, = state["inference_calls"]
        self.assertEqual((call["allocation"], call["slot"]), ("unresolved", "held"))
        self.assertEqual(state["inference_budget"]["committed"], 1)
        self.assertEqual(state["inference_budget"]["consumed"], 0)
        self.assertFalse((self.directory / "delivered").exists())
        self.assertEqual(state["publications"], [])
        self.assertEqual(len(self.server.requests), 1)
        self.cli("integrity")

    def test_empty_choices_are_not_terminal_evidence(self):
        self.server.result["choices"] = []
        self.uncertain()

    def test_ambiguous_choices_are_not_terminal_evidence(self):
        self.server.result["choices"].append(self.choice)
        self.uncertain()

    def test_missing_provider_identity_never_settles_usage(self):
        self.server.result.pop("id")
        self.uncertain()

    def test_mismatched_index_never_settles_usage(self):
        self.choice["index"] = 1
        self.uncertain()

    def test_error_envelope_overrides_apparent_terminal_choice(self):
        self.server.result["error"] = {"type": "internal"}
        self.uncertain()

    def test_unknown_finish_never_settles_usage(self):
        self.choice["finish_reason"] = "error"
        self.uncertain()

    def test_mismatched_model_never_settles_usage(self):
        self.server.result["model"] = "different"
        self.uncertain()

    def test_provider_override_denied_before_discovery(self):
        self.launch("native_options")
        self.cli(*self.run_agent)
        self.assertEqual(self.server.paths, [])
        self.assertEqual(self.show()["agent_calls"], [])
        self.assertEqual(self.show()["publications"], [])
        self.cli("integrity")

    def test_nested_shape_rejected_before_reservation(self):
        self.launch("native_nested")
        self.cli(*self.run_agent)
        state = self.show()
        self.assertEqual(state["publications"], [])
        self.assertEqual(state["inference_calls"], [])
        self.assertEqual(state["inference_budget"]["committed"], 0)
        self.assertEqual(state["inference_budget"]["consumed"], 0)
        self.assertEqual(self.server.paths, [])
        self.assertEqual(self.cli("show", self.run_id)["failure"]["reason"], "invalid_reply")
        self.cli("integrity")

    def check_history(self, fault=None):
        # Give the trusted adapter and the real supervisor the same history.
        # A live service is unnecessary even for testing the adapter rejection.
        fn = dict(name="query", description="Read rows", parameters=dict(
            type="object", properties=dict(sql=dict(type="string")), required=["sql"],
            additionalProperties=False))
        calls = [dict(type="function", id=key, function=self.fn.copy()) for key in ("a", "b")]
        messages = [dict(role="system", content="Read rows."), dict(role="user", content="Inspect."),
                    dict(role="assistant", content=None, tool_calls=calls),
                    dict(role="tool", content="one", tool_call_id="a"),
                    dict(role="tool", content="two", tool_call_id="b")]
        if fault:
            fault(fn, messages, calls)
        request = dict(messages=messages, tools=[dict(type="function", function=fn)])
        adapter = runpy.run_path(str(ADAPTER))
        raw = adapter["encode"](dict(request, model=self.server.model, max_tokens=768, stream=False, temperature=0))

        def validate():
            adapter["validate_request"](raw, self.server.model, dict(max_tokens=768), None)

        if fault:
            with self.assertRaises(ValueError):
                validate()
        else:
            validate()
        self.images[sha(FIXTURE)] = [
            "-c", "import json,sys; input(); print(json.dumps(dict(schema='agent.invoke/1', "
                  "seq=1, action='inference', body=sys.argv[1])),flush=True); input()",
            json.dumps(request)]
        self.binding["workload"]["args"][-1] = json.dumps(self.images)
        self.launch()
        self.cli(*self.run_agent)
        state = self.show()
        if fault:
            self.assertEqual(self.server.paths, [])
            self.assertEqual(state["agent_calls"], [])
            self.assertEqual(self.cli("show", self.run_id)["failure"]["reason"], "invalid_reply")
        else:
            self.assertTrue(self.accounted())
        self.cli("integrity")

    def test_grouped_history_matches_both_validators(self):
        self.check_history()

    def test_history_rejects_misordered_result(self):
        self.check_history(lambda fn, messages, calls: messages[3].update(tool_call_id="b"))

    def test_history_rejects_duplicate_argument_keys(self):
        self.check_history(lambda fn, messages, calls: calls[1]["function"].update(arguments='{"sql":"a","sql":"b"}'))

    def test_history_rejects_duplicate_id(self):
        self.check_history(lambda fn, messages, calls: calls[1].update(id="a"))

    def test_history_rejects_schema_extension(self):
        self.check_history(lambda fn, messages, calls: fn["parameters"].update(additionalProperties=True))

    def test_late_native_receipt_settles_once_without_resuming_session(self):
        self.late_receipt()

    def test_late_filtered_receipt_is_pin_bound_and_charged_once(self):
        self.choice["finish_reason"] = "content_filter"
        self.late_receipt()

    def test_late_native_stop_is_pin_bound(self):
        self.choice.update(finish_reason="stop", message=dict(role="assistant", content="Done."))
        self.late_receipt()

    def test_late_original_text_receipt_remains_pin_bound(self):
        del self.binding["session"]["inference_format"]
        self.choice.update(finish_reason="stop", message=dict(role="assistant", content=SQL))
        self.late_receipt()

    def late_receipt(self):
        native = self.binding["session"].get("inference_format") == "native"
        self.images[sha(FIXTURE)].append("native" if native else "normal")
        self.binding["workload"]["args"][-1] = json.dumps(self.images)
        original = self.start

        def start_bound():
            original()
            self.bind(self.run_id, "1"*64)

        with patch.object(self, "start", start_bound):
            op = self.hold_reply(True)
        before = self.cli("show", self.run_id)
        saved = self.profile.read_bytes()
        profile = json.loads(saved)
        if native:
            del profile["session"]["inference_format"]
        else:
            profile["session"]["inference_format"] = "native"
        self.profile.write_text(json.dumps(profile))
        self.cli("experiment", "reconcile", self.e, op, error="installation_changed")
        self.assertEqual(self.show()["inference_budget"]["committed"], 1)
        self.profile.write_bytes(saved)
        command = ["experiment", "reconcile", self.e, op, "--command-id", "a"*32]
        self.assertEqual(self.cli(*command), self.cli(*command))
        self.accounted()
        self.assertEqual(self.cli("show", self.run_id), before)
        self.assertEqual(self.show()["publications"], [])
        self.assertEqual(self.show()["tool_budget"]["consumed"], 0)

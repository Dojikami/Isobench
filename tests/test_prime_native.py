"""Pure Prime protocol checks. The installed CLI is exercised by tools/check_prime.py."""
import json
from pathlib import Path
import runpy
import unittest


prime = runpy.run_path(str(Path(__file__).resolve().parents[1] / "adapters" / "prime.py"))
START = dict(model="example-model", file="report.txt", tool="fixture", context_bytes=32768,
             instructions="Edit the report.")
FUNCTION = dict(name="python_repl", arguments=json.dumps({"code": "print(tool('sample'))"}))
CALL = dict(id="call-1", type="function", function=FUNCTION)
MESSAGE = dict(role="assistant", content=None, tool_calls=[CALL])
END = dict(role="assistant", content="Finished.")


def request(*history):
    return dict(model=START["model"], stream=True, tools=[prime["REPL"]], messages=[
        dict(role="system", content=prime["SYSTEM"] + "\nPrivate skills in /private/skills"),
        dict(role="user", content="private harness memory"),
        dict(role="user", content=[dict(type="text", text=prime["message"](START))]),
        *history,
    ])


def response(message=MESSAGE, reason="tool_calls"):
    return json.dumps(dict(message=message, finish_reason=reason))


class Native(unittest.TestCase):
    def setUp(self):
        self.session = prime["Session"](START.copy(), None)

    def test_future_imports_stay_first_and_helper_is_local(self):
        for prefix in ("from __future__ import annotations\n",
                       '"µ"; from __future__ import annotations; ',
                       '# x\n"""doc"""\nfrom __future__ import (\n annotations,\n)  # note\n'):
            with self.subTest(prefix=prefix):
                code = prefix + "value: Unbound = tool()"
                local = prime["inject"](code, "def tool(): return 7\n")
                scope = {}
                exec(compile(local, "<fixture>", "exec", dont_inherit=True), scope)
                self.assertEqual(scope["value"], 7)

    def test_tool_closes_connection_on_error(self):
        from unittest.mock import patch
        delta, _ = self.session.completion(response(), 9876)
        code = json.loads(delta["tool_calls"][0]["function"]["arguments"])["code"]
        with patch("http.client.HTTPConnection") as factory:
            factory.return_value.request.side_effect = OSError()
            with self.assertRaises(OSError):
                exec(code, {})
            factory.return_value.close.assert_called_once_with()

    def test_group_round_trip_and_result_order(self):
        calls = [CALL, dict(CALL, id="call-2")]
        original = dict(MESSAGE, tool_calls=calls)
        delta, _ = self.session.completion(response(original), 9876)
        self.assertEqual([c["index"] for c in delta["tool_calls"]], [0, 1])
        results = [dict(role="tool", content="ok", tool_call_id=c["id"]) for c in calls]
        with self.assertRaises(ValueError):
            self.session.prompt(request(delta, *reversed(results)))
        payload = json.loads(self.session.prompt(request(delta, *results)))
        self.assertEqual(payload["messages"][2:], [original, *results])
        with self.assertRaises(ValueError):
            self.session.completion(response(), 9876)

    def test_invalid_group_never_partially_delivered(self):
        for calls in ([CALL, CALL], [CALL, dict(CALL, id="next", type="other")],
                      [dict(CALL, id=str(i)) for i in range(65)]):
            with self.assertRaises(ValueError):
                self.session.completion(response(dict(MESSAGE, tool_calls=calls)), 9876)
            self.assertFalse(self.session.cells)
            self.assertFalse(self.session.turns)

    def test_native_history_has_original_assistant_message_and_no_local_helper(self):
        original = dict(MESSAGE, content="Checking.")
        delta, reason = self.session.completion(response(original), 9876)
        self.assertEqual(reason, "tool_calls")
        call, = delta["tool_calls"]
        self.assertIn("127.0.0.1", call["function"]["arguments"])
        tool = dict(role="tool", content="result", tool_call_id="call-1")
        payload = self.session.prompt(request(delta, tool))
        self.assertNotIn("127.0.0.1", payload)
        self.assertNotIn("private", payload)
        body = json.loads(payload)
        self.assertEqual(set(body), {"messages", "tools"})
        self.assertEqual(body["tools"], [prime["REPL"]])
        self.assertEqual(body["messages"][2:], [original, tool])
        self.assertEqual(body["messages"][1]["content"], prime["message"](START))
        self.assertEqual(self.session.completion(response(END, "stop"), 9876), (END, "stop"))
        self.assertTrue(self.session.finished)
        with self.assertRaises(ValueError):
            self.session.completion(response(END, "stop"), 9876)

    def test_call_shape_and_nested_arguments(self):
        invalid = [
            dict(CALL, type="other"), dict(CALL, id=""), dict(CALL, id="a" * 129),
            dict(CALL, id="x\n"), dict(CALL, index=0),
            dict(CALL, function=dict(FUNCTION, name="shell")),
            dict(CALL, function=dict(FUNCTION, extra=True)),
        ]
        for arguments in ('{"code":"x","code":"y"}', '{"code":"x","timeout":30}',
                          '{"code":" "}', '{"code":7}', '{"code":"', {"code": "x"}):
            invalid.append(dict(CALL, function=dict(FUNCTION, arguments=arguments)))
        for call in invalid:
            with self.subTest(call=call), self.assertRaises(ValueError):
                self.session.completion(response(dict(MESSAGE, tool_calls=[call])), 9876)
        self.assertFalse(self.session.cells)

    def test_refusals_truncation_and_ambiguous_actions(self):
        self.session.completion(response(), 9876)
        for invalid in [
                response(), response(END, "length"), response(END, "content_filter"),
                response(dict(END, refusal="No."), "stop"), response(dict(END, content=" "), "stop"),
                response(dict(END, role="user"), "stop"), response(MESSAGE, "stop"),
                response(dict(MESSAGE, tool_calls=[CALL, CALL])), response(dict(MESSAGE, tool_calls=[])),
                response(END, "stop")[:-1], response(END, "stop")[:-1] + ',"finish_reason":"stop"}',
                "FINAL\nDone"]:
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                self.session.completion(invalid, 9876)
            self.assertFalse(self.session.finished)

    def test_no_generation_replay_or_misbound_result(self):
        self.session.completion(response(), 9876)
        for body in (request(), request(MESSAGE, dict(role="tool", content="x", tool_call_id="other"))):
            with self.subTest(body=body), self.assertRaises(ValueError):
                self.session.prompt(body)

    def test_wrong_model_unexpected_tool_and_context_limit(self):
        for body in (dict(request(), model="other"), dict(request(), stream=False),
                     dict(request(), tools=[]), dict(request(), tools=[prime["REPL"]] * 2),
                     dict(request(), tools=[dict(type="function", function=dict(name="shell"))])):
            with self.subTest(body=body), self.assertRaises(ValueError):
                self.session.prompt(body)
        bound = len(self.session.prompt(request()).encode())
        self.session.start["context_bytes"] = bound - 1
        with self.assertRaises(ValueError):
            self.session.prompt(request())

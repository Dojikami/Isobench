"""Streaming at the real adapter boundary, including interrupted settlement."""
import contextlib
import copy
import hashlib
import io
import json
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

from test_agent import AgentFixture
from test_inference import ADAPTER, ROOT, Handler, ServiceFixture


def events(model, id="server-123"):
    common = dict(id=id, model=model)

    def choice(delta, finish=None, **extra):
        return dict(**common, choices=[dict(index=0, delta=delta, finish_reason=finish)], **extra)

    return [choice(dict(role="assistant", content="")),
            choice(dict(reasoning_content="not a text token")),
            choice(dict(content="BL")),
            choice(dict(content="UE\n")),
            choice({}, "stop", timings=dict(prompt_n=8, prompt_ms=0.012345,
                                             predicted_n=3, predicted_ms=0.032)),
            dict(**common, choices=[], usage=dict(prompt_tokens=11, completion_tokens=3)),
            "[DONE]"]


def frame(data):
    payload = data if isinstance(data, str) else json.dumps(data, ensure_ascii=False)
    return b"data: " + payload.encode() + b"\r\n\r\n"


class SseHandler(Handler):
    protocol_version = "HTTP/1.1"
    disable_nagle_algorithm = True

    def do_POST(self):
        s = self.server
        s.paths.append(self.path)
        s.requests.append(self.rfile.read(int(self.headers["Content-Length"])))
        number = len(s.requests)
        s.post.set()
        getattr(s, "gates", {}).get(number, s.release).wait(10)
        blocks = [b": heartbeat\n\n", *map(frame, s.events(number))]
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream; charset=utf-8")
        if s.chunked:
            self.send_header("Transfer-Encoding", "chunked")
        else:
            self.send_header("Content-Length", str(sum(map(len, blocks))))
        try:
            self.end_headers()
            for block in blocks:
                if s.chunked:
                    # A transport chunk can end inside a JSON token.
                    for piece in [block[:11], block[11:]]:
                        self.wfile.write(b"%x\r\n" % len(piece) + piece + b"\r\n")
                else:
                    self.wfile.write(block)
            if s.chunked:
                self.wfile.write(b"0\r\n\r\n")
        except OSError:
            pass


class StreamingFixture(ServiceFixture):
    def setUp(self):
        super().setUp()
        s = self.server
        s.RequestHandlerClass = SseHandler
        s.chunked = True
        s.events = lambda n: events(s.model, f"req-{n}")
        binding = self.binding["inference"]
        binding["stream"] = True
        binding["args"].extend(["--clock", "fixture-clock", "--no-trace"])
        self.profile.write_text(json.dumps(self.binding))


class Streaming(StreamingFixture):
    def test_receipt_replay_and_independent_audit(self):
        self.start()
        args = [*self.resume, "--command-id", "7"*32]
        self.assertEqual(self.cli(*args), self.cli(*args))
        self.assertEqual(self.server.paths, ["/v1/models", "/v1/chat/completions"])
        call, = self.show()["inference_calls"]
        body, = self.server.requests
        self.assertTrue(json.loads(body)["stream"])
        self.assertEqual(json.loads(body)["stream_options"], {"include_usage": True})
        self.assertEqual(call["parameters_sha"], hashlib.sha256(body).hexdigest())
        self.assertEqual(call["allocation"], "consumed")
        root = self.journal / call["operation"]
        self.assertFalse((root / "trace").exists())
        receipt = json.loads((root / "finished").read_bytes())
        self.assertEqual(receipt["text"], "BLUE\n")
        obs = receipt["observation"]
        stream = obs["stream"]
        self.assertEqual(stream["clock"], "fixture-clock")
        self.assertEqual(obs["prompt_tokens"], 11)
        self.assertEqual(stream["prefill"], dict(duration_ns="12345", tokens=8, resolution_ns=1))
        self.assertEqual(stream["generation"], dict(duration_ns="32000", tokens=3, resolution_ns=1000))
        self.assertEqual([c["bytes"] for c in stream["chunks"]], [2, 3])
        self.assertEqual(obs["elapsed_us"], (int(stream["end_ns"]) - int(stream["start_ns"])) // 1000)
        self.assertEqual(self.cli("show", self.run_id)["assessment"], [["echo", "pass"]])
        folder = self.root / "export"
        seal = self.cli("export", self.run_id, folder, "--include-protected")["record_sha"]
        self.assertEqual(self.cli("check", folder, "--expect", seal)["semantic_recheck"], "agreed")
        audit = [sys.executable, "-I", "-B", ROOT / "tools/audit_method.py", folder,
                 "--expect", seal, "--journal", self.journal]
        self.assertEqual(json.loads(subprocess.check_output(audit))["scope"], "journal_response_and_assessment")
        timing = root / "timing"
        timing.write_bytes(timing.read_bytes() + b" ")
        self.assertNotEqual(subprocess.run(audit, capture_output=True).returncode, 0)
        self.cli("integrity")

    def test_malformed_tail_leaves_full_hold(self):
        self.server.events = lambda _: events(self.server.model)[:-1]
        self.start()
        self.cli(*self.resume)
        view = self.show()
        call, = view["inference_calls"]
        self.assertEqual((call["allocation"], call["slot"]), ("unresolved", "held"))
        self.assertEqual(view["inference_budget"]["committed"], 1)
        self.assertTrue((self.journal / call["operation"] / "response").is_file())
        self.cli("experiment", "reconcile", self.e, call["operation"], error="inference_evidence_unavailable")
        self.assertEqual(len(self.server.requests), 1)
        self.cli("integrity")

    def test_missing_usage_never_returns_spend(self):
        self.server.events = lambda _: events(self.server.model)[:-2] + ["[DONE]"]
        self.start()
        self.cli(*self.resume)
        call, = self.show()["inference_calls"]
        self.cli("experiment", "reconcile", self.e, call["operation"])
        view = self.show()
        self.assertEqual(view["inference_calls"][0]["slot"], "released")
        self.assertEqual(view["inference_budget"]["committed"], 1)
        self.assertEqual(len(self.server.requests), 1)
        self.cli("integrity")

    def test_late_status_rechecks_stream_and_can_settle_only_once(self):
        self.server.chunked = False
        op = self.hold_reply(True)
        status = self.root / "held.status"
        bad = json.loads((self.root / "held").read_bytes())
        bad["observation"]["stream"]["chunks"][0]["at_ns"] = "0"
        status.write_text(json.dumps(bad))
        command = ["experiment", "reconcile", self.e, op]
        self.cli(*command, error="invalid stream boundary")
        self.assertEqual(self.show()["inference_budget"]["committed"], 1)
        status.unlink()
        command.extend(["--command-id", "2"*32])
        self.assertEqual(self.cli(*command), self.cli(*command))
        self.assertEqual(self.show()["inference_budget"]["consumed"], 1)
        self.assertEqual(len(self.server.requests), 1)
        self.cli("integrity")


class Binding(AgentFixture):
    def test_streaming_cannot_enter_agent_binding(self):
        self.binding["inference"]["stream"] = True
        self.profile.write_text(json.dumps(self.binding))
        self.cli("plan", self.example / "preview.json", error="invalid inference binding")
        self.assertFalse(self.server.paths)


class Boundaries(unittest.TestCase):
    def parse(self, frames):
        raw = list(map(frame, frames))
        timing = dict(clock="test", start_ns="10", sent_ns="20", end_ns="1000000", resolution_ns=1,
                      reads=[[sum(map(len, raw[:i+1])), str(100 + i)] for i in range(len(raw))])
        return runpy.run_path(str(ADAPTER))["streaming"](b"".join(raw), dict(model="m"), timing, "0"*64)

    def test_boundary_pairs_are_text_events_not_tokens(self):
        frames = events("m")
        frames[2]["choices"][0]["delta"]["content"] = "雪"
        frames[4]["timings"]["predicted_ms"] = 0.0000001
        _, stream = self.parse(frames)
        self.assertEqual(stream["chunks"], [dict(at_ns="102", bytes=3), dict(at_ns="103", bytes=3)])
        self.assertNotIn("generation", stream)
        reply, stream = self.parse(frames[:2] + frames[4:])
        self.assertEqual(reply["choices"][0]["message"]["content"], "")
        self.assertEqual(stream["chunks"], [])

    def test_model_request_usage_and_finish_cardinality(self):
        f = events("m")
        for bad in [f + ["[DONE]"], f[:3] + events("other")[3:], f[:3] + events("m", "other")[3:],
                    f[:5] + f[2:], f[:-1], f[:-1] + f[-2:], f[:4] + f[5:],
                    f[:3] + ['{"choices":[],"choices":[]}'] + f[3:]]:
            with self.assertRaises(ValueError):
                self.parse(bad)

    def test_missing_clock_value_is_a_controlled_refusal(self):
        with self.assertRaises(ValueError):
            runpy.run_path(str(ADAPTER))["run"]("127.0.0.1", 80, "local", "m", "journal", "--clock")


class StreamJournal(unittest.TestCase):
    """Exercise the two parsers against the same bytes and known receive boundaries."""

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.adapter = runpy.run_path(str(ADAPTER))["streaming"]
        self.audit = runpy.run_path(str(ROOT / "tools/audit_method.py"))["check_stream"]

    def entry(self, name, data):
        (self.root / name).write_bytes(data)
        return hashlib.sha256(data).hexdigest()

    def journal(self, data):
        # Split the first text delimiter. The next read completes both text events.
        offset = data.index(b"\r\n\r\n", data.index(b'"BL"')) + 3
        self.timing = dict(clock="test", resolution_ns=100, start_ns="0", sent_ns="20",
                           end_ns="1000000", reads=[[offset, "100"], [len(data), "250"]])
        self.data = data
        self.obs = dict(provider_id="server-123", model="m", finish="stop", elapsed_us=1000,
                        completion_tokens=3, prompt_tokens=11, response_sha=self.entry("response", data))
        self.obs["stream"] = dict(
            schema="chat.stream/1", **{k: v for k, v in self.timing.items() if k != "reads"},
            timing_sha=self.entry("timing", json.dumps(self.timing, separators=(",", ":")).encode()),
            models_sha=self.entry("models", b'{"data":[{"id":"m"}]}'),
            chunks=[dict(bytes=2, at_ns="250"), dict(bytes=3, at_ns="250")],
            prefill=dict(tokens=8, duration_ns="12345", resolution_ns=1),
            generation=dict(tokens=3, duration_ns="32000", resolution_ns=1000))

    def verify_both(self):
        reply, stream = self.adapter(self.data, dict(model="m"), self.timing, self.obs["stream"]["models_sha"])
        self.assertEqual(stream, self.obs["stream"])
        self.assertEqual(self.audit(self.root, self.obs, "BLUE\n"), reply["usage"])

    def reject_both(self, data):
        self.journal(data)
        with self.assertRaises(ValueError):
            self.adapter(data, dict(model="m"), self.timing, self.obs["stream"]["models_sha"])
        with self.assertRaises(ValueError):
            self.audit(self.root, self.obs, "BLUE\n")

    def test_normalized_phase_identity_presence_and_precision(self):
        self.journal(b"".join(map(frame, events("m"))))
        self.verify_both()
        for name in ["prefill", "generation"]:
            for key, value in [("tokens", 1), ("duration_ns", "12344"), ("resolution_ns", 10), ("tokens", True),
                               (None, None)]:
                forged = copy.deepcopy(self.obs)
                if key:
                    forged["stream"][name][key] = value
                else:
                    del forged["stream"][name]
                with self.subTest(name=name, key=key), self.assertRaises(ValueError):
                    self.audit(self.root, forged, "BLUE\n")

        # Exact decimal step survives trailing zeros. A sub-nanosecond phase is unsupported.
        self.journal(self.data.replace(b"0.032", b"3.200e-2").replace(b"0.012345", b"0.0000001"))
        self.obs["stream"]["generation"]["resolution_ns"] = 10
        with self.assertRaises(ValueError):
            self.audit(self.root, self.obs, "BLUE\n")
        del self.obs["stream"]["prefill"]
        self.verify_both()

    def test_missing_or_unsupported_counters_cannot_supply_phases(self):
        for timing in [None, {}, dict(prompt_n=12, prompt_ms=0.01, predicted_n=3, predicted_ms=2.01)]:
            rows = events("m")
            rows[4]["timings"] = timing
            self.journal(b"".join(map(frame, rows)))
            with self.assertRaises(ValueError):
                self.audit(self.root, self.obs, "BLUE\n")
            del self.obs["stream"]["prefill"], self.obs["stream"]["generation"]
            self.verify_both()

    def test_multiline_fragmented_null_role_and_terminal_usage(self):
        rows = events("m")
        rows[2]["choices"][0]["delta"]["role"] = None
        rows[4]["usage"] = rows.pop(5)["usage"]
        raw = b"".join(map(frame, rows))
        self.journal(raw.replace(b', "choices"', b',\r\n: keepalive\ndata:"choices"'))
        self.verify_both()
        # A newline between digits must not disappear when folding data fields.
        self.reject_both(raw.replace(b"0.032", b"0.0\ndata:32"))

    def test_invalid_attribution_choices_usage_and_counters(self):
        rows = events("m")
        for change in [dict(role="system"), dict(tool_calls=[{}]), dict(function_call={"name": "x"})]:
            changed = copy.deepcopy(rows)
            changed[2]["choices"][0]["delta"].update(change)
            self.reject_both(b"".join(map(frame, changed)))
        raw = b"".join(map(frame, rows))
        for old, new in [(b'"index": 0', b'"index": false'), (b'"server-123"', b'"other"'),
                         (b'"model": "m"', b'"model": "other"'), (b'"prompt_n":', b'"prompt_n": 8, "prompt_n":'),
                         (b'"usage":', b'"unused":'), (b'0.032', b'NaN'), (b'0.032', b'Infinity'),
                         (b'0.032', b'-Infinity'), (b'0.032', b'"0.032"'), (b'0.032', b'1e999999999999999999999')]:
            with self.subTest(old=old, new=new):
                self.reject_both(raw.replace(old, new, 1))
        empty = dict(rows[-2])
        del empty["usage"]
        for bad in [rows[:-2] + [empty] + rows[-2:], rows[:-1] + rows[-2:], rows[:-1], rows + ["[DONE]"]]:
            self.reject_both(b"".join(map(frame, bad)))


class MemoryCosts(unittest.TestCase):
    def test_each_window_reports_its_own_maximum(self):
        collect = runpy.run_path(str(ADAPTER.with_name("memory.py")))["collect"]
        clock = Mock()
        clock.get_clock_info.return_value.resolution = 1e-9
        ticks = [0]
        for i, cost in enumerate([20, 100, 10, 5]):
            t = i * 1_000_000
            ticks.extend([t, t, t + cost])
        clock.monotonic_ns.side_effect = ticks
        read = lambda: ("synthetic", lambda: (4096, 1024))
        with tempfile.TemporaryDirectory() as temp, patch.dict(collect.__globals__, time=clock, reader=read):
            path = Path(temp) / "memory"
            with contextlib.redirect_stdout(io.StringIO()) as output:
                collect(path, ["one", "two"], "host", "clock", 1_000_000, 2)
            summaries = [json.loads(line) for line in output.getvalue().splitlines()]
            self.assertEqual(len(summaries), 2)
            for i, entry in enumerate(summaries):
                brackets = [row.split() for row in (path / f"{i}.times").read_text().splitlines()]
                self.assertEqual(int(entry["worst_read_ns"]), max(int(r[2])-int(r[1]) for r in brackets))

"""Serial service transport over local pipes. No SSH or external provider."""
import hashlib
from http.server import ThreadingHTTPServer
import json
import os
import signal
from pathlib import Path
import queue
import runpy
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch

from test_inference import ADAPTER, Handler


TRANSPORT = ADAPTER.with_name("transport.py")
PYTHON = [sys.executable, "-I", "-B"]
BINDING = dict(service="chat", run="1"*32, parent="2"*32, instance_sha="3"*64)
OPEN = dict(schema="transport.open/1", **BINDING)
READY = dict(schema="transport.ready/1", **BINDING)
START = dict(schema="transport.start/1", operation="4"*32, offer_sha="5"*64)


def line(obj):
    return json.dumps(obj, separators=(",", ":")).encode() + b"\n"


def sha(data):
    return hashlib.sha256(data).hexdigest()


def command(*worker, service="chat"):
    return [*PYTHON, TRANSPORT, service, BINDING["run"], BINDING["parent"], BINDING["instance_sha"], *worker]


class Transport(unittest.TestCase):
    def launch(self, *worker, service="chat"):
        proc = subprocess.Popen(command(*worker, service=service), stdin=subprocess.PIPE,
                                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        self.addCleanup(self.close, proc)
        self.proc = proc
        self.frames = queue.Queue()

        def read():
            while data := proc.stdout.readline():
                self.frames.put(data)
            self.frames.put(b"")

        threading.Thread(target=read, daemon=True).start()
        self.write(line(dict(OPEN, service=service)))
        self.assertEqual(self.receive(), dict(READY, service=service))

    def close(self, proc):
        proc.stdin.close()
        try:
            proc.wait(timeout=5)
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=2)
            proc.stdout.close()

    def write(self, data):
        self.proc.stdin.write(data)
        self.proc.stdin.flush()

    def receive(self):
        data = self.frames.get(timeout=6)
        self.assertTrue(data, "unexpected transport EOF")
        return json.loads(data)

    def closed(self, start):
        row = self.receive()
        self.assertEqual(row, dict(start, schema="transport.closed/1", pid=row["pid"]))
        self.assertIs(type(row["pid"]), int)
        self.assertGreater(row["pid"], 0)
        return row["pid"]

    def test_bound_open_and_strict_start(self):
        echo = [*PYTHON, "-c", "print('worker ran')"]
        for key in OPEN:
            raw = line(dict(OPEN, **{key:"other"}))
            with self.subTest(binding=key):
                result = subprocess.run(command(*echo), input=raw, capture_output=True, timeout=5)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(result.stdout, b"")
        for frame in [line(dict(START, operation="z"*32)), line(dict(START, offer_sha="f"*63)),
                      line(dict(START, command=["override"])), line(OPEN), line(START).rstrip(),
                      b'{"operation":"' + b"4"*32 + b'",' + line(START)[1:], b" "*1024 + line(START)]:
            with self.subTest(start=frame[:32]):
                result = subprocess.run(command(*echo), input=line(OPEN)+frame, capture_output=True, timeout=5)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(result.stdout.splitlines(), [line(READY).rstrip()])

    def test_no_relative_command_or_keepalive(self):
        for worker in (["python"], [*PYTHON, "--keep-alive"]):
            result = subprocess.run(command(*worker), input=line(OPEN), capture_output=True, timeout=5)
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse(result.stdout)

    def test_coalesced_offer_and_duplicate_operation(self):
        self.launch(*PYTHON, "-c", "import json,os; print(json.dumps([os.getpid(),input()]))")
        self.write(line(START)+b"unframed worker input\n")
        pid, data = self.receive()
        self.assertEqual(data, "unframed worker input")
        self.assertEqual(self.closed(START), pid)
        self.write(line(dict(START, offer_sha="6"*64)))
        self.assertNotEqual(self.proc.wait(timeout=3), 0)
        self.assertEqual(self.frames.get(timeout=3), b"")

    def test_bad_exit_after_output_has_no_close_receipt_or_retry(self):
        self.launch(*PYTHON, "-c", "print(123); raise SystemExit(7)")
        self.write(line(START))
        self.assertEqual(self.receive(), 123)
        self.assertNotEqual(self.proc.wait(timeout=3), 0)
        self.assertEqual(self.frames.get(timeout=3), b"")

    def test_operation_bound(self):
        run = runpy.run_path(str(TRANSPORT))["run"]
        frames = [OPEN] + [dict(START, operation=f"{i:032x}") for i in range(65)]
        launched = []

        def worker(command, deadline):
            launched.append(command)
            return 1

        with patch.dict(run.__globals__, control=lambda *_: frames.pop(0), worker=worker):
            with self.assertRaises(ValueError):
                run(*BINDING.values(), sys.executable)
        self.assertEqual(len(launched), 64)
        self.assertFalse(frames)

    def test_worker_timeout_reaps_child(self):
        code = ("import runpy,sys,time; worker=runpy.run_path(sys.argv[1])['worker']; "
                "worker([sys.executable,'-I','-B','-c','import time; time.sleep(30)'],time.monotonic()+0.2)")
        result = subprocess.run([*PYTHON, "-c", code, TRANSPORT], input=b"", capture_output=True, timeout=5)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b"invalid service transport", result.stderr)

    @unittest.skipUnless(os.name == "posix", "POSIX transport signals")
    def test_signal_reaps_foreground_worker_without_receipt(self):
        for sig in (signal.SIGHUP, signal.SIGTERM):
            self.launch(*PYTHON, "-c", "import os,time; print(os.getpid(),flush=True); time.sleep(30)")
            self.write(line(START))
            pid = self.receive()
            self.proc.send_signal(sig)
            self.assertNotEqual(self.proc.wait(timeout=3), 0)
            self.assertEqual(self.frames.get(timeout=2), b"")
            with self.assertRaises(ProcessLookupError):
                os.kill(pid, 0)

    def exchange(self, service, n, body, fault=None):
        op = f"{n:032x}"
        scope = dict(schema="local.exchange/1", generation="1", installation="a"*32, assignment=op,
                     target="b"*32, activity="c"*32, authorization="d"*64, issued=1, expires=31)
        offer = dict(schema=f"{service}.assign/1", exchange=scope, run=BINDING["run"], operation=op,
                     revision=1, ownership=1, requests=1, destination="fixture", parameters_sha=sha(body.encode()),
                     adapter_sha="f"*64, timeout_ms=5000)
        if service == "chat":
            offer.update(model="fixture", max_tokens=64)
        raw = line(offer)
        digest = sha(raw[:-1])
        start = dict(START, operation=op, offer_sha=digest)
        self.write(line(start)+raw)
        accepted = self.receive()
        self.assertEqual((accepted["schema"], accepted["offer_sha"]), (f"{service}.accept/1", digest))
        activation = dict(schema=f"{service}.activate/1", offer_sha=digest, revision=2, expires=31,
                          authority="8"*64, execution="9"*64, challenge=accepted["challenge"], valid_ms=4000, body=body)
        if fault:
            if fault == "stale":
                self.assertNotEqual(self.previous, accepted["challenge"])
                activation["challenge"] = self.previous
                self.write(line(activation))
            else:
                self.assertEqual(fault, "eof")
                self.proc.stdin.close()
            self.assertNotEqual(self.proc.wait(timeout=5), 0)
            self.assertEqual(self.frames.get(timeout=3), b"")
            self.assertFalse((self.root/op/"dispatch_intent").exists())
            return
        self.previous = accepted["challenge"]
        self.write(line(activation))
        result = self.receive()
        self.closed(start)
        receipt = result["observation"] if service == "chat" else result
        self.assertEqual((receipt["operation"], receipt["offer_sha"]), (op, digest))
        self.assertEqual(result, json.loads((self.root/op/"finished").read_bytes()))
        return result["text"]

    def test_tool_workers_and_idle_eof(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.root = Path(tmp)
            self.launch(*PYTHON, ADAPTER.with_name("tool.py"), "fixture", self.root,
                        *PYTHON, "-c", "import sys; sys.stdout.write(sys.stdin.read().upper())", service="tool")
            self.assertEqual(self.exchange("tool", 1, "first"), "FIRST")
            self.assertEqual(self.exchange("tool", 2, "second"), "SECOND")
            self.proc.stdin.close()
            self.assertEqual(self.proc.wait(timeout=3), 0)

    def test_active_disconnect_before_tool_activation(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.root = Path(tmp)
            self.launch(*PYTHON, ADAPTER.with_name("tool.py"), "fixture", self.root,
                        *PYTHON, "-c", "raise AssertionError", service="tool")
            self.exchange("tool", 1, "do not dispatch", fault="eof")

    def test_chat_rediscovers_and_fences_stale_activation(self):
        server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        server.model, server.paths, server.requests = "fixture", [], []
        server.discovered, server.accept = threading.Event(), threading.Event()
        server.post, server.release = threading.Event(), threading.Event()
        server.accept.set()
        server.release.set()
        server.result = lambda n: dict(
            model="fixture", id=f"reply-{n}", usage=dict(prompt_tokens=2,completion_tokens=1),
            choices=[dict(finish_reason="stop", message=dict(role="assistant", content=str(n)))])
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        with tempfile.TemporaryDirectory() as tmp:
            self.root = Path(tmp)
            self.launch(*PYTHON, ADAPTER, "127.0.0.1", str(server.server_port), "fixture", "fixture", self.root)
            body = json.dumps(dict(model="fixture", temperature=0, stream=False, max_tokens=64,
                                   messages=[dict(role="user", content="test")]))
            for n in (1,2):
                self.assertEqual(self.exchange("chat", n, body), str(n))
            self.exchange("chat", 3, body, fault="stale")
            self.assertEqual(server.requests, [body.encode()]*2)
            self.assertEqual(server.paths, ["/v1/models","/v1/chat/completions"]*2 + ["/v1/models"])

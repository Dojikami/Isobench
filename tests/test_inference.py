"""Exercise the real adapter over a counting local HTTP fixture."""
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "target/release" / ("isobench.exe" if os.name == "nt" else "isobench")
MODULE = ROOT / "target/wasm32-unknown-unknown/release/method_chat.wasm"
ADAPTER = ROOT / "adapters/chat.py"
EX = ROOT / "examples/chat"


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def respond(self, result):
        data = json.dumps(result).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        try:
            self.end_headers()
            self.wfile.write(data)
        except OSError:
            pass

    def do_GET(self):
        self.server.paths.append(self.path)
        self.server.discovered.set()
        self.server.accept.wait(10)
        self.respond({"data": [{"id": self.server.model}]})

    def do_POST(self):
        self.server.paths.append(self.path)
        self.server.requests.append(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.post.set()
        self.server.release.wait(10)
        self.respond(self.server.result)


class Inference(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.home = self.root / "state"
        self.profile = self.root / "profile.json"
        self.journal = self.root / "adapter"
        self.cmd = [str(BIN), "--home", self.home, "--profile", self.profile]
        self.env = dict(os.environ, ISOBENCH_CHECKPOINTS=str(self.root / "checkpoints"))
        s = self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        s.model = "example-model"
        s.paths, s.requests = [], []
        s.release = threading.Event()
        s.release.set()
        s.accept = threading.Event()
        s.accept.set()
        s.discovered = threading.Event()
        s.post = threading.Event()
        s.result = dict(model=s.model, id="server-123", usage=dict(prompt_tokens=11, completion_tokens=3),
                        choices=[dict(message=dict(role="assistant", content="BLUE\n"), finish_reason="stop")])
        threading.Thread(target=s.serve_forever, args=(0.02,), daemon=True).start()
        self.addCleanup(s.server_close)
        self.addCleanup(s.shutdown)
        self.addCleanup(s.release.set)
        self.addCleanup(s.accept.set)
        self.binding = self.cli("bind", "chat.1", MODULE, "--checker-key")
        self.binding["inference"] = dict(program=sys.executable, dependencies=[str(ADAPTER)],
            args=["-I", "-B", str(ADAPTER), "127.0.0.1", str(s.server_port), "local-chat", s.model, str(self.journal)],
            max_tokens=128, requests=1, timeout_ms=5000, model=s.model, destination="local-chat")
        self.profile.write_text(json.dumps(self.binding))
        self.cli("catalog", "register", EX / "definitions.json")

    def cli(self, *args, error=None):
        p = subprocess.run([*self.cmd, *args], env=self.env, capture_output=True, text=True, timeout=45)
        if error:
            self.assertNotEqual(p.returncode, 0)
            self.assertIn(error, p.stderr)
            return
        self.assertEqual(p.returncode, 0, p.stderr)
        return json.loads(p.stdout)

    def start(self, repetitions=1):
        spec = json.loads((EX / "preview.json").read_bytes())
        spec["repetitions"] = repetitions
        self.input = self.root / "input.json"
        self.input.write_text(json.dumps(spec))
        args = [self.input, "--key", EX / "key.json"]
        preview = self.cli("plan", *args)
        response = self.cli("experiment", "start", *args, "--expect", preview["fingerprint"])["references"]
        self.e = response["experiment"]
        self.run_id = response["runs"][0]
        self.resume = ["experiment", "resume", self.e]

    def show(self):
        return self.cli("experiment", "show", self.e)

    def policy(self, rule):
        path = self.root / "policy.json"
        path.write_text(json.dumps(dict(schema="policy.set/1", actor="local", action="inference",
                                        target="local-chat", rule=rule)))
        return self.cli("governance", "apply", path)

    def test_budget_and_receipts(self):
        self.start(2)
        self.cli("run", self.input, "--repetition", "1", error="experiment start")
        self.policy("deny")
        self.cli(*self.resume, error="policy_denied")
        self.assertEqual(self.show()["assignments"], [])
        self.assertEqual(self.server.paths, [])
        self.policy("allow")
        args = [*self.resume, "--steps", "4", "--command-id", "b"*32]
        self.assertEqual(self.cli(*args), self.cli(*args))
        self.cli(*self.resume, error="inference_budget_exhausted")
        self.assertEqual(self.server.paths, ["/v1/models", "/v1/chat/completions"])
        view = self.show()
        self.assertEqual(view["runs"][1]["state"], "pending")
        call, = view["inference_calls"]
        self.assertEqual(call["parameters_sha"], hashlib.sha256(self.server.requests[0]).hexdigest())
        self.assertEqual(call["provider_id"], "server-123")
        audit = self.cli("governance", "audit")["access"]
        checks = [d for d in audit if d["record"]["decision"].get("context")
                  and d["record"]["decision"]["context"].get("phase") in ("dispatch", "activate", "reserve")]
        self.assertTrue(any(d["transaction"]["decision"] == "inference.offer " + call["offer_sha"]
                            for d in checks if d["transaction"]))
        self.assertTrue(all(d["transaction"] for d in checks))
        self.assertEqual(view["inference_budget"], dict(allocated=1, consumed=1, committed=0,
            available=0, unit="requests", reported_prompt_tokens=11, reported_completion_tokens=3))
        self.assertEqual(self.cli("show", self.run_id)["assessment"], [["echo", "pass"]])
        folder = self.root / "export"
        seal = self.cli("export", self.run_id, folder, "--include-protected")["record_sha"]
        self.assertEqual(self.cli("check", folder, "--expect", seal)["semantic_recheck"], "agreed")
        audit = [sys.executable, "-I", "-B", ROOT / "tools/audit_method.py", folder,
                 "--expect", seal, "--journal", self.journal]
        self.assertEqual(json.loads(subprocess.check_output(audit))["scope"], "journal_response_and_assessment")
        (self.journal / call["operation"] / "response").write_bytes(b"{}")
        self.assertNotEqual(subprocess.run(audit, capture_output=True).returncode, 0)
        del self.binding["inference"]
        self.profile.write_text(json.dumps(self.binding))
        self.assertEqual(self.cli("check", folder, "--expect", seal)["semantic_recheck"], "agreed")
        self.assertEqual(len(self.server.requests), 1)
        self.cli("integrity")

    def test_refused_offer_and_fresh_retry(self):
        self.start()
        self.server.model = "unapproved"
        self.cli(*self.resume)
        self.assertEqual(self.server.requests, [])
        self.assertEqual(self.show()["inference_calls"][0]["allocation"], "returned")
        self.server.model = "example-model"
        self.cli("experiment", "retry", self.e, self.run_id)
        self.cli(*self.resume)
        self.assertEqual(self.show()["inference_budget"]["consumed"], 1)
        self.assertEqual(len(self.server.requests), 1)

    def test_binding_and_limit(self):
        self.start()
        self.binding["inference"]["args"][4] = "1234"
        self.profile.write_text(json.dumps(self.binding))
        self.cli(*self.resume, error="installation_changed")
        self.binding["inference"]["max_tokens"] = 20
        self.profile.write_text(json.dumps(self.binding))
        self.cli("plan", self.input, error="generation limit")
        self.assertEqual(self.server.paths, [])

    def pending(self):
        self.start()
        self.server.release.clear()
        p = subprocess.Popen([*self.cmd, *self.resume], env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.addCleanup(lambda: p.poll() is None and p.kill())
        self.assertTrue(self.server.post.wait(6), p.poll())
        return p

    def unresolved(self):
        view = self.show()
        self.assertEqual(view["assignments"][0]["state"], "closing")
        self.assertEqual(view["operations"][0]["reconciliation"], "unresolved")
        self.assertEqual(view["inference_budget"]["committed"], 1)
        self.assertEqual(view["accounting"], "outstanding")
        self.assertEqual(len(self.server.requests), 1)
        self.cli("integrity")

    def test_cancel_during_call(self):
        p = self.pending()
        self.assertEqual(self.show()["assignments"][0]["state"], "active")
        self.cli(*self.resume, error="inference_in_progress")
        self.cli("experiment", "cancel", self.e)
        _, err = p.communicate(timeout=5)
        self.assertEqual(p.returncode, 0, err)
        self.assertEqual(self.show()["runs"][0]["state"], "cancelled")
        self.unresolved()

    def test_cancel_before_confirmation(self):
        self.start()
        self.server.accept.clear()
        p = subprocess.Popen([*self.cmd, *self.resume], env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.addCleanup(lambda: p.poll() is None and p.kill())
        self.assertTrue(self.server.discovered.wait(6))
        self.assertEqual(self.show()["assignments"][0]["state"], "issued")
        self.cli("experiment", "cancel", self.e)
        self.server.accept.set()
        _, err = p.communicate(timeout=5)
        self.assertEqual(p.returncode, 0, err)
        self.assertEqual(self.show()["inference_calls"][0]["allocation"], "returned")
        self.assertEqual(self.server.requests, [])

    def test_revoke_and_hold_capacity(self):
        p = self.pending()
        rev = self.policy("deny")
        _, err = p.communicate(timeout=5)
        self.assertEqual(p.returncode, 0, err)
        self.assertEqual(rev["reassessed"], 1)
        self.unresolved()
        self.policy("allow")
        self.start()
        self.cli(*self.resume, error="inference_capacity_unavailable")

    def test_unreported_usage(self):
        self.start()
        del self.server.result["usage"]
        self.cli(*self.resume)
        self.unresolved()
        self.cli("experiment", "retry", self.e, self.run_id, error="retry_unavailable")

    def test_restart_without_redelivery(self):
        p = self.pending()
        p.kill()
        p.communicate()
        self.server.release.set()
        self.cli(*self.resume)
        self.unresolved()

    def test_recover_journal_after_lost_reply(self):
        # A test-only pipe holds the final line AFTER durable adapter output.
        held = self.root / "held"
        proxy = self.root / "hold.py"
        proxy.write_text("""
import json, subprocess, sys
from pathlib import Path
with subprocess.Popen([sys.executable, *sys.argv[2:]], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
    def relay():
        line = sys.stdin.buffer.readline()
        child.stdin.write(line)
        child.stdin.flush()
        return json.loads(line)
    first = relay()
    reply = child.stdout.readline()
    if first["schema"] == "chat.assign/1":
        sys.stdout.buffer.write(reply)
        sys.stdout.buffer.flush()
        relay()
        Path(sys.argv[1]).write_bytes(child.stdout.readline())
        sys.stdin.buffer.read(1)
    else:
        sys.stdout.buffer.write(reply)
        sys.stdout.buffer.flush()
    child.stdin.close()
""")
        self.binding["inference"]["args"][:0] = ["-I", "-B", str(proxy), str(held)]
        self.binding["inference"]["dependencies"].append(str(proxy))
        self.profile.write_text(json.dumps(self.binding))
        self.start()
        args = [*self.resume, "--command-id", "5"*32]
        with subprocess.Popen([*self.cmd, *args], env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as p:
            for _ in range(200):
                if held.exists() and held.stat().st_size:
                    break
                time.sleep(.02)
            p.kill()
            p.communicate()
        op = json.loads(held.read_bytes())["observation"]["operation"]
        self.cli(*args)
        self.assertEqual(self.show()["inference_budget"]["committed"], 1)
        self.cli(*self.resume)
        self.assertEqual(self.show()["inference_budget"]["consumed"], 1)
        self.assertEqual(self.show()["inference_calls"][0]["operation"], op)
        self.assertEqual(self.cli("show", self.run_id)["stage"], "agreed")
        self.assertEqual(len(self.server.requests), 1)

    def test_excess_usage_stays_committed(self):
        self.server.result["usage"]["completion_tokens"] = 65
        self.start()
        self.cli(*self.resume)
        self.unresolved()

    def test_timeout(self):
        self.binding["inference"]["timeout_ms"] = 250
        self.profile.write_text(json.dumps(self.binding))
        self.start()
        self.server.release.clear()
        self.cli(*self.resume)
        self.unresolved()

    def test_cancel_before_call(self):
        self.start()
        self.cli("experiment", "cancel", self.e)
        self.assertEqual(self.show()["inference_calls"], [])
        self.assertEqual(self.server.paths, [])

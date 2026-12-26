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
        number = len(self.server.requests)
        self.server.post.set()
        getattr(self.server, "gates", {}).get(number, self.server.release).wait(
            getattr(self.server, "reply_wait_seconds", 10))
        result = self.server.result
        self.respond(result(number) if callable(result) else result)


class ServiceFixture(unittest.TestCase):
    example = EX
    method = "chat.1"
    module = None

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
        self.binding = self.cli("bind", self.method, self.module or MODULE, "--checker-key")
        self.binding["inference"] = dict(program=sys.executable, dependencies=[str(ADAPTER)],
            args=["-I", "-B", str(ADAPTER), "127.0.0.1", str(s.server_port), "local-chat", s.model, str(self.journal)],
            max_tokens=128, requests=1, timeout_ms=5000, model=s.model, destination="local-chat")
        self.profile.write_text(json.dumps(self.binding))
        self.cli("catalog", "register", self.example / "definitions.json")

    def cli(self, *args, error=None):
        p = subprocess.run([*self.cmd, *args], env=self.env, capture_output=True, text=True, timeout=45)
        if error:
            self.assertNotEqual(p.returncode, 0)
            self.assertIn(error, p.stderr)
            return
        self.assertEqual(p.returncode, 0, p.stderr)
        return json.loads(p.stdout)

    def start(self, repetitions=1):
        spec = json.loads((self.example / "preview.json").read_bytes())
        spec["repetitions"] = repetitions
        self.input = self.root / "input.json"
        self.input.write_text(json.dumps(spec))
        args = [self.input, "--key", self.example / "key.json"]
        preview = self.cli("plan", *args)
        response = self.cli("experiment", "start", *args, "--expect", preview["fingerprint"])["references"]
        self.e = response["experiment"]
        self.run_id = response["runs"][0]
        self.resume = ["experiment", "resume", self.e]

    def show(self):
        return self.cli("experiment", "show", self.e)

    def policy(self, rule, action="inference", target="local-chat"):
        path = self.root / "policy.json"
        path.write_text(json.dumps(dict(schema="policy.set/1", actor="local", action=action,
                                        target=target, rule=rule)))
        return self.cli("governance", "apply", path)

    def intercept_reply(self, service):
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
    if first["schema"] in ("chat.assign/1", "tool.assign/1"):
        sys.stdout.buffer.write(reply)
        sys.stdout.buffer.flush()
        relay()
        Path(sys.argv[1]).write_bytes(child.stdout.readline())
        sys.stdin.buffer.read(1)
    else:
        report = Path(sys.argv[1]).with_suffix(".status")
        if report.exists():
            reply = report.read_bytes() + b"\\n"
        sys.stdout.buffer.write(reply)
        sys.stdout.buffer.flush()
    child.stdin.close()
""")
        self.binding[service]["args"][:0] = ["-I", "-B", str(proxy), str(held)]
        self.binding[service]["dependencies"].append(str(proxy))
        self.profile.write_text(json.dumps(self.binding))
        return held

    def hold_reply(self, cancel, service="inference"):
        held = self.intercept_reply(service)
        self.start()
        args = [*getattr(self, "run_agent", self.resume), "--command-id", "5"*32]
        with subprocess.Popen([*self.cmd, *args], env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as p:
            # Allow for adapter startup and the handshake in the test wait budget.
            timeout = 15
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                if held.exists() and held.stat().st_size:
                    break
                if p.poll() is not None:
                    break
                time.sleep(.02)
            if not held.exists() or not held.stat().st_size:
                status = p.poll()
                if status is None:
                    reason = f"timed out after {timeout}s with client still running"
                    p.kill()
                else:
                    reason = f"client exited early with code {status}"
                _, err = p.communicate(timeout=10)
                self.fail(f"Missing {service} reply before fault injection: {reason}, stderr {err!r}")
            if cancel:
                self.cli("experiment", "cancel", self.e)
            else:
                p.kill()
            p.communicate(timeout=10)
        reply = json.loads(held.read_bytes())
        op = reply.get("observation", reply)["operation"]
        self.cli(*args)
        view = self.show()
        budget = view[service + "_budget"]
        self.assertEqual(budget["committed"] - budget.get("delegated", 0), 1)
        self.assertEqual(budget["available"] + budget["committed"] + budget["consumed"],
                         budget["allocated"])
        return op


class Inference(ServiceFixture):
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
        op = self.show()["inference_calls"][0]["operation"]
        self.cli("experiment", "reconcile", self.e, op, error="inference_evidence_unavailable")
        manual = self.cli("experiment", "charge", self.e, op, "--report-id", "manual",
                          "--unit", "requests", "--amount", "1")
        self.cli("experiment", "settle", self.e, manual["references"]["obligation"],
                 "--evidence", "f"*64)
        self.assertEqual(self.show()["inference_calls"][0]["slot"], "held")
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
        op = self.show()["inference_calls"][0]["operation"]
        self.cli("experiment", "conclude", self.e, "--findings", "No verified usage")
        self.cli("experiment", "reconcile", self.e, op)
        view = self.show()
        self.assertEqual(view["state"], "concluded")
        self.assertEqual(view["findings"], "No verified usage")
        self.assertEqual(view["operations"][0]["state"], "completed")
        self.assertEqual(view["inference_calls"][0]["slot"], "released")
        self.unresolved()
        self.server.result.update(id="next", usage=dict(prompt_tokens=4, completion_tokens=1))
        self.start()
        self.cli(*self.resume)
        self.assertEqual(self.show()["inference_budget"]["consumed"], 1)
        self.assertEqual(len(self.server.requests), 2)

    def test_restart_without_redelivery(self):
        p = self.pending()
        p.kill()
        p.communicate()
        # Keep the response unavailable through recovery. Releasing it at
        # process exit can let the supervisor witness a valid late answer.
        self.cli(*self.resume)
        self.unresolved()
        self.server.release.set()
        self.cli(*self.resume)
        self.unresolved()

    def test_recover_journal_after_lost_reply(self):
        op = self.hold_reply(False)
        self.cli(*self.resume)
        self.assertEqual(self.show()["inference_budget"]["consumed"], 1)
        self.assertEqual(self.show()["inference_calls"][0]["operation"], op)
        self.assertEqual(self.cli("show", self.run_id)["stage"], "agreed")
        self.assertEqual(len(self.server.requests), 1)

    def test_late_answer_after_cancel(self):
        op = self.hold_reply(True)
        view = self.show()
        self.assertEqual(view["state"], "cancelled")
        run = self.cli("show", self.run_id)
        args = ["experiment", "reconcile", self.e, op]
        self.policy("deny", "account", self.e)
        self.cli(*args, error="policy_denied")
        self.policy("allow", "account", self.e)
        self.cli("experiment", "reconcile", "1"*32, op, error="reconciliation_unavailable")
        self.cli("experiment", "reconcile", self.e, "2"*32, error="reconciliation_unavailable")
        raw = self.journal / op / "response"
        body = raw.read_bytes()
        raw.write_bytes(body + b" ")
        self.cli(*args, error="adapter disconnected")
        raw.write_bytes(body)
        self.binding["inference"]["requests"] = 4
        self.profile.write_text(json.dumps(self.binding))
        self.cli(*args, error="installation_changed")
        self.binding["inference"]["requests"] = 1
        self.profile.write_text(json.dumps(self.binding))
        self.unresolved()
        receipt = self.cli(*args, "--command-id", "8"*32)
        self.assertEqual(receipt["references"]["reconciliation"], "resolved")
        self.cli(*args, error="reconciliation_unavailable")
        self.assertEqual(self.cli(*args, "--command-id", "8"*32), receipt)
        new = self.show()
        for key in ("runs", "activities", "state", "tasks", "attempts"):
            self.assertEqual(new[key], view[key])
        self.assertEqual(self.cli("show", self.run_id)["record_sha"], run["record_sha"])
        self.assertEqual(new["assignments"][0]["state"], "closed")
        self.assertEqual(new["operations"][0]["state"], "completed")
        self.assertEqual(new["inference_budget"]["consumed"], 1)
        self.assertEqual(new["inference_budget"]["reported_completion_tokens"], 3)
        self.assertEqual(new["inference_calls"][0]["outcome"], "owner_cancelled")
        self.assertEqual(new["inference_evidence"][0]["source_sha"], hashlib.sha256(body).hexdigest())
        self.assertEqual(new["unresolved_operations"], [])
        self.assertEqual(len(self.server.requests), 1)
        self.cli("integrity")

    def late_report(self):
        self.hold_reply(True)
        call = self.show()["inference_calls"][0]
        report = {k: call[k] for k in ("operation", "offer_sha", "parameters_sha", "model")}
        report.update(schema="chat.effect/1", provider_id="server-123", source_sha="a"*64,
                      terminal="completed", slot_available=False)

        def submit(error=None, **kwargs):
            (self.root / "held.status").write_text(json.dumps(dict(report, **kwargs)))
            return self.cli("experiment", "reconcile", self.e, call["operation"], error=error)
        return submit

    def test_terminal_then_capacity_then_accounting(self):
        submit = self.late_report()
        for key, bad in (("operation", "1"*32), ("offer_sha", "0"*64), ("parameters_sha", "1"*64),
                         ("model", "other"), ("source_sha", "x"), ("terminal", "idle")):
            submit("invalid adapter evidence", **{key: bad})
        submit("invalid adapter evidence", usage=dict(prompt_tokens=1, completion_tokens=80, response_sha="d"*64))
        self.assertEqual(self.show()["inference_evidence"], [])
        submit()
        a = self.show()
        self.assertEqual(a["operations"][0]["state"], "completed")
        self.assertEqual(a["inference_calls"][0]["slot"], "held")
        submit()
        self.assertEqual(self.show()["revision"], a["revision"])
        submit("inference_evidence_conflict", terminal="failed")
        submit("inference_evidence_conflict", provider_id="unrelated")
        self.unresolved()
        submit(slot_available=True, source_sha="b"*64)
        self.assertEqual(self.show()["inference_calls"][0]["slot"], "released")
        self.unresolved()
        submit(source_sha="c"*64, usage=dict(prompt_tokens=11, completion_tokens=3, response_sha="d"*64))
        b = self.show()
        self.assertEqual(len(b["inference_evidence"]), 3)
        self.assertEqual(b["inference_budget"]["consumed"], 1)
        self.assertEqual(b["assignments"][0]["state"], "closed")
        self.assertEqual(len(self.server.requests), 1)

    def test_settlement_does_not_free_capacity(self):
        submit = self.late_report()
        usage = dict(prompt_tokens=11, completion_tokens=3, response_sha="d"*64)
        submit(usage=usage)
        view = self.show()
        self.assertEqual(view["inference_budget"]["committed"], 0)
        self.assertEqual(view["inference_budget"]["consumed"], 1)
        self.assertEqual(view["inference_calls"][0]["slot"], "held")
        self.assertEqual(view["assignments"][0]["state"], "closing")
        submit("inference_evidence_conflict", usage=dict(usage, prompt_tokens=100), slot_available=True)
        old = self.e
        self.start()
        self.cli(*self.resume, error="inference_capacity_unavailable")
        self.e = old
        submit(source_sha="c"*64, slot_available=True)
        self.assertEqual(self.show()["inference_budget"]["consumed"], 1)
        self.assertEqual(self.show()["assignments"][0]["state"], "closed")
        self.assertEqual(len(self.server.requests), 1)

    def test_mandatory_service_guarantees_block_start(self):
        template = json.loads((EX / "definitions.json").read_bytes())
        for i, (layer, name, conditions) in enumerate([
                ("workload", "cancellation", dict(control_channel="connected", max_delay_ms="5000")),
                ("profile", "cancellation", dict(control_channel="disconnected")),
                ("benchmark", "deadline", dict(control_channel="disconnected")),
                ("workload", "consumption", dict(unit="tokens", maximum="64")),
                ("profile", "accounting", dict(result="interrupted")),
                ("benchmark", "duplicate_prevention", dict(failure="lost_response"))]):
            with self.subTest(layer=layer, name=name):
                spec = json.loads((EX / "preview.json").read_bytes())
                if layer == "benchmark":
                    body = dict(kind=layer, workload=spec["source"], defaults={})
                else:
                    body = template[2 if layer == "workload" else 3]["body"].copy()
                cap = dict(operation="generate", scope="request", name=name, conditions=conditions)
                body["requires"] = dict(capabilities=[cap])
                key = "mandatory@" + str(i+1)
                definition = self.root / "required.json"
                definition.write_text(json.dumps(dict(template[2], id=key, body=body)))
                self.cli("catalog", "register", definition)
                spec["profile" if layer == "profile" else "source"] = key
                source = self.root / "required-plan.json"
                source.write_text(json.dumps(spec))
                for command in [("plan",), ("experiment", "start")]:
                    self.cli(*command, source, "--key", EX / "key.json", error="capability_unverified")
                body = json.dumps(dict(command_id=f"{i+1:032x}", request=dict(
                    schema="experiment.start/1", input=spec, key="BLUE", expect=None,
                    work_funding="work", evaluation_funding="eval"))).encode()
                data = subprocess.check_output([*self.cmd, "command", "submit"], env=self.env,
                                               input=len(body).to_bytes(4, "big") + body, timeout=15)
                self.assertEqual(int.from_bytes(data[:4], "big"), len(data)-4)
                self.assertEqual(json.loads(data[4:])["code"], "capability_unverified")
        self.assertEqual(self.cli("experiment", "list")["experiments"], [])
        self.assertEqual(self.server.paths, [])
        self.assertFalse(self.journal.exists())
        self.cli("integrity")

    def test_service_policy_blocks_before_admission(self):
        self.start()
        path = self.root / "policy.json"
        path.write_text(json.dumps(dict(schema="policy.set/1", actor="local", action="inference",
                                        target="local-chat", rule="live_revocation", bound=500)))
        self.cli("governance", "apply", path)
        self.cli(*self.resume, error="live_revocation_unavailable")
        view = self.show()
        for key in ("assignments", "operations", "inference_calls"):
            self.assertEqual(view[key], [])
        self.assertEqual(view["inference_budget"]["available"], 1)
        self.assertEqual(self.server.paths, [])
        self.assertFalse(self.journal.exists())

    def test_verified_prevention_returns_request(self):
        # This pinned fixture accepts activation but never sends a request.
        stub = self.root / "prevent.py"
        proof = self.root / "proof.json"
        stub.write_text("""
import hashlib, json, sys
from pathlib import Path
def digest(b):
    return hashlib.sha256(b).hexdigest()
path = Path(sys.argv[1])
raw = sys.stdin.buffer.readline().rstrip()
offer = json.loads(raw)
if offer["schema"] == "chat.status/1":
    print(path.read_text())
else:
    print(json.dumps(dict(schema="chat.accept/1", offer_sha=digest(raw), challenge="c"*32)), flush=True)
    active = sys.stdin.buffer.readline()
    path.write_text(json.dumps(dict(schema="chat.effect/1", offer_sha=digest(raw),
        operation=offer["operation"], parameters_sha=offer["parameters_sha"], model=offer["model"],
        source_sha=digest(active), terminal="prevented", slot_available=True)))
""")
        self.binding["inference"].update(args=["-I", "-B", str(stub), str(proof)], dependencies=[str(stub)])
        self.profile.write_text(json.dumps(self.binding))
        self.start()
        self.cli(*self.resume)
        op = self.show()["inference_calls"][0]["operation"]
        self.cli("experiment", "retry", self.e, self.run_id, error="retry_unavailable")
        receipt = self.cli("experiment", "reconcile", self.e, op)
        self.assertEqual(receipt["references"]["allocation"], "returned")
        self.assertEqual(self.show()["inference_budget"]["available"], 1)
        self.assertEqual(self.show()["operations"][0]["state"], "cancelled")
        new = self.cli("experiment", "retry", self.e, self.run_id)
        self.assertNotEqual(new["references"]["run"], self.run_id)
        self.assertEqual(self.server.paths, [])
        self.cli("integrity")

    def test_prior_checkpoint_reverified_during_service_wait(self):
        p = self.pending()
        old = self.root / "checkpoints" / ("1".zfill(20) + ".json")
        old.chmod(0o600)
        self.server.release.set()
        _, err = p.communicate(timeout=10)
        self.assertNotEqual(p.returncode, 0)
        self.assertIn(b"outcome_unknown", err)
        self.cli("integrity", error="integrity check failed")
        old.chmod(0o400)
        self.assertEqual(self.show()["inference_budget"]["committed"], 1)
        self.cli(*self.resume)
        self.assertEqual(self.show()["inference_budget"]["consumed"], 1)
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

class RetiredChannel(ServiceFixture):
    def test_retired_adapter_uses_fixed_observer(self):
        observer = ADAPTER.with_name("archive.py")
        inventory = self.root / "inventory.json"
        with tempfile.TemporaryDirectory(dir=self.root) as launch:
            key = Path(launch) / "binding"
            key.write_text("fixture")
            self.binding["inference"]["dependencies"].append(str(key))
            self.binding["observer"] = dict(program=sys.executable,
                args=["-I", "-B", str(observer), str(self.journal), str(inventory)],
                dependencies=[str(observer), str(ADAPTER), str(ADAPTER.with_name("tool.py"))])
            op = self.hold_reply(True)
            files = {p.relative_to(self.journal).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
                     for p in (self.journal / op).iterdir()}
            trace = json.loads((self.journal / op / "trace").read_bytes())
            self.assertEqual(trace["operation"], op)
            phases = {event["phase"]: event for event in trace["events"]}
            self.assertEqual(phases["headers"]["status"], 200)
            self.assertLessEqual(phases["sent"]["elapsed_us"], phases["headers"]["elapsed_us"])
            self.assertIn("receipt_saved", phases)
        self.assertFalse(key.exists())
        args = ("experiment", "reconcile", self.e, op)
        original = self.profile.read_bytes()
        self.binding["observer"]["args"].append("different")
        self.profile.write_text(json.dumps(self.binding))
        self.cli(*args, error="installation_changed")
        self.profile.write_bytes(original)
        inventory.write_text("{}")
        self.cli(*args, error="adapter disconnected")
        self.assertEqual(self.show()["inference_calls"][0]["slot"], "held")
        inventory.write_text(json.dumps(files))
        cmd = [*args, "--command-id", "9"*32]
        self.assertEqual(self.cli(*cmd), self.cli(*cmd))
        self.assertEqual(self.show()["inference_budget"]["consumed"], 1)
        self.assertEqual(self.show()["runs"][0]["state"], "cancelled")
        self.assertEqual(len(self.server.requests), 1)
        self.cli("integrity")


class TransportTiming(unittest.TestCase):
    def test_no_persistence_in_exchange_even_with_slow_storage(self):
        import runpy
        from unittest.mock import patch
        adapter = runpy.run_path(str(ADAPTER))
        env = adapter["handle"].__globals__
        op = "b" * 32
        model = "fixture"
        offer = dict(operation=op, schema="chat.assign/1", max_tokens=64, model=model, parameters_sha="e"*64,
                     exchange=dict(issued=1, expires=31), timeout_ms=5000)
        body = adapter["encode"](dict(model=model, max_tokens=64, temperature=0, stream=False,
                                      messages=[dict(role="user", content="pass")]))
        clock = [0]
        files = {}
        def save(path, data):
            clock[0] += 100_000_000
            self.assertNotIn(path.name, files)
            files[path.name] = data
        def activate(*args):
            args[-1](Path("fixture"))
            return body, "c"*64, b"intent", time.monotonic()+3
        def exchange(*args, trace=None, **kwargs):
            if trace:
                result = dict(data=[dict(id=model)])
            else:
                self.assertIn("dispatch_intent", files)
                trace = args[-1]
                result = dict(model=model, id="reply", usage=dict(prompt_tokens=1,completion_tokens=2),
                              choices=[dict(message=dict(role="assistant", content="ok"),finish_reason="stop")])
            trace("sent")
            clock[0] += 800_000
            trace("headers", 200)
            self.assertNotIn("trace", files)
            return adapter["encode"](result)
        with patch.dict(env, save=save, activate=activate, exchange=exchange, send=lambda value: None), \
             patch.object(time, "monotonic_ns", side_effect=lambda: clock[0]), patch.object(os,"umask"):
            adapter["handle"](adapter["encode"](offer),"127.0.0.1",1,"fixture",model,"fixture")
        self.assertEqual(json.loads(files["finished"])["observation"]["elapsed_us"],800)
        self.assertEqual(json.loads(files["trace"])["events"][-1]["phase"],"receipt_saved")

    def test_exchange_failure_keeps_diagnostics(self):
        import runpy
        from unittest.mock import patch
        adapter = runpy.run_path(str(ADAPTER))
        env = adapter["handle"].__globals__
        op = "d" * 32
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp) / op
            dest.mkdir()
            def fail(*args, trace, **kwargs):
                trace("sent")
                raise TimeoutError
            with patch.dict(env, exchange=fail, activate=lambda *a: a[-1](dest)), patch.object(os,"umask"):
                with self.assertRaises(TimeoutError):
                    adapter["handle"](adapter["encode"](dict(operation=op,schema="chat.assign/1",
                                     exchange=dict(issued=1, expires=31), timeout_ms=5000)),
                                      "127.0.0.1",1,"fixture","model",tmp)
            events = json.loads((dest / "trace").read_bytes())["events"]
            self.assertEqual([e["phase"] for e in events], ["discovery_start", "discovery_sent",
                             "discovery_error", "discovery_retry", "discovery_sent", "discovery_error"])
            self.assertEqual(events[-1]["status"], dict(phase="headers", error="TimeoutError", attempt=2))
            self.assertFalse((dest / "dispatch_intent").exists())

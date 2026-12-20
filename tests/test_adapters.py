"""Service boundaries on a frozen release, with real pipes and a counting origin."""
import json
import os
import runpy
import socket

from test_inference import ADAPTER, Handler, ServiceFixture
from test_runtime import Resident


def frames(home, op):
    raw = (home / "supervisor" / (op + ".log")).read_bytes()
    while raw:
        size = int.from_bytes(raw[:4], "big")
        yield json.loads(raw[4:4+size])
        raw = raw[4+size:]


def idle_exit(root, pin):
    # Never signal a PID from a completed operation. Unix in particular
    # retires the process group before reporting the first reply.
    marker = root / "exit"
    fixture = root / "idle.py"
    fixture.write_text(ADAPTER.read_text().replace(
        "    send(result)", """    send(result)
    def retire():
        while not Path(%r).exists():
            time.sleep(.01)
        os._exit(0)
    threading.Thread(target=retire,daemon=True).start()""" % str(marker)))
    pin["args"][2] = str(fixture)
    pin["dependencies"] = [str(fixture)]

    def retire(pid):
        if os.name == "nt":
            import _winapi
            handle = _winapi.OpenProcess(_winapi.SYNCHRONIZE, False, pid)
            try:
                marker.touch()
                if _winapi.WaitForSingleObject(handle, 5000) != _winapi.WAIT_OBJECT_0:
                    raise AssertionError("idle adapter did not exit")
            finally:
                _winapi.CloseHandle(handle)
    return retire


class Origin(Handler):
    protocol_version = "HTTP/1.1"
    disable_nagle_algorithm = True

    def handle_one_request(self):
        try:
            super().handle_one_request()
        except ConnectionResetError:
            # The supervisor can terminate an adapter with a socket open.
            self.close_connection = True

    def do_GET(self):
        self.server.peers.append((self.connection, self.headers.get("Cache-Control")))
        super().do_GET()

    def do_POST(self):
        self.server.peers.append((self.connection, "post"))
        super().do_POST()

    def end_headers(self):
        if self.command == "GET" and hasattr(self.server, "age"):
            self.send_header("Age", self.server.age)
        super().end_headers()


class Direct(Resident, ServiceFixture):
    def setup_origin(self, *options, count=2):
        self.server.RequestHandlerClass = Origin
        self.server.peers = []
        self.binding["inference"].update(requests=count)
        self.binding["inference"]["args"].extend(options)
        self.profile.write_text(json.dumps(self.binding))
        self.start(count)

    def test_optional_callback(self):
        exchange = runpy.run_path(str(ADAPTER))["exchange"]
        events = []
        args = ("127.0.0.1", self.server.server_port, 1)
        self.assertEqual(exchange(*args), exchange(*args, trace=lambda phase, *_: events.append(phase)))
        self.assertEqual(events, ["connected", "sent", "headers"])
        self.assertFalse(self.server.requests)

    def test_session_http_reuse_then_idle_eof(self):
        retain = os.name == "nt"
        self.setup_origin("--keep-alive", count=3)
        self.cli(*self.resume, "--steps", "8")
        self.assertEqual(len({s for s, _ in self.server.peers}), 1 if retain else 2)
        if retain:
            self.server.peers[-1][0].shutdown(socket.SHUT_RDWR)
        self.cli(*self.resume)
        self.assertEqual(len({s for s, _ in self.server.peers}), 2 if retain else 3)
        self.assertEqual([k for _, k in self.server.peers], ["no-cache", "post"]*3)
        state = self.show()
        self.assertEqual(state["inference_budget"]["consumed"], 3)
        self.assertEqual(state["inference_budget"]["committed"], 0)
        for i, call in enumerate(state["inference_calls"]):
            journal = list(frames(self.home, call["operation"]))
            self.assertEqual(journal[0]["data"]["adapter_session"], "reused" if retain and i else "fresh")
            self.assertEqual(journal[-1]["data"]["adapter_retained"], retain)
            events = json.loads((self.journal / call["operation"] / "trace").read_bytes())["events"]
            self.assertIn("discovery_reused" if retain and i == 1 else "discovery_connected",
                          [e["phase"] for e in events])
        self.cli("integrity")

    def test_reused_command_refuses_changed_model(self):
        self.setup_origin("--keep-alive")
        self.cli(*self.resume, "--steps", "4")
        self.server.model = "different"
        self.cli(*self.resume)
        self.assertEqual(len(self.server.requests), 1)
        self.assertEqual(len(self.server.peers), 3)
        self.assertEqual([c["allocation"] for c in self.show()["inference_calls"]], ["consumed","returned"])

    def test_no_trace_denial_activation_budget_and_replay(self):
        self.setup_origin("--keep-alive", "--no-trace", count=1)
        self.policy("deny")
        self.cli(*self.resume, error="policy_denied")
        self.assertFalse(self.server.paths)
        self.policy("allow")
        args = [*self.resume, "--command-id", "7"*32]
        self.assertEqual(self.cli(*args), self.cli(*args))
        self.assertEqual(self.server.paths, ["/v1/models", "/v1/chat/completions"])
        state = self.show()
        call, = state["inference_calls"]
        self.assertEqual((call["allocation"], call["slot"]), ("consumed", "released"))
        folder = self.journal / call["operation"]
        self.assertEqual({p.name for p in folder.iterdir()},
                         {"assign","models","accepted","dispatch_intent","response","finished"})
        self.assertEqual([f["event"] for f in frames(self.home, call["operation"])],
                         ["received","accepted","dispatch_intent","observed"])
        self.assertEqual(state["inference_budget"]["available"], 0)
        self.assertEqual(self.cli("show", self.run_id)["stage"], "agreed")
        self.cli("integrity")

    def test_no_trace_revocation_in_discovery(self):
        self.setup_origin("--no-trace")
        self.server.accept.clear()
        client = self.background(*self.resume, "--steps", "1")
        self.assertTrue(self.server.discovered.wait(6))
        self.policy("deny")
        self.server.accept.set()
        self.assertEqual(client.wait(10), 0)
        self.assertFalse(self.server.requests)
        self.assertEqual(self.show()["inference_budget"]["committed"], 0)
        self.assertFalse(list(self.journal.glob("*/dispatch_intent")))

    def test_no_trace_deadline_after_dispatch(self):
        self.binding["inference"]["timeout_ms"] = 650
        self.setup_origin("--no-trace", count=1)
        self.server.release.clear()
        self.cli(*self.resume)
        self.assertEqual(len(self.server.requests), 1)
        call, = self.show()["inference_calls"]
        self.assertEqual((call["allocation"], call["slot"]), ("unresolved", "held"))
        self.assertFalse((self.journal / call["operation"] / "trace").exists())
        self.cli("experiment", "reconcile", self.e, call["operation"],
                 error="inference_evidence_unavailable")
        self.assertEqual(self.show()["inference_budget"]["committed"], 1)

    def test_no_trace_late_settlement_after_cancel(self):
        self.binding["inference"]["persistent"] = False
        self.binding["inference"]["args"].append("--no-trace")
        op = self.hold_reply(True)
        self.stop()
        self.serve()
        self.assertFalse((self.journal / op / "trace").exists())
        cmd = ["experiment", "reconcile", self.e, op, "--command-id", "4"*32]
        self.assertEqual(self.cli(*cmd), self.cli(*cmd))
        self.assertEqual(self.show()["inference_budget"]["consumed"], 1)
        self.assertEqual(len(self.server.requests), 1)

    def test_cached_age_blocks_activation(self):
        self.server.age = "1"
        self.setup_origin("--keep-alive", count=1)
        self.cli(*self.resume)
        self.assertEqual(self.server.paths, ["/v1/models"])
        self.assertEqual(self.show()["inference_budget"]["available"], 1)
        self.assertFalse(list(self.journal.glob("*/accepted")))

    def check_dispatch_boundary(self, injection, prevented, trace):
        # Change only the fixture adapter, after genuine activation. Leave
        # the controller's clock, wire bytes and pinned status path intact.
        fixture = self.root / "boundary.py"
        code = ADAPTER.read_text()
        point = '    trace("activated")' if prevented else '    save(root / "dispatch_intent", raw)'
        self.assertEqual(code.count(point), 1)
        fixture.write_text(code.replace(point, point + "\n    " + injection))
        binding = self.binding["inference"]
        binding["dependencies"] = [str(fixture)]
        binding["args"][2] = str(fixture)
        self.setup_origin(*([] if trace else ["--no-trace"]), count=1)
        self.cli(*self.resume)
        before = self.show()
        call, = before["inference_calls"]
        op = call["operation"]
        self.assertEqual((call["allocation"], call["slot"]), ("unresolved", "held"))
        self.assertEqual(before["inference_budget"]["committed"], 1)
        root = self.journal / op
        self.assertTrue((root / "accepted").is_file())
        self.assertEqual((root / "prevented").is_file(), prevented)
        self.assertEqual((root / "dispatch_intent").is_file(), not prevented)
        self.assertFalse((root / "response").exists())
        self.assertFalse((root / "finished").exists())
        self.assertEqual((root / "trace").exists(), trace)
        self.assertEqual(self.server.paths, ["/v1/models"])
        self.stop()
        self.serve()
        command = ["experiment", "reconcile", self.e, op, "--command-id", "9"*32]
        if prevented:
            receipt = self.cli(*command)
            self.assertEqual(receipt["references"]["allocation"], "returned")
            self.assertEqual(receipt, self.cli(*command))
        else:
            self.cli(*command, error="inference_evidence_unavailable")
        state = self.show()
        budget = state["inference_budget"]
        self.assertEqual((budget["available"], budget["committed"], budget["consumed"]),
                         (1, 0, 0) if prevented else (0, 1, 0))
        after, = state["inference_calls"]
        self.assertEqual((after["allocation"], after["slot"]),
                         ("returned", "released") if prevented else ("unresolved", "held"))
        self.assertEqual(self.server.paths, ["/v1/models"])
        self.cli("integrity")

    def test_discovery_expires_during_confirmation(self):
        self.check_dispatch_boundary("fresh_until = time.monotonic()", True, True)

    def test_expired_before_intent(self):
        self.check_dispatch_boundary("deadline = time.monotonic()", True, True)

    def test_disconnect_before_intent_without_trace(self):
        self.check_dispatch_boundary("disconnected.set()", True, False)

    def test_exit_after_intent_without_trace(self):
        self.check_dispatch_boundary("os._exit(73)", False, False)

    def test_lost_idle_adapter_replaced_before_next_offer(self):
        retire = idle_exit(self.root, self.binding["inference"])
        self.setup_origin("--keep-alive")
        self.cli(*self.resume, "--steps", "4")
        first = self.show()["inference_calls"][0]["operation"]
        retire(next(frames(self.home, first))["data"]["adapter_pid"])
        self.cli(*self.resume)
        calls = self.show()["inference_calls"]
        logs = [list(frames(self.home, c["operation"])) for c in calls]
        self.assertEqual(logs[0][-1]["data"]["adapter_retained"], os.name == "nt")
        self.assertEqual(logs[1][0]["data"]["adapter_session"],
                         "idle_lost" if os.name == "nt" else "fresh")
        self.assertEqual(len(self.server.requests), 2)
        self.assertEqual(self.show()["inference_budget"]["consumed"], 2)

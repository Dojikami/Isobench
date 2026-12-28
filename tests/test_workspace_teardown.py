"""A stopped local session cannot settle the disposable instance or a provider call."""
import hashlib
import json
import os
import time
import unittest

import test_delegation
from test_adapters import frames
from test_workspace import FIXTURE, WorkspaceFixture


class Teardown(WorkspaceFixture):
    def watch(self, pid):
        # Take the process handle before the stop to avoid PID reuse.
        if os.name == "nt":
            import _winapi
            handle = _winapi.OpenProcess(_winapi.SYNCHRONIZE, False, pid)
            self.addCleanup(_winapi.CloseHandle, handle)
            return lambda: _winapi.WaitForSingleObject(handle, 0) == _winapi.WAIT_OBJECT_0

        def exited():
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                return True
            return False
        return exited

    def start_blocked(self, phase="workspace"):
        if phase == "tool":
            # Hold an active one-use tool alongside an already used chat
            # transport. Track both jobs independently from the launcher.
            adapter = self.binding["inference"]
            peer = str(FIXTURE.with_name("transport_peer.py"))
            adapter["run_transport"] = True
            adapter["dependencies"].append(peer)
            adapter["args"] = ["-I", "-B", peer, "normal", *adapter["args"][4:]]
            marker = self.root / "tool-ready"
            self.binding["tool"]["args"][-1:] = [
                "-c", "import pathlib,sys,time; pathlib.Path(sys.argv[1]).write_text('ok'); time.sleep(15)",
                str(marker)]
        self.launch("ignore" if phase == "workspace" else "normal")
        if phase == "post":
            self.server.release.clear()
        elif phase == "discovery":
            self.server.accept.clear()
        self.command = [*self.run_agent, "--command-id", "b"*32]
        self.client = self.background(*self.command)
        if phase == "post":
            self.assertTrue(self.server.post.wait(10))
        elif phase == "discovery":
            self.assertTrue(self.server.discovered.wait(10))
        else:
            if phase == "workspace":
                marker = self.directory / "running"
            until = time.monotonic() + 10
            while not marker.exists() or not marker.stat().st_size:
                self.assertLess(time.monotonic(), until)
                time.sleep(.01)
        self.op = self.show()["supervisor_allocation"]["operation"]
        self.witness = self.root / "checkpoints" / "allocations" / (self.op + ".log")
        self.log = self.home / "supervisor" / self.witness.name
        self.prefix = self.log.read_bytes()
        self.pins = self.witness.read_bytes()
        rows = list(frames(self.home, self.op))
        received = rows[0]["data"]
        self.exited = [self.watch(received[k]) for k in ("supervisor_pid", "harness_pid")]
        if phase == "workspace":
            self.exited.append(self.watch(int(marker.read_text())))
        if phase == "post":
            self.assertEqual(rows[-1]["event"], "call_intent")
            self.exited.append(self.watch(rows[-1]["data"]["adapter_pid"]))
        if phase == "tool":
            intents = [row["data"] for row in rows if row["event"] == "call_intent"]
            self.assertEqual([i["adapter_session"] for i in intents], ["transport_opened", "single_use"])
            self.exited.extend(self.watch(i["adapter_pid"]) for i in intents)
        self.assertNotIn(b"!", self.pins)

    def wait_for_stop(self, started, lost=False):
        out, err = self.client.communicate(timeout=5)
        self.assertEqual(self.client.returncode == 0, not lost, err)
        while not all(done() for done in self.exited):
            self.assertLess(time.monotonic() - started, 5)
            time.sleep(.01)
        elapsed = time.monotonic() - started
        self.assertLess(elapsed, 5)
        print(f"MEASURE {self._testMethodName} local_exit_ms {elapsed*1000:.1f}")
        if not lost:
            self.assertEqual(self.cli(*self.command), json.loads(out))

    def fenced(self):
        self.assertEqual(self.log.read_bytes(), self.prefix)
        pins, suffix = self.witness.read_bytes().split(b"!", 1)
        self.assertEqual(pins, self.pins)
        rows = list(frames(self.home, self.op))
        self.assertEqual(len(pins), 64 * len(rows))
        note = json.loads(suffix[64:])
        self.assertTrue(note["stop_sent"])
        self.assertTrue(note["transport_ceased"])
        self.assertGreater(note["elapsed_us"], 0)
        control = rows[2]["data"]["control"]
        for field in ("owner", "revision"):
            self.assertEqual(note[field], control[field])
        self.assertEqual(note["restriction"]["effect"], "admission_closed")
        fields = ("owner", "revision", "elapsed_us", "stop_sent", "transport_ceased", "progress", "restriction")
        binding = ["supervision.teardown/1", self.op, len(rows), pins[-64:].decode(),
                   {k: note[k] for k in fields}]
        seal = hashlib.sha256(json.dumps(binding, separators=(",", ":")).encode()).hexdigest()
        self.assertEqual(suffix[:64], seal.encode())

    def held(self):
        state = self.show()
        self.assertEqual(state["publications"], [])
        self.assertEqual(state["operations"][0]["reconciliation"], "unresolved")
        held = {r["kind"] for r in state["reservations"] if not r["released_by"]}
        self.assertTrue({"method", "guest"} <= held)
        self.assertEqual(state["tool_budget"]["consumed"], 0)
        self.cli("integrity")
        return state

    def test_cancel_blocked_and_retain_witness(self):
        self.start_blocked()
        started = time.monotonic()
        self.cli("experiment", "cancel", self.e)
        self.wait_for_stop(started)
        self.fenced()
        self.assertEqual(self.held()["agent_calls"], [])
        self.assertEqual(self.server.paths, [])
        self.stop()
        self.cmd = self.offline
        # Before acknowledgement the witness still has to match its own seal.
        original = self.witness.read_bytes()
        changed = bytearray(original)
        changed[len(self.pins) + 1] ^= 1
        replay = original + original[len(self.pins):]
        altered = original.replace(b'"initiator":"local"', b'"initiator":"other"')
        self.assertNotEqual(altered, original)
        for bad in (changed, original[:-1], replay, altered):
            self.witness.write_bytes(bad)
            self.cli("integrity", error="Error")
        self.witness.write_bytes(original)
        backup = self.root / "coverage"
        self.assertEqual(self.cli("integrity", "--acknowledge-journals")["count"], 1)
        self.assertEqual(self.cli("integrity", "--journal-backup", backup)["count"], 1)
        self.assertEqual((backup / "allocations" / self.witness.name).read_bytes(), self.witness.read_bytes())
        self.assertEqual((backup / "supervisor" / self.log.name).read_bytes(), self.prefix)
        # Dropping the observation after coverage leaves a valid fenced prefix.
        self.witness.write_bytes(self.pins + b"!")
        self.cli("integrity", error="Error")

    def revoke(self):
        grant = test_delegation.Delegated.grant(self, "inference")
        started = time.monotonic()
        test_delegation.Delegated.apply(self, schema="grant.revoke/1", grant=grant["grant"],
                                        revision=grant["revision"])
        self.server.accept.set()
        self.wait_for_stop(started)
        self.fenced()
        self.assertEqual(self.held()["assignments"][0]["reason"], "authority_lost")

    def test_revoke_blocked(self):
        self.start_blocked()
        self.revoke()
        self.assertEqual(self.server.paths, [])

    def test_revocation_prevents_activation_after_discovery(self):
        self.start_blocked("discovery")
        self.revoke()
        self.assertEqual(self.server.paths, ["/v1/models"])
        call, = self.show()["inference_calls"]
        self.assertEqual(call["allocation"], "returned")

    def test_controller_loss(self):
        # A launcher writing exit timing after the old 500 ms EOF fallback.
        marker = self.root / "launcher-exited"
        self.binding["workload"]["args"][2:2] = [
            "-c", """import pathlib,runpy,sys,time
marker = pathlib.Path(sys.argv[1])
sys.argv = sys.argv[2:]
try:
    runpy.run_path(sys.argv[0], run_name="__main__")
finally:
    time.sleep(.55)
    marker.touch()
""", str(marker)]
        self.start_blocked()
        started = time.monotonic()
        self.controller.kill()
        self.controller.wait(5)
        self.wait_for_stop(started, lost=True)
        self.assertTrue(marker.exists())
        self.serve()
        self.cli(*self.resume)
        self.assertEqual(self.held()["agent_calls"], [])
        self.assertEqual(self.server.paths, [])
        rows = list(frames(self.home, self.op))
        self.assertEqual([r["event"] for r in rows[:3]], ["received", "accepted", "dispatch_intent"])
        self.assertEqual([r["event"] for r in rows[3:]], ["finished"])
        self.assertFalse(rows[-1]["data"]["local_ceased"])
        self.assertTrue(rows[-1]["data"]["transport_ceased"])

    @unittest.skipUnless(os.name == "nt", "Windows job containment")
    def test_cancel_active_tool_and_cached_chat(self):
        self.start_blocked("tool")
        started = time.monotonic()
        self.cli("experiment", "cancel", self.e)
        self.wait_for_stop(started)
        self.fenced()
        state = self.held()
        self.assertEqual(state["inference_budget"]["consumed"], 1)
        self.assertEqual(state["tool_budget"]["committed"], 1)
        self.assertEqual(self.server.paths, ["/v1/models", "/v1/chat/completions"])

    def test_cancel_during_post_never_delivers_late_reply(self):
        self.start_blocked("post")
        started = time.monotonic()
        self.cli("experiment", "cancel", self.e)
        self.wait_for_stop(started)
        self.fenced()
        self.server.release.set()
        self.stop()
        self.serve()
        state = self.held()
        self.assertEqual(state["inference_budget"]["committed"], 1)
        call, = state["inference_calls"]
        self.assertEqual((call["slot"], call["allocation"]), ("held", "unresolved"))
        self.assertEqual(len(state["agent_calls"]), 1)
        self.assertEqual(self.server.paths, ["/v1/models", "/v1/chat/completions"])
        self.assertEqual(self.log.read_bytes(), self.prefix)

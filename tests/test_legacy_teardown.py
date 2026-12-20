"""Exercise terminal observations on the installed supervisor and owned fixtures."""
import json
import time
from test_adapters import frames
from test_agent import AgentFixture
from test_inference import ServiceFixture
from test_runtime import Resident


class Terminal(Resident):
    def fault(self, lost):
        direct = self.method == "chat.1"
        self.server.release.clear()
        self.start()
        command = [*(self.resume if direct else self.run_agent), "--command-id", "1"*32]
        pending = self.background(*command)
        self.assertTrue(self.server.post.wait(10))
        state = self.show()
        op = state["operations"][0]["id"]
        if lost:
            self.controller.kill()
            self.controller.wait(5)
        else:
            self.cli("experiment", "cancel", self.e)
        out, err = pending.communicate(timeout=6)
        if not lost:
            self.assertEqual(pending.returncode, 0, err)
            self.assertEqual(self.cli(*command), json.loads(out))
        witness = self.root / "checkpoints" / "allocations" / (op+".log")
        end = time.monotonic()+4
        while True:
            records = list(frames(self.home, op))
            last = records[-1]
            if direct and last["event"] == "stop":
                self.assertEqual(last["data"], dict(cessation="unconfirmed", local_ceased=True))
                break
            if not direct and lost and last["event"] == "finished":
                self.assertTrue(last["data"]["local_ceased"])
                self.assertEqual(last["data"]["diagnostic"]["phase"], "service_reply")
                break
            if not direct and not lost and len(witness.read_bytes().partition(b"!")[2]) > 64:
                note = json.loads(witness.read_bytes().partition(b"!")[2][64:])
                self.assertIsNone(note["stop_sent"])
                self.assertTrue(note["transport_ceased"])
                break
            self.assertLess(time.monotonic(), end, last["event"])
            time.sleep(.01)
        self.server.release.set()
        if not lost:
            self.stop()
        self.serve()
        if lost:
            self.cli(*self.resume)
        self.cli(*command)
        state = self.show()
        self.assertEqual(len(self.server.requests), 1)
        self.assertEqual(state["inference_budget"]["committed"], 1)
        self.assertEqual(state["inference_budget"]["consumed"], 0)
        self.assertTrue(any(row["reconciliation"] == "unresolved" for row in state["operations"]))
        self.cli("integrity")

    def test_cancel_active(self):
        self.fault(False)

    def test_controller_eof(self):
        self.fault(True)


class Direct(Terminal, ServiceFixture):
    def test_one_use_reply(self):
        self.binding["inference"]["persistent"] = False
        self.profile.write_text(json.dumps(self.binding))
        self.start()
        self.cli(*self.resume)
        state = self.show()
        self.assertEqual(state["inference_budget"]["consumed"], 1)
        op = state["inference_calls"][0]["operation"]
        observed = list(frames(self.home, op))[-1]
        self.assertEqual(observed["event"], "observed")
        self.assertTrue(observed["data"]["local_ceased"])
        self.assertFalse(observed["data"]["adapter_retained"])


class Wasm(Terminal, AgentFixture):
    pass

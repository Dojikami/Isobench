"""Windows job boundary and per-invocation authorization on reused pipes."""
import json
import os
import sys
import unittest

from test_workspace import FIXTURE, WorkspaceFixture, frames
from test_agent import AgentFixture


class TransportScope(AgentFixture):
    def test_ordinary_agent_cannot_open_run_transport(self):
        for service in ("inference", "tool"):
            binding = dict(self.binding[service], run_transport=True)
            self.profile.write_text(json.dumps(dict(self.binding, **{service: binding})))
            self.cli("plan", self.example / "preview.json", "--key", self.example / "key.json",
                     error="run transport requires")
        self.assertFalse(self.server.paths)


@unittest.skipUnless(sys.platform.startswith("linux"), "Linux platform restriction")
class LinuxWorkspaceTransport(WorkspaceFixture):
    def test_disposable_session_rejects_windows_only_transport_before_launch(self):
        markers = {service: self.root / f"{service}-launched" for service in ("tool", "inference")}
        for service, marker in markers.items():
            args = self.binding[service]["args"]
            args[3] = f"from pathlib import Path; Path({str(marker)!r}).touch(); " + args[3]

        self.launch()
        error = "run transport requires a Windows-supervised disposable session"
        for service in markers:
            with self.subTest(service=service):
                adapter = dict(self.binding[service], run_transport=True)
                self.profile.write_text(json.dumps(dict(self.binding, **{service: adapter})))
                self.cli("plan", self.input, "--key", self.example / "key.json", error=error)
                self.cli(*self.run_agent, error=error)
                self.assertFalse(self.directory.parent.exists())
                self.assertFalse(any(marker.exists() for marker in markers.values()))
                self.assertEqual(self.show()["operations"], [])
                self.assertEqual(self.server.paths, [])

        # Confirm that the same bound session launches when transport is disabled.
        self.profile.write_text(json.dumps(self.binding))
        self.cli(*self.run_agent)
        self.assertTrue(all(marker.exists() for marker in markers.values()))
        self.assertEqual((self.directory / "report.txt").read_bytes(), b"latest=51\n")


@unittest.skipUnless(os.name == "nt", "Windows job containment")
class WorkspaceTransport(WorkspaceFixture):
    def test_transport_selection_is_pinned(self):
        self.launch()
        for service in ("tool", "inference"):
            self.binding[service]["run_transport"] = True
            self.bind(self.run_id, "1"*64)
            self.cli(*self.run_agent, error="installation_changed")
            del self.binding[service]["run_transport"]
        self.assertFalse(self.show()["operations"])
        self.assertFalse(self.server.paths)

    def test_persistent_worker_forbidden_on_transport(self):
        for service in ("tool", "inference"):
            binding = dict(self.binding[service], run_transport=True, persistent=True)
            self.profile.write_text(json.dumps(dict(self.binding, **{service: binding})))
            self.cli("plan", self.example / "preview.json", "--key", self.example / "key.json",
                     error="fresh adapters")
        self.assertFalse(self.server.paths)

    def begin(self, fault="normal"):
        adapter = self.binding["inference"]
        peer = str(FIXTURE.with_name("transport_peer.py"))
        adapter["run_transport"] = True
        adapter["dependencies"].append(peer)
        adapter["args"] = ["-I", "-B", peer, fault, *adapter["args"][4:]]
        self.launch("repeat")

    def exercise(self, fault="normal"):
        self.begin(fault)
        self.cli(*self.run_agent)
        state = self.show()
        op = state["operations"][0]
        self.assertEqual(op["reconciliation"], "unresolved")
        self.cli("integrity")
        return state, list(frames(self.home, op["id"]))

    def test_reuse_per_call_discovery_and_activation(self):
        state, journal = self.exercise()
        self.assertEqual(self.server.paths, ["/v1/models", "/v1/chat/completions"] * 2)
        intents = [f["data"] for f in journal if f["event"] == "call_intent"]
        self.assertEqual([i["adapter_session"] for i in intents],
                         ["transport_opened", "transport_reused", "single_use"])
        self.assertEqual(intents[0]["adapter_pid"], intents[1]["adapter_pid"])
        self.assertNotEqual(intents[0]["challenge"], intents[1]["challenge"])
        calls = [f["data"] for f in journal if f["event"] == "call_observed"]
        self.assertEqual([c.get("worker_pid") for c in calls], [10, 11, None])
        self.assertFalse(any(c["adapter_retained"] for c in calls))
        self.assertEqual(state["inference_budget"]["consumed"], 2)
        self.assertEqual(state["tool_budget"]["consumed"], 1)
        self.assertEqual((self.directory / "report.txt").read_bytes(), b"latest=51\n")

    def refused(self, fault, posts):
        state, journal = self.exercise(fault)
        self.assertEqual(journal[-1]["event"], "finished")
        self.assertTrue(journal[-1]["data"]["transport_ceased"])
        self.assertTrue(any(r["kind"] == "guest" and not r["released_by"] for r in state["reservations"]))
        self.assertEqual(len(self.server.requests), posts)
        self.assertFalse(state["publications"])
        self.assertEqual(state["tool_budget"]["consumed"], 0)
        self.assertEqual(state["inference_budget"]["committed"], int(fault in ("mismatch", "loss")))

    def test_wrong_binding(self):
        self.refused("binding", 0)

    def test_wrong_close(self):
        self.refused("mismatch", 1)

    def test_loss_after_reply(self):
        self.refused("loss", 1)

    def test_stale_reply_on_second_offer(self):
        self.refused("stale", 1)

    def test_cancel_during_post(self):
        self.begin()
        self.server.release.clear()
        proc = self.background(*self.run_agent)
        try:
            self.assertTrue(self.server.post.wait(10))
            self.cli("experiment", "cancel", self.e)
        finally:
            self.server.release.set()
        self.assertEqual(proc.wait(10), 0)
        self.assertEqual(len(self.server.requests), 1)
        self.assertEqual(self.show()["inference_budget"]["committed"], 1)
        self.cli("integrity")

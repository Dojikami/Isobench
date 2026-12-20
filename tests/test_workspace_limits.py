"""Session policy limits against a runtime which knows none of their values."""
import hashlib
import json
import runpy
import unittest

from test_adapters import frames
from test_admission import Reviewed, limit, priced
from test_workspace import BROKER, WorkspaceFixture


class Broker(unittest.TestCase):
    def test_binding_order_omission_and_strict_controls(self):
        broker = runpy.run_path(str(BROKER))
        session = dict(schema="agent.session/1", runtime="fixture", image_sha="a"*64,
                       context_bytes=32768)
        for extra in ({}, dict(turn_ms=30000),
                      dict(workspace_bytes=15, max_calls=2, duration_ms=300000,
                           turn_ms=90000, inference_format="native")):
            original = dict(session, **extra)
            received = dict(reversed(list(original.items())))
            self.assertEqual(broker["encode"](broker["binding"](received)),
                             json.dumps(original, separators=(",", ":")).encode())
        for invalid in (dict(unknown=1), dict(max_calls=True), dict(duration_ms=None),
                        dict(turn_ms=20, duration_ms=19), dict(inference_format="other")):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                broker["binding"](dict(session, **invalid))


class SessionReservations(Reviewed, WorkspaceFixture):
    def test_each_unit_is_bounded_by_session_and_lower_policy(self):
        self.binding["session"]["max_calls"] = 2
        self.binding["admission"] = priced(calls=limit(6, 6, 1))
        self.launch()
        self.cli(*self.run_agent)
        state = self.show()
        self.check_balances(state)
        self.assertEqual([c["action"] for c in state["agent_calls"]], ["inference", "tool"])
        parent = state["operations"][0]
        allocated = {b["unit"]: b["original"] for b in state["balances"]
                     if b["scope"] == parent["assignment"]}
        # Each request can cost up to 1,723 microdollars under the fixture tariff.
        expected = dict(requests=2, calls=1, tokens=1536, service_ms=10000, usd_micros=3446)
        self.assertEqual(allocated, dict(expected, admissions=1))
        plan = next(frames(self.home, parent["id"]))["data"]["allocation"]
        self.assertEqual(plan["share"], expected)


class Limits(WorkspaceFixture):
    def test_plan_rejects_unsupported_limits(self):
        def refused(limits, message):
            binding = dict(self.binding, session=dict(self.binding["session"], **limits))
            self.profile.write_text(json.dumps(binding))
            self.cli("plan", self.example / "preview.json", "--key", self.example / "key.json",
                     error=message)

        for key, maximum in (("workspace_bytes", 32768), ("max_calls", 64),
                             ("duration_ms", 300000), ("turn_ms", 300000)):
            for bad in (0, maximum + 1):
                with self.subTest(key=key, value=bad):
                    refused({key: bad}, "invalid runtime binding")
        refused(dict(turn_ms=201, duration_ms=200), "invalid runtime binding")
        refused(dict(workspace_bytes=14), "workspace seed exceeds limit")
        self.assertEqual(self.server.paths, [])

    def test_last_call_can_finish(self):
        limits = dict(workspace_bytes=15, max_calls=2, duration_ms=30000, turn_ms=20000)
        session = self.binding["session"]
        canonical = json.dumps(dict(session, **limits), separators=(",", ":")).encode()
        session.update(reversed(list(limits.items())))
        self.launch()
        self.cli(*self.run_agent)
        self.cli(*self.resume, "--steps", "3")
        self.assertEqual(self.cli("show", self.run_id)["assessment"], [["edit", "pass"]])
        folder = self.root / "export"
        self.cli("export", self.run_id, folder, "--include-protected")
        record = json.loads((folder / "record.json").read_bytes())
        self.assertEqual(record["definition"]["pins"]["session_sha"], hashlib.sha256(canonical).hexdigest())
        self.assertEqual(len(self.show()["agent_calls"]), 2)

    def rejected(self, count):
        state = self.show()
        self.assertEqual(len(state["agent_calls"]), count)
        self.assertEqual(state["operations"][0]["reconciliation"], "unresolved")
        self.assertEqual(state["publications"], [])
        self.cli("integrity")
        return state

    def test_combined_ceiling_prevents_second_service(self):
        self.binding["session"]["max_calls"] = 1
        self.launch()
        self.cli(*self.run_agent)
        state = self.rejected(1)
        self.assertEqual(self.cli("show", self.run_id)["failure"]["reason"], "budget_exhausted")
        self.assertEqual(state["inference_budget"]["consumed"], 1)
        self.assertEqual(state["tool_budget"]["consumed"], 0)
        plan = next(frames(self.home, state["operations"][0]["id"]))["data"]["allocation"]
        self.assertEqual(plan["share"], dict(requests=1, calls=1))
        self.assertEqual(len(list(self.journal.iterdir())), 1)

    def test_oversized_edit_retains_charges(self):
        self.actions = ["SELECT 12345678"]
        self.binding["session"]["workspace_bytes"] = 15
        self.launch()
        self.cli(*self.run_agent)
        state = self.rejected(2)
        self.assertEqual((self.directory / "report.txt").read_bytes(), b"latest=12345678\n")
        self.assertEqual(state["inference_budget"]["consumed"], 1)
        self.assertEqual(state["tool_budget"]["consumed"], 1)

    def test_blocked_runtime_hits_turn_deadline(self):
        self.binding["session"].update(duration_ms=30000, turn_ms=700)
        self.launch("ignore")
        self.cli(*self.run_agent)
        state = self.rejected(0)
        self.assertEqual(self.cli("show", self.run_id)["failure"]["reason"], "deadline")
        self.assertFalse(self.server.paths)
        last = list(frames(self.home, state["operations"][0]["id"]))[-1]
        self.assertEqual(last["data"]["diagnostic"]["phase"], "workload")
        self.assertLess(last["data"]["elapsed_us"], 10000000)

    def test_duration_caps_inflight_service_and_preserves_hold(self):
        self.binding["session"]["duration_ms"] = 3500
        self.binding["inference"]["timeout_ms"] = 12000
        self.launch()
        self.server.release.clear()
        try:
            self.cli(*self.run_agent)
        finally:
            self.server.release.set()
        state = self.rejected(1)
        self.assertEqual(len(self.server.requests), 1)
        self.assertEqual(state["inference_budget"]["committed"], 1)
        self.assertEqual(state["tool_budget"]["consumed"], 0)
        journal = list(frames(self.home, state["operations"][0]["id"]))
        intent, = [item["data"] for item in journal if item["event"] == "call_intent"]
        self.assertTrue(0 < intent["valid_ms"] < 3500)

"""Synthetic disposable inventory on the resident controller."""
import copy
import json
import threading
import time

import test_recovery
import test_replay
from test_admission import Reviewed
from test_adapters import frames
from test_workspace import WorkspaceFixture
from test_workspace_retirement import Custody


class SharedGuests(Reviewed, WorkspaceFixture):
    def setUp(self):
        super().setUp()
        self.binding["admission"] = dict(
            location="fixture",
            guest=dict(physical="vm-host-a", positions=2, sharing="disposable-v1"),
            inference=dict(positions=2, sharing="pair-v1"),
            tool=dict(positions=2, sharing="pair-v1"),
        )

    def bind(self, run, key, position=1):
        self.binding["instance"] = dict(run=run, instance_sha=key, position=position)
        self.profile.write_text(json.dumps(self.binding))


class GuestCapacity(Custody, SharedGuests):
    def start(self, repetitions=1):
        if not hasattr(self, "run_agent"):
            # Outlast a supervisor lease while a different execution is live.
            self.binding["observer"]["args"][2:2] = [
                "-c", "import pathlib,runpy,sys,time; "
                "(pathlib.Path(sys.argv[-2])/'observing').touch(); "
                "time.sleep(1.7); sys.argv=sys.argv[1:]; "
                "runpy.run_path(sys.argv[0],run_name='__main__')"
            ]
            self.binding["inference"]["timeout_ms"] = 20000
        super().start(repetitions)

    def assignment(self):
        return self.e, self.run_id, self.resume, self.run_agent, copy.deepcopy(self.binding)

    def select(self, assignment, position, instance):
        self.e, self.run_id, self.resume, self.run_agent, self.binding = assignment
        self.bind(self.run_id, instance, position)

    def pending(self, error="guest_capacity_unavailable"):
        self.cli(*self.run_agent, error=error)
        state = self.show()
        self.assertEqual(state["runs"][0]["state"], "pending")
        for table in ("operations", "assignments", "admissions", "reservations", "charges"):
            self.assertFalse(state[table])

    def check_holds(self, position, instance, service=None):
        view = self.show()
        reservations = {r["kind"]: r for r in view["reservations"] if not r["released_by"]}
        guest = reservations["guest"]
        self.assertEqual((guest["position"], guest["physical"]), (position, "vm-host-a"))
        op = guest["operation"]
        admission, = [a for a in view["admissions"] if a["operation"] == op]
        self.assertEqual(admission["instance_sha"], instance)
        first = next(iter(frames(self.home, op)))
        observed = first["data"]["allocation"]
        self.assertEqual((observed["guest_position"], observed["instance_sha"]), (position, instance))
        if service is not None:
            for kind in ("inference", "tool"):
                self.assertEqual(reservations[kind]["position"], service)
        return guest

    def test_service_and_guest_occupancy_and_independent_reclamation(self):
        # Two distinct sessions share exact service bindings. Occupy physical
        # position two first so it cannot be confused with service position one.
        first = self.assignment()
        self.start()
        third = self.assignment()
        self.binding["session"]["context_bytes"] -= 1
        self.start()
        second = self.assignment()
        gate = threading.Event()
        # The fixture must not open the gate before the client's own deadline.
        self.server.reply_wait_seconds = 1 + self.binding["inference"]["timeout_ms"] / 1000
        self.server.gates = {1: gate}
        self.addCleanup(gate.set)
        self.select(second, 2, "2"*64)
        client = self.background(*self.run_agent)
        self.assertTrue(self.server.post.wait(8))
        held = self.check_holds(2, "2"*64, service=1)
        self.select(first, 2, "2"+"3"*63)
        self.pending()
        self.execute(self.run_id, "1"*64)
        self.check_holds(1, "1"*64)
        self.assertEqual(
            {r["position"] for r in self.before["reservations"] if r["kind"] in ("inference", "tool")},
            {2},
        )
        self.preserve()
        self.select(third, 1, "1"+"4"*63)
        self.pending()
        self.select(first, 1, "1"*64)
        self.release(busy=True)
        self.select(second, 2, "2"*64)
        self.assertEqual(held, self.check_holds(2, "2"*64, service=1))
        self.assertIsNone(client.poll())
        self.select(third, 1, "1"*64)
        self.pending("environment_instance_used")
        self.select(third, 1, "1"+"4"*63)
        self.cli(*self.run_agent)
        self.check_holds(1, "1"+"4"*63)
        self.assertIsNone(client.poll())
        gate.set()
        _, err = client.communicate(timeout=10)
        self.assertEqual(client.returncode, 0, err)
        self.select(second, 2, "2"*64)
        self.assertEqual(self.show()["operations"][0]["state"], "completed")
        self.assertEqual(self.show()["tool_budget"]["consumed"], 1)
        self.assertEqual(len(self.server.requests), 3)
        self.cli("integrity")

    def test_recheck_permission_after_observer_wait(self):
        self.execute(self.run_id, "1"*64)
        self.preserve()
        self.source.write_text(json.dumps(dict(self.fact, retirement=self.proof)))
        first = self.assignment()
        self.start()
        self.bind(self.run_id, "2"*64, 2)
        self.server.release.clear()
        self.server.post.clear()
        peer = self.background(*self.run_agent)
        self.assertTrue(self.server.post.wait(8))
        self.select(first, 1, "1"*64)
        pending = self.background(*self.reconcile)
        until = time.monotonic() + 5
        while not (self.control / "observing").exists():
            self.assertLess(time.monotonic(), until)
            time.sleep(.02)
        self.cli(*self.reconcile, error="controller_busy")
        self.policy("deny", "account", self.e)
        _, err = pending.communicate(timeout=8)
        self.assertNotEqual(pending.returncode, 0)
        self.assertIn(b"policy_denied", err)
        self.assertEqual(self.before["reservations"], self.show()["reservations"])
        self.assertIsNone(peer.poll())
        self.server.release.set()
        self.assertEqual(peer.wait(8), 0)
        self.cli("integrity")

    def test_conflicting_configuration_and_recovered_holds(self):
        self.execute(self.run_id, "1"*64)
        original = self.assignment()
        held = self.check_holds(1, "1"*64)
        self.stop()
        self.cmd = self.offline
        backup = test_recovery.backup(self.cli, self.root / "backup")
        test_replay.lose_database(self.home, "published", "supervisor", "records")
        self.assertFalse(self.cli(*test_recovery.review(self.cli, backup))["dispatch"])
        self.assertEqual(held, self.check_holds(1, "1"*64))
        self.cmd = self.offline.copy()
        self.cmd.insert(1, "--connect")
        self.serve()
        for change in (dict(physical="renamed"), dict(positions=1), dict(sharing="other")):
            self.binding = copy.deepcopy(original[-1])
            self.binding["admission"]["guest"].update(change)
            self.start()
            position = change.get("positions", 2)
            self.bind(self.run_id, str(position)+"a"*63, position)
            self.pending()
        self.select(original, 1, "1"*64)
        self.assertEqual(held, self.check_holds(1, "1"*64))
        self.assertEqual(len(self.server.requests), 1)
        self.cli("integrity")

    def test_one_guest_and_invalid_placements(self):
        self.binding["admission"]["guest"]["positions"] = 1
        self.start()
        for position in (None, 0, 2):
            self.bind(self.run_id, "1"*64, position)
            self.pending("environment_instance_mismatch")
        self.execute(self.run_id, "1"*64)
        self.start()
        self.bind(self.run_id, "1"+"a"*63)
        self.pending()
        self.assertEqual(len(self.server.requests), 1)

    def test_launcher_mismatch_prevents_activation_but_keeps_hold(self):
        self.bind(self.run_id, "2"*64, 1)
        self.cli(*self.run_agent)
        view = self.show()
        self.assertFalse(self.server.paths)
        self.assertFalse(view["agent_calls"])
        self.assertEqual(view["operations"][0]["reconciliation"], "unresolved")
        guest, = [r for r in view["reservations"] if r["kind"] == "guest"]
        self.assertIsNone(guest["released_by"])
        self.cli("integrity")

    def test_guest_requires_exact_qualified_control(self):
        self.binding["reviews"] = [
            r for r in self.binding["reviews"] if r["review"]["capability"]["scope"] != "guest"
        ]
        self.assertIn("capability_unverified", self.plan_error())
        for change in (dict(physical="local-chat"), dict(positions=9), dict(positions=0), dict(sharing="")):
            with self.subTest(change=change):
                self.binding["admission"]["guest"] = dict(
                    physical="vm-host-a", positions=2, sharing="same") | change
                self.assertIn("invalid guest capacity", self.plan_error())

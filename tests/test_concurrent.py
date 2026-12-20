"""Controlled contention on the resident writer with real supervised exchanges."""
import json
import os
import signal
import threading
import time

from test_admission import Reviewed, balance, limit, priced
from test_agent import AgentFixture
from test_inference import ServiceFixture
from test_runtime import Resident


class Contention(Reviewed, Resident):
    def pool(self, positions=2, **limits):
        self.binding["admission"] = policy = priced(**limits)
        for name in ("inference", "tool"):
            if name in self.binding:
                policy[name] = dict(positions=positions, sharing="reviewed")
        self.server.gates = {i: threading.Event() for i in (1, 2)}
        for event in self.server.gates.values():
            self.addCleanup(event.set)

    def launch(self, number, *extra):
        client = self.background(*getattr(self, "run_agent", [*self.resume, "--steps", "1"]), *extra)
        until = time.monotonic() + 6
        while len(self.server.requests) < number:
            if client.poll() is not None:
                self.fail(client.communicate())
            self.assertLess(time.monotonic(), until)
            time.sleep(0.01)
        return client

    def done(self, client):
        out, err = client.communicate(timeout=6)
        self.assertEqual(client.returncode, 0, err)
        return json.loads(out)


class Recovery(AgentFixture):
    def test_acknowledgements_require_distinct_confirmed_prefix_and_coverage(self):
        self.start()
        self.cli(*self.run_agent)
        initial = self.show()
        op = initial["operations"][0]["id"]
        dest = self.root / "coverage"
        self.cli("integrity", "--journal-backup", dest, error="process journals before backup")
        self.assertFalse(dest.exists())
        self.assertEqual(self.cli("integrity", "--acknowledge-journals")["count"], 1)
        processed = self.show()["supervisor_checkpoints"][0]
        self.assertEqual(processed["processed"]["prefix"]["head"], processed["head"])
        self.assertIsNone(processed["recoverable"])
        self.assertEqual(self.cli("integrity", "--acknowledge-journals")["count"], 0)
        self.cli("integrity", "--journal-backup", self.home / "invalid", error="copy_destination_denied")
        self.assertIsNone(self.show()["supervisor_checkpoints"][0]["recoverable"])
        self.assertEqual(self.cli("integrity", "--journal-backup", dest)["count"], 1)
        after = self.show()
        final = after["supervisor_checkpoints"][0]
        self.assertEqual(final["recoverable"]["prefix"], processed["processed"]["prefix"])
        self.assertTrue(final["recoverable"]["coverage"])
        for base, source in [("supervisor", self.home), ("allocations", self.root / "checkpoints")]:
            self.assertEqual(
                (dest / base / (op + ".log")).read_bytes(), (source / base / (op + ".log")).read_bytes()
            )
        for field in ("operations", "charges", "assignments", "runs", "balances"):
            self.assertEqual(initial[field], after[field])
        self.cli("integrity")


class Shared(Contention, ServiceFixture):
    def setUp(self):
        super().setUp()
        self.binding["inference"]["requests"] = 4
        result = self.server.result
        self.server.result = lambda n: dict(result, id=f"service-{n}")

    def test_shared_execution_and_independent_completion(self):
        self.pool(
            tokens=limit(192, 64, 64), service_ms=limit(15000, 5000, 5000), usd_micros=limit(735, 245, 245)
        )
        self.start(3)
        first = self.launch(1)
        second = self.launch(2)
        self.cli(*self.resume, error="inference_capacity_unavailable")
        view = self.show()
        self.assertEqual([r["state"] for r in view["runs"]], ["running", "running", "pending"])
        self.assertEqual([r["position"] for r in view["reservations"] if r["kind"] == "inference"], [1, 2])
        self.assertEqual(balance(view, "tokens")["committed"], 128)
        self.assertEqual(balance(view, "usd_micros")["committed"], 490)
        self.assertEqual({a["state"] for a in view["assignments"]}, {"active"})
        self.server.gates[1].set()
        self.done(first)
        self.assertIsNone(second.poll())
        self.assertEqual(balance(self.show(), "tokens")["consumed"], 3)
        self.server.gates[2].set()
        self.done(second)
        self.cli(*self.resume)
        final = self.show()
        self.check_balances(final)
        self.assertEqual(balance(final, "usd_micros")["consumed"], 72)
        self.assertEqual(balance(final, "tokens")["consumed"], 9)
        self.assertEqual(len(self.server.requests), 3)
        self.cli("integrity")

    def test_capacity_then_budget_refusal_during_shared_execution(self):
        # Keep the peer active while other calls finish and the writer verifies
        # their records. Dedicated deadline tests cover short service windows.
        self.binding["inference"].update(requests=3, timeout_ms=15000)
        self.server.reply_wait_seconds = 20
        self.pool(tokens=limit(256, 64, 64), service_ms=limit(60000, 15000, 15000),
                  usd_micros=limit(980, 245, 245))
        self.start(4)
        first = self.launch(1)
        second = self.launch(2)

        def refuse(reason):
            before = self.show()
            self.cli(*self.resume, "--steps", "1", error=reason)
            after = self.show()
            for key in ("runs", "admissions", "assignments", "operations", "reservations",
                        "charges", "balances", "inference_calls"):
                self.assertEqual(after[key], before[key], key)

        refuse("inference_capacity_unavailable")
        self.assertEqual(len(self.server.requests), 2)
        self.server.gates[1].set()
        self.done(first)
        self.cli(*self.resume, "--steps", "3")
        self.cli(*self.resume, "--steps", "1")
        self.cli(*self.resume, "--steps", "3")
        view = self.show()
        positions = [r for r in view["reservations"] if r["kind"] == "inference"]
        self.assertEqual([r["position"] for r in positions], [1, 2, 1])
        self.assertEqual([r["released_by"] is None for r in positions], [False, True, False])
        self.assertEqual(balance(view, "requests")["consumed"], 2)
        self.assertEqual(balance(view, "requests")["committed"], 1)
        self.assertIsNone(second.poll())
        refuse("inference_budget_exhausted")
        self.server.gates[2].set()
        self.done(second)
        self.cli(*self.resume, "--steps", "3")
        self.stop()
        self.serve()
        refuse("inference_budget_exhausted")
        final = self.show()
        self.check_balances(final)
        self.assertEqual(balance(final, "requests")["consumed"], 3)
        self.assertTrue(all(r["released_by"] for r in final["reservations"]))
        self.assertEqual(final["runs"][3]["state"], "pending")
        self.assertEqual(len(self.server.requests), 3)
        self.cli("integrity")

    def test_one_supervisor_lost_while_peer_finishes(self):
        self.pool(
            tokens=limit(192, 64, 64), service_ms=limit(15000, 5000, 5000), usd_micros=limit(735, 245, 245)
        )
        self.start(3)
        cmd = ["--command-id", "b" * 32]
        first = self.launch(1, *cmd)
        second = self.launch(2)
        replay = self.cli(*self.resume, "--steps", "1", *cmd)
        view = self.show()
        supervisors = []
        for op in view["operations"]:
            raw = (self.home / "supervisor" / (op["id"] + ".log")).read_bytes()
            data = json.loads(raw[4 : 4 + int.from_bytes(raw[:4], "big")])["data"]
            supervisors.append(data["supervisor_pid"])
        self.assertEqual(len(set(supervisors)), 2)
        os.kill(supervisors[0], signal.SIGTERM)
        self.assertEqual(self.done(first), replay)
        self.assertIsNone(second.poll())
        self.server.gates[2].set()
        self.done(second)
        self.server.gates[1].set()
        self.cli(*self.resume)
        after = self.show()
        self.assertEqual(len(self.server.requests), 3)
        self.assertEqual(len(after["unresolved_operations"]), 1)
        self.assertEqual(balance(after, "tokens")["committed"], 64)
        self.assertEqual(balance(after, "tokens")["consumed"], 6)
        self.check_balances(after)
        self.cli("integrity")

    def test_last_unit_refuses_second_live_assignment(self):
        self.pool(
            tokens=limit(127, 64, 64), service_ms=limit(15000, 5000, 5000), usd_micros=limit(735, 245, 245)
        )
        self.start(2)
        client = self.launch(1)
        self.cli(*self.resume, error="budget_exhausted tokens")
        view = self.show()
        self.assertEqual(balance(view, "tokens")["available"], 63)
        self.assertEqual(len(view["assignments"]), 1)
        self.assertEqual(len(self.server.requests), 1)
        self.server.gates[1].set()
        self.done(client)
        self.server.gates[2].set()
        self.cli(*self.resume)
        self.assertEqual(balance(self.show(), "tokens")["consumed"], 6)

    def test_one_cancellation_fences_both_assignments(self):
        self.pool(
            tokens=limit(128, 64, 64), service_ms=limit(10000, 5000, 5000), usd_micros=limit(490, 245, 245)
        )
        self.start(2)
        clients = [self.launch(i) for i in (1, 2)]
        self.cli("experiment", "cancel", self.e)
        for client in clients:
            self.done(client)
        view = self.show()
        self.check_balances(view)
        self.assertEqual([r["state"] for r in view["runs"]], ["cancelled", "cancelled"])
        self.assertEqual(len(view["unresolved_operations"]), 2)
        self.assertEqual(balance(view, "tokens")["committed"], 128)
        self.assertEqual([r["kind"] for r in view["reservations"] if r["released_by"] is None],
                         ["inference", "inference"])
        self.cli("integrity")


class Trajectories(Contention, AgentFixture):
    def test_conflicting_cross_kind_mapping_rolls_back_every_unit(self):
        self.pool()
        self.binding["admission"]["resources"] = {"local-chat": "same-host", "development-db": "same-host"}
        self.start()
        self.cli(*self.run_agent, error="tool_capacity_unavailable")
        v = self.show()
        for k in ("assignments", "operations", "charges", "reservations"):
            self.assertEqual(v[k], [])
        for b in v["balances"]:
            self.assertEqual(b["committed"] + b["consumed"], 0)
        self.assertFalse(self.server.requests)
        self.cli("integrity")

    def test_only_revoked_actor_stops(self):
        self.actions = ["SUBMIT"]
        self.pool(
            requests=limit(6, 3, 3),
            calls=limit(6, 3, 3),
            tokens=limit(4608, 2304, 2304),
            service_ms=limit(60000, 30000, 30000),
            usd_micros=limit(12000, 6000, 6000),
        )
        self.binding["admission"]["actors"] = {"coder": {"tokens": 768}, "peer": {"tokens": 768}}
        self.start(2)

        def apply(schema, **change):
            path = self.root / "peer.json"
            path.write_text(json.dumps(dict(schema=schema, **change)))
            self.cli("governance", "apply", path)

        end = int(time.time()) + 3600
        apply("actor.create/1", actor="peer", kind="agent", roles=["researcher"])
        apply("representation.issue/1", actor="peer", action="*", target="*", expires=end)
        for action, target in (
            ("resume", self.e),
            ("execute", self.e),
            ("read", self.e),
            ("tool", "development-db"),
            ("inference", "local-chat"),
        ):
            apply("grant.issue/1", subject="peer", action=action, target=target, expires=end)
        grant = next(
            g
            for g in self.cli("governance", "list")["grants"]
            if g["subject"] == "coder" and g["action"] == "inference"
        )
        coder = self.launch(1)
        self.run_agent[1] = "peer"
        peer = self.launch(2)

        def actors():
            return {
                b["scope"].split(":")[-1]: (b["committed"], b["consumed"])
                for b in self.show()["balances"]
                if b["level"] == "actor" and b["unit"] == "tokens"
            }

        self.assertEqual(actors(), {"peer": (768, 0), "coder": (768, 0)})
        apply("grant.revoke/1", grant=grant["grant"], revision=grant["revision"])
        self.done(coder)
        self.assertIsNone(peer.poll())
        self.server.gates[2].set()
        self.done(peer)
        self.assertEqual(actors(), {"peer": (0, 3), "coder": (768, 0)})
        self.assertEqual(len(self.server.requests), 2)
        self.check_balances(self.show())
        self.cli("integrity")

    def test_concurrent_delegation_and_revocation(self):
        self.pool(
            requests=limit(6, 3, 3),
            calls=limit(6, 3, 3),
            tokens=limit(4608, 2304, 2304),
            service_ms=limit(60000, 30000, 30000),
            usd_micros=limit(12000, 6000, 6000),
        )
        self.start(2)
        clients = [self.launch(i) for i in (1, 2)]
        view = self.show()
        self.assertEqual(len(view["supervisor_allocations"]), 2)
        self.assertEqual(len({r["operation"] for r in view["supervisor_allocations"]}), 2)
        for unit, held in dict(requests=2, tokens=1536, service_ms=10000, usd_micros=3446).items():
            b = balance(view, unit)
            self.assertEqual(b["in_flight"], held)
            self.assertEqual(b["committed"], held + b["delegated"])
        self.policy("deny")
        for client in clients:
            self.done(client)
        view = self.show()
        self.check_balances(view)
        held = [r["position"] for r in view["reservations"]
                if r["kind"] == "method" and r["released_by"] is None]
        self.assertEqual(held, [1, 2])
        self.assertEqual(balance(view, "tokens")["committed"], 1536)
        self.assertEqual(balance(view, "calls")["consumed"], 2)
        self.assertEqual(balance(view, "usd_micros")["consumed"], 4)
        self.assertEqual(len(self.server.requests), 2)
        self.cli("integrity")

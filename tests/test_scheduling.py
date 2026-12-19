"""Coordinate-bound direct load offers, worker races and safe partial trials."""
import contextlib
import io
import json
import runpy
import struct
import subprocess
import time
from threading import Event
from unittest.mock import patch

from test_admission import Reviewed, limit, priced
from test_load import Fixture, ROOT, events


class Scheduling(Fixture):
    def shared(self, slots, count, pattern="closed_loop"):
        self.binding["admission"] = dict(location="fixture", inference=dict(positions=slots, sharing="fixture"))
        self.begin(count, concurrency=slots, pattern=pattern)
        self.ids = [r["run"] for r in self.show()["runs"]]

    def step(self, index, phase="offer"):
        return ["experiment", "load-step", self.e, "--" + phase + "-load", self.ids[index]]

    def stagger(self, slots, pattern):
        count = slots + 1  # Include a partial last wave.
        self.shared(slots, count, pattern)
        real = subprocess.run

        def jitter(cmd, *args, **kwargs):
            if "--offer-load" in cmd:
                index = self.ids.index(cmd[cmd.index("--offer-load") + 1])
                time.sleep(.08 * (index % slots))
            return real(cmd, *args, **kwargs)

        def reply(n):
            time.sleep(.8 if n == 2 else .05 if n == 1 else 0)
            return events(self.server.model, f"request-{n}")

        self.server.events = reply
        driver = runpy.run_path(ROOT / "tools/run_load.py")["run"]
        log, trace = io.StringIO(), io.StringIO()
        with (patch.object(subprocess, "run", jitter), contextlib.redirect_stdout(log),
              contextlib.redirect_stderr(trace)):
            self.assertEqual(driver(self.cmd, self.e, self.preview), count)
        schedule, *rows = map(json.loads, log.getvalue().splitlines())
        self.assertEqual(schedule, self.schedule)
        self.assertEqual(len({r["command_id"] for r in rows}), count * 2)
        self.assertCountEqual(trace.getvalue().splitlines(),
                              [f'command_id {r["command_id"]} {r["phase"]} {r["run"]}' for r in rows])
        for phase in ("offer", "finish"):
            self.assertCountEqual([r["run"] for r in rows if r["phase"] == phase], self.ids)
        offers = sorted(rows[:count], key=lambda r: int(r["start_ns"]))
        self.assertTrue(all(r["phase"] == "offer" for r in offers))
        if pattern == "waves":
            self.assertGreaterEqual(int(offers[-1]["start_ns"]), max(int(r["end_ns"]) for r in offers[:-1]))
        state = self.show()
        self.assertEqual(self.server.paths.count("/v1/models"), count)
        self.assertEqual(len(self.server.requests), count)
        operations = {o["id"]: o["run"] for o in state["operations"] if o["action"] == "execute"}
        self.assertCountEqual([operations[c["operation"]] for c in state["inference_calls"]], self.ids)
        self.assertTrue(all(c["response_sha"] and c["allocation"] == "consumed" for c in state["inference_calls"]))
        self.assertTrue(all(r["outcome"] == "assessed" and not r["gap"] for r in state["runs"]))
        self.assertEqual(state["inference_budget"]["consumed"], count)
        self.assertFalse(state["unresolved_operations"])
        Reviewed.check_balances(self, state)

    def test_closed_loop_two(self):
        self.stagger(2, "closed_loop")

    def test_closed_loop_three(self):
        self.stagger(3, "closed_loop")

    def test_waves_two(self):
        self.stagger(2, "waves")

    def test_waves_three(self):
        self.stagger(3, "waves")

    def test_offer_cannot_steal_publication_or_drain_pending(self):
        self.shared(2, 3)
        self.cli(*self.step(0, "finish"), error="load_step_unavailable")
        self.assertFalse(self.server.paths)
        self.cli(*self.resume, "--steps", "1")
        args = [*self.step(1), "--command-id", "f"*32]
        expected = self.cli(*args)
        self.assertEqual(expected["references"]["load"], {"offer": self.ids[1]})
        self.assertEqual(len(self.server.requests), 2)
        self.assertFalse(any(r["outcome"] for r in self.show()["runs"]))
        calls = self.show()["inference_calls"]
        self.cli(*self.step(0, "finish"))
        self.cli(*self.step(1, "finish"))
        self.assertEqual(self.show()["inference_calls"], calls)
        self.assertEqual(self.cli(*args), expected)
        self.cli(*self.step(0), "--command-id", "f"*32, error="command_conflict")
        self.cli(*self.step(1), error="load_step_unavailable")
        self.cli(*self.step(2, "finish"), error="load_step_unavailable")
        self.assertEqual(len(self.server.requests), 2)
        self.assertEqual(self.show()["runs"][2]["state"], "pending")

    def test_framed_target_and_invalid_steps_do_not_fall_back_to_resume(self):
        self.shared(2, 2)
        for i, (phase, count) in enumerate([("finish", 3), ("offer", 4), ("unknown", 1), (None, 1)]):
            req = dict(schema="experiment.resume/1", experiment=self.e, steps=count,
                       load={phase: self.ids[0]} if phase else None)
            raw = json.dumps(dict(command_id=str(i)*32, request=req)).encode()
            res = subprocess.run([*self.cmd, "command", "submit"], env=self.env, capture_output=True,
                                 input=struct.pack(">I", len(raw)) + raw, timeout=15, check=True)
            self.assertEqual(json.loads(res.stdout[4:])["schema"], "error/1")
        self.assertFalse(self.server.paths)
        self.assertFalse(self.show()["operations"])

    def test_ambiguous_stream_stops_before_refill_and_keeps_sibling(self):
        self.shared(2, 4)
        def reply(n):
            time.sleep(.15 if n == 1 else .7)
            data = events(self.server.model, f"request-{n}")
            return data[:-1] if n == 1 else data

        self.server.events = reply
        result = self.driver()
        self.assertNotEqual(result.returncode, 0)
        partial = json.loads(result.stdout.splitlines()[-1])
        state = self.show()
        self.assertEqual(partial["partial"], state["runs"])
        self.assertEqual(partial["calls"], state["inference_calls"])
        self.assertEqual(state["inference_budget"]["committed"], 1)
        self.assertEqual(state["inference_budget"]["consumed"], len(self.server.requests) - 1)
        self.assertTrue(all(not op["live"] for op in state["unresolved_operations"]))
        self.cli(*self.step(2), error="load_interrupted")
        self.assertNotEqual(self.driver().returncode, 0)
        self.assertLessEqual(len(self.server.requests), 2)
        self.assertEqual([r["state"] for r in state["runs"][2:]], ["pending"]*2)

    def test_policy_refusal_has_no_service_effect(self):
        self.shared(2, 3)
        self.policy("deny")
        result = self.driver()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("policy_denied", result.stdout)
        self.assertFalse(self.server.paths)
        self.assertFalse(self.show()["operations"])

    def test_publication_conflict_stops_before_next_offer(self):
        self.begin(2)
        destination = self.home / "published" / self.run_id / "submission.json"
        destination.parent.mkdir(parents=True)
        destination.write_bytes(b"unrelated")
        self.assertNotEqual(self.driver().returncode, 0)
        self.assertEqual(destination.read_bytes(), b"unrelated")
        self.assertEqual(len(self.server.requests), 1)
        view = self.show()
        self.assertEqual(view["publications"][0]["state"], "conflict")
        self.assertEqual(view["runs"][1]["state"], "pending")

    def test_publication_conflict_blocks_direct_refill_but_allows_sibling_finish(self):
        self.shared(2, 3)
        destination = self.home / "published" / self.ids[0] / "submission.json"
        destination.parent.mkdir(parents=True)
        destination.write_bytes(b"unrelated")
        # Hold an accepted sibling across the other run's failed publication.
        gate = Event()
        self.server.gates = {1: gate}
        sibling = self.background(*self.step(1))
        try:
            self.assertTrue(self.server.post.wait(8))
            self.cli(*self.step(1), error="load_step_unavailable")
            self.cli(*self.step(0))
            state = self.show()
            self.assertEqual(state["publications"][0]["state"], "conflict")
            self.assertEqual(state["capture_gaps"][0]["reason"], "publication_failed")
            self.assertEqual(state["runs"][1]["state"], "running")
        finally:
            gate.set()
        _, err = sibling.communicate(timeout=15)
        self.assertEqual(sibling.returncode, 0, err)
        self.cli(*self.step(1, "finish"))
        self.cli(*self.step(2, "finish"), error="load_step_unavailable")
        before = self.show()
        self.assertEqual(before["runs"][1]["outcome"], "assessed")
        self.assertEqual(before["runs"][2]["state"], "pending")
        paths = self.server.paths.copy()
        refusal = subprocess.run([*self.cmd, *self.step(2)], env=self.env, capture_output=True,
                                 text=True, timeout=15)
        self.assertEqual(len(self.server.requests), 2)
        self.assertEqual(self.server.paths, paths)
        self.assertNotEqual(refusal.returncode, 0)
        self.assertIn("load_interrupted", refusal.stderr)
        self.assertEqual(destination.read_bytes(), b"unrelated")
        after = self.show()
        for key in ("runs", "publications", "capture_gaps", "operations", "inference_calls",
                    "inference_budget", "charges", "balances", "reservations"):
            self.assertEqual(after[key], before[key], key)

    def test_exhausted_budget_stops_next_offer(self):
        self.binding["admission"] = priced(tokens=limit(64), service_ms=limit(15000, 5000),
                                            usd_micros=limit(735, 245))
        self.begin(3)
        result = self.driver()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("budget_exhausted tokens", result.stdout)
        self.assertEqual(len(self.server.requests), 1)
        self.assertEqual([r["state"] for r in self.show()["runs"]], ["completed", "pending", "pending"])

    def test_unused_funds_return_before_the_next_offer(self):
        self.binding["admission"] = priced(tokens=limit(70))
        self.begin(3)
        result = self.driver()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(len(self.server.requests), 3)
        Reviewed.check_balances(self, self.show())

    def hold_pair(self):
        self.shared(2, 3)
        self.server.release.clear()
        clients = [self.background(*self.step(i), "--command-id", str(i)*32) for i in range(2)]
        until = time.monotonic() + 8
        while len(self.server.requests) < 2:
            self.assertLess(time.monotonic(), until)
            time.sleep(.01)
        pending = self.show()["unresolved_operations"]
        self.assertEqual(len(pending), 2)
        self.assertTrue(all(op["live"] for op in pending))
        return clients

    def test_cancel_stops_both_and_prevents_third(self):
        clients = self.hold_pair()
        self.action("cancel")
        self.server.release.set()
        for proc in clients:
            proc.communicate(timeout=15)
        self.cli(*self.step(2), error="experiment_not_active")
        self.assertEqual(len(self.server.requests), 2)
        self.assertEqual(self.show()["inference_budget"]["committed"], 2)

    def test_client_loss_and_capacity_refusal_never_authorize_follow_on(self):
        first, second = self.hold_pair()
        first.kill()
        first.wait(timeout=5)
        self.cli(*self.step(2), error="inference_capacity_unavailable")
        self.server.release.set()
        second.communicate(timeout=15)
        until = time.monotonic() + 10
        while self.show()["unresolved_operations"]:
            self.assertLess(time.monotonic(), until)
        replay = self.cli(*self.step(0), "--command-id", "0"*32)
        self.assertEqual(replay["references"]["load"], {"offer": self.ids[0]})
        self.assertNotEqual(self.driver().returncode, 0)
        self.assertEqual(self.show()["inference_budget"]["consumed"], 2)
        self.assertEqual(len(self.server.requests), 2)

    def test_restarted_writer_does_not_treat_running_records_as_live(self):
        clients = self.hold_pair()
        self.controller.kill()
        self.controller.wait(timeout=10)
        self.server.release.set()
        for proc in clients:
            proc.communicate(timeout=15)
        self.serve()
        pending = self.show()["unresolved_operations"]
        self.assertEqual(len(pending), 2)
        self.assertFalse(any(op["live"] for op in pending))
        self.cli(*self.step(2), error="load_interrupted")
        self.assertEqual(len(self.server.requests), 2)

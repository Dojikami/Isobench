"""Controlled fault scenarios. Timing output describes this run only."""
import json
import os
import select
import signal
import sqlite3
import time
import unittest

import test_delegation
from test_adapters import idle_exit
from test_agent import AgentFixture
from test_inference import ServiceFixture
from test_runtime import Resident


def frames(path):
    raw = path.read_bytes()
    while raw:
        size = int.from_bytes(raw[:4], "big")
        yield json.loads(raw[4 : 4 + size])
        raw = raw[4 + size :]


def measure(name, start):
    ms = (time.perf_counter_ns() - start) / 1_000_000
    print(f"MEASURE {name} {ms:.3f} ms")
    return ms


def restriction_note(receipt):
    restriction = receipt["restriction"]
    return dict(effect="admission_closed", **{
        key: restriction[key] for key in ("command_id", "initiator", "scope", "revision")
    })


class Contact(Resident, ServiceFixture):
    @unittest.skipUnless(os.name == "nt", "Windows directory-only ACL fault")
    def test_direct_stop_evidence_during_access_outage(self):
        self.start()
        self.server.release.clear()
        client = self.background(*self.resume)
        self.assertTrue(self.server.post.wait(6))
        op = self.show()["operations"][0]["id"]
        log = self.home / "supervisor" / (op + ".log")
        with self.access_outage():
            receipt = self.policy("deny")
            # The outstanding resume still needs a successful access write.
            _, error = client.communicate(timeout=4)
            self.assertNotEqual(client.returncode, 0)
            self.assertIn(b"access_audit_unavailable", error)
            terminal = list(frames(log))[-1]
            self.assertEqual(receipt["restriction"]["recording"], "pending")
            self.assertEqual(receipt["restriction"]["scope"], dict(
                actor="local", action="inference", target="local-chat", rule="deny"))
            self.assertEqual(terminal["event"], "stop")
            self.assertEqual(terminal["data"]["restriction"], restriction_note(receipt))
            self.assertEqual(terminal["data"]["cessation"], "unconfirmed")
        self.stop()
        self.cmd = self.offline
        self.change(dict(schema="restriction.reconcile/1", command=receipt["restriction"]["command_id"]))
        self.assertEqual(self.cli("integrity", "--acknowledge-journals")["count"], 1)
        backup = self.root / "coverage"
        self.assertEqual(self.cli("integrity", "--journal-backup", backup)["count"], 1)
        self.assertEqual(list(frames(backup / "supervisor" / log.name))[-1], terminal)
        self.assertEqual(self.show()["inference_budget"]["committed"], 1)

    def delayed_activation(self):
        self.profile.write_text(json.dumps(self.binding))
        self.start()
        self.server.accept.clear()
        client = self.background(*self.resume, "--steps", "1")
        self.assertTrue(self.server.discovered.wait(6))
        op = self.show()["operations"][0]["id"]
        journal = self.home / "supervisor" / (op + ".log")
        # Let the supervisor accept while the resident writer cannot commit.
        # Hold past one contact interval, within the writer's contention limit.
        db = sqlite3.connect(self.home / "controller.sqlite")
        try:
            db.execute("BEGIN IMMEDIATE")
            self.server.accept.set()
            end = time.monotonic() + 1
            while b'"event":"accepted"' not in journal.read_bytes():
                self.assertLess(time.monotonic(), end)
                time.sleep(.01)
            time.sleep(1.65)
            self.assertFalse(self.server.requests)
            self.assertIsNone(client.poll())
        finally:
            db.close()
        self.assertEqual(client.wait(6), 0, client.stderr.read())
        self.cli("integrity")
        return list(frames(journal)), self.show()

    def test_admission_wait_requires_fresh_contact_before_dispatch(self):
        rows, view = self.delayed_activation()
        self.assertEqual([r["event"] for r in rows], ["received", "accepted", "dispatch_intent", "observed"])
        intent, observed = (row["data"]["control"] for row in rows[2:])
        self.assertEqual(intent["renewals"], 1)
        for key in ("owner", "revision", "expires"):
            self.assertEqual(intent[key], observed[key])
        self.assertEqual(len(self.server.requests), 1)
        call, = view["inference_calls"]
        self.assertEqual((call["allocation"], call["slot"]), ("consumed", "released"))
        self.assertEqual(view["inference_budget"]["consumed"], 1)
        self.assertEqual(view["inference_budget"]["committed"], 0)

    def test_admission_wait_still_counts_against_request_deadline(self):
        self.binding["inference"]["timeout_ms"] = 1200
        rows, view = self.delayed_activation()
        self.assertEqual([r["event"] for r in rows], ["received", "accepted"])
        self.assertFalse(self.server.requests)
        call, = view["inference_calls"]
        self.assertEqual((call["allocation"], call["slot"]), ("unresolved", "held"))
        self.assertEqual(view["inference_budget"]["committed"], 1)
        self.assertEqual(view["inference_budget"]["consumed"], 0)

    def test_renewal_and_idle_channel_loss(self):
        self.binding["inference"]["requests"] = 2
        retire = idle_exit(self.root, self.binding["inference"])
        self.profile.write_text(json.dumps(self.binding))
        self.start(2)
        self.server.release.clear()
        client = self.background(*self.resume, "--steps", "1")
        self.assertTrue(self.server.post.wait(6))
        time.sleep(1.8)
        self.assertIsNone(client.poll())
        self.server.release.set()
        self.assertEqual(client.wait(6), 0)
        view = self.show()
        op = view["operations"][0]["id"]
        rows = list(frames(self.home / "supervisor" / (op + ".log")))
        settings = rows[0]["data"]["settings"]
        self.assertEqual(settings["confirmed"], settings["sent"])
        self.assertEqual(settings["provider_enforcement"], "unverified")
        self.assertGreaterEqual(rows[-1]["data"]["control"]["renewals"], 2)
        self.assertEqual(rows[-1]["data"]["adapter_retained"], os.name == "nt")
        retire(rows[0]["data"]["adapter_pid"])
        self.cli(*self.resume)
        self.assertEqual(len(self.server.requests), 2)
        after = self.show()
        second = after["inference_calls"][-1]["operation"]
        opened = next(frames(self.home / "supervisor" / (second + ".log")))
        self.assertEqual(opened["data"]["adapter_session"], "idle_lost" if os.name == "nt" else "fresh")
        self.assertEqual(after["inference_budget"]["consumed"], 2)
        self.cli("integrity")

    def test_cancel_discovery_without_releasing_server(self):
        self.start()
        self.server.accept.clear()
        client = self.background(*self.resume)
        self.assertTrue(self.server.discovered.wait(6))
        start = time.perf_counter_ns()
        self.assertEqual(self.show()["assignments"][0]["state"], "issued")
        measure("preparation_status", start)
        start = time.perf_counter_ns()
        self.cli("experiment", "cancel", self.e)
        self.assertEqual(client.wait(4), 0)
        self.assertLess(measure("cancel_during_discovery", start), 3000)
        self.assertFalse(self.server.requests)
        view = self.show()
        self.assertEqual(view["inference_budget"]["committed"], 0)
        self.assertTrue(all(r["released_by"] for r in view["reservations"]))

    def test_revoke_and_restore_during_preparation(self):
        self.start()
        self.server.accept.clear()
        client = self.background(*self.resume)
        self.assertTrue(self.server.discovered.wait(6))
        start = time.perf_counter_ns()
        self.policy("deny")
        self.policy("allow")
        self.assertEqual(client.wait(4), 0)
        self.assertLess(measure("revoke_restore_during_discovery", start), 3000)
        self.server.accept.set()
        self.assertFalse(self.server.requests)
        self.assertEqual(self.show()["inference_budget"]["committed"], 0)
        self.assertEqual(self.cli("show", self.run_id)["failure"]["reason"], "revoked")


class Containment(Resident, AgentFixture):
    def stop_during_access_outage(self, revoke):
        client = self.worker("""
import sys,time
from pathlib import Path
sys.stdin.buffer.read()
Path(sys.argv[1]).touch()
time.sleep(12)
""")
        view = self.show()
        op = view["supervisor_allocation"]["latest_call"]
        stopped = self.journal / op / "stopped"
        parent = view["operations"][0]["id"]
        witness = self.root / "checkpoints" / "allocations" / (parent + ".log")

        def teardown(path):
            return json.loads(path.read_bytes().split(b"!", 1)[1][64:])

        grant, = [g for g in self.cli("governance", "list")["grants"]
                  if g["subject"] == "coder" and g["action"] == "tool"]
        with self.access_outage():
            # A rejected request must leave a live worker under its existing lease.
            self.cli("--on-behalf-of", "coder", "experiment", "cancel", self.e, error="access_audit_unavailable")
            self.change(dict(schema="grant.revoke/1", grant=grant["grant"], revision=1),
                        error="access_audit_unavailable")
            time.sleep(.45)
            self.assertIsNone(client.poll())
            self.assertFalse(stopped.exists())
            start = time.perf_counter_ns()
            if revoke:
                receipt = self.change(dict(schema="grant.revoke/1", grant=grant["grant"],
                                           revision=grant["revision"]))
            else:
                receipt = self.cli("experiment", "cancel", self.e)
            while not stopped.exists() or not stopped.stat().st_size:
                self.assertLess(time.perf_counter_ns() - start, 1_500_000_000)
                time.sleep(.005)
            self.assertLess(measure("revoke_access_fault" if revoke else "cancel_access_fault", start), 1500)
            self.assertTrue(json.loads(stopped.read_bytes())["disconnected"])
            self.assertEqual(client.wait(4), 0, client.stderr.read())
            note = teardown(witness)
            self.assertEqual(note["restriction"], restriction_note(receipt))
            self.assertTrue(note["transport_ceased"])
        evidence = receipt["restriction"]
        self.assertEqual(evidence["recording"], "pending")
        self.assertFalse(evidence["stop_verified"])
        self.assertEqual(evidence["initiator"], "local")
        self.assertGreater(evidence["revision"], grant["revision"])
        if revoke:
            self.assertEqual(evidence["scope"]["grant"], grant["grant"])
            self.assertEqual(evidence["enforcement"]["fenced"], [view["operations"][0]["assignment"]])
        else:
            self.assertEqual(evidence["scope"], {"experiment": self.e})
            self.assertEqual(evidence["enforcement"], "cancelled")
        self.stop()
        self.serve()
        self.assertEqual(self.cli("governance", "audit")["pending_restrictions"], [evidence])
        for reconciled in (False, True):
            if reconciled:
                self.change(dict(schema="restriction.reconcile/1", command=evidence["command_id"]))
            state = self.show()
            self.assertEqual(teardown(witness), note)
            self.assertEqual(state["runs"][0]["state"], "failed" if revoke else "cancelled")
            self.assertEqual(state["tool_budget"]["committed"], 1)
            self.assertEqual(state["agent_calls"][0]["tool_slot"], "held")
            if not revoke:
                self.cli(*self.run_agent, error="experiment_not_active")
            self.assertFalse(self.server.requests)
            self.cli("integrity")
        self.stop()
        self.cmd = self.offline
        self.assertEqual(self.cli("integrity", "--acknowledge-journals")["count"], 1)
        backup = self.root / "coverage"
        self.assertEqual(self.cli("integrity", "--journal-backup", backup)["count"], 1)
        self.assertEqual(teardown(backup / "allocations" / witness.name), note)

    @unittest.skipUnless(os.name == "nt", "Windows directory-only ACL fault")
    def test_cancel_during_access_outage(self):
        self.stop_during_access_outage(False)

    @unittest.skipUnless(os.name == "nt", "Windows directory-only ACL fault")
    def test_revoke_during_access_outage(self):
        self.stop_during_access_outage(True)

    def worker(self, script):
        args = self.binding["tool"]["args"]
        args[-1:] = ["-c", script, str(self.root / "marker")]
        self.start()
        client = self.background(*self.run_agent)
        deadline = time.monotonic() + 7
        while not (self.root / "marker").exists():
            self.assertLess(time.monotonic(), deadline)
            self.assertIsNone(client.poll())
            time.sleep(0.01)
        return client

    def test_observed_admission_holds(self):
        self.start()
        self.cli(*self.run_agent)
        view = self.show()
        op = view["operations"][0]["id"]
        holds = [
            r["data"]["admission_hold_us"]
            for r in frames(self.home / "supervisor" / (op + ".log"))
            if r["event"] == "call_observed"
        ]
        self.assertEqual(len(holds), 6)
        print("MEASURE call_intent holds_us", holds)
        self.assertEqual(view["inference_budget"]["consumed"], 3)
        self.assertEqual(view["tool_budget"]["consumed"], 3)

    def test_sqlite_contention_allows_status_and_stops_renewal(self):
        client = self.worker(
            """
import sys,time
from pathlib import Path
sys.stdin.buffer.read()
Path(sys.argv[1]).touch()
time.sleep(12)
"""
        )
        op = self.show()["supervisor_allocation"]["latest_call"]
        stopped = self.journal / op / "stopped"
        db = sqlite3.connect(self.home / "controller.sqlite")
        try:
            db.execute("BEGIN IMMEDIATE")
            start = time.perf_counter_ns()
            cancel = self.background("experiment", "cancel", self.e)
            time.sleep(0.09)
            self.assertIsNone(cancel.poll())
            reading = time.perf_counter_ns()
            self.assertEqual(self.show()["tool_budget"]["in_flight"], 1)
            self.assertLess(measure("status_while_cancel_waits_for_storage", reading), 900)
            end = time.monotonic() + 2.2
            while not stopped.exists() or not stopped.stat().st_size:
                self.assertLess(time.monotonic(), end)
                time.sleep(0.01)
            self.assertLess(measure("worker_stopped_without_renewal", start), 2200)
            self.assertTrue(json.loads(stopped.read_bytes())["disconnected"])
        finally:
            db.rollback()
            db.close()
        unblocked = time.perf_counter_ns()
        self.assertEqual(cancel.wait(4), 0, cancel.stderr.read())
        self.assertEqual(client.wait(4), 0, client.stderr.read())
        measure("cancel_after_storage_available", unblocked)
        self.assertEqual(self.show()["runs"][0]["state"], "cancelled")
        self.assertEqual(self.show()["tool_budget"]["committed"], 1)
        self.assertFalse(self.server.requests)
        self.cli("integrity")

    def test_oversized_worker_result_aborts_before_timeout(self):
        client = self.worker(
            """
import sys,time
from pathlib import Path
sys.stdin.buffer.read()
Path(sys.argv[1]).touch()
sys.stdout.buffer.write(b'a'*32769)
sys.stdout.buffer.flush()
time.sleep(12)
"""
        )
        start = time.perf_counter_ns()
        self.assertEqual(client.wait(4), 0)
        self.assertLess(measure("oversized_output_abort", start), 3000)
        view = self.show()
        self.assertFalse(self.server.requests)
        self.assertEqual(view["tool_budget"]["committed"], 1)
        self.assertEqual(view["agent_calls"][0]["tool_slot"], "held")

    @unittest.skipUnless(os.name == "nt", "qualified local job containment fixture")
    def test_successful_reply_cannot_leave_detached_output_descendant(self):
        self.actions = ["SUBMIT"]
        client = self.worker(
            """
import subprocess,sys,time,pathlib
sys.stdin.buffer.read()
subprocess.Popen([sys.executable, "-I", "-B", "-c",
    "import sys,time,pathlib; p=pathlib.Path(sys.argv[1]); p.touch(); time.sleep(1.5); p.write_text('survived')",
    sys.argv[1]], stdout=subprocess.DEVNULL, stdin=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
while not pathlib.Path(sys.argv[1]).exists():
    time.sleep(.005)
print("[]")
"""
        )
        self.assertEqual(client.wait(5), 0)
        self.assertEqual(self.show()["tool_budget"]["consumed"], 1)
        time.sleep(1.6)
        self.assertEqual((self.root / "marker").read_bytes(), b"")
        self.cli("integrity")

    @unittest.skipUnless(os.name == "nt", "qualified local job containment fixture")
    def test_inherited_output_and_descendant_cannot_escape_cancellation(self):
        client = self.worker(
            """
import subprocess,sys
sys.stdin.buffer.read()
subprocess.Popen([sys.executable,"-I","-B","-c",
    "import sys,time,pathlib; p=pathlib.Path(sys.argv[1]); p.touch(); time.sleep(2); p.write_text('survived')",
    sys.argv[1]],stdout=sys.stdout)
"""
        )
        start = time.perf_counter_ns()
        self.cli("experiment", "cancel", self.e)
        self.assertEqual(client.wait(4), 0)
        self.assertLess(measure("inherited_pipe_abort", start), 1800)
        time.sleep(2.1)
        self.assertEqual((self.root / "marker").read_bytes(), b"")
        self.assertEqual(self.show()["tool_budget"]["committed"], 1)
        self.assertFalse(self.server.requests)
        self.cli("integrity")


WORKER_LEVELS = ("worker", "child", "grandchild")


class WorkerIdentity:
    """Observe a fixture process through its original operating-system identity."""

    def __init__(self, pid):
        if os.name == "nt":
            import _winapi
            process_terminate = 1  # Only used to clean up a surviving fixture.
            self.handle = _winapi.OpenProcess(_winapi.SYNCHRONIZE | process_terminate, False, pid)
        else:
            self.handle = os.pidfd_open(pid)
            self.poll = select.poll()
            self.poll.register(self.handle, select.POLLIN)

    def exited(self):
        if os.name == "nt":
            import _winapi
            return _winapi.WaitForSingleObject(self.handle, 0) == _winapi.WAIT_OBJECT_0
        return bool(self.poll.poll(0))

    def terminate(self):
        if self.exited():
            return
        if os.name == "nt":
            import _winapi
            try:
                _winapi.TerminateProcess(self.handle, 1)
            except OSError:
                if not self.exited():
                    raise
        else:
            try:
                signal.pidfd_send_signal(self.handle, signal.SIGKILL)
            except ProcessLookupError:
                pass

    def close(self):
        try:
            self.terminate()
        finally:
            if os.name == "nt":
                import _winapi
                _winapi.CloseHandle(self.handle)
            else:
                os.close(self.handle)


class WorkerTermination(Resident, AgentFixture):
    def start_tree(self, expiring):
        script = self.root / "worker_tree.py"
        script.write_text("""
import os
from pathlib import Path
import subprocess
import sys
import time

root = Path(sys.argv[1])
level = int(sys.argv[2])
if level == 0:
    sys.stdin.buffer.read()
if level < 2:
    subprocess.Popen([sys.executable, "-I", "-B", __file__, str(root), str(level + 1)],
                     stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
pending = root / f"pending-{level}"
pending.write_text(str(os.getpid()))
pending.replace(root / f"worker-{level}")
time.sleep(10)
""")
        args = self.binding["tool"]["args"]
        args[-1:] = [str(script), str(self.root), "0"]
        self.binding["tool"]["dependencies"].append(str(script))
        if expiring:
            # Use the real activation protocol. Hold the synthetic tree for
            # the supervisor so the adapter's conservative relative timer
            # cannot stop it just before the wall-clock grant expiry.
            adapter = self.root / "held_tool.py"
            adapter.write_text("""
import runpy
import subprocess
import sys

tool = runpy.run_path(sys.argv[1])

def hold(command, body, _root, _deadline):
    with subprocess.Popen(command, stdin=subprocess.PIPE) as worker:
        worker.communicate(body, timeout=8)
    raise RuntimeError("synthetic worker completed before supervisor teardown")

tool["handle"].__globals__["execute"] = hold
tool["run"](*sys.argv[2:])
""")
            args.insert(2, str(adapter))
            self.binding["tool"]["dependencies"].append(str(adapter))
        # The fixture call timeout must not win the race with grant expiry.
        self.binding["tool"]["timeout_ms"] = 8000
        self.start()
        expiry = None
        if expiring:
            grant = test_delegation.Delegated.grant(self, "tool")
            test_delegation.Delegated.apply(self, schema="grant.revoke/1", grant=grant["grant"],
                            revision=grant["revision"])
            expiry = int(time.time()) + 5
            test_delegation.Delegated.apply(self, schema="grant.issue/1", subject="coder", action="tool",
                            target="development-db", expires=expiry)
        client = self.background(*self.run_agent)
        deadline = time.monotonic() + 7
        identities = {}
        pids = set()
        while len(identities) < 3:
            self.assertLess(time.monotonic(), deadline, "worker tree did not start")
            self.assertIsNone(client.poll())
            for level in range(3):
                marker = self.root / f"worker-{level}"
                if level in identities or not marker.is_file():
                    continue
                pid = int(marker.read_text())
                self.assertGreater(pid, 1)
                self.assertNotIn(pid, pids)
                pids.add(pid)
                identity = WorkerIdentity(pid)
                identities[level] = identity
                self.addCleanup(identity.close)
                self.assertFalse(identity.exited())
            if len(identities) < 3:
                time.sleep(.005)
        ordered = [identities[level] for level in range(3)]
        self.assertFalse(any(process.exited() for process in ordered))
        return client, expiry, ordered

    def observe_termination(self, case, start, limit, processes):
        elapsed = [None] * len(processes)
        deadline = start + limit
        while time.monotonic() <= deadline:
            for index, process in enumerate(processes):
                if elapsed[index] is None and process.exited():
                    elapsed[index] = (time.monotonic() - start) * 1000
            if all(value is not None for value in elapsed):
                break
            time.sleep(.005)
        times = [round(value, 1) if value is not None else None for value in elapsed]
        print(f"MEASURE {case} worker/child/grandchild {times} ms limit={limit * 1000:.0f} ms")
        for name, value in zip(WORKER_LEVELS, elapsed):
            self.assertIsNotNone(value, name)
            self.assertLessEqual(value, limit * 1000, name)

    def test_cancel_stops_worker_tree(self):
        client, _, processes = self.start_tree(expiring=False)
        start = time.monotonic()
        cancel = self.background("experiment", "cancel", self.e)
        self.observe_termination("cancellation", start, 2.5, processes)
        self.assertEqual(cancel.wait(5), 0, cancel.stderr.read())
        self.assertEqual(client.wait(5), 0, client.stderr.read())

    def observe_grant_expiry(self, expiry, processes):
        start = time.monotonic() + (expiry - time.time())
        self.assertGreater(start, time.monotonic())
        while True:
            sampled = time.monotonic()
            for name, process in zip(WORKER_LEVELS, processes):
                self.assertFalse(process.exited(), f"{name} exited before expiry liveness was confirmed")
            if sampled >= start:
                break
            time.sleep(min(.005, max(0, start - time.monotonic())))
        self.observe_termination("grant expiry", start, 2.2, processes)

    def test_grant_expiry_stops_worker_tree(self):
        client, expiry, processes = self.start_tree(expiring=True)
        self.observe_grant_expiry(expiry, processes)
        self.assertEqual(client.wait(5), 0, client.stderr.read())

        self.assertEqual(self.cli("show", self.run_id)["failure"]["reason"], "deadline")
        state = self.show()
        parent = state["operations"][0]["id"]
        dispatch, = [row["data"] for row in frames(self.home / "supervisor" / (parent + ".log"))
                     if row["event"] == "dispatch_intent"]
        self.assertEqual(dispatch["authority"]["expires"], expiry)
        self.assertEqual(dispatch["control"]["expires"], expiry)
        call, = state["agent_calls"]
        self.assertEqual(call["action"], "tool")
        activation = json.loads((self.journal / call["operation"] / "dispatch_intent").read_bytes())
        self.assertEqual(activation["expires"], expiry)
        self.assertEqual(self.server.paths, [])

    def test_grant_expiry_rejects_premature_tree_exits(self):
        _, expiry, processes = self.start_tree(expiring=True)
        # Failures are checked in tree order. Stop deepest-first so each
        # member is independently named even as prior exits accumulate.
        for name, process in reversed(list(zip(WORKER_LEVELS, processes))):
            with self.subTest(member=name):
                process.terminate()
                deadline = time.monotonic() + min(1, expiry - time.time())
                while not process.exited():
                    self.assertLess(time.monotonic(), deadline, name)
                    time.sleep(.005)
                self.assertLess(time.time(), expiry, name)
                with self.assertRaisesRegex(AssertionError,
                                            rf"\b{name} exited before expiry liveness was confirmed"):
                    self.observe_grant_expiry(expiry, processes)

    def test_unsupported_transport_is_rejected_before_launch(self):
        self.start()
        marker = self.root / "launched"
        self.binding["tool"].update(
            run_transport=True, persistent=False,
            args=["-I", "-B", "-c", "import sys; from pathlib import Path; Path(sys.argv[1]).touch()",
                  str(marker)],
        )
        self.profile.write_text(json.dumps(self.binding))
        self.cli("plan", self.example / "preview.json", "--key", self.example / "key.json",
                 error="run transport requires a Windows-supervised disposable session")
        self.cli(*self.resume, error="run transport requires a Windows-supervised disposable session")
        self.assertFalse(marker.exists())
        self.assertEqual(self.server.requests, [])

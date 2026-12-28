"""Exercise terminal observations on the installed supervisor and owned fixtures."""
import hashlib
import json
import os
import sys
import time

import test_agent
import test_delegation
import test_inference
from test_adapters import frames
from test_agent import AgentFixture
from test_inference import ADAPTER, EX, MODULE, ServiceFixture
from test_runtime import Resident


class Terminal(Resident):
    def expiring_grant(self, direct):
        def apply(**change):
            return test_delegation.Delegated.apply(self, **change)

        if direct:
            until = int(time.time()) + 3600
            apply(schema="actor.create/1", actor="coder", kind="agent", roles=["researcher"])
            apply(schema="representation.issue/1", actor="coder", action="*", target="*", expires=until)
            for action in ("resume", "execute", "read"):
                apply(schema="grant.issue/1", subject="coder", action=action, target=self.e, expires=until)
        else:
            grant = test_delegation.Delegated.grant(self, "inference")
            apply(schema="grant.revoke/1", grant=grant["grant"], revision=grant["revision"])
        expires = int(time.time()) + 3
        apply(schema="grant.issue/1", subject="coder", action="inference", target="local-chat", expires=expires)
        return expires

    def fault(self, cause):
        direct = self.method == "chat.1"
        lost = cause == "eof"
        expiry = cause == "expiry"
        if expiry:
            self.binding["inference"]["persistent"] = False
            self.profile.write_text(json.dumps(self.binding))
        self.server.release.clear()
        self.start()
        if expiry:
            expires = self.expiring_grant(direct)
            command = ["--on-behalf-of", "coder", *self.resume, "--steps", "1"]
        else:
            command = self.resume if direct else self.run_agent
        command = [*command, "--command-id", "1"*32]
        pending = self.background(*command)
        self.assertTrue(self.server.post.wait(10))
        state = self.show()
        op = state["operations"][0]["id"]
        handles = []
        if expiry and not direct and os.name == "nt":
            # Pin the actual processes at dispatch. A later PID lookup can
            # observe a replacement. These handles cannot attest descendants.
            import _winapi
            rows = list(frames(self.home, op))
            pids = [rows[0]["data"]["harness_pid"]]
            pids.extend(r["data"]["adapter_pid"] for r in rows if r["event"] == "call_intent")
            for pid in set(pids):
                handle = _winapi.OpenProcess(_winapi.SYNCHRONIZE, False, pid)
                self.addCleanup(_winapi.CloseHandle, handle)
                handles.append(handle)
        if lost:
            self.controller.kill()
            self.controller.wait(5)
        elif not expiry:
            cancellation = self.cli("experiment", "cancel", self.e)
        out, err = pending.communicate(timeout=6)
        if not lost:
            self.assertEqual(pending.returncode, 0, err)
            self.assertEqual(self.cli(*command), json.loads(out))
        witness = self.root / "checkpoints" / "allocations" / (op+".log")
        local = None
        end = time.monotonic()+4
        while True:
            records = list(frames(self.home, op))
            last = records[-1]
            if direct and last["event"] == "stop":
                data = last["data"].copy()
                if cause == "cancel":
                    self.assertEqual(data.pop("restriction")["command_id"], cancellation["command_id"])
                self.assertEqual(data, dict(cessation="unconfirmed", local_ceased=True))
                break
            # On expiry the supervisor can record a terminal observation
            # first, or the writer can fence the prefix before that append.
            if not direct and (lost or expiry) and last["event"] == "finished":
                local = last["data"]
                self.assertEqual(last["data"]["diagnostic"]["phase"], "service_reply")
                break
            if not direct and not lost and len(witness.read_bytes().partition(b"!")[2]) > 64:
                note = json.loads(witness.read_bytes().partition(b"!")[2][64:])
                if cause == "cancel":
                    self.assertEqual(note["restriction"]["command_id"], cancellation["command_id"])
                self.assertIsNone(note["stop_sent"])
                local = note
                for key in ("owner", "revision"):
                    self.assertEqual(note[key], records[2]["data"]["control"][key])
                break
            self.assertLess(time.monotonic(), end, last["event"])
            time.sleep(.01)
        pending_processes = [i for i, handle in enumerate(handles)
                             if _winapi.WaitForSingleObject(handle, 0) != _winapi.WAIT_OBJECT_0]
        if expiry:
            self.assertEqual(records[2]["data"]["control"]["expires"], expires)
            intent = records[0] if direct else [r for r in records if r["event"] == "call_intent"][-1]
            self.assertEqual(intent["data"]["adapter_session"], "single_use")
        self.server.release.set()
        if not lost:
            self.stop()
        self.serve()
        if lost:
            self.cli(*self.resume)
        self.cli(*command)
        call, = self.show()["inference_calls"]
        self.cli("experiment", "reconcile", self.e, call["operation"], error="inference_evidence_unavailable")
        state = self.show()
        self.assertEqual(state["inference_calls"], [call])
        self.assertEqual((call["allocation"], call["slot"]), ("unresolved", "held"))
        self.assertEqual(len(self.server.requests), 1)
        self.assertEqual(state["inference_budget"]["committed"], 1)
        self.assertEqual(state["inference_budget"]["consumed"], 0)
        self.assertTrue(any(row["reconciliation"] == "unresolved" for row in state["operations"]))
        self.cli("integrity")
        if not direct:
            # Preserve the stop assertion even when accounting succeeds.
            field = "local_ceased" if last["event"] == "finished" else "transport_ceased"
            self.assertTrue(local[field], (local.get("stop_failures"), pending_processes))
            self.assertFalse(pending_processes)

    def test_cancel_active(self):
        self.fault("cancel")

    def test_controller_eof(self):
        self.fault("eof")

    def test_single_use_grant_expiry_after_dispatch(self):
        self.fault("expiry")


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


class Channels(Resident, AgentFixture):
    def delayed_tool(self):
        # Hold the tool adapter open after EOF, past its cooperative grace.
        marker = self.root / "closing"
        self.binding["tool"]["args"][2:2] = ["-c", """
import runpy, sys, time
from pathlib import Path
marker = Path(sys.argv[1])
sys.argv = sys.argv[2:]
runpy.run_path(sys.argv[0], run_name="__main__")
marker.touch()
time.sleep(10)
""", str(marker)]
        return marker

    def break_reply(self, chat):
        # Break the pipe protocol on demand, after the unmodified adapter
        # has saved its result. Leave the process alive for forced teardown.
        marker = self.root / "malformed"
        fixture = self.root / "malformed.py"
        source = ADAPTER.read_text()
        self.assertEqual(source.count("    send(result)"), 1)
        fixture.write_text(source.replace("    send(result)", """
    if Path(%r).exists():
        send(b"{")
        time.sleep(10)
    else:
        send(result)""" % str(marker)))
        chat["args"][2] = str(fixture)
        chat["dependencies"] = [str(fixture)]
        return marker

    def exercise(self, direct):
        # Seed both slots on the same resident supervisor. Only Windows
        # can establish that each idle adapter owns a one-process job.
        reuse = os.name == "nt"
        chat = self.binding["inference"]
        fault = self.break_reply(chat)
        if reuse:
            closing = self.delayed_tool()
        self.start()
        self.cli(*self.run_agent)
        self.cli(*self.resume, "--steps", "3")
        previous_id = self.e
        previous = self.show()
        prior = list(frames(self.home, previous["operations"][0]["id"]))
        self.assertEqual([r["data"]["adapter_retained"] for r in prior
                          if r["event"] == "call_observed"], [reuse] * 6)
        if reuse:
            import _winapi
            owners = [r["data"]["adapter_pid"] for r in prior if r["event"] == "call_intent"][-2:]
            handles = []
            for pid in owners:
                handle = _winapi.OpenProcess(_winapi.SYNCHRONIZE, False, pid)
                self.addCleanup(_winapi.CloseHandle, handle)
                handles.append(handle)
            self.assertFalse(closing.exists())
        if direct:
            self.example = EX
            self.binding = self.cli("bind", "chat.1", MODULE, "--checker-key")
            self.binding["inference"] = chat
            self.profile.write_text(json.dumps(self.binding))
            self.cli("catalog", "register", EX / "definitions.json")
            ServiceFixture.start(self)
            command = [*self.resume, "--steps", "1"]
        else:
            self.start()
            command = self.run_agent
        fault.touch()
        command = [*command, "--command-id", "7"*32]
        receipt = self.cli(*command)
        state = self.show()
        rows = list(frames(self.home, state["operations"][0]["id"]))
        self.assertEqual(rows[0]["data"]["supervisor_pid"], prior[0]["data"]["supervisor_pid"])
        active = rows[0] if direct else rows[-2]
        self.assertEqual(active["data"]["adapter_session"], "reused" if reuse else "fresh")
        if reuse:
            self.assertEqual(active["data"]["adapter_pid"], owners[1])
            self.assertTrue(closing.exists())
            for handle in handles:
                self.assertEqual(_winapi.WaitForSingleObject(handle, 0), _winapi.WAIT_OBJECT_0)
        last = rows[-1]
        self.assertTrue(last["data"]["local_ceased"])
        if direct:
            self.assertEqual(last["event"], "stop")
            self.assertEqual(last["data"]["cessation"], "unconfirmed")
        else:
            self.assertEqual(last["event"], "finished")
            self.assertEqual(last["data"]["diagnostic"]["phase"], "service_reply")
            self.assertEqual(last["data"]["failure"], "unconfirmed")
            self.assertEqual(state["tool_budget"]["consumed"], 1)
        call, = state["inference_calls"]
        self.assertEqual((call["allocation"], call["slot"]), ("unresolved", "held"))
        self.assertEqual(state["inference_budget"]["committed"], 1)
        self.assertEqual(state["inference_budget"]["consumed"], 0)
        op = call["operation"]
        self.assertTrue((self.journal / op / "finished").is_file())
        self.stop()
        self.serve()
        self.assertEqual(self.cli(*command), receipt)
        self.assertEqual(self.show()["inference_calls"], [call])
        reconcile = ["experiment", "reconcile", self.e, op, "--command-id", "8"*32]
        self.assertEqual(self.cli(*reconcile), self.cli(*reconcile))
        after = self.show()
        self.assertEqual(after["runs"], state["runs"])
        self.assertEqual(after["inference_calls"][0]["slot"], "released")
        self.assertEqual(after["inference_budget"]["committed"], 0)
        self.assertEqual(after["inference_budget"]["consumed"], 1)
        charge, = [c for c in after["charges"] if c["unit"] == "requests"]
        self.assertEqual((charge["operation"], charge["verified"]), (op, 1))
        self.assertEqual(len(self.server.requests), 4)
        self.assertEqual(self.cli("experiment", "show", previous_id)["charges"], previous["charges"])
        self.cli("integrity")

    def test_direct_unreadable_reply(self):
        self.exercise(True)

    def test_wasm_unreadable_reply(self):
        self.exercise(False)


class NegativeConfirmation(Resident, AgentFixture):
    def test_negative_teardown_keeps_parent_and_settles_only_the_late_call(self):
        # Cancel after the counting fixture persisted a reply but before delivery.
        self.binding["inference"]["persistent"] = False
        op = self.hold_reply(True)
        before = self.show()
        parent = before["operations"][0]["id"]
        self.assertEqual([r["id"] for r in test_agent.Agent.check_parent(self, before)], [op])
        witness = self.root / "checkpoints" / "allocations" / (parent + ".log")
        end = time.monotonic() + 4
        while len(witness.read_bytes().partition(b"!")[2]) <= 64:
            self.assertLess(time.monotonic(), end)
            time.sleep(.01)
        self.stop()

        # Synthetic input for the existing pre-acknowledgement suffix reader.
        # This does not simulate an OS failure or modify the admitted prefix.
        rows = list(frames(self.home, parent))
        self.assertEqual(rows[-1]["event"], "call_intent")
        self.assertEqual(rows[-1]["data"]["adapter_session"], "single_use")
        pins, suffix = witness.read_bytes().split(b"!", 1)
        self.assertEqual(len(pins), len(rows) * 64)
        note = json.loads(suffix[64:])
        self.assertIsNone(note["stop_sent"])
        fields = ("owner", "revision", "elapsed_us", "stop_sent", "transport_ceased", "progress")

        def seal():
            binding = ["supervision.teardown/1", parent, len(rows), pins[-64:].decode(),
                       {k: note[k] for k in fields}]
            return hashlib.sha256(json.dumps(binding, separators=(",", ":")).encode()).hexdigest().encode()

        fields += ("restriction",)
        self.assertEqual(suffix[:64], seal())

        def encoded():
            payload = json.dumps(note, sort_keys=True, separators=(",", ":")).encode()
            return pins + b"!" + seal() + payload

        # Exercise historical teardown records without restriction attribution.
        del note["restriction"]
        fields = fields[:-1] + ("stop_failures",)
        note["stop_failures"] = {"chat": {"request_failed": False, "observation": "unavailable"}}
        note["transport_ceased"] = True
        witness.write_bytes(encoded())
        self.cmd, connected = self.offline, self.cmd
        try:
            self.cli("integrity", error="invalid teardown evidence")
        finally:
            self.cmd = connected
        note["transport_ceased"] = False
        negative = encoded()
        witness.write_bytes(negative)
        receipt = self.journal / op / "finished"
        withheld = self.root / "withheld"
        receipt.rename(withheld)
        self.serve()
        reconcile = ["experiment", "reconcile", self.e, op]
        self.cli(*reconcile, error="inference_evidence_unavailable")
        self.cli("experiment", "reconcile", self.e, parent, error="execution_evidence_unavailable")
        held = self.show()
        self.assertEqual(held["inference_calls"], before["inference_calls"])
        call, = held["inference_calls"]
        self.assertEqual((call["operation"], call["slot"], call["allocation"]), (op, "held", "unresolved"))
        self.assertEqual(held["inference_budget"]["committed"], 1)
        self.assertEqual(held["inference_budget"]["consumed"], 0)
        self.assertEqual([r["id"] for r in test_agent.Agent.check_parent(self, held)], [op])

        withheld.rename(receipt)
        command = [*reconcile, "--command-id", "8"*32]
        settled = self.cli(*command)
        self.assertEqual(settled["references"]["reconciliation"], "resolved")
        self.stop()
        self.serve()
        self.assertEqual(self.cli(*command), settled)
        self.cli(*reconcile, "--command-id", "9"*32, error="reconciliation_unavailable")
        after = self.show()
        self.assertEqual(test_agent.Agent.check_parent(self, after), [])
        self.assertEqual(after["runs"], before["runs"])
        self.assertEqual(after["inference_budget"]["committed"], 0)
        self.assertEqual(after["inference_budget"]["consumed"], 1)
        self.assertEqual(after["inference_calls"][0]["slot"], "released")
        charge, = [c for c in after["charges"] if c["unit"] == "requests"]
        self.assertEqual((charge["operation"], charge["verified"]), (op, 1))
        self.assertEqual(len(after["inference_evidence"]), 1)
        self.assertEqual(len(self.server.requests), 1)
        self.assertEqual(witness.read_bytes(), negative)
        self.cli("integrity")


class Reconciliation(Resident, ServiceFixture):
    def setUp(self):
        super().setUp()
        self.binding["inference"]["persistent"] = False

    def assert_accounting(self, view, *, slot, committed, consumed, reports):
        call, = view["inference_calls"]
        op = call["operation"]
        operation, = [row for row in view["operations"] if row["id"] == op]
        charge, = [row for row in view["charges"] if row["unit"] == "requests"]
        reservation, = [row for row in view["reservations"]
                        if row["operation"] == op and row["kind"] == "inference"]
        self.assertEqual(call["allocation"], "consumed" if consumed else "unresolved")
        self.assertEqual(call["slot"], slot)
        self.assertEqual(view["inference_budget"]["committed"], committed)
        self.assertEqual(view["inference_budget"]["consumed"], consumed)
        self.assertEqual(operation["reconciliation"], "resolved" if consumed else "unresolved")
        self.assertEqual(len(view["inference_evidence"]), reports)
        self.assertEqual((charge["operation"], charge["verified"]), (op, consumed))
        self.assertEqual(charge["final"] is not None, bool(consumed))
        self.assertEqual(reservation["released_by"] is not None, slot == "released")

    def assert_same_accounting(self, before, after):
        for key in ("revision", "reservations", "charges", "inference_evidence",
                    "inference_calls", "inference_budget", "runs"):
            self.assertEqual(before[key], after[key], key)

    def test_withheld_confirmation_survives_restart(self):
        observer = ADAPTER.with_name("archive.py")
        inventory = self.root / "inventory.json"
        inventory.write_text("{}")
        self.binding["observer"] = dict(
            program=sys.executable,
            args=["-I", "-B", str(observer), str(self.journal), str(inventory)],
            dependencies=[str(observer), str(ADAPTER), str(ADAPTER.with_name("tool.py"))],
        )
        # Retire the original adapter binding while keeping the observer usable.
        marker = self.root / "binding"
        marker.write_text("fixture")
        self.binding["inference"]["dependencies"].append(str(marker))
        op = self.hold_reply(True)
        files = {path.relative_to(self.journal).as_posix(): hashlib.sha256(path.read_bytes()).hexdigest()
                 for path in (self.journal / op).iterdir()}
        marker.unlink()
        reconcile = ["experiment", "reconcile", self.e, op]
        before = self.show()
        self.assert_accounting(before, slot="held", committed=1, consumed=0, reports=0)

        self.stop()
        self.serve()
        self.cli(*reconcile, error="adapter disconnected")
        held = self.show()
        self.assert_accounting(held, slot="held", committed=1, consumed=0, reports=0)
        for key in ("inference_calls", "reservations", "charges"):
            self.assertEqual(held[key], before[key], key)

        inventory.write_text(json.dumps(files))
        command = [*reconcile, "--command-id", "8" * 32]
        receipt = self.cli(*command)
        self.assertEqual(receipt["references"]["reconciliation"], "resolved")
        settled = self.show()
        self.assert_accounting(settled, slot="released", committed=0, consumed=1, reports=1)
        self.assertEqual(settled["runs"], before["runs"])

        self.stop()
        self.serve()
        self.assertEqual(self.cli(*command), receipt)
        self.cli(*reconcile, "--command-id", "9" * 32, error="reconciliation_unavailable")
        self.assert_same_accounting(settled, self.show())
        self.assertEqual(len(self.server.requests), 1)
        self.cli("integrity")

    def test_duplicate_confirmation_after_restart(self):
        submit = test_inference.Inference.late_report(self)
        first = submit()
        terminal = self.show()
        self.assert_accounting(terminal, slot="held", committed=1, consumed=0, reports=1)

        self.stop()
        self.serve()
        duplicate = submit()
        self.assertNotEqual(first["command_id"], duplicate["command_id"])
        self.assert_same_accounting(terminal, self.show())

        capacity = dict(source_sha="b" * 64, slot_available=True)
        first = submit(**capacity)
        available = self.show()
        self.assert_accounting(available, slot="released", committed=1, consumed=0, reports=2)
        duplicate = submit(**capacity)
        self.assertNotEqual(first["command_id"], duplicate["command_id"])
        self.assert_same_accounting(available, self.show())

        submit(source_sha="c" * 64, usage=dict(prompt_tokens=11, completion_tokens=3, response_sha="d" * 64))
        self.assert_accounting(self.show(), slot="released", committed=0, consumed=1, reports=3)
        self.assertEqual(len(self.server.requests), 1)
        self.cli("integrity")

"""Controller lifetimes, integrity invalidation and concurrent commands."""
import json
import os
import time
import hashlib
import sqlite3
import subprocess
import unittest
from contextlib import contextmanager

from test_inference import ServiceFixture
from test_agent import AgentFixture


class Resident:
    @contextmanager
    def access_outage(self):
        # Deny file creation only in this fresh fixture's access directory.
        # Do not replace watched directories or disturb the controller pipe.
        access = self.root / "checkpoints" / "access"
        before = set(access.iterdir())
        subprocess.run(["icacls", access, "/deny", "*S-1-1-0:(WD)"], check=True, capture_output=True)
        try:
            self.cli("governance", "list", error="access_audit_unavailable")
            yield
            self.assertEqual(before, set(access.iterdir()))
            self.assertIsNone(self.controller.poll())
        finally:
            subprocess.run(["icacls", access, "/remove:d", "*S-1-1-0"], check=True, capture_output=True)

    def change(self, change, *args, error=None):
        path = self.root / "change.json"
        path.write_text(json.dumps(change))
        return self.cli("governance", "apply", path, *args, error=error)

    def setUp(self):
        super().setUp()
        for name in ("inference", "tool"):
            if name in self.binding:
                self.binding[name]["persistent"] = True
        self.profile.write_text(json.dumps(self.binding))
        self.offline = self.cmd.copy()
        self.cmd.insert(1, "--connect")
        self.serve()

    def serve(self):
        p = self.controller = subprocess.Popen(
            [self.offline[0], "--home", self.home, "serve"], env=self.env,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.addCleanup(self.retire, p)
        ready = p.stdout.readline()
        self.assertTrue(ready, p.stderr.read() if not ready else "")
        self.assertTrue(json.loads(ready)["ready"])

    @staticmethod
    def retire(p):
        if p.poll() is None:
            p.kill()
        p.communicate(timeout=10)

    def stop(self):
        self.assertTrue(self.cli("shutdown")["shutdown"])
        self.assertEqual(self.controller.wait(10), 0)

    def background(self, *args):
        p = subprocess.Popen([*self.cmd, *args], env=self.env,
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.addCleanup(self.retire, p)
        return p


class Controller(Resident, ServiceFixture):
    def test_essential_loss_while_direct_preparation_is_live(self):
        self.start()
        path = self.root / "collection.json"
        for body in [dict(schema="collection/1", maximum=64, reserve=64),
                     dict(schema="source/1", registration=dict(id="meter", collector="local", clock="ticks",
                          resource="board", accuracy_ns="1", priority="essential", kinds={"sample":None}))]:
            path.write_text(json.dumps(body))
            self.cli("experiment", "measure", self.e, path)
        self.server.accept.clear()
        worker = self.background(*self.resume, "--steps", "1")
        self.assertTrue(self.server.discovered.wait(6))
        path.write_text(json.dumps(dict(schema="observation/1", source="meter", clock="ticks", event="sample",
                                        resource="board", seq="1", t_ns="1")))
        ack = self.cli("experiment", "ingest", self.e, "meter", path)["references"]
        self.assertEqual(ack["loss"], "storage_limit")
        self.server.accept.set()
        worker.communicate(timeout=15)
        self.assertEqual(self.server.requests, [])
        self.stop()
        self.serve()
        detail = self.cli("experiment", "measurements", self.e, "--detail")
        self.assertEqual(detail["collection"]["blocked"], "essential_loss")
        self.assertEqual(self.show()["inference_budget"]["consumed"], 0)
        self.cli("integrity")

    def test_essential_conflict_after_dispatch(self):
        self.interrupt_source("conflict")

    def test_essential_continuity_break_before_dispatch(self):
        self.interrupt_source("break")

    def test_optional_conflict_preserves_execution(self):
        self.interrupt_source("optional")

    def interrupt_source(self, cause):
        import struct
        self.start()
        path = self.root / "change"
        src = dict(id="probe", collector="local", clock="ticks", resource="board",
                   accuracy_ns="1", priority="optional" if cause == "optional" else "essential",
                   kinds={"sample":None})
        for doc in [dict(schema="collection/1", maximum=4096, reserve=512),
                    dict(schema="source/1", registration=src)]:
            path.write_text(json.dumps(doc))
            self.cli("experiment", "measure", self.e, path)
        def ingest(ts):
            path.write_text(json.dumps(dict(schema="observation/1", source="probe", clock="ticks",
                event="sample", resource="board", seq="1", t_ns=ts)))
            return self.cli("experiment", "ingest", self.e, "probe", path)["references"]
        original = ingest("1")
        preparing = cause == "break"
        gate = self.server.accept if preparing else self.server.release
        gate.clear()
        worker = self.background(*self.resume, "--steps", "1")
        self.assertTrue((self.server.discovered if preparing else self.server.post).wait(6))
        if preparing:
            change = dict(schema="source/1", registration=dict(src, id="replacement",
                          previous="probe", break_reason="restart", priority="optional"))
            body = json.dumps(dict(command_id="6"*32, request=dict(schema="measurement.apply/1",
                              experiment=self.e, change=change))).encode()
            p = subprocess.run([*self.cmd, "command", "submit"], env=self.env, timeout=10,
                               input=struct.pack(">I", len(body))+body, capture_output=True, check=True)
            self.assertEqual(json.loads(p.stdout[4:])["references"]["source"], "replacement")
        else:
            conflict = ingest("2")
            self.assertEqual(conflict["records"][0]["status"], "conflict")
            for ack in (original, conflict):
                raw = (self.home / "measurements" / ack["batch_sha"]).read_bytes()
                self.assertEqual(hashlib.sha256(raw).hexdigest(), ack["batch_sha"])
        if cause == "optional":
            gate.set()
        # Essential failure must stop the supervisor before the service unblocks.
        _, err = worker.communicate(timeout=3)
        self.assertEqual(worker.returncode, 0, err)
        gate.set()
        self.stop()
        self.serve()
        inventory = self.cli("experiment", "measurements", self.e, "--detail")
        self.assertEqual(inventory["collection"]["blocked"], None if cause=="optional" else "essential_loss")
        coverage = inventory["sources"][0]["coverage"]
        self.assertEqual((coverage["broken"],coverage["conflicts"]), (preparing,int(not preparing)))
        view = self.show()
        self.assertEqual(len(self.server.requests), int(not preparing))
        self.assertEqual(view["inference_budget"]["consumed"], int(cause=="optional"))
        if cause=="conflict":
            self.assertEqual(view["inference_budget"]["committed"],1)
            self.assertEqual(view["inference_calls"][0]["slot"],"held")
        self.cli("integrity")

    def test_disconnect_keeps_execution_and_receipt(self):
        self.start()
        self.server.release.clear()
        cmd = "1"*32
        p = self.background(*self.resume, "--command-id", cmd, "--steps", "1")
        self.assertTrue(self.server.post.wait(6))
        p.kill()
        p.wait(5)
        self.assertEqual(self.cli("command", "get", cmd)["command_id"], cmd)
        self.server.release.set()
        until = time.monotonic() + 10
        while self.show()["inference_budget"]["consumed"] == 0:
            self.assertLess(time.monotonic(), until)
        self.stop()
        self.serve()
        self.cli(*self.resume, "--command-id", cmd, "--steps", "1")
        self.cli(*self.resume)
        self.assertEqual(len(self.server.requests), 1)
        self.assertEqual(self.cli("show", self.run_id)["stage"], "agreed")
        self.cli("integrity")

    def test_resource_released_with_external_execution_unknown(self):
        self.binding["inference"]["persistent"] = False
        original = self.server.result
        self.server.result = lambda n: dict(original, id=f"reply-{n}")
        self.hold_reply(True)
        call = self.show()["inference_calls"][0]
        args = ["experiment", "reconcile", self.e, call["operation"]]
        report = {k: call[k] for k in ("operation", "offer_sha", "parameters_sha", "destination")}
        report.update(schema="resource.available/1", source_sha="b"*64, available=True)
        def send(value, error=None):
            (self.root / "held.status").write_text(json.dumps(value))
            return self.cli(*args, error=error)
        for bad in (dict(destination="other"), dict(available=False), dict(offer_sha="0"*64)):
            send(dict(report, **bad), "invalid availability evidence")
        self.assertEqual(self.show()["inference_calls"][0]["slot"], "held")
        send(report)
        send(report)
        first = self.show()
        self.assertEqual(len(first["inference_evidence"]), 1)
        self.assertIsNone(first["inference_evidence"][0]["terminal"])
        self.assertEqual(first["operations"][0]["state"], "unconfirmed")
        self.assertEqual(first["inference_calls"][0]["slot"], "released")
        self.assertEqual(first["inference_budget"]["committed"], 1)
        old = self.e
        pinned = self.profile.read_bytes()
        self.binding["inference"]["args"] = self.binding["inference"]["args"][4:]
        self.profile.write_text(json.dumps(self.binding))
        self.start()
        self.cli(*self.resume, "--steps", "1")
        self.assertEqual(self.show()["inference_budget"]["consumed"], 1)
        self.e = old
        self.assertEqual(self.show()["operations"][0]["state"], "unconfirmed")
        self.profile.write_bytes(pinned)
        (self.root / "held.status").unlink()
        self.cli(*args)
        self.assertEqual(self.show()["inference_budget"]["consumed"], 1)
        self.assertEqual(len(self.show()["inference_evidence"]), 2)
        self.assertEqual(len(self.server.requests), 2)
        self.cli("integrity")

    def test_resource_exclusion_is_per_destination(self):
        self.overlap(False)

    def test_physical_alias_cannot_bypass_held_capacity(self):
        self.overlap(True)

    def overlap(self, alias):
        self.binding["inference"]["persistent"] = False
        self.hold_reply(True)
        self.start()
        self.cli(*self.resume, "--steps", "1", error="inference_capacity_unavailable")
        other = self.root / "alternate"
        other.mkdir()
        for name in ("definitions.json", "preview.json", "key.json"):
            text = (self.example / name).read_text()
            (other / name).write_text(text.replace("@1", "@2").replace("local-chat", "other-chat"))
        self.example = other
        self.cli("catalog", "register", other / "definitions.json")
        adapter = self.binding["inference"]
        adapter["destination"] = "other-chat"
        adapter["args"] = [x if x != "local-chat" else "other-chat" for x in adapter["args"][4:]]
        if alias:
            self.binding["admission"] = dict(resources={"other-chat":"local-chat"})
        self.profile.write_text(json.dumps(self.binding))
        self.start()
        if alias:
            self.cli(*self.resume, "--steps", "1", error="inference_capacity_unavailable")
            self.assertEqual(self.show()["assignments"], [])
            self.assertEqual(len(self.server.requests), 1)
            return
        self.cli(*self.resume, "--steps", "1")
        self.assertEqual(self.show()["inference_budget"]["consumed"], 1)
        self.assertEqual(len(self.server.requests), 2)
        self.cli("integrity")

    def test_cancel_and_restart(self):
        self.start()
        self.server.release.clear()
        p = self.background(*self.resume)
        self.assertTrue(self.server.post.wait(6))
        self.cli("experiment", "cancel", self.e)
        self.assertEqual(p.wait(5), 0, p.stderr.read())
        self.stop()
        self.serve()
        self.assertEqual(self.show()["inference_budget"]["committed"], 1)
        self.assertEqual(self.show()["runs"][0]["state"], "cancelled")
        self.cli("integrity")

    def test_single_writer_and_external_sql(self):
        self.start()
        second = subprocess.run([*self.offline, "experiment", "cancel", self.e],
                                env=self.env, capture_output=True, timeout=5)
        self.assertIn(b"another writer", second.stderr)
        with sqlite3.connect(self.home / "controller.sqlite") as db:
            db.execute("DELETE FROM actor_roles")
        db.close()
        self.cli("experiment", "show", self.e, error="outcome_unknown")
        self.assertNotEqual(self.controller.wait(5), 0)

    def test_atomic_replacement_invalidates_resident_history(self):
        self.start()
        # A rename over an archive can produce just a move-to notification.
        # Use an unrelated source outside the watched directory.
        path = self.home / "recovery" / "00000000000000000001.json"
        staged = self.root / "replaced"
        staged.write_bytes(b"invalid")
        staged.replace(path)
        self.cli("experiment", "show", self.e, error="outcome_unknown")
        self.assertNotEqual(self.controller.wait(5), 0)
        self.assertFalse(self.server.requests)

    def test_changed_history_during_discovery(self):
        self.start()
        self.server.accept.clear()
        p = self.background(*self.resume)
        self.assertTrue(self.server.discovered.wait(6))
        archive = self.home / "recovery" / "00000000000000000001.json"
        archive.write_bytes(b"invalid")
        self.server.accept.set()
        self.assertNotEqual(p.wait(6), 0)
        self.assertNotEqual(self.controller.wait(5), 0)
        self.assertFalse(self.server.requests)


class Governed(Resident, AgentFixture):
    @unittest.skipUnless(os.name == "nt", "Windows directory-only ACL fault")
    def test_restriction_replay_and_recovery(self):
        self.start()
        grants = self.cli("governance", "list")["grants"]
        grant, = [g for g in grants if g["subject"] == "coder" and g["action"] == "execute"]
        revoke = dict(schema="grant.revoke/1", grant=grant["grant"], revision=grant["revision"])
        issue = dict(schema="grant.issue/1", subject="coder", action="execute",
                     target=self.e, expires=int(time.time())+3600)
        cmd = ("--command-id", "3"*32)
        with self.access_outage():
            self.cli("--on-behalf-of", "coder", "experiment", "cancel", self.e, error="access_audit_unavailable")
            self.change(dict(revoke, revision=1), error="access_audit_unavailable")
            self.change(issue, error="access_audit_unavailable")
        self.assertEqual(grants, self.cli("governance", "list")["grants"])
        self.assertEqual(self.show()["runs"][0]["state"], "pending")
        with self.access_outage():
            receipt = self.change(revoke, *cmd)
            self.change(revoke, *cmd, error="access_audit_unavailable")
            self.change(issue, *cmd, error="access_audit_unavailable")
            reconcile = dict(schema="restriction.reconcile/1", command=receipt["command_id"])
            self.change(reconcile, error="access_audit_unavailable")
        self.assertEqual(receipt["restriction"]["recording"], "pending")
        self.assertEqual(self.cli("governance", "audit")["pending_restrictions"], [receipt["restriction"]])
        self.assertEqual(self.cli("governance", "audit", "--actor", "coder")["pending_restrictions"], [])
        self.assertEqual(self.change(revoke, *cmd), receipt)
        self.change(issue, *cmd, error="command_conflict")
        self.change(revoke, error="stale_or_protected_grant")
        self.change(issue)
        self.stop()
        self.serve()
        self.cli(*self.run_agent, error="restriction_pending")
        self.assertFalse(self.server.requests)
        self.assertEqual(self.show()["assignments"], [])
        self.assertEqual(self.change(reconcile)["reconciled"], receipt["command_id"])
        self.assertEqual(self.cli("governance", "audit")["pending_restrictions"], [])
        self.change(reconcile, error="restriction_not_pending")
        self.cli(*self.run_agent)
        self.assertEqual(len(self.server.requests), 3)
        self.cli("integrity")

    def test_revoke_during_discovery(self):
        self.start()
        self.server.accept.clear()
        p = self.background(*self.run_agent)
        self.assertTrue(self.server.discovered.wait(6))
        self.policy("deny")
        self.server.accept.set()
        self.assertEqual(p.wait(5), 0, p.stderr.read())
        self.assertEqual(self.cli("show", self.run_id)["failure"]["reason"], "revoked")
        self.assertFalse(self.server.requests)
        self.assertEqual(self.show()["inference_budget"]["committed"], 0)
        self.cli("integrity")

    def test_reuse_and_journal_verification(self):
        self.start(2)
        for _ in range(2):
            self.cli(*self.run_agent)
            self.cli(*self.resume, "--steps", "3")
        rows = self.show()["agent_calls"]
        self.assertEqual(len(rows), 12)
        supervisors = set()
        adapters = set()
        for op in {row["parent"] for row in rows}:
            path = self.home / "supervisor" / (op + ".log")
            data = path.read_bytes()
            previous = hashlib.sha256(op.encode()).hexdigest()
            chain = bytearray()
            kinds = ["received", "accepted", "dispatch_intent"]
            kinds += ["reserved", "call_intent", "call_observed"] * 6 + ["finished"]
            for i, kind in enumerate(kinds, 1):
                n = int.from_bytes(data[:4], "big")
                raw, data = data[4:4+n], data[4+n:]
                item = json.loads(raw)
                self.assertEqual((item["sequence"], item["event"], item["previous"]), (i, kind, previous))
                previous = hashlib.sha256(raw).hexdigest()
                chain.extend(previous.encode())
                if i == 1:
                    supervisors.add(item["data"]["supervisor_pid"])
                if kind == "call_intent":
                    adapters.add(item["data"]["adapter_pid"])
                if kind == "call_observed" and os.name == "posix":
                    self.assertFalse(item["data"]["adapter_retained"])
            self.assertFalse(data)
            self.assertEqual((self.root / "checkpoints" / "allocations" / path.name).read_bytes(), chain + b"!")
            calls = [row for row in rows if row["parent"] == op]
            self.assertEqual(len({row["reserved_revision"] for row in calls}), 1)
            self.assertEqual(len({row["observed_revision"] for row in calls}), 1)
            self.assertEqual(calls[0]["observed_revision"] - calls[0]["reserved_revision"], 1)
        self.assertEqual(len(supervisors), 1)
        self.assertNotIn(self.controller.pid, supervisors)
        self.assertEqual(len(adapters), 2 if os.name == "nt" else len(rows))
        with sqlite3.connect(self.home / "controller.sqlite") as db:
            self.assertEqual(db.execute("SELECT seq,count(*) FROM supervisor_checkpoints WHERE revision IS NOT NULL GROUP BY seq").fetchall(), [(22, 2)])
        db.close()
        self.cli("integrity")
        path.write_bytes(path.read_bytes()[:-1])
        self.cli("experiment", "show", self.e, error="outcome_unknown")
        self.assertNotEqual(self.controller.wait(5), 0)

    def test_controller_loss_stops_worker_and_retains_commitment(self):
        marker = self.root / "active"
        args = self.binding["tool"]["args"]
        args[-1:] = ["-c", """
import sys,time
from pathlib import Path
flag=Path(sys.argv[1])
flag.touch()
time.sleep(15)
flag.write_text("escaped")
""", str(marker)]
        self.start()
        p = self.background(*self.run_agent)
        end = time.monotonic()+8
        while not marker.exists():
            self.assertLess(time.monotonic(), end)
            time.sleep(.02)
        op = self.show()["supervisor_allocation"]["latest_call"]
        self.controller.kill()
        self.controller.wait(5)
        self.assertNotEqual(p.wait(5), 0)
        stopped = self.journal / op / "stopped"
        end = time.monotonic()+3
        while not stopped.exists() or not stopped.stat().st_size:
            self.assertLess(time.monotonic(), end)
            time.sleep(.02)
        self.assertTrue(json.loads(stopped.read_bytes())["disconnected"])
        self.assertEqual(marker.read_bytes(), b"")
        self.serve()
        self.cli(*self.resume)
        state = self.show()
        self.assertEqual(state["tool_budget"]["committed"], 1)
        self.assertEqual(state["agent_calls"][0]["tool_slot"], "held")
        self.assertFalse(self.server.requests)
        self.cli("integrity")

    def test_supervisor_loss_does_not_repeat_dispatch(self):
        import os
        import signal
        self.start(2)
        self.server.release.clear()
        client = self.background(*self.run_agent)
        self.assertTrue(self.server.post.wait(10))
        view = self.show()
        allocation = view["supervisor_allocation"]
        self.assertEqual(allocation["last_event"], "call_intent")
        self.assertEqual(view["inference_budget"]["committed"], 6)
        self.assertEqual(view["inference_budget"]["in_flight"], 1)
        for name in ("inference_budget", "tool_budget"):
            b = view[name]
            self.assertEqual(b["allocated"], b["committed"] + b["consumed"] + b["available"])
        path = self.home / "supervisor" / (allocation["operation"] + ".log")
        raw = path.read_bytes()
        first = json.loads(raw[4:4+int.from_bytes(raw[:4], "big")])
        self.assertEqual(first["operation"], allocation["operation"])
        supervisor = first["data"]["supervisor_pid"]
        self.assertNotIn(supervisor, (self.controller.pid, os.getpid()))
        os.kill(supervisor, signal.SIGTERM)
        self.assertEqual(client.wait(8), 0)
        self.server.release.set()
        self.stop()
        self.serve()
        self.cli(*self.resume, "--steps", "1")
        v = self.show()
        self.assertEqual(v["tool_budget"]["consumed"], 1)
        self.assertEqual(v["inference_budget"]["committed"], 1)
        self.assertEqual(v["inference_calls"][0]["slot"], "held")
        self.assertEqual(v["inference_calls"][0]["operation"], allocation["latest_call"])
        method, = [r for r in v["reservations"] if r["kind"] == "method"]
        self.assertEqual(method["operation"], allocation["operation"])
        self.assertIsNone(method["released_by"])
        self.assertEqual(len(self.server.requests), 1)
        self.cli(*self.run_agent, error="inference_capacity_unavailable")
        self.cli("integrity")

    def test_stale_allocation_witness_blocks_cold_recovery(self):
        self.start()
        self.cli(*self.run_agent)
        op = self.show()["agent_calls"][0]["parent"]
        self.stop()
        witness = self.root / "checkpoints" / "allocations" / (op + ".log")
        witness.write_bytes(witness.read_bytes()[:-65] + b"!")
        result = subprocess.run([*self.offline, "integrity"], env=self.env, capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b"allocation journal gap", result.stderr)

    def test_guest_harness(self):
        import shutil
        from pathlib import Path
        node = shutil.which("node")
        harness = self.module.with_name("isobench_supervision.wasm")
        if not node or not harness.exists():
            self.skipTest("requires Node and the portable harness build")
        bridge = Path(__file__).resolve().parents[1] / "adapters" / "workload.mjs"
        def sha(path):
            return hashlib.sha256(path.read_bytes()).hexdigest()
        self.binding["workload"] = dict(program=node, harness=str(harness), bridge=str(bridge),
            dependencies=[str(self.module)], args=[str(bridge), str(harness), sha(harness),
                                                  str(self.module), sha(self.module)])
        self.start(2)
        self.cli(*self.run_agent)
        self.cli(*self.resume, "--steps", "3")
        self.assertEqual(self.cli("show", self.run_id)["assessment"], [["latest", "pass"]])
        self.assertEqual(len(self.show()["agent_calls"]), 6)
        self.cli(*self.run_agent, error="guest_capacity_unavailable")
        self.assertEqual(self.show()["runs"][1]["state"], "pending")
        self.binding["workload"]["args"][-1] = "0"*64
        self.profile.write_text(json.dumps(self.binding))
        self.cli(*self.run_agent, error="installation_changed")
        self.assertEqual(len(self.server.requests), 3)

    def test_tampering_while_delegated_stops_admission(self):
        self.start()
        self.server.accept.clear()
        p = self.background(*self.run_agent)
        self.assertTrue(self.server.discovered.wait(10))
        archive = self.home / "recovery" / "00000000000000000001.json"
        archive.write_bytes(b"changed")
        self.assertNotEqual(p.wait(8), 0)
        self.assertNotEqual(self.controller.wait(5), 0)
        self.server.accept.set()
        self.assertFalse(self.server.requests)

    def test_access_record_removal_invalidates_writer(self):
        self.start()
        access = self.root / "checkpoints" / "access"
        next(access.glob("*.json")).rename(self.root / "missing")
        self.cli("experiment", "show", self.e, error="outcome_unknown")
        self.assertNotEqual(self.controller.wait(5), 0)
        self.assertFalse(self.server.requests)

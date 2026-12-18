"""Rehearse a verified upgrade with the pinned offline controller on synthetic stores."""
import json
import os
import sqlite3
import subprocess
from contextlib import closing
from unittest.mock import patch

import test_inference
from test_agent import AgentFixture
from test_inference import ServiceFixture


class Upgrade:
    def setUp(self):
        self.original = os.environ.get("ISOBENCH_RC21")
        if not self.original:
            self.skipTest("set ISOBENCH_RC21 to the runtime-consolidation-2.1 executable")
        version = subprocess.check_output([self.original, "--version"], text=True).strip()
        self.assertEqual(version, "isobench 0.9.4-consolidation.2.1")
        with patch.object(test_inference, "BIN", self.original):
            super().setUp()

    def upgrade(self):
        before = self.show()
        snapshot = self.root / "snapshot"
        self.cli("integrity", "--snapshot", snapshot)
        self.cmd[0] = str(test_inference.BIN)
        self.assertEqual(self.show(), before)
        self.cli("governance", "init", error="requires integrity --upgrade")
        self.cli("integrity", "--upgrade")
        self.cli("integrity")
        with closing(sqlite3.connect(self.home / "controller.sqlite")) as db:
            self.assertEqual(db.execute("PRAGMA user_version").fetchone(), (1000,))
            self.assertEqual(db.execute("PRAGMA foreign_key_check").fetchall(), [])
        after = self.show()
        for key in ("operations", "runs", "tasks", "assignments", "activities", "accounting",
                    "inference_budget", "tool_budget", "tool_evidence", "inference_evidence"):
            self.assertEqual(before.get(key), after.get(key), key)
        for key in ("inference_calls", "agent_calls"):
            self.assertEqual(before.get(key), after.get(key))
        return after


class InferenceUpgrade(Upgrade, ServiceFixture):
    def test_held_with_outstanding_charge(self):
        op = self.hold_reply(True)
        view = self.upgrade()
        self.assertEqual(view["reservations"][0]["operation"], op)
        self.assertIsNone(view["reservations"][0]["released_by"])
        self.assertIsNone(view["charges"][0]["final"])
        old = self.e
        self.start()
        self.cli(*self.resume, error="inference_capacity_unavailable")
        self.cli("experiment", "reconcile", old, op)
        self.assertEqual(len(self.server.requests), 1)
        self.cli("integrity")

    def test_sealed_record_and_verified_usage(self):
        self.start()
        self.cli(*self.resume)
        seal = self.cli("show", self.run_id)["record_sha"]
        folder = self.root / "export"
        self.cli("export", self.run_id, folder, "--include-protected")
        self.cli("check", folder, "--expect", seal)
        view = self.upgrade()
        self.assertEqual(view["charges"][0]["verified"], 1)
        self.assertEqual(self.cli("show", self.run_id)["record_sha"], seal)
        self.cli("check", folder, "--expect", seal)


class ToolUpgrade(Upgrade, AgentFixture):
    def test_released_with_outstanding_charge(self):
        op = self.hold_reply(True, "tool")
        call = self.show()["agent_calls"][0]
        report = {k: call[k] for k in ("operation", "offer_sha", "parameters_sha")}
        report.update(schema="resource.available/1", destination="development-db",
                      source_sha="b"*64, available=True)
        path = self.root / "held.status"
        path.write_text(json.dumps(report))
        args = ["experiment", "reconcile", self.e, op]
        receipt = self.cli(*args, "--command-id", "7"*32)
        view = self.upgrade()
        self.assertEqual(self.cli(*args, "--command-id", "7"*32), receipt)
        self.assertEqual(view["reservations"][0]["released_by"], "legacy")
        self.assertIsNone(view["charges"][0]["final"])
        self.assertEqual(view["tool_budget"]["committed"], 1)
        path.unlink()
        self.cli(*args)
        self.assertEqual(self.show()["tool_budget"]["consumed"], 1)
        self.assertEqual(len(self.show()["agent_calls"]), 1)
        self.cli("integrity")

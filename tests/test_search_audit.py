"""Search authorization groups, current policy and the resident read boundary."""
from contextlib import closing
import hashlib
import json
import os
import sqlite3
import unittest

import test_optimization as opt
from test_inference import ServiceFixture
from test_runtime import Resident


class SearchEvidence(unittest.TestCase):
    def setUp(self):
        self.s = opt.Search("test_promotion")
        self.addCleanup(self.s.doCleanups)
        self.s.setUp()
        self.g = self.s.g
        self.s.open()
        self.access = self.g.guard / "access"

    def groups(self):
        for entry in self.g.cli("governance", "audit", "--actor", "local")["access"]:
            record = entry["record"]
            decision = record["decision"]
            if decision["action"] != "search.checks" or "context" not in decision:
                continue
            self.assertEqual(record["schema"], "access/1")
            self.assertEqual(decision["actor"], "local")
            context = decision["context"]
            self.assertEqual(context["schema"], "search.checks/1")
            path = self.access / (entry["digest"] + ".json")
            self.assertEqual(hashlib.sha256(path.read_bytes()).hexdigest(), entry["digest"])
            checks = context["checks"]
            self.assertTrue(checks)
            self.assertEqual(decision["allowed"], all(c["allowed"] for c in checks))
            for c in checks:
                self.assertIsInstance(c["time"], int)
                chain = context["paths"][c["authority"]]
                if c["allowed"]:
                    self.assertTrue(chain["grants"])
                    self.assertIsNone(c["reason"])
            yield entry, context, path

    def test_scope_replay_policy_and_ordered_denial(self):
        first = self.s.trial("explore", self.s.propose(), "one")
        self.s.score(first)
        second = self.s.trial("explore", self.s.propose(), "two")
        self.s.score(second)
        token = "b" * 32
        offer = self.s.offer(command=token)
        args = ("experiment", "search", self.s.search)
        point = self.g.cli("integrity")
        before = set(self.access.glob("*.json"))
        view = self.g.cli(*args)
        self.assertEqual(len(set(self.access.glob("*.json")) - before), 2)
        self.assertEqual(self.g.cli("integrity"), point)
        self.assertEqual(offer, self.g.cli("command", "get", token)["references"])
        self.assertEqual(len(offer["input"]["feedback"]), 2)
        targets = [first["experiment"], second["experiment"]]
        groups = [(x, c) for x, c, _ in self.groups() if len(c["checks"]) == 6]
        self.assertTrue(any(x["transaction"] for x, _ in groups))
        self.assertGreaterEqual(sum(not x["transaction"] for x, _ in groups), 2)
        for entry, context in groups:
            self.assertCountEqual([(c["target"], c["action"]) for c in context["checks"]],
                                  [(t, a) for t in targets for a in ("read", "evaluate", "analyze")])
            self.assertEqual(len(context["paths"]), 3)
            if entry["transaction"] is None:
                self.assertEqual(entry["record"]["head"], point["digest"])
        rev = self.g.policy("evaluate", "deny", target=targets[1])["revision"]
        self.g.cli(*args, error="policy_denied")
        self.g.cli("command", "get", token, error="policy_denied")
        self.s.offer(command=token, error="policy_denied")
        denied = [(e, c) for e, c, _ in self.groups() if not e["record"]["decision"]["allowed"]]
        self.assertEqual(len(denied), 3)
        self.assertEqual(sum(bool(e["transaction"]) for e, _ in denied), 1)
        for _, context in denied:
            checks = context["checks"]
            self.assertTrue(all(c["allowed"] for c in checks[:-1]))
            last = checks[-1]
            self.assertEqual((last["target"], last["action"], last["reason"]),
                             (targets[1], "evaluate", "policy_denied"))
            self.assertIn(rev, context["paths"][last["authority"]]["policies"])
        allow = self.g.policy("evaluate", "allow", target=targets[1])["revision"]
        self.assertEqual(view, self.g.cli(*args))
        self.assertEqual(offer, self.s.offer(command=token))
        self.assertTrue(any(allow in path["policies"] for _, c, _ in self.groups()
                            for path in c["paths"]))
        self.g.cli("integrity")

    def test_missing_group_blocks_committed_history(self):
        self.s.score(self.s.trial("explore", self.s.propose(), "loss"))
        path = next(p for e, c, p in self.groups()
                    if e["transaction"] and c["checks"][0]["target"] != "*")
        missing = self.g.root / "missing"
        path.rename(missing)
        self.g.cli("integrity", error="outcome_unknown")
        self.g.cli("integrity", "--finish-publication", error="outcome_unknown")
        missing.rename(path)
        self.g.cli("integrity")


class ResidentSearch(Resident, ServiceFixture):
    def setUp(self):
        super().setUp()
        self.start()
        self.change = self.root / "search.json"
        self.change.write_text(json.dumps(dict(schema="search.open/1", policy=opt.policy())))
        self.search = self.cli("experiment", "optimize", self.change)["references"]["search"]
        self.query = ("experiment", "search", self.search)

    def test_read_during_service_and_sqlite_contention(self):
        before = self.cli(*self.query)
        self.server.release.clear()
        worker = self.background(*self.resume, "--steps", "1")
        self.assertTrue(self.server.post.wait(6))
        with closing(sqlite3.connect(self.home / "controller.sqlite")) as db:
            db.execute("BEGIN IMMEDIATE")
            try:
                self.assertEqual(before, self.cli(*self.query))
            finally:
                db.rollback()
        self.assertIsNone(worker.poll())
        self.cli("experiment", "optimize", self.change, error="inference_in_progress")
        self.policy("deny", action="analyze", target="*")
        self.cli(*self.query, error="policy_denied")
        self.policy("allow", action="analyze", target="*")
        self.assertEqual(before, self.cli(*self.query))
        self.server.release.set()
        _, err = worker.communicate(timeout=10)
        self.assertEqual(worker.returncode, 0, err)
        self.assertEqual(len(self.server.requests), 1)
        self.assertEqual(self.show()["inference_budget"]["consumed"], 1)
        self.stop()
        self.serve()
        self.assertEqual(before, self.cli(*self.query))
        self.cli("integrity")

    def test_large_family_defers_only_while_servicing_work(self):
        self.change.write_text(json.dumps(dict(schema="search.fork/1", search=self.search,
                                               reason="Exercise the active read limit")))
        for _ in range(64):
            self.cli("experiment", "optimize", self.change)
        before = self.cli(*self.query)
        self.server.release.clear()
        worker = self.background(*self.resume, "--steps", "1")
        self.assertTrue(self.server.post.wait(6))
        self.cli(*self.query, error="controller_busy")
        self.server.release.set()
        _, err = worker.communicate(timeout=10)
        self.assertEqual(worker.returncode, 0, err)
        self.assertEqual(before, self.cli(*self.query))

    @unittest.skipUnless(os.name == "nt", "Windows directory notification queue")
    def test_overflow_stops_search_before_receipt(self):
        guard = self.home.parent / "checkpoints" / "access"
        for i in range(2048):
            stage = guard / f".stage-{i:016x}"
            stage.touch()
            stage.unlink()
        cmd = "6" * 32
        self.cli("experiment", "optimize", self.change, "--command-id", cmd, error="outcome_unknown")
        self.assertNotEqual(self.controller.wait(5), 0)
        self.assertIn(b"watch overflow", self.controller.stderr.read())
        self.serve()
        self.cli("command", "get", cmd, error="receipt_missing")
        self.assertEqual(self.cli(*self.query)["search"], self.search)
        self.cli("integrity")

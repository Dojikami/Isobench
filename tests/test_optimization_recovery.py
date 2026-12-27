"""Whole-home loss at an exact cut and across intervening optimization decisions."""
import hashlib
import json
import unittest

import test_optimization_exposure as exposure
from test_recovery import backup, review
from test_replay import database, earlier


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True).encode()).hexdigest()


class Resumption(unittest.TestCase):
    # Additional iterations exercise the same recovery boundary at a larger cut.
    extra = 0

    def test_full_history_and_pending_work(self):
        fixture = exposure.Exposure("test_catalog_knowledge_and_late_preview_remain_clear")
        self.addCleanup(fixture.doCleanups)
        fixture.setUp()
        s, g = fixture.s, fixture.g
        prior, forward = earlier(g.cli, g.root / "earlier")
        work = fixture.register("known")
        g.actor("reader")
        grant = g.grant("reader", "catalog_read")
        g.cli("catalog", "inspect", work, actor="reader")
        g.revoke(grant)
        run = fixture.ordinary("available")["run"]
        g.grant("reader", "read", run)
        g.cli("report", run, actor="reader")
        s.open(iterations=10+self.extra, trials=16+self.extra, resources=dict(admissions=3*(9+self.extra)),
               selectors=["reader"])
        root = s.search

        def explore():
            offer = s.offer()
            proposal = s.apply("propose", offer=offer["event"], candidate="nearest", reason="Compare")
            return s.trial("explore", proposal["proposal"], "explore")

        def freeze(head):
            return s.apply("freeze", expected=head, candidate="nearest", reason="Require pairs")["comparison"]

        abandoned = explore()
        g.cli("experiment", "cancel", abandoned["experiment"])
        s.apply("abandon", trial=abandoned["trial"], reason="Keep the failed attempt")
        for _ in range(1+self.extra):
            s.score(explore())
        first = freeze(s.root["baseline"])
        val = s.score(s.trial("validate", first, "validation"))
        conf = s.score(s.trial("confirm", first, "fresh"))
        win = s.decide(first, val["trial"], conf["trial"], command="d"*32)
        undo = s.apply("reverse", expected=win["baseline"], restore=s.root["baseline"],
                       reason="Return to the earlier setting")
        peer = s.apply("fork", reason="Second strategy")["search"]
        pending = s.offer(search=peer)
        s.score(explore())
        current = freeze(undo["baseline"])
        pair = s.trial("validate", current, "pending")
        g.policy("resume", "deny", target=pair["reference"]["experiment"])
        def histories():
            return [g.cli("experiment", "search", branch) for branch in (root, peer)]

        before = histories()
        target = g.cli("integrity")
        db = g.home / "controller.sqlite"
        expected = database(db)
        exact = backup(g.cli, g.root / "exact")
        expected_positions = None
        delta = int(target["sequence"]) - int(prior["sequence"])
        self.assertGreater(delta, 50)
        for label, args, replayed in [("exact", exact, 0), ("forward", forward, delta)]:
            g.home.rename(g.root / ("lost-" + label))
            reports = []

            def observe(*call):
                result = g.cli(*call)
                reports.append(result)
                return result

            restore = review(observe, args)
            self.assertFalse(g.home.exists())
            installed = observe(*restore)
            for report in reports:
                self.assertTrue(report["lost_database"] and report["rpo_met"] and report["rto_met"])
                self.assertEqual(report["checkpoint"], target)
                self.assertEqual((report["dispatch"], report["lost_decisions"], report["replayed"]),
                                 (False, 0, replayed))
                if expected_positions is None:
                    expected_positions = report["positions_sha"]
                self.assertEqual(report["positions_sha"], expected_positions)
            self.assertEqual(database(db), expected)
            self.assertEqual(g.cli("integrity"), target)
            self.assertEqual(before, histories())
            self.assertEqual(g.cli("command", "get", "d"*32)["references"], win)
            pos = installed["positions"]["optimization"]
            self.assertEqual(pos["events"], sum(len(b["events"]) for b in before))
            self.assertEqual(pos["revisions"], 3)
            self.assertEqual(pos["families"][0]["baseline"], undo["baseline"])
            self.assertEqual(pos["families"][0]["resources"], before[0]["resources"])
            self.assertEqual(pos["families"][0]["resources"]["admissions"]["available"], 0)
            self.assertEqual(pos["open_proposals"][0]["id"], pending["event"])
            self.assertEqual(pos["open_comparisons"][0]["id"], current)
            self.assertEqual(pos["open_trials"][0]["reference"], pair["reference"]["experiment"])
            self.assertEqual(len(pos["material"]), len(before[0]["trials"]))
            self.assertGreaterEqual(pos["disclosures"]["views"], 1)
            self.assertEqual(pos["disclosures"]["offers"], len(before[0]["proposal_charges"]))
            print(json.dumps(dict(cut=label, initial=prior, checkpoint=target, replayed=replayed,
                                  history_sha=digest(histories()), positions_sha=expected_positions,
                                  events=pos["events"], trials=len(pos["material"]),
                                  verify_ms=reports[0]["elapsed_ms"], restore_ms=installed["elapsed_ms"],
                                  rto_seconds=installed["rto_seconds"], dispatch=installed["dispatch"])))
            self.reports = getattr(self, "reports", {}) | {label: reports}
        g.cli("experiment", "resume", pair["reference"]["experiment"], error="policy_denied")
        g.cli("catalog", "inspect", work, actor="reader", error="grant_denied")
        for arm in (pair, pair["reference"]):
            g.cli("experiment", "cancel", arm["experiment"])
        s.apply("release", trial=pair["trial"], reason="Non-start after restoration")
        self.assertEqual(histories()[0]["resources"]["admissions"]["available"], 6)
        restored = s.trial("validate", current, "known")
        self.assertEqual(restored["cases"], 2)

class HistoricalSearch(unittest.TestCase):
    def verify_history(self, name):
        import os
        from pathlib import Path
        from unittest.mock import patch

        import test_governance as gov
        import test_optimization as opt

        if name not in os.environ:
            self.skipTest("supply pinned controller via " + name)
        old = Path(os.environ[name])
        s = opt.Search("test_promotion")
        self.addCleanup(s.doCleanups)
        with patch.object(gov, "BIN", old):
            s.setUp()
        s.open(resources={})
        comparison = s.freeze()
        g = s.g
        before = g.cli("experiment", "search", s.search)
        command = next(e["command"] for e in before["events"] if e["id"] == comparison)
        receipt = g.cli("command", "get", command)
        g.app[0] = gov.BIN
        s.apply("fork", reason="Cannot reinterpret an old policy", error="historical_search_policy")
        if name == "ISOBENCH_M21":
            s.apply("open", policy=opt.policy(), error="independence_unknown")
        self.assertEqual(g.cli("command", "get", command), receipt)
        self.assertEqual(g.cli("experiment", "search", s.search), before)
        g.cli("integrity")

    def test_pre_tracking_history(self):
        self.verify_history("ISOBENCH_M21")

    def test_pre_ceiling_history(self):
        self.verify_history("ISOBENCH_C12")

"""A single cooperative ceiling over separate, independently cancellable experiments."""
import json
import time

import test_recovery
import test_replay
from test_admission import limit, priced
from test_collaboration import Duo
from test_upgrade import FromM20RC1, Upgrade
from test_workspace_retirement import Custody


class Cooperative(Duo):
    def finance(self, requests=10, calls=4, admissions=2, **units):
        self.binding["admission"].setdefault("limits", {}).update(
            requests=limit(6, 6, 5), calls=limit(6, 6, 2))
        self.pair("normal", mode="cooperative", define=False)
        self.definition["budget"] = dict(admissions=admissions, requests=requests, calls=calls, **units)
        self.apply(**self.definition)
        self.authorize("duo", self.alpha, self.beta)

    def authorize(self, actor, *experiments):
        until = int(time.time()) + 1800
        self.apply("representation.issue/1", actor=actor, action="*", target="*", expires=until)
        for exp in experiments:
            for action in ("read", "resume", "execute"):
                self.apply("grant.issue/1", subject=actor, action=action, target=exp, expires=until)
        for action, target in [("inference", "local-chat"), ("tool", "development-db")]:
            self.apply("grant.issue/1", subject=actor, action=action, target=target, expires=until)

    def resume_member(self, pos, *, error=None):
        experiment = self.alpha if pos == 1 else self.beta
        args = ["--on-behalf-of", "duo", "experiment", "resume", experiment, "--steps", "1"]
        self.cmd[-1] = self.root / f"profile-{pos}.json"
        try:
            if not error:
                return self.background(*args)
            self.cli(*args, error=error)
            state = self.cli("experiment", "show", experiment)
            for field in ("operations", "assignments", "charges", "reservations"):
                self.assertFalse(state[field])
        finally:
            self.cmd[-1] = self.profile

    def accounting(self):
        budget = self.team()["budget"]
        for unit, b in budget["units"].items():
            shares = [s for s in budget["shares"] if s["unit"] == unit]
            self.assertEqual(b["allocated"], self.definition["budget"][unit])
            self.assertEqual(b["available"] + b["committed"] + b["consumed"], b["allocated"])
            self.assertEqual(sum(s["original"] - s["returned"] for s in shares),
                             b["consumed"] + b["committed"])
            self.assertEqual(sum(s["consumed"] for s in shares), b["consumed"])
            self.assertGreaterEqual(b["available"], 0)
        return budget["units"]

    def test_competing_assignments_then_only_unused_share_returns(self):
        self.finance(requests=5)
        self.server.release.clear()
        first = self.resume_member(1)
        self.assertTrue(self.server.post.wait(8))
        before = self.accounting()
        self.assertEqual(before["requests"], dict(allocated=5, consumed=0, committed=5, available=0))
        self.assertEqual(before["calls"]["committed"], 2)
        self.resume_member(2, error="budget_exhausted organization requests")
        self.assertEqual(self.accounting(), before)
        self.assertIsNone(first.poll())
        self.server.release.set()
        self.finish(first)
        self.assertEqual(self.accounting()["requests"]["available"], 4)
        self.finish(self.resume_member(2))
        units = self.accounting()
        self.assertEqual(units["admissions"]["available"], 0)
        self.assertEqual(units["requests"]["consumed"], 2)
        self.assertEqual(units["calls"]["consumed"], 2)
        weights = {s["experiment"]: s["original"] for s in self.team()["budget"]["shares"]
                   if s["unit"] == "requests"}
        self.assertEqual(weights, {self.alpha: 5, self.beta: 4})
        self.assertEqual(len(self.server.requests), 2)
        self.cli("integrity")

    def test_race_for_last_admission_keeps_individual_ceiling(self):
        self.binding["admission"]["actors"] = {"duo": dict(requests=1)}
        self.finance(admissions=1)
        self.server.release.clear()
        clients = [self.resume_member(1), self.resume_member(2)]
        self.assertTrue(self.server.post.wait(8))
        seats = self.team()["assignments"]
        winner, = [i for i, seat in enumerate(seats) if seat["parent"]]
        denied = clients[1-winner]
        _, error = denied.communicate(timeout=8)
        self.assertNotEqual(denied.returncode, 0)
        self.assertIn(b"budget_exhausted organization admissions", error)
        self.assertEqual(self.accounting()["requests"]["committed"], 1)
        self.assertIsNone(clients[winner].poll())
        self.server.release.set()
        self.finish(clients[winner])
        self.assertEqual(self.accounting()["requests"]["consumed"], 1)
        self.assertEqual(self.accounting()["admissions"]["consumed"], 1)
        self.assertEqual(len(self.server.requests), 1)

    def test_current_grant_is_required_even_with_available_funds(self):
        self.finance()
        grants = self.cli("governance", "list")["grants"]
        grant, = [g for g in grants if g["subject"] == "duo" and g["action"] == "resume"
                  and g["target"] == self.alpha]
        self.apply("grant.revoke/1", grant=grant["grant"], revision=grant["revision"])
        self.resume_member(1, error="grant_denied")
        self.assertFalse(self.team()["budget"]["shares"])
        self.finish(self.resume_member(2))
        self.assertEqual(self.accounting()["admissions"]["consumed"], 1)
        self.assertEqual(len(self.server.requests), 1)

    def test_cancellation_removal_restore_and_late_settlement(self):
        held = self.intercept_reply("inference")
        self.finance(requests=1)
        first = self.resume_member(1)
        until = time.monotonic() + 8
        while not held.exists() or not held.stat().st_size:
            self.assertLess(time.monotonic(), until)
            time.sleep(.02)
        op = json.loads(held.read_bytes())["observation"]["operation"]
        self.cli("experiment", "cancel", self.alpha)
        self.finish(first)
        self.apply(**dict(self.definition, previous=self.team()["revision"],
                          members=self.definition["members"][1:], routes=[]))
        before = self.team()
        self.assertTrue(before["assignments"][0]["departed"])
        self.assertEqual(self.accounting()["requests"], dict(allocated=1, committed=1, consumed=0, available=0))
        self.resume_member(2, error="budget_exhausted organization requests")
        self.stop()
        self.cmd = self.offline.copy()
        backup = test_recovery.backup(self.cli, self.root / "backup")
        test_replay.lose_database(self.home)
        self.assertFalse(self.cli(*test_recovery.review(self.cli, backup))["dispatch"])
        self.cmd.insert(1, "--connect")
        self.serve()
        self.assertEqual(self.team(), before)
        self.resume_member(2, error="budget_exhausted organization requests")
        self.report.write_bytes((self.journal / op / "finished").read_bytes())
        args = ["experiment", "reconcile", self.alpha, op, "--command-id", "5"*32]
        receipt = self.cli(*args)
        self.assertEqual(self.cli(*args), receipt)
        self.assertEqual(self.accounting()["requests"], dict(allocated=1, committed=0, consumed=1, available=0))
        self.resume_member(2, error="budget_exhausted organization requests")
        self.assertEqual(len(self.server.requests), 1)
        self.cli("integrity")

    def test_spent_limit_does_not_block_another_organization(self):
        self.finance(admissions=1)
        self.finish(self.resume_member(1))
        self.resume_member(2, error="budget_exhausted organization admissions")
        before = self.accounting()
        self.start()
        self.bind(self.run_id, "2"+"3"*63, 2)
        self.apply("actor.create/1", actor="other", kind="organization", roles=["researcher"])
        self.authorize("other", self.e)
        self.apply(**dict(self.definition, organization="other", routes=[],
                          members=[dict(self.definition["members"][1], run=self.run_id)]))
        self.cli("--on-behalf-of", "other", *self.resume, "--steps", "1")
        self.assertEqual(self.accounting(), before)
        other = self.cli("governance", "team", "other")
        self.assertEqual(other["budget"]["units"]["admissions"]["consumed"], 1)
        self.assertEqual(len(self.server.requests), 2)
        self.cli("integrity")

    def test_additional_units_follow_the_same_charges(self):
        self.binding["admission"].update(priced())
        self.finance(tokens=8192, service_ms=60000, usd_micros=40000)
        self.finish(self.resume_member(1))
        view = self.cli("experiment", "show", self.alpha)
        self.check_balances(view)
        for unit, b in self.accounting().items():
            self.assertEqual(b["consumed"], sum(c["verified"] for c in view["charges"] if c["unit"] == unit))
            self.assertEqual(b["committed"], 0)
        self.assertEqual(self.accounting()["tokens"]["consumed"], 3)


class LegacyTeam(FromM20RC1, Upgrade, Custody, Duo):
    authorize = Cooperative.authorize

    def test_legacy_collective_cannot_gain_new_work_or_rewrite_history(self):
        self.cli("experiment", "cancel", self.e)
        self.pair("team-overwrite", mode="cooperative")
        self.authorize("duo", self.alpha, self.beta)
        self.e, self.run_id = self.alpha, self.first
        self.resume = ["experiment", "resume", self.alpha]
        self.run_agent = ["--on-behalf-of", "duo", *self.resume, "--steps", "1"]
        self.execute(self.run_id, "1"*64, "failed")
        self.preserve()
        self.release()
        self.cli("experiment", "cancel", self.beta)
        before = self.team()
        self.assertEqual(len(before["exchanges"]), 1)
        self.stop()
        self.cmd = self.offline.copy()
        self.upgrade()
        current = self.team()
        self.assertNotIn("budget", current)
        for key in ("history", "assignments", "authority"):
            self.assertEqual(current[key], before[key])
        for key, value in before["exchanges"][0].items():
            self.assertEqual(current["exchanges"][0][key], value)
        smaller = dict(self.definition, routes=[], members=[], previous=before["revision"])
        removed = self.apply(**smaller)
        path = self.root / "proposal.json"
        path.write_text(json.dumps(dict(self.definition, previous=removed["revision"])))
        self.cli("governance", "apply", path, error="organization_budget_required")
        self.cli("integrity")

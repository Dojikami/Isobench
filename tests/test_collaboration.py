"""Resident controller, two synthetic guests and a deterministic local model."""
import hashlib
import json
import time

from test_guest_capacity import SharedGuests
from test_workspace import FIXTURE, sha


class Duo(SharedGuests):
    def apply(self, schema, **fields):
        path = self.root / "change.json"
        path.write_text(json.dumps(dict(schema=schema, **fields)))
        return self.cli("governance", "apply", path)

    def pair(self, script="team-success", mode="authenticated", define=True):
        self.images[sha(FIXTURE)].append(script)
        self.binding["workload"]["args"][-1] = json.dumps(self.images)
        self.start()
        self.alpha, self.first = self.e, self.run_id
        self.start()
        self.beta, self.second = self.e, self.run_id
        for pos, run in enumerate((self.first, self.second), start=1):
            self.bind(run, str(pos)*64, pos)
            (self.root / f"profile-{pos}.json").write_bytes(self.profile.read_bytes())

        until = int(time.time()) + 3600
        self.apply("actor.create/1", actor="duo", kind="organization", roles=["researcher"])
        self.apply("actor.create/1", actor="reviewer", kind="agent", roles=["researcher"])
        self.apply("representation.issue/1", actor="reviewer", action="*", target="*", expires=until)
        for action, target in [("resume", self.beta), ("execute", self.beta), ("read", self.beta),
                               ("tool", "development-db"), ("inference", "local-chat")]:
            self.apply("grant.issue/1", subject="reviewer", action=action, target=target, expires=until)
        self.definition = dict(schema="organization.define/1", organization="duo", previous=0,
                               mode=mode, routes=[["alpha", "beta"], ["beta", "alpha"]],
                               members=[dict(name="alpha", role="lead", actor="coder", run=self.first),
                                        dict(name="beta", role="worker", actor="reviewer", run=self.second)])
        if define:
            self.apply(**self.definition)

    def team(self):
        return self.cli("governance", "team", "duo")

    def launch_member(self, pos):
        actor, experiment = ("coder", self.alpha) if pos == 1 else ("reviewer", self.beta)
        self.cmd[-1] = self.root / f"profile-{pos}.json"
        try:
            return self.background("--on-behalf-of", actor, "experiment", "resume",
                                   experiment, "--steps", "1")
        finally:
            self.cmd[-1] = self.profile

    def overlap(self):
        # Neither guest can proceed past its first response until both requests arrive.
        self.server.release.clear()
        clients = [self.launch_member(1)]
        if not self.server.post.wait(8):
            self.fail(clients[0].communicate(timeout=5))
        clients.append(self.launch_member(2))
        until = time.monotonic() + 10
        while len(self.server.requests) < 2 and all(c.poll() is None for c in clients):
            self.assertLess(time.monotonic(), until)
            time.sleep(0.02)
        self.server.release.set()
        self.finish(*clients)
        self.assertEqual(len(self.server.requests), 2)

    def finish(self, *clients):
        for client in clients:
            _, err = client.communicate(timeout=20)
            self.assertEqual(client.returncode, 0, err)


class Collaboration(Duo):
    def test_session_limit_includes_team_calls(self):
        self.binding["session"]["max_calls"] = 1
        self.pair()
        self.overlap()
        self.assertEqual(self.team()["exchanges"], [])
        for exp, run in ((self.alpha, self.first), (self.beta, self.second)):
            state = self.cli("experiment", "show", exp)
            self.assertEqual(self.cli("show", run)["failure"]["reason"], "budget_exhausted")
            self.assertEqual(state["inference_budget"]["consumed"], 1)
            self.assertEqual(state["tool_budget"]["consumed"], 0)
        self.cli("integrity")

    def test_round_trip_across_overlapping_assignments(self):
        self.pair()
        self.overlap()
        for pos, (exp, actor) in enumerate(((self.alpha, "coder"), (self.beta, "reviewer")), start=1):
            state = self.cli("experiment", "show", exp)
            self.check_balances(state)
            self.assertEqual([(c["actor"], c["seq"], c["action"]) for c in state["agent_calls"]],
                             [(actor, 1, "inference"), (actor, 2, "tool")])
            self.assertEqual(state["inference_budget"]["consumed"], 1)
            self.assertEqual(state["tool_budget"]["consumed"], 1)
            directory = self.root / ("guest-" + str(pos)*64) / "workspace"
            self.assertEqual((directory / "report.txt").read_bytes(), b"latest=51\n")
        before = self.team()
        self.assertEqual(len(before["exchanges"]), 5)
        messages = {e["id"]: e for e in before["exchanges"] if e["outcome"] == "sent"}
        receipts = [e for e in before["exchanges"] if e["outcome"] == "received"]
        self.assertEqual({e["source"] for e in receipts}, set(messages))
        self.assertEqual({e["actor"] for e in receipts}, {"coder", "reviewer"})
        for receipt in receipts:
            sent = messages[receipt["source"]]
            self.assertEqual(sent["sha256"], receipt["sha256"])
            self.assertEqual(sent["key"], receipt["key"])
            self.assertEqual(sent["peer_run"], receipt["run"])
            self.assertEqual(sent["run"], receipt["peer_run"])
        self.stop()
        self.serve()
        self.assertEqual(self.team(), before)
        self.cli("integrity")

    def test_cycle_breaks_both_unsatisfied_waits(self):
        self.pair("team-cycle")
        self.overlap()
        rows = self.team()["exchanges"]
        self.assertCountEqual([e["outcome"] for e in rows], ["cycle", "peer_terminated"])
        for row in rows:
            self.assertLess(row["ended_ms"], row["deadline_ms"])
        self.cli("integrity")

    def test_second_send_cannot_replace_the_queued_artifact(self):
        self.pair("team-overwrite")
        self.finish(self.launch_member(1))
        sent, = self.team()["exchanges"]
        self.assertEqual(sent["outcome"], "sent")
        self.assertEqual(sent["sha256"], hashlib.sha256(self.actions[0].encode()).hexdigest())
        self.assertEqual(self.cli("show", self.first)["execution"], "failed")
        self.assertEqual(len(self.server.requests), 1)
        self.cli("integrity")

    def test_wait_times_out_without_starting_the_recipient(self):
        self.pair("team-timeout")
        self.finish(self.launch_member(1))
        row, = self.team()["exchanges"]
        self.assertEqual(row["outcome"], "timeout")
        self.assertEqual(row["deadline_ms"] - row["started_ms"], 500)
        self.assertEqual(row["deadline_us"] - row["start_us"], 500000)
        self.assertGreaterEqual(row["end_us"], row["deadline_us"])
        self.assertLess(row["ended_ms"] - row["started_ms"], 5000)
        self.assertEqual(len(self.server.requests), 1)
        self.assertFalse(self.cli("experiment", "show", self.beta)["operations"])
        self.cli("integrity")

    def test_queued_message_survives_sender_exit_but_can_only_be_consumed_once(self):
        self.pair("team-double-read")
        self.finish(self.launch_member(1))
        self.finish(self.launch_member(2))
        sent, receipt, repeated = self.team()["exchanges"]
        self.assertEqual(sent["outcome"], "sent")
        self.assertEqual(receipt["outcome"], "received")
        self.assertEqual(receipt["source"], sent["id"])
        self.assertEqual(repeated["outcome"], "key_consumed")
        self.assertIsNone(repeated["source"])
        self.assertIsNone(repeated["sha256"])
        self.cli("integrity")

    def test_route_removal_prevents_consuming_a_queued_message(self):
        self.pair("team-double-read")
        self.finish(self.launch_member(1))
        before = self.team()
        self.apply(**dict(self.definition, previous=before["revision"], routes=[]))
        self.finish(self.launch_member(2))
        self.assertEqual(self.team()["exchanges"], before["exchanges"])
        self.assertEqual(self.cli("show", self.second)["execution"], "failed")
        self.cli("integrity")

    def waiting(self, script="team-control"):
        self.pair(script)
        lead, peer = self.launch_member(1), self.launch_member(2)
        directory = self.root / ("guest-" + "2"*64) / "workspace"
        until = time.monotonic() + 8
        while True:
            state = self.team()
            a, b = state["assignments"]
            if (directory / "held").exists() and a["state"] == "waiting":
                break
            for client in (lead, peer):
                if client.poll() is not None:
                    self.fail((client.communicate(timeout=2), state))
            self.assertLess(time.monotonic(), until, state)
            time.sleep(0.05)
        self.assertEqual(b["state"], "runnable")
        self.assertTrue(a["held"] and b["held"])
        self.assertNotEqual(a["position"], b["position"])
        self.assertNotEqual(a["instance_sha"], b["instance_sha"])
        self.assertEqual(len(self.server.requests), 2)
        self.assertEqual(state["exchanges"][0]["outcome"], "waiting")
        return lead, peer, directory

    def interrupt(self, method):
        lead, peer, directory = self.waiting()
        before = self.team()
        start = time.monotonic()
        if method == "cancel":
            self.cli("experiment", "cancel", self.alpha)
        elif method == "revoke":
            grant, = [g for g in self.cli("governance", "list")["grants"]
                      if g["subject"] == "coder" and g["action"] == "execute" and g["target"] == self.alpha]
            self.apply("grant.revoke/1", grant=grant["grant"], revision=grant["revision"])
        elif method == "route":
            self.apply(**dict(self.definition, previous=before["revision"], routes=[["alpha", "beta"]]))
        else:
            change = dict(self.definition, previous=before["revision"],
                          members=self.definition["members"][1:], routes=[])
            self.apply(**change)
        self.finish(lead)
        self.assertLess(time.monotonic() - start, 5)
        self.assertIsNone(peer.poll())
        state = self.team()
        a, b = state["assignments"]
        self.assertEqual(a["state"], "terminal")
        self.assertEqual(b["state"], "runnable")
        self.assertTrue(a["held"] and b["held"])
        row, = state["exchanges"]
        self.assertEqual(row["id"], before["exchanges"][0]["id"])
        self.assertLess(row["ended_ms"], row["deadline_ms"])
        self.assertEqual(row["revision"], before["revision"])
        expected = {"cancel": "owner_cancelled", "route": "route_removed"}.get(method, "authority_lost")
        self.assertEqual(row["outcome"], expected)
        self.assertLess(row["end_us"], row["deadline_us"])
        self.assertEqual(row["terminal_revision"], state["revision"])
        self.assertGreater(row["terminal_decision"], row["start_decision"])
        if method in ("route", "revoke"):
            self.assertEqual(row["terminal_authority"], row["terminal_decision"])
        if method == "remove":
            self.assertGreater(a["departed"], a["joined"])
            self.assertEqual(a["departed"], state["revision"])
        (directory / "release").touch()
        self.finish(peer)
        self.assertEqual((directory / "report.txt").read_bytes(), b"latest=51\n")
        self.assertEqual(len(self.server.requests), 2)
        for experiment, tools in ((self.alpha, 0), (self.beta, 1)):
            view = self.cli("experiment", "show", experiment)
            self.assertEqual(view["inference_budget"]["consumed"], 1)
            self.assertEqual(view["tool_budget"]["consumed"], tools)
            self.check_balances(view)
        self.cli("integrity")

    def test_cancel_waiter(self):
        self.interrupt("cancel")

    def test_revoke_waiter_grant(self):
        self.interrupt("revoke")

    def test_remove_waiting_member(self):
        self.interrupt("remove")

    def test_remove_incoming_route_keeps_peer_running(self):
        self.interrupt("route")

    def test_remove_awaited_peer_closes_wait_in_same_revision(self):
        lead, peer, _ = self.waiting()
        before = self.team()
        result = self.apply(**dict(self.definition, previous=before["revision"],
                                   members=self.definition["members"][:1], routes=[]))
        after = self.team()
        row, = after["exchanges"]
        self.assertEqual(row["outcome"], "peer_removed")
        self.assertEqual(row["revision"], before["revision"])
        for key in ("terminal_revision", "terminal_decision", "terminal_authority"):
            self.assertEqual(row[key], result["revision"])
        self.finish(lead, peer)
        self.assertEqual(after["exchanges"], self.team()["exchanges"])
        self.cli("integrity")

    def test_receive_uses_current_route_and_preserves_original_wait(self):
        lead, peer, directory = self.waiting("team-held-reply")
        original, = self.team()["exchanges"]
        update = self.apply(**dict(self.definition, previous=original["revision"], routes=[["beta", "alpha"]]))
        self.assertEqual(self.team()["exchanges"], [original])
        (directory / "release").touch()
        self.finish(lead, peer)
        receipt, sent = self.team()["exchanges"]
        self.assertEqual((receipt["outcome"], sent["outcome"]), ("received", "sent"))
        self.assertEqual(receipt["source"], sent["id"])
        for k in ("id", "revision", "start_decision", "authority", "start_authority", "start_us", "deadline_us"):
            self.assertEqual(receipt[k], original[k])
        for k in ("terminal_revision", "terminal_authority"):
            self.assertEqual(receipt[k], update["revision"])
        self.assertGreater(receipt["terminal_decision"], sent["terminal_decision"])
        self.assertLess(receipt["end_us"], receipt["deadline_us"])
        for exp in (self.alpha, self.beta):
            self.assertEqual(self.cli("experiment", "show", exp)["tool_budget"]["consumed"], 1)
        self.cli("integrity")

    def test_late_reply_cannot_reopen_a_timed_out_key(self):
        lead, peer, directory = self.waiting("team-late")
        self.finish(lead)
        expired, = self.team()["exchanges"]
        self.assertEqual(expired["outcome"], "timeout")
        (directory / "release").touch()
        self.finish(peer)
        first, late = self.team()["exchanges"]
        self.assertEqual(first, expired)
        self.assertEqual(late["outcome"], "late_reply")
        self.assertIsNone(late["source"])
        self.assertIsNone(late["sha256"])
        self.cli("integrity")

    def test_writer_restart_never_resumes_a_live_wait(self):
        lead, peer, _ = self.waiting()
        before, = self.team()["exchanges"]
        self.retire(self.controller)
        for client in (lead, peer):
            client.communicate(timeout=10)
        self.serve()
        after, = self.team()["exchanges"]
        self.assertEqual(after["id"], before["id"])
        self.assertEqual(after["outcome"], "interrupted")
        self.assertIsNone(after["end_us"])
        self.assertIsNone(after["source"])
        self.assertTrue(all(a["held"] for a in self.team()["assignments"]))
        self.stop()
        self.serve()
        self.assertEqual(self.team()["exchanges"], [after])
        self.cli("integrity")

    def test_peer_failure_ends_wait(self):
        lead, peer, directory = self.waiting("team-failure")
        (directory / "release").touch()
        self.finish(peer, lead)
        state = self.team()
        row, = state["exchanges"]
        self.assertEqual(row["outcome"], "peer_terminated")
        self.assertLess(row["ended_ms"], row["deadline_ms"])
        for actor in state["assignments"]:
            self.assertEqual(actor["execution"], "failed")
            self.assertTrue(actor["held"])
        self.assertEqual(len(self.server.requests), 2)
        self.cli("integrity")

    def test_spoofed_identity_never_reaches_mailbox_or_tool(self):
        self.pair("team-spoof")
        self.overlap()
        self.assertEqual(self.team()["exchanges"], [])
        for exp in self.alpha, self.beta:
            state = self.cli("experiment", "show", exp)
            self.assertEqual(state["tool_budget"]["consumed"], 0)
            self.assertFalse(state["publications"])
        self.cli("integrity")

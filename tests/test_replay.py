"""Advance a separately retained snapshot through witnessed controller commits."""
from contextlib import closing
import shutil
import sqlite3
import unittest

import test_governance
import test_inference
from test_recovery import backup, lose, review, sha


def database(path):
    # Read quiescent files without creating SQLite sidecars. Preserve the
    # storage classes too, including the distinction between text and blobs.
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro&immutable=1", uri=True)) as db:
        tables = {}
        for name, in db.execute("SELECT name FROM sqlite_schema WHERE type='table'"):
            assert name.isidentifier()
            rows = db.execute(f'SELECT rowid,* FROM "{name}" ORDER BY rowid')
            tables[name] = [tuple((type(v), v) for v in row) for row in rows]
        return tables


def replay_set(cli, dest, base, target):
    args = backup(cli, dest, "--base", base, "--base-sha", sha(base), "--replay-to", target["digest"])
    return [*args, "--base", base]


def recover(case, base, initial, dest, *missing):
    cli = case.cli
    db = case.home / "controller.sqlite"
    pinned = sha(base)
    target = cli("integrity")
    expected = database(db)
    start, end = int(initial["sequence"]), int(target["sequence"])
    case.assertEqual(len(expected["history"]), end)
    request = replay_set(cli, dest, base, target)
    case.assertEqual({p.name for p in dest.iterdir()}, {"recovery.json", "evidence.pack"})

    lose(case.home, "controller.sqlite", "recovery", *missing)
    check = cli("recovery", "verify", *request)
    restore = review(cli, request)
    case.assertFalse(db.exists())
    installed = cli(*restore)
    for report in (check, installed):
        case.assertEqual(report["checkpoint"], target)
        case.assertEqual(report["replay"]["anchor"], initial["digest"])
        case.assertEqual((report["from"], report["through"], report["replayed"]),
                         (start, end, end - start))
        case.assertTrue(report["lost_database"])
        case.assertFalse(report["dispatch"])
        case.assertEqual(report["lost_decisions"], 0)
        case.assertEqual(report["uncovered_confirmed_seconds"], 0)
        case.assertIsNone(report["service_recovery_ms"])
        case.assertLessEqual(report["image_ms"], report["isolated_ms"])
    case.assertEqual(check["positions"], installed["positions"])
    case.assertEqual(sha(base), pinned)
    case.assertEqual(database(db), expected)
    case.assertEqual(cli("integrity"), target)
    return request, restore, installed["positions"]


class Replay(unittest.TestCase):
    def setUp(self):
        g = self.g = test_governance.Governance()
        self.addCleanup(g.doCleanups)
        g.setUp()
        self.e = g.start()["references"]["experiment"]
        g.actor("reader")
        self.grant = g.grant("reader", "read", self.e)
        self.base = g.root / "base"
        self.initial = g.cli("integrity", "--snapshot", self.base)

    def test_replayed_authority_and_later_restriction(self):
        g = self.g
        read = ["experiment", "show", self.e]
        g.cli(*read, actor="reader")
        g.cli("experiment", "resume", self.e)
        g.revoke(self.grant)
        g.policy("resume", "deny", actor="local", target=self.e)
        before = g.cli(*read)
        args, restore, positions = recover(g, self.base, self.initial, g.root / "set",
                                           "records", "reports", "supervisor")
        self.assertEqual((positions["revocations"], positions["policies"]), (1, 1))
        again = g.cli(*restore)
        self.assertFalse(again["lost_database"])
        self.assertEqual(again["positions"], positions)
        self.assertEqual(g.cli(*read), before)
        g.cli(*read, actor="reader", error="grant_denied")
        g.cli("experiment", "resume", self.e, error="policy_denied")

        g.policy("read", "deny", actor="local", target=self.e)
        later = g.cli("integrity")
        g.cli("recovery", "verify", *args, error="stale recovery point")
        g.cli(*restore, error="stale recovery point")
        g.cli(*read, error="policy_denied")
        self.assertEqual(g.cli("integrity"), later)

    def test_rejects_nonadvancing_target_and_rehashed_base(self):
        g = self.g

        def reject(name, base, point, error):
            dest = g.root / name
            g.cli("recovery", "backup", dest, "--rpo-seconds", "3600", "--rto-seconds", "120",
                  "--base", base, "--base-sha", sha(base), "--replay-to", point["digest"], error=error)
            self.assertFalse((dest / "recovery.json").exists())

        reject("same", self.base, self.initial, "invalid recovery range")
        g.revoke(self.grant)
        older = g.cli("integrity")
        g.policy("resume", "deny", actor="reader", target=self.e)
        reject("old", self.base, older, "wrong replay target")
        target = g.cli("integrity")
        # Each copy still advertises the authentic last sequence and digest.
        for name, sql, error in [
            ("actor", "UPDATE actors SET kind='agent' WHERE id='reader'", "database differs"),
            ("ordering", "UPDATE actors SET rowid=99 WHERE id='reader'", "row order mismatch"),
            ("gap", "DELETE FROM history WHERE seq=2", "history gap"),
            ("swap", "UPDATE history SET seq=-seq WHERE seq IN (1,2);"
                     "UPDATE history SET seq=seq+3 WHERE seq<0", "audit mismatch"),
            ("journal", "PRAGMA journal_mode=DELETE", "unsupported recovery journal mode"),
            ("version", "PRAGMA user_version=999", "incompatible controller schema"),
        ]:
            with self.subTest(name=name):
                altered = g.root / (name + ".sqlite")
                shutil.copyfile(self.base, altered)
                with closing(sqlite3.connect(altered)) as db:
                    db.executescript(sql)
                    db.commit()
                reject(name, altered, target, error)
        self.assertEqual(g.cli("integrity"), target)

    def test_missing_or_reordered_intermediate_witness_blocks_installation(self):
        g = self.g
        g.revoke(self.grant)
        g.policy("resume", "deny", actor="reader", target=self.e)
        g.policy("cancel", "deny", actor="reader", target=self.e)
        target = g.cli("integrity")
        args = replay_set(g.cli, g.root / "set", self.base, target)
        lose(g.home, "controller.sqlite", "recovery")
        restore = review(g.cli, args)
        n = int(self.initial["sequence"])
        first, second = [g.guard / f"{n+i:020}.json" for i in (1, 2)]
        saved = g.root / "saved"
        first.rename(saved)
        g.cli(*restore, error="Error")
        self.assertFalse((g.home / "controller.sqlite").exists())
        second.rename(first)
        saved.rename(second)
        g.cli(*restore, error="independent checkpoint mismatch")
        self.assertFalse((g.home / "recovery").exists())
        second.rename(saved)
        first.rename(second)
        saved.rename(first)
        self.assertEqual(g.cli(*restore)["checkpoint"], target)

    def test_later_review_holds_survive_an_older_set_at_the_same_head(self):
        g = self.g
        g.revoke(self.grant)
        args = replay_set(g.cli, g.root / "set", self.base, g.cli("integrity"))
        hold = "a"*64
        g.cli(*review(g.cli, args, holds=[hold]))
        # Preserve the surviving image and its SQLite sidecars together.
        g.home.rename(g.root / "detached")
        self.assertEqual(g.cli("recovery", "verify", *args)["retained_holds"], [hold])
        g.cli(*review(g.cli, args), error="missing retained hold")
        self.assertFalse((g.home / "controller.sqlite").exists())
        restored = g.cli(*review(g.cli, args, holds=[hold]))
        self.assertEqual(restored["retained_holds"], [hold])
        fresh = backup(g.cli, g.root / "next")
        self.assertEqual(g.cli("recovery", "verify", *fresh)["retained_holds"], [hold])

    def test_conflicting_surviving_rowid_is_not_overwritten(self):
        g = self.g
        g.revoke(self.grant)
        args = replay_set(g.cli, g.root / "set", self.base, g.cli("integrity"))
        restore = review(g.cli, args)
        db = g.home / "controller.sqlite"
        with closing(sqlite3.connect(db)) as conn:
            conn.execute("UPDATE actors SET rowid=99 WHERE id='reader'")
            conn.commit()
        changed = database(db)
        g.cli(*restore, error="surviving database mismatch")
        self.assertEqual(database(db), changed)


class Effects(test_inference.ServiceFixture):
    def test_stop_suffix_open_charge_and_later_reconciliation(self):
        base = self.root / "base"
        initial = self.cli("integrity", "--snapshot", base)
        op = self.hold_reply(True)
        self.assertEqual(self.cli("integrity", "--acknowledge-journals")["count"], 1)
        self.cli("experiment", "charge", self.e, op, "--source", "late",
                 "--amount", "9007199254740993", "--unit", "ticks")
        before = self.show()
        self.assertEqual([r["amount"] for r in before["obligations"]], ["9007199254740993"])
        head, = before["supervisor_checkpoints"]
        prefix = head["processed"]["prefix"]
        self.assertEqual(prefix["suffix"]["event"], "stop")
        self.assertIsNone(head["recoverable"])
        log = self.home / "supervisor" / (op + ".log")
        journal = log.read_bytes()
        _, _, pending = recover(self, base, initial, self.root / "pending", "supervisor")
        self.assertEqual(log.read_bytes(), journal)
        self.assertEqual(self.show(), before)
        self.assertEqual([r["id"] for r in pending["unresolved"]], [op])
        self.assertEqual([r["operation"] for r in pending["held"]], [op])
        self.assertEqual([r["operation"] for r in pending["open_charges"]], [op])
        self.assertEqual([r["id"] for r in pending["open_obligations"]],
                         [before["obligations"][0]["id"]])
        self.assertEqual(len(self.server.requests), 1)

        # Advance the recovered state again, this time across both the
        # independent journal acknowledgement and the explicit settlement.
        (self.root / "survivors").rename(self.root / "first-loss")
        base = self.root / "second-base"
        initial = self.cli("integrity", "--snapshot", base)
        self.assertEqual(self.cli("integrity", "--journal-backup", self.root / "journals")["count"], 1)
        reconcile = ["experiment", "reconcile", self.e, op, "--command-id", "8"*32]
        receipt = self.cli(*reconcile)
        self.assertEqual(receipt["references"]["reconciliation"], "resolved")
        after = self.show()
        self.assertEqual(after["supervisor_checkpoints"][0]["recoverable"]["prefix"], prefix)
        self.assertEqual(after["inference_budget"]["consumed"], 1)
        self.assertEqual(after["obligations"], before["obligations"])
        _, _, settled = recover(self, base, initial, self.root / "settled")
        for key in ("held", "open_charges", "unresolved"):
            self.assertEqual(settled[key], [])
        self.assertEqual(settled["effects"], 1)
        self.assertEqual(settled["open_obligations"], pending["open_obligations"])
        self.assertEqual(self.cli(*reconcile), receipt)
        self.assertEqual(self.show(), after)
        self.assertEqual(len(self.server.requests), 1)

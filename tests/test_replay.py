"""Advance a separately retained snapshot through witnessed controller commits."""
from contextlib import closing
import sqlite3
import unittest

import test_governance
import test_inference
import test_lifecycle
import test_measurement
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


def lose_database(home, *missing):
    # Preserve the entire SQLite family off line, including any empty WAL
    # and shared-memory files left by a monitoring read.
    lose(home, *(p.name for p in home.glob("controller.sqlite*")), *missing)


def earlier(cli, dest):
    args = backup(cli, dest)
    check = cli("recovery", "verify", *args)
    return check["checkpoint"], [*args, "--forward", check["verification"]]


def recover(case, initial, request, *missing):
    cli = case.cli
    db = case.home / "controller.sqlite"
    pins = {p: sha(p) for p in request[0].iterdir()}
    target = cli("integrity")
    expected = database(db)
    start, end = int(initial["sequence"]), int(target["sequence"])
    case.assertEqual(len(expected["history"]), end)
    case.assertEqual(set(p.name for p in pins), {"recovery.json", "evidence.pack", "controller.blocks"})
    lose_database(case.home, *missing)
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
    case.assertEqual(pins, {p: sha(p) for p in request[0].iterdir()})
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
        self.initial, self.args = earlier(g.cli, g.root / "set")

    def test_replayed_authority_and_later_restriction(self):
        g = self.g
        read = ["experiment", "show", self.e]
        g.cli(*read, actor="reader")
        g.cli("experiment", "resume", self.e)
        g.revoke(self.grant)
        g.policy("resume", "deny", actor="local", target=self.e)
        before = g.cli(*read)
        args, restore, positions = recover(g, self.initial, self.args, "recovery",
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
        g.cli("recovery", "verify", *args, error="policy_denied")
        g.cli(*restore, error="unverified recovery point")
        g.cli(*read, error="policy_denied")
        self.assertEqual(g.cli("integrity"), later)

    def test_verified_anchor_is_required_and_no_rollback_is_admissible(self):
        g = self.g
        args = self.args
        g.cli("recovery", "verify", *args, error="invalid recovery range")
        _, other = earlier(g.cli, g.root / "other")
        g.revoke(self.grant)
        later = g.cli("integrity")
        g.cli("recovery", "verify", *args[:-1], other[-1], error="unverified recovery base")
        g.cli("recovery", "verify", *args[:-2], error="stale recovery point")
        self.assertEqual(g.cli("integrity"), later)
        # Database-only loss. An older reviewed set and newer commit pins
        # cannot be substituted for a review of the actual replayed head.
        db = g.home / "controller.sqlite"
        lose_database(g.home)
        restore = review(g.cli, args)
        i = restore.index("--approve") + 1
        g.cli(*restore[:i], args[-1], *restore[i+1:], error="unverified recovery point")
        image = args[0] / "controller.blocks"
        data = image.read_bytes()
        image.write_bytes(data[:-1])
        g.cli(*restore, error="Error")
        self.assertFalse(db.exists())
        image.write_bytes(data)
        self.assertEqual(g.cli(*restore)["checkpoint"], later)

    def test_archive_stall_withholds_confirmation_and_blocks_following_work(self):
        g = self.g
        n = int(self.initial["sequence"]) + 1
        collision = g.guard / "forward" / f"{n:020}.pack"
        collision.write_bytes(b"competing publication")
        collision.chmod(0o400)
        request = dict(schema="policy.set/1", action="resume", actor="reader",
                       target=self.e, rule="deny", bound=None)
        g.change(request, error="publication incomplete")
        self.assertEqual(collision.read_bytes(), b"competing publication")
        self.assertTrue((g.home / "recovery" / "publishing").is_file())
        self.assertFalse((g.guard / f"{n:020}.json").exists())
        g.cli("integrity", "--finish-publication", error="Error")
        g.change(request, error="publication unfinished")
        g.cli("recovery", "verify", *self.args, error="stale recovery point")
        collision.rename(g.root / "quarantined")
        cp = g.cli("integrity", "--finish-publication")
        self.assertEqual(int(cp["sequence"]), n)
        g.home.rename(g.root / "original")
        restored = g.cli(*review(g.cli, self.args))
        self.assertEqual(restored["positions"]["policies"], 1)
        self.assertEqual(restored["checkpoint"], cp)
        self.assertEqual(restored["replayed"], 1)

    def test_missing_or_corrupt_independent_payload_and_unpaired_tail(self):
        g = self.g
        g.revoke(self.grant)
        g.policy("resume", "deny", actor="reader", target=self.e)
        cp = g.cli("integrity")
        g.home.rename(g.root / "detached")
        n = int(cp["sequence"])
        pack = g.guard / "forward" / f"{n-1:020}.pack"
        saved = g.root / "saved"
        pack.rename(saved)
        g.cli("recovery", "verify", *self.args, error='"rpo_met":false')
        data = saved.read_bytes()
        for index in [0, -1]:
            pack.write_bytes(data[:index] + bytes([data[index]^1]) + (data[index+1:] if index != -1 else b""))
            pack.chmod(0o400)
            g.cli("recovery", "verify", *self.args, error="mismatch")
            pack.rename(g.root / f"bad-{index}")
        saved.rename(pack)
        tail = g.guard / f"{n+1:020}.intent"
        tail.write_bytes(b"unknown")
        g.cli("recovery", "verify", *self.args, error="stale recovery point")
        tail.rename(g.root / "unpaired")
        self.assertFalse(g.home.exists())
        report = g.cli(*review(g.cli, self.args))
        self.assertEqual(report["checkpoint"], cp)
        self.assertEqual(report["confirmed_through"], n)

    def test_missing_later_evidence_blocks_a_whole_home_repair(self):
        g = self.g
        g.cli("experiment", "resume", self.e)
        expected = database(g.home / "controller.sqlite")
        g.home.rename(g.root / "before")
        files = g.guard / "forward" / "objects"
        entry = next(files.iterdir())
        saved = g.root / "saved"
        entry.rename(saved)
        g.cli("recovery", "verify", *self.args, error="missing recovery evidence")
        saved.rename(entry)
        self.assertFalse(g.home.exists())
        g.cli(*review(g.cli, self.args))
        self.assertEqual(database(g.home / "controller.sqlite"), expected)

    def test_restored_grants_cannot_override_later_export_denial(self):
        g = self.g
        g.policy("export", "deny", target=self.e)
        g.home.rename(g.root / "preserved")
        g.cli("recovery", "verify", *self.args, error="policy_denied")
        self.assertFalse(g.home.exists())

    def test_independent_post_snapshot_summary_with_no_database_advance(self):
        g = self.g
        source = test_lifecycle.Lifecycle("test_missing_targets_do_not_initialize")
        self.addCleanup(source.doCleanups)
        source.setUp()
        source.start()
        source.resume()
        package = source.base / "summary"
        recipient = self.initial["installation"]
        issued = source.cli("portable", "export", source.run_id, package, "--recipient", recipient, "--summary")
        selection = [package, "--expect", issued["manifest_sha"], "--sender", issued["sender"]]
        imported = g.cli("portable", "import", *selection, "--origin", source.guard, "--release", issued["release"])
        name = imported["namespace"]
        args = ["portable", "show", name, "--receipt", imported["receipt"]]
        before = g.cli(*args)
        self.assertFalse(before["authority"])
        g.home.rename(g.root / "original")
        report = g.cli(*review(g.cli, self.args))
        self.assertEqual(report["replayed"], 0)
        self.assertEqual(report["checkpoint"], self.initial)
        self.assertEqual(list((g.home / "imports" / name / "objects").iterdir()), [])
        self.assertEqual(g.cli(*args), before)

    def test_restore_advanced_observations_and_shared_measurement_inputs(self):
        meter = test_measurement.Measurement("test_out_of_order_tail_replay_conflict_and_scope")
        self.addCleanup(meter.doCleanups)
        meter.setUp()
        meter.setup_meter()
        _, args = earlier(meter.cli, meter.root / "prior")
        meter.batch(meter.point(1), meter.point(2))
        meter.close(2)
        meter.compute(test_measurement.metric())
        cut = meter.last
        before = meter.action("measurement", cut)
        meter.home.rename(meter.root / "preserved")
        report = meter.cli(*review(meter.cli, args))
        self.assertGreater(report["replayed"], 0)
        self.assertEqual(meter.action("measurement", cut), before)

    def test_missing_or_reordered_intermediate_witness_blocks_installation(self):
        g = self.g
        g.revoke(self.grant)
        g.policy("resume", "deny", actor="reader", target=self.e)
        g.policy("cancel", "deny", actor="reader", target=self.e)
        target = g.cli("integrity")
        args = self.args
        lose_database(g.home, "recovery")
        restore = review(g.cli, args)
        n = int(self.initial["sequence"])
        first, second = [g.guard / f"{n+i:020}.json" for i in (1, 2)]
        saved = g.root / "saved"
        first.rename(saved)
        g.cli(*restore, error="Error")
        self.assertFalse((g.home / "controller.sqlite").exists())
        second.rename(first)
        saved.rename(second)
        g.cli(*restore, error="Error")
        self.assertFalse((g.home / "recovery").exists())
        second.rename(saved)
        first.rename(second)
        saved.rename(first)
        self.assertEqual(g.cli(*restore)["checkpoint"], target)

    def test_later_review_holds_survive_an_older_set_at_the_same_head(self):
        g = self.g
        g.revoke(self.grant)
        args = self.args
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
        args = self.args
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
        initial, request = earlier(self.cli, self.root / "pending")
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
        _, _, pending = recover(self, initial, request, "supervisor")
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
        initial, request = earlier(self.cli, self.root / "settled")
        self.assertEqual(self.cli("integrity", "--journal-backup", self.root / "journals")["count"], 1)
        reconcile = ["experiment", "reconcile", self.e, op, "--command-id", "8"*32]
        receipt = self.cli(*reconcile)
        self.assertEqual(receipt["references"]["reconciliation"], "resolved")
        after = self.show()
        self.assertEqual(after["supervisor_checkpoints"][0]["recoverable"]["prefix"], prefix)
        self.assertEqual(after["inference_budget"]["consumed"], 1)
        self.assertEqual(after["obligations"], before["obligations"])
        _, _, settled = recover(self, initial, request)
        for key in ("held", "open_charges", "unresolved"):
            self.assertEqual(settled[key], [])
        self.assertEqual(settled["effects"], 1)
        self.assertEqual(settled["open_obligations"], pending["open_obligations"])
        self.assertEqual(self.cli(*reconcile), receipt)
        self.assertEqual(self.show(), after)
        self.assertEqual(len(self.server.requests), 1)

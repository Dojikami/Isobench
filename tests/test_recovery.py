"""Isolated transfer and original-host data loss using disposable stores."""
import hashlib
import json
import shutil
import subprocess
import unittest

import test_lifecycle as life
import test_inference as service
import test_measurement as meter
import test_upgrade
from test_agent import AgentFixture
import test_governance


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def backup(cli, dest, *args):
    result = cli("recovery", "backup", dest, "--rpo-seconds", "3600", "--rto-seconds", "120", *args)
    assert not result["restoration_verified"]
    return [dest, "--receipt", result["receipt"]]


def review(cli, args, **changes):
    check = cli("recovery", "verify", *args)
    assert check["rpo_met"] and check["dispatch"] is False
    policy = args[0].parent / "review.json"
    evidence = policy.with_suffix(".inventory")
    evidence.write_bytes(b"synthetic local inventory")
    document = dict(schema="resumption/1", verification=check["verification"],
                    positions_sha=check["positions_sha"], scope="same_host_retain_all",
                    external_evidence_sha=hashlib.sha256(b"synthetic local inventory").hexdigest(),
                    holds=[], removals=[], reason="Local fault exercise") | changes
    policy.write_text(json.dumps(document))
    return ["recovery", "restore", *args, "--evidence", evidence, "--approve", check["verification"], "--policy", policy]


def lose(home, *names):
    retained = home.parent / "survivors"
    retained.mkdir(exist_ok=True)
    for name in names:
        (home / name).rename(retained / name)


class Installation(unittest.TestCase):
    setUp = life.Lifecycle.setUp
    cli = life.Lifecycle.cli
    experiment = life.Lifecycle.experiment
    start = life.Lifecycle.start
    resume = life.Lifecycle.resume
    show = life.Lifecycle.show

    def test_recovery_and_new_authority(self):
        self.start()
        self.resume()
        before = self.show()
        point = self.cli("integrity")
        args = backup(self.cli, self.base / "copy")
        lose(self.home, "controller.sqlite", "records", "published", "recovery", "reports", "supervisor")
        self.cli("integrity", error="Error")
        restore = review(self.cli, args, holds=["1"*64])
        self.cli(*restore[:-3], "2"*64, *restore[-2:], error="Error")
        evidence = restore[-5]
        evidence.write_bytes(b"substituted inventory")
        self.cli(*restore, error="reconciliation required")
        evidence.write_bytes(b"synthetic local inventory")
        restored = self.cli(*restore)
        self.assertTrue(restored["lost_database"])
        self.assertEqual(restored["checkpoint"], point)
        self.assertEqual(self.show(), before)
        self.assertEqual(self.cli("integrity"), point)
        self.start()
        self.resume()
        self.assertEqual(self.cli("show", self.run_id)["stage"], "agreed")
        self.cli("recovery", "verify", *args, error="stale recovery point")

    def test_recovery_barrier_and_missed_changes(self):
        self.start()
        self.resume()
        args = backup(self.cli, self.base / "copy")
        restore = review(self.cli, args)
        doc = json.loads(restore[-1].read_bytes())
        approval = {k: doc[k] for k in ("verification", "external_evidence_sha", "reason", "holds")}
        approval["review_sha"] = sha(restore[-1])
        marker = self.home / "recovery.pending"
        marker.write_bytes(b"other intent")
        self.cli("integrity", error="recovery pending")
        self.cli(*restore, error="different recovery pending")
        marker.write_bytes(json.dumps(dict(receipt=args[-1], approval=approval),
                                      sort_keys=True, separators=(",", ":")).encode())
        lose(self.home, "published")
        self.cli(*restore)
        self.assertFalse(marker.exists())
        self.cli("integrity")
        segment = sorted((self.home / "recovery").glob("*.json"))[0]
        original = segment.read_bytes()
        changed = self.base / "replacement"
        changed.write_bytes(original[:-1] + b" ")
        changed.replace(segment)
        self.cli("integrity", error="Error")
        segment.write_bytes(original)
        self.cli("integrity")
        last = sorted(self.guard.glob("[0-9]*.json"))[-1]
        last.rename(self.base / "detached")
        self.cli("integrity", error="Error")
        self.cli("recovery", "verify", *args, error="Error")

    def test_earlier_base_and_late_restrictions(self):
        self.start()
        prior = self.base / "snapshot"
        initial = self.cli("integrity", "--snapshot", prior)
        self.resume()
        args = backup(self.cli, self.base / "copy", "--base", prior, "--base-sha", sha(prior))
        self.cli("recovery", "verify", *args, error="wrong recovery base")
        args.extend(["--base", prior])
        doc = self.cli("recovery", "verify", *args)
        self.assertEqual(doc["from"], int(initial["sequence"]))
        self.assertLess(doc["from"], doc["through"])
        old = prior.read_bytes()
        prior.write_bytes(old[:-1] + bytes([old[-1] ^ 1]))
        self.cli("recovery", "verify", *args, error="base snapshot mismatch")
        prior.write_bytes(old)
        lose(self.home, "controller.sqlite")
        self.cli(*review(self.cli, args, removals=["1"*64]), error="removal conflict")
        self.assertFalse((self.home / "controller.sqlite").exists())
        self.cli(*review(self.cli, args))
        self.assertEqual(self.cli("show", self.run_id)["stage"], "agreed")

    def test_reject_damage_missing_log_and_wrong_binding(self):
        self.start()
        self.resume()
        args = backup(self.cli, self.base / "copy")
        for name in ["controller.blocks", "evidence.pack"]:
            f = args[0] / name
            data = f.read_bytes()
            for broken in [data[:-1], data+b"x", data[:12]+bytes([data[12]^1])+data[13:]]:
                f.write_bytes(broken)
                self.cli("recovery", "verify", *args, error="Error")
            f.write_bytes(data)
        old = self.env["ISOBENCH_CHECKPOINTS"]
        copy = self.base / "redirected"
        shutil.copytree(self.guard, copy)
        self.env["ISOBENCH_CHECKPOINTS"] = str(copy)
        self.cli("recovery", "verify", *args, error="receipt binding mismatch")
        self.env["ISOBENCH_CHECKPOINTS"] = old
        slot = next((self.home / "recovery").glob("*.json"))
        raw = slot.read_bytes()
        slot.write_bytes(raw[:-1]+b"x")
        self.cli("recovery", "verify", *args, error="surviving object changed")
        slot.write_bytes(raw)
        self.cli("recovery", "verify", *args)

    def test_no_recovery_during_live_writer_or_with_orphan(self):
        self.start()
        self.resume()
        args = backup(self.cli, self.base / "copy")
        p = subprocess.Popen([*self.cmd[:3], "serve"], env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        try:
            self.assertTrue(json.loads(p.stdout.readline())["ready"])
            self.cli("recovery", "verify", *args, error="publication busy")
        finally:
            p.kill()
            p.communicate(timeout=10)
        orphan = self.home / "supervisor" / ("9"*32 + ".log")
        orphan.write_bytes(b"unowned")
        self.cli("recovery", "backup", self.base / "bad", "--rpo-seconds", "1", "--rto-seconds", "60", error="unaccounted")
        self.cli("recovery", "verify", *args, error="intervening")

    def test_transfer_origin_recipient_and_namespace(self):
        self.start()
        self.resume()
        target = life.Lifecycle("test_missing_targets_do_not_initialize")
        self.addCleanup(target.doCleanups)
        target.setUp()
        target.start()
        local = target.cli("integrity")
        original = target.show()
        folder = self.base / "out"
        result = self.cli("portable", "export", self.run_id, folder,
                          "--recipient", local["installation"], "--include-protected")
        args = [folder, "--expect", result["manifest_sha"], "--sender", result["sender"]]
        self.cli("portable", "inspect", *args, "--recipient", local["installation"])
        self.cli("portable", "inspect", *args, "--recipient", result["sender"], error="recipient")
        proof = ["--origin", self.guard, "--release", result["release"]]
        self.cli("portable", "import", *args, *proof, error="recipient")
        admitted = target.cli("portable", "import", *args, *proof)
        again = target.cli("portable", "import", *args, *proof)
        self.assertNotEqual(admitted["namespace"], again["namespace"])
        self.assertFalse(admitted["authority"])
        show = ["portable", "show", admitted["namespace"], "--receipt", admitted["receipt"]]
        self.assertEqual(target.cli(*show)["selection"], self.run_id)
        self.assertEqual(target.cli("integrity"), local)
        self.assertEqual(target.show(), original)
        target.cli("show", self.run_id, error="Error")
        manifest = folder / "export.json"
        doc = json.loads(manifest.read_bytes())
        doc["coverage"] = "fabricated"
        manifest.chmod(0o600)
        manifest.write_text(json.dumps(doc, sort_keys=True, separators=(",", ":")))
        args[2] = sha(manifest)
        target.cli("portable", "import", *args, *proof, error="unconfirmed export origin")
        request = backup(target.cli, target.base / "saved")
        lose(target.home, "imports")
        target.cli(*review(target.cli, request))
        target.cli(*show)
        dest = target.home / "imports" / admitted["namespace"]
        (dest / "objects" / "unlisted").touch()
        target.cli(*show, error="inventory mismatch")

    def test_unknown_record_is_opaque_and_summary_is_distinct(self):
        self.start()
        self.resume()
        out = self.base / "summary"
        recipient = "2"*32
        result = self.cli("portable", "export", self.run_id, out, "--recipient", recipient, "--summary")
        manifest = out / "export.json"
        record = out / "records/run.jsonl"
        self.assertNotIn("definition", json.loads(record.read_bytes()))
        self.assertEqual(list((out / "objects").iterdir()), [])
        data = json.loads(manifest.read_bytes())
        self.assertNotEqual(data["revision"], data["transformation"]["from"])
        opaque = json.dumps(dict(schema="record/99", run=self.run_id, unknown={"profile":"never-run"})).encode()
        record.chmod(0o600)
        record.write_bytes(opaque + b"\n")
        data["revision"] = hashlib.sha256(opaque).hexdigest()
        data["files"]["records/run.jsonl"].update(length=len(opaque)+1, sha256=sha(record), format="record/99")
        manifest.chmod(0o600)
        manifest.write_text(json.dumps(data, sort_keys=True, separators=(",", ":")))
        args = ["portable", "inspect", out, "--sender", result["sender"], "--recipient", recipient]
        self.cli(*args, "--expect", result["manifest_sha"], error="release digest")
        view = self.cli(*args, "--expect", sha(manifest))
        self.assertFalse(view["readable"])
        self.assertEqual(view["coverage"], "opaque")
        self.assertEqual(record.read_bytes(), opaque+b"\n")


class Effects(service.ServiceFixture):
    def test_stop_suffix_preserves_unknown_and_settlement(self):
        op = self.hold_reply(True)
        self.assertEqual(self.cli("integrity", "--acknowledge-journals")["count"], 1)
        self.cli("integrity", "--journal-backup", self.root / "journals")
        before = self.show()
        entry, = before["supervisor_checkpoints"]
        self.assertEqual(entry["seq"], 2)
        prefix = entry["processed"]["prefix"]
        self.assertEqual(prefix["suffix"]["event"], "stop")
        self.assertEqual(prefix, entry["recoverable"]["prefix"])
        args = backup(self.cli, self.root / "copy")
        lose(self.home, "controller.sqlite", "supervisor")
        self.cli(*review(self.cli, args))
        self.assertEqual(self.show(), before)
        self.assertEqual(before["inference_budget"]["committed"], 1)
        self.cli("experiment", "reconcile", self.e, op)
        self.assertEqual(self.show()["inference_budget"]["consumed"], 1)
        self.assertEqual(len(self.server.requests), 1)
        self.assertEqual(self.cli("integrity", "--acknowledge-journals")["count"], 0)
        tail = self.home / "supervisor" / (op+".log")
        tail.write_bytes(tail.read_bytes().replace(b"unconfirmed", b"xxxxxxxxxxx"))
        self.cli("integrity", error="Error")


class Measurements(unittest.TestCase):
    def test_revocation_replayed_before_restart(self):
        f = test_governance.Governance("test_framed_authority_and_revocation")
        self.addCleanup(f.doCleanups)
        f.setUp()
        e = f.start()["references"]["experiment"]
        f.actor("reader")
        grant = f.grant("reader", "read", e)
        args = ["experiment", "show", e]
        f.cli(*args, actor="reader")
        base = f.root / "earlier"
        f.cli("integrity", "--snapshot", base)
        f.revoke(grant)
        f.policy("backup", "deny")
        flags = ["recovery", "backup", f.root / "copy", "--rpo-seconds", "0", "--rto-seconds", "120"]
        f.cli(*flags, error="policy_denied")
        self.assertFalse(flags[2].exists())
        f.policy("backup", "allow")
        f.cli(*flags, actor="reader", error="requires offline owner")
        request = backup(f.cli, flags[2], "--base", base, "--base-sha", sha(base))
        request.extend(["--base", base])
        lose(f.home, "controller.sqlite", "recovery")
        f.cli(*review(f.cli, request))
        f.cli(*args, actor="reader", error="grant_denied")
        f.cli("experiment", "resume", e)
        f.cli("integrity")

    def test_shared_inputs_verified_and_restored(self):
        f = meter.Measurement("test_out_of_order_tail_replay_conflict_and_scope")
        self.addCleanup(f.doCleanups)
        f.setUp()
        f.setup_meter()
        f.batch(f.point(1), f.point(2))
        f.close(2)
        f.compute(meter.metric())
        a = f.last
        first = f.action("measurement", a, "--replay")
        second = f.calculate(meter.metric())
        self.assertEqual(first["data_sha"], second["data_sha"])
        self.assertNotEqual(first["artifact"], second["artifact"])
        folder = f.root / "exchange"
        result = f.cli("portable", "export", f.run, folder, "--include-protected", "--recipient",
                       "7"*32, "--measurement", a, "--measurement", f.last)
        self.assertEqual(set(result["measurements"]), {a, f.last})
        args = backup(f.cli, f.root / "copy")
        lose(f.home, "measurements")
        f.cli(*review(f.cli, args))
        self.assertEqual(f.action("measurement", a, "--replay"), first)
        data = f.home / "measurements" / first["data_sha"]
        data.chmod(0o600)
        data.write_bytes(b"{}")
        data.chmod(0o400)
        f.action("measurement", a, "--replay", error="measurement evidence changed")
        f.action("measurement", f.last, "--replay", error="measurement evidence changed")


class PreviousController(test_upgrade.Upgrade, AgentFixture):
    source = "ISOBENCH_M15"
    version = "isobench 0.15.0"

    def test_mediation_and_original_action_cut(self):
        self.start()
        self.cli(*self.run_agent)
        self.cli(*self.resume)
        plan = self.root / "change"
        def change(kind, **values):
            plan.write_text(json.dumps(dict(schema=kind+"/1", **values)))
            return self.cli("experiment", "measure", self.e, plan)["references"]

        change("collection", maximum=65536, reserve=8192)
        fmt = meter.fmt("us", 0)
        for name in ["inference", "tool"]:
            change("source", registration=dict(id=name, action=name, collector="local",
                   clock="sequence", accuracy_ns="0", priority="essential", run=self.run_id,
                   capture="service_us", kinds={"service_us":fmt}, qualification=meter.proof()))
            change("capture", source=name)
        change("metric", metric=meter.metric(name="elapsed", event="service_us",
               sources=["tool", "inference"], group="action", output=fmt))
        def cut():
            key = change("compute", name="elapsed", revision=1)["measurement"]
            cmd = ["experiment", "measurement", self.e, key, "--replay"]
            return cmd, self.cli(*cmd)
        cmd, original = cut()
        self.assertEqual(original["schema"], "measurement/1")
        before = self.show()
        self.cmd[0] = str(service.BIN)
        self.assertEqual(self.cli(*cmd), original)
        export = self.root / "transfer"
        self.cli("portable", "export", self.run_id, export, "--recipient", "8"*32,
                 "--include-protected", "--measurement", cmd[3])
        record = json.loads((export / "records/run.jsonl").read_bytes())
        self.assertTrue(record["definition"]["selection"]["resolution"]["executor_mediation"])
        new, result = cut()
        self.assertEqual(result["schema"], "measurement/2")
        self.assertEqual(result["output"], original["output"])
        args = backup(self.cli, self.root / "copy")
        lose(self.home, "controller.sqlite", "measurements", "records", "supervisor")
        self.cli(*review(self.cli, args))
        self.assertEqual(self.cli(*cmd), original)
        self.assertEqual(self.cli(*new), result)
        after = self.show()
        for field in ("agent_calls", "charges", "reservations", "operations", "balances"):
            self.assertEqual(before[field], after[field])
        self.assertEqual(len(self.server.requests), 3)

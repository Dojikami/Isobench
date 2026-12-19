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


def intent(restore, receipt):
    doc = json.loads(restore[-1].read_bytes())
    approval = {k: doc[k] for k in ("verification", "external_evidence_sha", "reason", "holds")}
    approval["review_sha"] = sha(restore[-1])
    return json.dumps(dict(receipt=receipt, approval=approval),
                      sort_keys=True, separators=(",", ":")).encode()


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
        marker = self.home / "recovery.pending"
        marker.write_bytes(b"other intent")
        self.cli("integrity", error="recovery pending")
        self.cli(*restore, error="different recovery pending")
        marker.write_bytes(intent(restore, args[-1]))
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

    def test_interrupted_file_fill_retains_only_inert_stages(self):
        self.start()
        self.resume()
        point = self.cli("integrity")
        args = backup(self.cli, self.base / "copy")
        restore = review(self.cli, args)
        gate = self.home / "writer.lock"
        owner = gate.read_bytes()
        marker = intent(restore, args[-1])
        fenced = owner + hashlib.sha256(marker).hexdigest().encode()
        gate.write_bytes(fenced)
        (self.home / "recovery.pending").write_bytes(marker)
        lost = next((self.home / "supervisor").glob("*.log"))
        original = lost.read_bytes()
        lost.rename(self.base / "log")
        stages = []
        for folder in (lost.parent, self.home / "reports", self.guard / "access"):
            stage = folder / (".stage-" + "aB00"*4)
            stage.write_bytes(b"partial")
            stage.chmod(0o400)
            stages.append(stage)
        # A lookalike, an alias and an actual conflicting survivor all block.
        other = lost.parent / ".stage-short"
        other.touch()
        self.cli(*restore, error="invalid recovery name")
        other.rename(self.base / "short")
        alias = lost.parent / (".stage-" + "b"*16)
        alias.hardlink_to(self.base / "log")
        self.cli(*restore, error="linked evidence")
        alias.unlink()
        alias.mkdir()
        self.cli(*restore, error="invalid staging entry")
        alias.rename(self.base / "unexpected")
        lost.write_bytes(original[:-1] + bytes([original[-1] ^ 1]))
        self.cli(*restore, error="surviving object changed")
        self.assertEqual(gate.read_bytes(), fenced)
        lost.rename(self.base / "altered")
        result = self.cli(*restore)
        self.assertEqual(result["checkpoint"], point)
        self.assertEqual((result["dispatch"], result["lost_decisions"]), (False, 0))
        self.assertEqual(gate.read_bytes(), owner)
        self.assertEqual(lost.read_bytes(), original)
        self.assertTrue(all(p.read_bytes() == b"partial" for p in stages))
        self.assertEqual(self.cli("integrity"), point)
        new = backup(self.cli, self.base / "again")
        self.cli("recovery", "verify", *new)
        self.assertNotIn(".stage-", (new[0] / "recovery.json").read_text())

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
            self.cli("recovery", "verify", *args, error="another writer")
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

    def test_empty_portable_objects_are_authenticated_and_restored(self):
        self.start()
        self.resume()
        dst = life.Lifecycle("test_missing_targets_do_not_initialize")
        self.addCleanup(dst.doCleanups)
        dst.setUp()
        dst.start()
        dst.resume()
        checkpoint = dst.cli("integrity")
        package = self.base / "summary"
        to = checkpoint["installation"]
        issued = self.cli("portable", "export", self.run_id, package, "--recipient", to, "--summary")
        selection = [package, "--expect", issued["manifest_sha"], "--sender", issued["sender"]]
        offline = self.cli("portable", "inspect", *selection, "--recipient", to)
        self.assertEqual(offline["coverage"], "stage_only")
        imported = dst.cli("portable", "import", *selection, "--origin", self.guard,
                           "--release", issued["release"])
        name = imported["namespace"]
        inspect = ["portable", "show", name, "--receipt", imported["receipt"]]
        self.assertEqual(dst.cli(*inspect), offline)
        path = f"imports/{name}/objects"
        objects = dst.home / path
        self.assertEqual(list(objects.iterdir()), [])
        request = backup(dst.cli, dst.base / "set")
        manifest = request[0] / "recovery.json"
        original = manifest.read_bytes()
        doc = json.loads(original)
        self.assertIn(path, doc["directories"])
        doc["directories"].remove(path)
        manifest.chmod(0o600)
        manifest.write_bytes(json.dumps(doc, sort_keys=True, separators=(",", ":")).encode())
        manifest.chmod(0o400)
        dst.cli("recovery", "verify", *request, error="untrusted recovery set")
        manifest.chmod(0o600)
        manifest.write_bytes(original)
        manifest.chmod(0o400)
        (objects / "extra").mkdir()
        dst.cli("recovery", "verify", *request, error="intervening recovery directory")
        (objects / "extra").rename(dst.base / "unexpected")
        objects.rename(dst.base / "empty")
        dst.cli(*inspect, error="inventory mismatch")
        restore = review(dst.cli, request)
        self.assertFalse(objects.exists())
        repaired = dst.cli(*restore)
        self.assertEqual((repaired["absent_files"], repaired["absent_directories"]), (0, 1))
        self.assertEqual(dst.cli(*inspect), offline)
        lose(dst.home, "imports", "controller.sqlite", "records", "recovery")
        result = dst.cli(*review(dst.cli, request))
        self.assertTrue(result["lost_database"])
        self.assertFalse(result["dispatch"])
        self.assertFalse(offline["authority"])
        self.assertEqual(result["checkpoint"], checkpoint)
        self.assertEqual(list(objects.iterdir()), [])
        self.assertEqual(dst.cli(*inspect), offline)
        dst.cli(*inspect[:-1], issued["release"], error="Error")
        dst.cli("show", self.run_id, error="Error")
        (objects / "unlisted").touch()
        dst.cli(*inspect, error="inventory mismatch")

    def test_finish_receipted_import_without_a_second_admission(self):
        self.start()
        self.resume()
        dst = life.Lifecycle("test_missing_targets_do_not_initialize")
        self.addCleanup(dst.doCleanups)
        dst.setUp()
        dst.start()
        point = dst.cli("integrity")
        package = self.base / "issue"
        release = self.cli("portable", "export", self.run_id, package,
                           "--recipient", point["installation"], "--include-protected")
        cmd = ["portable", "import", package, "--sender", release["sender"], "--origin",
               self.guard, "--expect", release["manifest_sha"], "--release", release["release"]]
        admitted = dst.cli(*cmd)
        key, name = admitted["receipt"], admitted["namespace"]
        show = ["portable", "show", name, "--receipt", key]
        resume = [*cmd, "--resume", key]
        original = dst.cli(*show)
        dest = dst.home / "imports" / name
        stage = dst.home / (".import-" + name)
        dest.rename(stage)
        dst.cli(*show, error="Error")
        dst.cli(*resume[:-1], release["release"], error="Error")
        dst.cli(*cmd[:-1], "0"*64, "--resume", key, error="Error")
        dst.cli("--on-behalf-of", "stranger", *resume, error="local_operator_only")
        missing = stage / "records/run.jsonl"
        missing.rename(dst.base / "record")
        dst.cli(*resume, error="Error")
        self.assertFalse(dest.exists())
        (dst.base / "record").rename(missing)
        missing.chmod(0o600)
        dst.cli(*resume, error="invalid evidence file")
        self.assertFalse(dest.exists())
        missing.chmod(0o400)
        dest.mkdir()
        dst.cli(*resume, error="Error")
        self.assertTrue(stage.is_dir())
        dest.rename(dst.base / "conflict")
        self.assertEqual(dst.cli(*resume), admitted)
        self.assertEqual(dst.cli(*resume), admitted)
        self.assertEqual(dst.cli(*show), original)
        self.assertFalse(original["authority"])
        self.assertEqual(dst.cli("integrity"), point)
        audit = dst.cli("governance", "audit")["access"]
        receipts = [r["digest"] for r in audit
                    if (r["record"]["decision"].get("context") or {}).get("schema") == "import/1"]
        self.assertEqual(receipts, [key])
        orphan = dest.parent / ("b"*32)
        orphan.mkdir()
        dst.cli("recovery", "backup", dst.base / "bad", "--rpo-seconds", "0",
                "--rto-seconds", "120", error="transfer inventory mismatch")
        orphan.rename(dst.base / "unowned")
        args = backup(dst.cli, dst.base / "copy")
        lose(dst.home, "imports")
        self.assertFalse(dst.cli(*review(dst.cli, args))["dispatch"])
        self.assertEqual(dst.cli(*show), original)

    def test_restore_fence_survives_marker_boundaries(self):
        self.start()
        self.resume()
        request = backup(self.cli, self.base / "set")
        restore = review(self.cli, request)
        gate = self.home / "writer.lock"
        binding = gate.read_bytes()
        inode = gate.stat().st_ino
        stamp = hashlib.sha256(intent(restore, request[-1])).hexdigest().encode()
        # Model exit after fence sync but before marker publication, or
        # after marker removal and before the final lock truncation.
        gate.write_bytes(binding + stamp[:16])
        self.cli(*restore, error="different recovery pending")
        self.assertEqual(gate.read_bytes(), binding + stamp[:16])
        gate.write_bytes(binding + stamp)
        self.cli("integrity", error="installation lock mismatch")
        self.cli("recovery", "verify", *request, error="different recovery pending")
        policy = restore[-1]
        raw = policy.read_bytes()
        policy.write_bytes(raw + b" ")
        self.cli(*restore, error="different recovery pending")
        self.assertEqual(gate.read_bytes(), binding + stamp)
        policy.write_bytes(raw)
        self.cli(*restore)
        self.assertEqual(gate.read_bytes(), binding)
        self.assertEqual(gate.stat().st_ino, inode)
        self.cli("integrity")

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


class ReceivingInstallation(AgentFixture):
    def test_import_cannot_settle_local_effect_across_restore(self):
        # Hold the worker reply after durable completion. Count actual worker
        # starts separately from the controller's charges and status receipts.
        counter = self.root / "calls"
        self.binding["tool"]["args"][-1:] = [
            "-c", "import sys; open(sys.argv[1], 'a').write('x'); print('ok')", str(counter)]
        op = self.hold_reply(True, "tool")
        self.cli("integrity", "--acknowledge-journals")
        self.cli("integrity", "--journal-backup", self.root / "journals")
        before = self.show()
        self.assertEqual(before["tool_budget"]["committed"], 1)
        self.assertEqual(before["agent_calls"][0]["tool_slot"], "held")
        point = self.cli("integrity")

        source = meter.Measurement("test_out_of_order_tail_replay_conflict_and_scope")
        self.addCleanup(source.doCleanups)
        source.setUp()
        source.setup_meter()
        source.batch(source.point(1), source.point(2))
        source.close(2)
        source.compute(meter.metric())
        package = source.root / "package"
        release = source.cli("portable", "export", source.run, package, "--include-protected",
                             "--measurement", source.last, "--recipient", point["installation"])
        args = [package, "--expect", release["manifest_sha"], "--sender", release["sender"]]
        offline = source.cli("portable", "inspect", *args, "--recipient", point["installation"])
        admitted = self.cli("portable", "import", *args, "--origin", source.g.guard,
                            "--release", release["release"])
        inspect = ["portable", "show", admitted["namespace"], "--receipt", admitted["receipt"]]
        self.assertFalse(admitted["authority"])
        self.assertEqual(self.cli("integrity"), point)
        self.assertEqual(self.show(), before)

        request = backup(self.cli, self.root / "set")
        lose(self.home, "controller.sqlite", "supervisor", "imports", "recovery")
        repaired = self.cli(*review(self.cli, request))
        self.assertFalse(repaired["dispatch"])
        self.assertEqual(repaired["checkpoint"], point)
        self.assertEqual(self.cli(*inspect), offline)
        self.cli("show", source.run, error="Error")
        self.assertEqual(self.show(), before)
        self.assertEqual(counter.read_text(), "x")

        settle = ["experiment", "reconcile", self.e, op, "--command-id", "8"*32]
        receipt = self.cli(*settle)
        self.assertEqual(receipt["references"]["reconciliation"], "resolved")
        self.assertEqual(self.cli(*settle), receipt)
        after = self.show()
        self.assertEqual(after["runs"], before["runs"])
        self.assertEqual(after["tool_budget"]["committed"], 0)
        self.assertEqual(after["tool_budget"]["consumed"], 1)
        self.assertEqual(after["agent_calls"][0]["tool_slot"], "released")
        self.assertEqual(len(after["tool_evidence"]), 1)
        self.assertEqual(counter.read_text(), "x")
        self.assertEqual(self.server.requests, [])
        self.assertEqual(self.cli(*inspect), offline)
        self.cli("recovery", "verify", *request, error="stale recovery point")
        self.cli("integrity")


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

    def test_observation_export_requires_only_scoped_read_and_export(self):
        f = meter.Measurement("test_out_of_order_tail_replay_conflict_and_scope")
        self.addCleanup(f.doCleanups)
        f.setUp()
        f.setup_meter()
        f.batch(f.point(1))
        f.close(1)
        f.compute(meter.metric())
        obs = f.last
        f.compute(meter.work())
        work = f.last
        actor = "meter"  # represented researcher with scoped read

        def export(name, *cuts, error=None):
            folder = f.root / name
            result = f.cli("portable", "export", f.run, folder, "--include-protected",
                           "--recipient", "7"*32, *[a for c in cuts for a in ("--measurement", c)],
                           actor=actor, error=error)
            if error:
                self.assertFalse(folder.exists())
            return result

        export("no-grant", obs, error="grant_denied")
        f.g.grant(actor, "export", f.e)
        export("work", work, error="role_denied")
        export("mixed", obs, work, error="role_denied")
        f.action("measurement", work, actor=actor, error="role_denied")
        result = export("observation", obs)
        self.assertEqual(result["measurements"], [obs])
        self.assertFalse(result["authority"])
        reports = {sha(p) for p in (f.home / "reports").glob("*.json")}
        self.assertTrue(reports)
        self.assertTrue(reports.isdisjoint(p.name for p in (f.root / "observation/objects").iterdir()))
        (f.root / "other").mkdir()
        export("other/copy", obs, error="copy_destination_denied")
        f.g.policy("read", "deny", actor=actor, target=f.e)
        export("revoked", obs, error="policy_denied")

    def test_recovery_checks_reports_without_granting_evaluation(self):
        f = meter.Measurement("test_out_of_order_tail_replay_conflict_and_scope")
        self.addCleanup(f.doCleanups)
        f.setUp()
        f.setup_meter()
        f.compute(meter.work())
        cut = f.last
        expected = f.action("measurement", cut)
        self.assertTrue(expected["input"]["data"]["reports"])
        f.g.policy("evaluate", "deny", target=f.e)
        f.action("measurement", cut, error="policy_denied")
        for permission in ("read", "export"):
            f.g.policy(permission, "deny", target=f.e)
            dest = f.root / permission
            f.cli("recovery", "backup", dest, "--rpo-seconds", "0", "--rto-seconds", "120",
                  error="policy_denied")
            self.assertFalse(dest.exists())
            f.g.policy(permission, "allow", target=f.e)
        point = f.cli("integrity")
        args = backup(f.cli, f.root / "copy")
        lose(f.home, "reports", "measurements")
        restored = f.cli(*review(f.cli, args))
        self.assertEqual(restored["checkpoint"], point)
        self.assertFalse(restored["dispatch"])
        f.action("measurement", cut, error="policy_denied")
        f.cli("portable", "export", f.run, f.root / "denied", "--include-protected",
              "--recipient", "7"*32, "--measurement", cut, error="policy_denied")
        self.assertFalse((f.root / "denied").exists())
        f.g.policy("evaluate", "allow", target=f.e)
        self.assertEqual(f.action("measurement", cut), expected)


class PreviousController(test_upgrade.Upgrade, AgentFixture):
    source = "ISOBENCH_M15"
    version = "isobench 0.15.0"

    def test_legacy_writer_cannot_admit_work_during_recovery(self):
        self.cmd[0] = str(service.BIN)
        self.cli("integrity", "--migrate-locks")
        # Exercise the fence while the old controller can still read the schema.
        def refused(reason):
            self.cmd[0] = self.original
            self.cli("integrity", error=reason)
            self.cli("experiment", "start", self.example / "preview.json",
                     "--key", self.example / "key.json", error=reason)
            self.cli("integrity", "--finish-publication", error=reason)
            self.cmd[0] = str(service.BIN)
        refused("installation lock mismatch")
        self.cli("integrity", "--upgrade")
        request = backup(self.cli, self.root / "set")
        resume = review(self.cli, request)
        gate = self.home / "writer.lock"
        normal = gate.read_bytes()
        marker = self.home / "recovery.pending"
        raw = intent(resume, request[-1])
        gate.write_bytes(normal + hashlib.sha256(raw).hexdigest().encode())
        marker.write_bytes(raw)
        refused("incompatible controller schema")
        self.cli(*resume)
        self.assertEqual(gate.read_bytes(), normal)
        self.assertFalse(marker.exists())
        refused("incompatible controller schema")
        self.start()
        self.assertEqual(self.server.requests, [])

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
        self.cli("integrity", "--migrate-locks")
        self.cli("integrity", "--upgrade")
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
        affected = self.cli("experiment", "impact", self.e, "source", "tool")
        self.assertEqual(affected["measurements"], sorted([cmd[3], new[3]]))
        self.assertEqual(affected["unverified_legacy_cuts"], [])
        after = self.show()
        for field in ("agent_calls", "charges", "reservations", "operations", "balances"):
            self.assertEqual(before[field], after[field])
        self.assertEqual(len(self.server.requests), 3)


class PreviousRecovery(test_upgrade.Upgrade, service.ServiceFixture):
    source = "ISOBENCH_M16"
    version = "isobench 0.16.0"

    def test_recovery_set_controller_is_pinned_in_both_directions(self):
        self.start()
        self.cli("experiment", "cancel", self.e)
        before = self.show()
        old = backup(self.cli, self.root / "old")
        approval = review(self.cli, old)
        self.cmd[0] = str(service.BIN)
        self.cli("integrity", "--migrate-locks")
        self.cli("recovery", "verify", *old, error="controller mismatch")
        self.assertEqual(self.show(), before)
        upgraded = self.cli("integrity", "--upgrade")
        self.assertEqual(int(upgraded["sequence"]), int(before["checkpoint"]["sequence"]) + 1)
        self.assertEqual(self.show(), before | {"checkpoint": upgraded})
        fresh = backup(self.cli, self.root / "new")
        resume = review(self.cli, fresh)
        lose(self.home, "controller.sqlite")
        self.cli(*approval, error="controller mismatch")
        self.cmd[0] = self.original
        self.cli("recovery", "verify", *fresh, error="Error")
        self.cli(*resume, error="Error")
        self.assertFalse((self.home / "controller.sqlite").exists())
        self.assertFalse((self.home / "recovery.pending").exists())
        self.cmd[0] = str(service.BIN)
        self.cli(*resume)
        self.assertEqual(self.server.requests, [])
        self.assertEqual(self.show(), before | {"checkpoint": upgraded})


class PreviousFencedRecovery(PreviousRecovery):
    source = "ISOBENCH_M161"
    version = "isobench 0.16.1"


class CompletionRecovery(PreviousRecovery):
    source = "ISOBENCH_M164"
    version = "isobench 0.16.4"

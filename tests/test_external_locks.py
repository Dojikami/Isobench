"""Synthetic same-host ownership, controller transitions and missing homes."""
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

import test_lifecycle as life
from test_recovery import backup, intent, review


@contextmanager
def held(path):
    with path.open("r+b") as file:
        if os.name == "nt":
            import msvcrt
            msvcrt.locking(file.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield


class ExternalLocks(unittest.TestCase):
    cli = life.Lifecycle.cli

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.base = Path(tmp.name)
        self.home = self.base / "data"
        self.guard = self.base / "independent"
        self.env = dict(os.environ, ISOBENCH_CHECKPOINTS=str(self.guard))
        self.cmd = [life.BIN, "--home", self.home]

    def initialize(self):
        result = self.cli("governance", "init")["checkpoint"]
        self.control, = self.base.glob(".isobench-*")
        self.assertEqual((self.control / "binding.json").read_bytes(),
                         (self.guard / "control").read_bytes())
        self.assertEqual(json.loads((self.guard / "control").read_bytes())["schema"], "control/2")
        return result

    def test_live_writer_excludes_contenders_and_allows_readers(self):
        point = self.initialize()
        request = backup(self.cli, self.base / "set")
        with subprocess.Popen([*self.cmd, "serve"], env=self.env, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as proc:
            try:
                self.assertTrue(json.loads(proc.stdout.readline())["ready"])
                self.cli("governance", "init", error="another writer")
                self.cli("integrity", "--finish-publication", error="another writer")
                self.cli("integrity", "--migrate-locks", error="another writer")
                self.cli("recovery", "verify", *request, error="another writer")
                self.assertEqual(self.cli("integrity"), point)
                self.cli("--connect", "shutdown")
                self.assertEqual(proc.wait(timeout=10), 0)
            finally:
                if proc.poll() is None:
                    proc.kill()
        self.assertEqual(self.cli("integrity"), point)

    def test_surviving_owner_blocks_reinitialization_and_fences_lost_directory(self):
        point = self.initialize()
        request = backup(self.cli, self.base / "set")
        restore = review(self.cli, request)
        session = self.control / "session.lock"
        before = session.stat().st_ino
        self.home.rename(self.base / "lost")
        self.cli("governance", "init", error="existing installation")
        del self.env["ISOBENCH_CHECKPOINTS"]
        self.cli("governance", "init", error="existing installation")
        self.env["ISOBENCH_CHECKPOINTS"] = str(self.guard)
        with held(session):
            self.cli(*restore, error="another writer")
            self.cli("recovery", "verify", *request, error="another writer")
        with held(self.control / "inference.lock"):
            self.cli(*restore, error="inference_in_progress")
        self.assertFalse(self.home.exists())
        gate = self.control / "writer.lock"
        normal = gate.read_bytes()
        stamp = hashlib.sha256(intent(restore, request[-1])).hexdigest().encode()
        for suffix in [stamp[:31], b"0"*64, stamp+b"x"]:
            gate.write_bytes(normal + suffix)
            self.cli(*restore, error="different recovery pending")
            self.assertFalse(self.home.exists())
        gate.write_bytes(normal + stamp)
        self.cli("recovery", "verify", *request, error="different recovery pending")
        self.assertEqual(self.cli(*restore)["checkpoint"], point)
        self.assertEqual(self.cli("integrity"), point)
        self.assertEqual(session.stat().st_ino, before)
        self.assertEqual(gate.read_bytes(), normal)
        self.assertEqual((self.home / "writer.lock").read_bytes(), normal)

    def test_default_checkpoints_inside_lost_home_do_not_allow_reset(self):
        del self.env["ISOBENCH_CHECKPOINTS"]
        self.guard = self.home / "checkpoints"
        self.cmd[-1] = "data"  # one component, relative to the process cwd
        self.initialize()
        self.home.rename(self.base / "lost")
        self.cli("governance", "init", error="existing installation")
        self.assertFalse(self.home.exists())

    def test_replaced_and_aliased_lock_objects_fail_closed(self):
        point = self.initialize()
        request = backup(self.cli, self.base / "set")
        for name in ["session.lock", "writer.lock", "inference.lock"]:
            with self.subTest(name=name):
                path = self.control / name
                original = self.base / name
                path.rename(original)
                self.cli("governance", "init", error="Error")
                self.assertFalse(path.exists())
                shutil.copyfile(original, path)
                self.cli("governance", "init", error="installation lock mismatch")
                self.cli("integrity", error="installation lock mismatch")
                self.cli("recovery", "verify", *request, error="installation lock mismatch")
                path.unlink()
                path.hardlink_to(original)
                self.cli("governance", "init", error="linked evidence")
                self.cli("recovery", "verify", *request, error="linked evidence")
                path.unlink()
                original.rename(path)
        self.assertEqual(self.cli("integrity"), point)
        pin = self.guard / "control"
        pin.rename(self.base / "missing")
        self.cli("governance", "init", error="installation lock mismatch")
        self.assertFalse(pin.exists())
        (self.base / "missing").rename(pin)
        self.control.rename(self.base / "removed")
        self.cli("governance", "init", error="Error")
        self.cli("integrity", error="Error")
        self.assertFalse(self.control.exists())

    def test_recreate_only_lost_legacy_files_under_external_ownership(self):
        point = self.initialize()
        request = backup(self.cli, self.base / "set")
        normal = (self.home / "writer.lock").read_bytes()
        for name in ["session.lock", "writer.lock"]:
            (self.home / name).rename(self.base / name)
            self.cli("governance", "init", error="Error")
            self.assertFalse((self.home / name).exists())
        restore = review(self.cli, request)
        self.cli(*restore)
        self.assertEqual(self.cli("integrity"), point)
        self.assertEqual((self.home / "writer.lock").read_bytes(), normal)
        self.assertTrue((self.home / "session.lock").is_file())

    def test_legacy_writes_and_unfinished_work_require_explicit_idle_transition(self):
        old = self.env.get("ISOBENCH_M162")
        if not old:
            self.skipTest("supply pinned controller via ISOBENCH_M162")
        self.cmd[0] = old
        module = life.ROOT / "target/wasm32-unknown-unknown/release/method_classification.wasm"
        profile = self.base / "profile.json"
        profile.write_text(json.dumps(self.cli("bind", "classification.1", module, "--checker-key")))
        self.cmd.extend(["--profile", profile])
        refs = self.cli("experiment", "start", life.EX / "labels/plan.json",
                        "--key", life.EX / "labels/key.json")["references"]
        del self.cmd[-2:]
        point = self.cli("integrity")
        gate = self.home / "writer.lock"
        owner = gate.read_bytes()
        for args, error in [
            (["--on-behalf-of", "reader", "cancel", refs["runs"][0]], "--migrate-locks"),
            (["--on-behalf-of", "reader", "integrity", "--migrate-locks"], "local_operator_only"),
            (["integrity", "--finish-publication"], "--migrate-locks"),
            (["integrity", "--abandon-intent", "invalid"], "--migrate-locks"),
            (["integrity", "--upgrade"], "expected earlier schema"),
            (["integrity", "--migrate-locks"], "reconcile with the pinned controller"),
            (["governance", "init"], "--migrate-locks"),
            (["serve"], "--migrate-locks"),
        ]:
            with self.subTest(args=args):
                self.cmd[0] = life.BIN
                self.cli(*args, error=error)
                self.assertFalse((self.guard / "control").exists())
                self.assertFalse((self.guard / "forward").exists())
                self.assertFalse(list(self.base.glob(".isobench-*")))
                self.assertEqual(gate.read_bytes(), owner)
                self.cmd[0] = old
                self.assertEqual(self.cli("integrity"), point)
        self.cli("experiment", "cancel", refs["experiment"])
        idle = self.cli("integrity")
        self.cmd[0] = life.BIN
        self.assertEqual(self.cli("integrity", "--migrate-locks"), idle)
        self.assertTrue((self.guard / "forward").is_dir())
        self.assertNotEqual(gate.read_bytes(), owner)
        self.cli("governance", "init", error="requires integrity --upgrade")
        self.cmd[0] = old
        self.cli("governance", "init", error="installation lock mismatch")
        self.cmd[0] = life.BIN
        self.cli("integrity", "--upgrade")
        self.cli("governance", "init")

    def test_unapproved_candidate_binding_cannot_be_reinterpreted(self):
        candidate = self.env.get("ISOBENCH_M163")
        if not candidate:
            self.skipTest("supply candidate via ISOBENCH_M163")
        self.cmd[0] = candidate
        point = self.cli("governance", "init")["checkpoint"]
        pin = self.guard / "control"
        gate = self.home / "writer.lock"
        before = pin.read_bytes(), gate.read_bytes()
        self.assertEqual(json.loads(before[0])["schema"], "control/1")
        self.cmd[0] = life.BIN
        self.cli("governance", "init", error="installation lock mismatch")
        self.cli("integrity", "--migrate-locks", error="installation lock mismatch")
        self.assertEqual((pin.read_bytes(), gate.read_bytes()), before)
        self.cmd[0] = candidate
        self.assertEqual(self.cli("integrity"), point)

    def test_old_image_cannot_bypass_independent_transition(self):
        old = self.env.get("ISOBENCH_M162")
        if not old:
            self.skipTest("supply pinned controller via ISOBENCH_M162")
        self.cmd[0] = old
        point = self.cli("governance", "init")["checkpoint"]
        owner = (self.home / "writer.lock").read_bytes()
        self.assertEqual(owner, (self.guard / "owner.json").read_bytes())
        with subprocess.Popen([*self.cmd, "serve"], env=self.env, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as proc:
            try:
                self.assertTrue(json.loads(proc.stdout.readline())["ready"])
                self.cmd[0] = life.BIN
                self.cli("--connect", "integrity", "--migrate-locks", error="requires offline owner")
                self.cli("integrity", "--migrate-locks", error="another writer")
                self.assertFalse((self.guard / "control").exists())
                self.assertFalse(list(self.base.glob(".isobench-*")))
                self.assertEqual((self.home / "writer.lock").read_bytes(), owner)
                self.cmd[0] = old
                self.cli("--connect", "shutdown")
                self.assertEqual(proc.wait(timeout=10), 0)
            finally:
                if proc.poll() is None:
                    proc.kill()
        self.cmd[0] = life.BIN
        self.assertEqual(self.cli("integrity"), point)
        self.assertFalse((self.guard / "control").exists())
        with held(self.home / "session.lock"):
            self.cli("integrity", "--migrate-locks", error="another writer")
        with (self.home / "inference.lock").open("wb"):
            pass
        with held(self.home / "inference.lock"):
            self.cli("integrity", "--migrate-locks", error="another writer")
        self.assertFalse((self.guard / "control").exists())
        # The stopped legacy controller may leave a Unix socket. Keep every
        # durable file, including any regular file with the same name.
        def transient(root, names):
            endpoint = Path(root) / "controller.sock"
            if Path(root) == self.home and not endpoint.is_symlink() and endpoint.is_socket():
                return ["controller.sock"]
            return []

        shutil.copytree(self.home, self.base / "old", ignore=transient)
        self.assertEqual(self.cli("integrity", "--migrate-locks"), point)
        self.home.rename(self.base / "current")
        (self.base / "old").rename(self.home)
        self.cmd[0] = old
        self.cli("governance", "init", error="uncovered history")
        self.cli("integrity", "--finish-publication", error="uncovered history")
        self.cmd[0] = life.BIN
        self.cli("governance", "init", error="--migrate-locks")
        self.assertEqual(self.cli("integrity", "--migrate-locks"), point)
        self.assertEqual(self.cli("integrity"), point)
        self.assertNotEqual((self.home / "writer.lock").read_bytes(), owner)

    def test_retained_writers_cannot_enter_after_migration(self):
        keys = ("RC21", "M10", "VT3", "VT31", "M12", "M131",
                "M14", "VT4", "M15", "M16", "M161", "M162", "M163", "M164")
        old = {k: self.env["ISOBENCH_" + k] for k in keys if "ISOBENCH_" + k in self.env}
        if not old:
            self.skipTest("supply retained controllers via ISOBENCH_*")
        point = self.initialize()
        for key, binary in old.items():
            with self.subTest(controller=key):
                self.cmd[0] = binary
                self.cli("governance", "init", error="Error")
                self.cli("integrity", "--finish-publication", error="Error")
                self.cmd[0] = life.BIN
                self.assertEqual(self.cli("integrity"), point)

"""Controller lifetimes, integrity invalidation and concurrent commands."""
import json
import sqlite3
import subprocess

from test_inference import ServiceFixture
from test_agent import AgentFixture


class Resident:
    def setUp(self):
        super().setUp()
        self.offline = self.cmd.copy()
        self.cmd.insert(1, "--connect")
        self.serve()

    def serve(self):
        p = self.controller = subprocess.Popen(
            [self.offline[0], "--home", self.home, "serve"], env=self.env,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.addCleanup(self.retire, p)
        ready = p.stdout.readline()
        self.assertTrue(ready, p.stderr.read() if not ready else "")
        self.assertTrue(json.loads(ready)["ready"])

    @staticmethod
    def retire(p):
        if p.poll() is None:
            p.kill()
        p.communicate(timeout=10)

    def stop(self):
        self.assertTrue(self.cli("shutdown")["shutdown"])
        self.assertEqual(self.controller.wait(10), 0)

    def background(self, *args):
        p = subprocess.Popen([*self.cmd, *args], env=self.env,
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.addCleanup(self.retire, p)
        return p


class Controller(Resident, ServiceFixture):
    def test_disconnect_keeps_execution_and_receipt(self):
        self.start()
        self.server.release.clear()
        cmd = "1"*32
        p = self.background(*self.resume, "--command-id", cmd, "--steps", "1")
        self.assertTrue(self.server.post.wait(6))
        p.kill()
        p.wait(5)
        self.assertEqual(self.cli("command", "get", cmd)["command_id"], cmd)
        self.server.release.set()
        import time
        until = time.monotonic() + 10
        while self.show()["inference_budget"]["consumed"] == 0:
            self.assertLess(time.monotonic(), until)
        self.stop()
        self.serve()
        self.cli(*self.resume, "--command-id", cmd, "--steps", "1")
        self.cli(*self.resume)
        self.assertEqual(len(self.server.requests), 1)
        self.assertEqual(self.cli("show", self.run_id)["stage"], "agreed")
        self.cli("integrity")

    def test_cancel_and_restart(self):
        self.start()
        self.server.release.clear()
        p = self.background(*self.resume)
        self.assertTrue(self.server.post.wait(6))
        self.cli("experiment", "cancel", self.e)
        self.assertEqual(p.wait(5), 0, p.stderr.read())
        self.stop()
        self.serve()
        self.assertEqual(self.show()["inference_budget"]["committed"], 1)
        self.assertEqual(self.show()["runs"][0]["state"], "cancelled")
        self.cli("integrity")

    def test_single_writer_and_external_sql(self):
        self.start()
        second = subprocess.run([*self.offline, "experiment", "cancel", self.e],
                                env=self.env, capture_output=True, timeout=5)
        self.assertIn(b"another writer", second.stderr)
        with sqlite3.connect(self.home / "controller.sqlite") as db:
            db.execute("DELETE FROM actor_roles")
        db.close()
        self.cli("experiment", "show", self.e, error="outcome_unknown")
        self.assertNotEqual(self.controller.wait(5), 0)

    def test_changed_history_during_discovery(self):
        self.start()
        self.server.accept.clear()
        p = self.background(*self.resume)
        self.assertTrue(self.server.discovered.wait(6))
        archive = self.home / "recovery" / "00000000000000000001.json"
        archive.write_bytes(b"invalid")
        self.server.accept.set()
        self.assertNotEqual(p.wait(6), 0)
        self.assertNotEqual(self.controller.wait(5), 0)
        self.assertFalse(self.server.requests)


class Governed(Resident, AgentFixture):
    def test_revoke_during_discovery(self):
        self.start()
        self.server.accept.clear()
        p = self.background(*self.run_agent)
        self.assertTrue(self.server.discovered.wait(6))
        self.policy("deny")
        self.server.accept.set()
        self.assertEqual(p.wait(5), 0, p.stderr.read())
        self.assertEqual(self.cli("show", self.run_id)["failure"]["reason"], "revoked")
        self.assertFalse(self.server.requests)
        self.assertEqual(self.show()["inference_budget"]["committed"], 0)
        self.cli("integrity")

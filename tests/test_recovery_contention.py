"""One-shot service wait with a real adapter and a gated loopback response."""
import subprocess
from unittest.mock import Mock

from test_admission import Reviewed
from test_inference import ServiceFixture
from test_recovery import backup, review


class RecoveryContention(Reviewed, ServiceFixture):
    def positions(self, experiment):
        view = self.cli("experiment", "show", experiment)
        # Command receipts and denials can advance the installation checkpoint.
        del view["checkpoint"]
        return view

    def test_offline_wait_yields_only_the_session(self):
        # Give the independent contender a free slot and its own budget.
        self.binding["admission"] = dict(location="fixture", inference=dict(positions=2, sharing="same"))
        self.binding["inference"]["timeout_ms"] = 15000
        self.start()
        other = self.e
        pending = self.positions(other)
        self.start()
        restore = review(self.cli, backup(self.cli, self.root / "copy"))

        self.server.release.clear()
        self.server.result = Mock(return_value=self.server.result)
        with subprocess.Popen([*self.cmd, *self.resume], env=self.env,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as worker:
            try:
                self.assertTrue(self.server.post.wait(10), worker.poll())
                active = self.positions(self.e)
                self.assertEqual(active["assignments"][0]["state"], "active")
                call, = active["inference_calls"]
                self.assertTrue(call["offer_sha"])
                point = self.cli("integrity")
                self.cli(*restore, error="inference_in_progress")
                self.assertEqual(self.cli("integrity"), point)
                self.assertFalse((self.home / "recovery.pending").exists())

                # Same-run recovery checks the supervisor lock before admission.
                self.cli(*self.resume, error="inference_in_progress")
                # A separate resume gets a receipt, but offline execution rejects
                # the second start before it can issue an assignment or dispatch.
                command = "a" * 32
                self.cli("experiment", "resume", other, "--steps", "1", "--command-id", command,
                         error="reconcile the outstanding operation first")
                receipt = self.cli("command", "get", command)
                self.assertEqual(receipt["references"], dict(experiment=other, accepted_steps=1))
                self.assertEqual(self.positions(other), pending)
                self.assertEqual(self.positions(self.e), active)
                self.assertIsNone(worker.poll())
                cancel = self.cli("experiment", "cancel", self.e)
                self.assertEqual(cancel["references"], dict(experiment=self.e, state="cancelled"))
                _, err = worker.communicate(timeout=10)
                self.assertEqual(worker.returncode, 0, err)
                self.server.result.assert_not_called()
                self.assertEqual(self.server.paths, ["/v1/models", "/v1/chat/completions"])
            finally:
                self.server.release.set()
                if worker.poll() is None:
                    worker.kill()

        cancelled = self.positions(self.e)
        self.assertEqual(self.cli("command", "get", cancel["command_id"]), cancel)
        self.assertEqual(cancelled["runs"][0]["state"], "cancelled")
        self.assertEqual(cancelled["operations"][0]["reconciliation"], "unresolved")
        self.assertEqual(cancelled["accounting"], "outstanding")
        self.assertEqual(cancelled["inference_budget"]["committed"], 1)
        held, = cancelled["inference_calls"]
        self.assertEqual(held["operation"], call["operation"])
        self.assertEqual((held["outcome"], held["slot"]), ("owner_cancelled", "held"))

        # With the lock released, the prior cut cannot roll back the cancellation.
        self.cli(*restore, error="stale recovery point")
        self.cli("experiment", "resume", other, "--steps", "1")
        self.assertEqual(self.positions(other)["inference_budget"]["consumed"], 1)
        self.assertEqual(len(self.server.requests), 2)
        self.assertEqual(self.positions(self.e), cancelled)
        self.cli("integrity")

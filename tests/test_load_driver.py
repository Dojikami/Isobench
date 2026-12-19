"""Failure inspection must preserve the original command diagnostic."""
import contextlib
import io
import json
from pathlib import Path
import runpy
import subprocess
import unittest
from unittest.mock import patch


class LoadDriver(unittest.TestCase):
    def test_unavailable_inspection_preserves_failed_offer(self):
        driver = runpy.run_path(Path(__file__).resolve().parents[1] / "tools/run_load.py")["run"]
        point = dict(combination=1, repetitions=1, concurrency=1, pattern="closed_loop")
        run = dict(combination=1, repetition=1, run="first", state="pending", predecessor=None)
        schedule = json.dumps(dict(preview_sha="pin", points=[point]))
        initial = json.dumps(dict(preview_sha="pin", state="active", operations=[], runs=[run]))

        def failed(cmd, **kwargs):
            return subprocess.CompletedProcess(cmd, 7, "", "outcome_unknown")

        for issue in (subprocess.CalledProcessError(1, ["show"]), OSError(), b"invalid", b"{}"):
            with self.subTest(issue=issue):
                log, trace = io.StringIO(), io.StringIO()
                with (contextlib.redirect_stdout(log), contextlib.redirect_stderr(trace),
                      patch.object(subprocess, "check_output", side_effect=[schedule, initial, issue]),
                      patch.object(subprocess, "run", side_effect=failed) as submit,
                      self.assertRaises(subprocess.CalledProcessError) as error):
                    driver(["controller"], "trial", "pin")
                submit.assert_called_once()
                self.assertEqual(error.exception.returncode, 7)
                _, offer, partial = map(json.loads, log.getvalue().splitlines())
                self.assertEqual(offer["diagnostic"], "outcome_unknown")
                self.assertEqual(offer["command_id"], error.exception.cmd[-1])
                self.assertEqual(trace.getvalue().strip(), f'command_id {offer["command_id"]} offer first')
                self.assertEqual(partial, dict(partial=None, inspection="unavailable"))

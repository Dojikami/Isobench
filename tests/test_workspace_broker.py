"""Faults at the protected guest broker, without an engine or provider."""
import io
from queue import Queue
import runpy
import threading
import unittest
from unittest.mock import Mock, patch

from test_inference import ROOT

broker = runpy.run_path(str(ROOT / "adapters/session.py"))


class Broker(unittest.TestCase):
    def test_stop_with_blocked_result_pipe(self):
        started, release = threading.Event(), threading.Event()
        events = Queue(4)
        request = dict(schema="agent.invoke/1", seq=1, action="inference", body="x")
        reply = dict(schema="agent.result/1", seq=1, action="inference", result="x"*32768)

        def blocked(data):
            if b"agent.start/1" in data:
                events.put(("runtime", request))
                events.put(("host", reply))
            else:
                started.set()
                events.put(("host", None))
                release.wait(5)

        process = Mock()
        process.stdin.write.side_effect = blocked
        process.stdout.readline.side_effect = lambda _: release.wait(5) and b""
        failures = []

        def run():
            try:
                broker["relay"](process, events, threading.Event(), io.BytesIO(),
                                dict(schema="agent.start/1"))
            except InterruptedError:
                return
            except Exception as err:
                failures.append(err)
            else:
                failures.append("accepted blocked handoff")

        thread = threading.Thread(target=run)
        thread.start()
        try:
            self.assertTrue(started.wait(2))
            thread.join(1)
            self.assertFalse(thread.is_alive())
            self.assertFalse(failures)
        finally:
            release.set()
            thread.join(2)

    def test_disconnect_during_create_prevents_start(self):
        import tempfile
        from pathlib import Path
        from json import dumps
        stopped = threading.Event()
        container = object.__new__(broker["Container"])
        container.image = "sha256:" + "a"*64

        def command(action, *args):
            if action == "create":
                stopped.set()
                return "b"*64
            return dumps([dict(Image=container.image, State=dict(Status="created"),
                               HostConfig=dict(NetworkMode="none", ReadonlyRootfs=True,
                                               Privileged=False, CapDrop=["ALL"],
                                               PidsLimit=128, Memory=1073741824),
                               Mounts=[dict(Type="bind", Destination="/workspace")])])

        container.command = command
        with tempfile.TemporaryDirectory() as root, patch("subprocess.Popen") as start:
            with self.assertRaises(ValueError):
                container.launch(Path(root) / "workspace", stopped)
            start.assert_not_called()
            self.assertEqual((Path(root) / "container.id").read_text(), "b"*64)

    def test_reject_duplicate_fields(self):
        with self.assertRaises(ValueError):
            broker["receive"](io.BytesIO(b'{"action":"inference","action":"tool"}\n'))

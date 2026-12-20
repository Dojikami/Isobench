"""Exercise the guest broker's Docker boundary without an engine or provider."""
import copy
import io
import json
from pathlib import Path
import runpy
import subprocess
import tempfile
import threading
import unittest
from unittest.mock import Mock, patch

broker = runpy.run_path(str(Path(__file__).resolve().parents[1] / "adapters/session.py"))
Container = broker["Container"]


class WorkspaceContainer(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.workspace = self.root / "workspace"
        self.runtime = object.__new__(Container)
        self.runtime.image = "sha256:" + "a"*64
        self.runtime.identity = "b"*64
        self.runtime.command = Mock()
        self.created = dict(
            Id=self.runtime.identity, Image=self.runtime.image, State=dict(Status="created", Running=False),
            Config=dict(User="0:0", WorkingDir="/workspace"),
            HostConfig=dict(NetworkMode="none", ReadonlyRootfs=True, Privileged=False,
                            CapDrop=["ALL"], CapAdd=None, Devices=[], DeviceRequests=None,
                            SecurityOpt=["no-new-privileges"], PidsLimit=128, Memory=1073741824,
                            MemorySwap=1073741824, NanoCpus=2000000000, LogConfig=dict(Type="none"),
                            Tmpfs={"/tmp": "rw,nosuid,nodev,size=256m,mode=1777"}),
            Mounts=[dict(Type="bind", Source=str(self.workspace), Destination="/workspace",
                         RW=True, Propagation="rprivate")])
        self.running = json.dumps([dict(self.created, State=dict(Status="running", Running=True, Pid=123))])
        self.exited = json.dumps([dict(self.created, State=dict(Status="exited", Running=False, Pid=0))])

    def test_launch_only_verified_container(self):
        self.runtime.command.side_effect = [self.runtime.identity, json.dumps([self.created])]
        phases = []
        with patch("subprocess.Popen") as start:
            self.runtime.launch(self.workspace, threading.Event(), phases.append)
            self.assertEqual(start.call_args.args[0], ["docker", "start", "-ai", self.runtime.identity])
        self.assertEqual(phases, ["create", "inspect", "start"])
        self.assertEqual((self.root / "container.id").read_text(), self.runtime.identity)

    def test_isolation_drift_prevents_start(self):
        cases = {
            "Id": "d"*64, "Image": "sha256:" + "e"*64, "State.Status": "running", "State.Running": True,
            "Config.User": "1000", "Config.WorkingDir": "/",
            "HostConfig.NetworkMode": "host", "HostConfig.ReadonlyRootfs": False,
            "HostConfig.Privileged": True, "HostConfig.CapDrop": [], "HostConfig.CapAdd": ["SYS_ADMIN"],
            "HostConfig.Devices": ["/dev/sda"], "HostConfig.DeviceRequests": [{}],
            "HostConfig.SecurityOpt": ["no-new-privileges", "seccomp=unconfined"],
            "HostConfig.PidsLimit": 0, "HostConfig.Memory": 0, "HostConfig.MemorySwap": -1,
            "HostConfig.NanoCpus": 0, "HostConfig.LogConfig.Type": "json-file",
            "HostConfig.Tmpfs": {"/tmp": "rw,size=256m,mode=1777"},
            "Mounts.0.Type": "volume", "Mounts.0.Destination": "/wrong", "Mounts.0.RW": False,
            "Mounts.0.Propagation": "shared", "Mounts.0.Source": str(self.root / "other" / "workspace"),
            "Mounts": self.created["Mounts"]*2,
        }
        with patch("subprocess.Popen") as start:
            for path, changed in cases.items():
                with self.subTest(path=path):
                    config = target = copy.deepcopy(self.created)
                    *fields, key = path.split(".")
                    for field in fields:
                        target = target[int(field) if field.isdigit() else field]
                    target[key] = changed
                    self.runtime.command.side_effect = [self.runtime.identity, json.dumps([config])]
                    with self.assertRaises(ValueError):
                        self.runtime.launch(self.workspace, threading.Event())
                    start.assert_not_called()
                    (self.root / "container.id").unlink()

    def test_exited_needs_no_kill(self):
        self.runtime.command.return_value = self.exited
        self.runtime.stop()
        self.assertEqual(self.runtime.command.call_count, 1)
        self.assertEqual(self.runtime.command.call_args.args, ("inspect", self.runtime.identity))

    def test_racing_exit_requires_positive_proof(self):
        failed = subprocess.CalledProcessError(1, "docker")
        self.runtime.command.side_effect = [self.running, failed, self.exited]
        self.runtime.stop()
        self.assertEqual([call.args[0] for call in self.runtime.command.call_args_list],
                         ["inspect", "kill", "inspect"])
        foreign = json.loads(self.exited)
        foreign[0]["Id"] = "f"*64
        for result in (failed, self.runtime.identity):
            for invalid in (self.running, json.dumps(foreign)):
                with self.subTest(result=result, invalid=invalid):
                    self.runtime.command.side_effect = [self.running, result, invalid]
                    with self.assertRaises(ValueError):
                        self.runtime.stop()

    def test_stop_shares_a_single_budget(self):
        self.runtime.command.side_effect = [self.running, self.runtime.identity, self.exited]
        with patch("time.monotonic", side_effect=[1, 1, 4, 6]):
            with self.assertRaises(TimeoutError):
                self.runtime.stop()
        self.assertEqual([c.kwargs["timeout"] for c in self.runtime.command.call_args_list], [5, 2])

    def test_failed_cleanup_preserves_interruption_and_preparation_trace(self):
        session = dict(schema="agent.session/1", runtime="fixture", image_sha="a"*64, context_bytes=64)
        frames = [dict(schema="workspace.open/1", session=session),
                  dict(schema="workspace.start/1", start=dict(file="output"), initial="")]
        source = io.BytesIO(b"".join(broker["encode"](f) + b"\n" for f in frames))
        deployment = dict(run="r", operation="o", instance_sha="i", environment_sha="e",
                          executor="x", images=[session["image_sha"]])
        self.runtime.command.side_effect = [self.runtime.identity, json.dumps([self.created]), OSError()]
        original = InterruptedError("cancelled")
        with patch.dict(broker["run"].__globals__, relay=Mock(side_effect=original)), \
                patch("threading.Thread"), patch("os.dup"), patch("os.fdopen", return_value=source), \
                patch("sys.stdout", buffer=io.BytesIO()), patch("subprocess.Popen") as start:
            start.return_value.wait.side_effect = subprocess.TimeoutExpired("docker", 4)
            with self.assertRaises(InterruptedError) as caught:
                broker["run"](deployment, self.root, lambda _: self.runtime)
            start.return_value.kill.assert_called_once()
            start.return_value.wait.assert_called_once_with(timeout=4)
        self.assertIs(caught.exception, original)
        self.assertEqual(len(original.__notes__), 2)
        trace = [json.loads(line) for line in (self.root / "startup.jsonl").read_text().splitlines()]
        self.assertEqual([row["phase"] for row in trace], ["prepare", "ready", "create", "inspect", "start"])
        self.assertEqual(list(self.workspace.iterdir()), [self.workspace / "output"])


if __name__ == "__main__":
    unittest.main()

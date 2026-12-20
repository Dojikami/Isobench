"""Trusted workspace broker. Runs outside the runtime, inside the guest."""
import hashlib
import json
import os
from pathlib import Path
from queue import Queue
import re
import stat
import subprocess
import sys
import threading
import time


def require(ok):
    if not ok:
        raise ValueError("invalid workspace exchange")


def sha(data):
    return hashlib.sha256(data).hexdigest()


def encode(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"), allow_nan=False).encode()


def unique(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs))
    return obj


def receive(stream):
    line = stream.readline(1048577)
    if not line:
        return None
    require(line.endswith(b"\n") and len(line) <= 1048576)
    frame = json.loads(line.decode(), object_pairs_hook=unique)
    require(isinstance(frame, dict))
    return frame


def send(stream, obj):
    data = encode(obj)
    require(len(data) < 1048576)
    stream.write(data + b"\n")
    stream.flush()


def binding(session):
    # Match the typed controller serialization, including omissions. The
    # supervisor owns call and time limits; the broker also bounds file I/O.
    require(session["schema"] == "agent.session/1"
            and re.fullmatch("[a-zA-Z0-9_-][a-zA-Z0-9_.-]{0,95}", session["runtime"])
            and re.fullmatch("[0-9a-f]{64}", session["image_sha"]))
    fields = {k: session[k] for k in ("schema", "runtime", "image_sha", "context_bytes")}
    for name, maximum in (("context_bytes", 32768), ("workspace_bytes", 32768),
                          ("max_calls", 64), ("duration_ms", 300000),
                          ("turn_ms", session.get("duration_ms", 300000))):
        if name in session:
            value = session[name]
            require(type(value) is int and 1 <= value <= maximum)
            fields[name] = value
    if "inference_format" in session:
        require(session["inference_format"] == "native")
        fields["inference_format"] = "native"
    require(fields == session)
    return fields


def collect(path, limit):
    # Only after the container exits. Never traverse an output tree.
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and info.st_size <= limit)
    with path.open("rb") as src:
        require(os.path.samestat(info, os.fstat(src.fileno())))
        data = src.read(limit + 1)
    require(len(data) == info.st_size)
    return data.decode()


class Container:
    TMPFS = "rw,nosuid,nodev,size=256m,mode=1777"

    def __init__(self, image):
        options = json.loads(self.command("info", "--format", "{{json .SecurityOptions}}"))
        require("name=rootless" in options)
        self.verify_image(image)

    def verify_image(self, image):
        self.image = "sha256:" + image
        config = json.loads(self.command("image", "inspect", self.image))[0]
        require(config["Id"] == self.image and not config["Config"].get("Volumes"))

    @staticmethod
    def command(*args, timeout=5):
        return subprocess.check_output(["docker", *args], stdin=subprocess.DEVNULL,
                                       timeout=timeout).decode().strip()

    @staticmethod
    def source_matches(source, directory):
        return source == str(directory)

    def inspect(self, timeout=5):
        data, = json.loads(self.command("inspect", self.identity, timeout=timeout),
                           object_pairs_hook=unique)
        require(data["Id"] == self.identity and data["Image"] == self.image)
        return data

    def isolation(self, config, directory):
        limits = config["HostConfig"]
        mount, = config["Mounts"]
        require(config["Config"]["User"] == "0:0" and config["Config"]["WorkingDir"] == "/workspace"
                and limits["NetworkMode"] == "none" and limits["ReadonlyRootfs"] is True
                and limits["Privileged"] is False and limits["CapDrop"] == ["ALL"]
                and not limits["CapAdd"] and not limits["Devices"] and not limits["DeviceRequests"]
                and limits["SecurityOpt"] in (["no-new-privileges"], ["no-new-privileges=true"])
                and limits["PidsLimit"] == 128 and limits["Memory"] == 1073741824
                and limits["MemorySwap"] == 1073741824 and limits["NanoCpus"] == 2000000000
                and limits["LogConfig"]["Type"] == "none" and limits["Tmpfs"] == {"/tmp": self.TMPFS}
                and mount["Type"] == "bind" and mount["Destination"] == "/workspace"
                and mount["RW"] is True and mount["Propagation"] == "rprivate"
                and self.source_matches(mount["Source"], directory))

    def launch(self, directory, stopped, mark=lambda _: None):
        require(not stopped.is_set())
        require(directory.is_absolute() and "," not in str(directory))
        mark("create")
        self.identity = self.command(
            "create", "--pull=never", "-i", "--network=none", "--read-only",
            "--cap-drop=ALL", "--security-opt=no-new-privileges", "--pids-limit=128",
            "--memory=1g", "--memory-swap=1g", "--cpus=2", "--log-driver=none",
            f"--tmpfs=/tmp:{self.TMPFS}", "--user=0:0",
            "--mount", f"type=bind,src={directory},dst=/workspace,bind-propagation=rprivate",
            "--workdir=/workspace", self.image)
        require(re.fullmatch("[0-9a-f]{64}", self.identity))
        # Protected lifecycle record outside the only writable bind mount.
        # An independent reaper can find the container even after pipe loss.
        with (directory.parent / "container.id").open("x") as receipt:
            receipt.write(self.identity)
            receipt.flush()
            os.fsync(receipt.fileno())
        require(not stopped.is_set())
        mark("inspect")
        config = self.inspect()
        require(config["State"]["Status"] == "created" and config["State"]["Running"] is False)
        self.isolation(config, directory)
        mark("start")
        require(not stopped.is_set())
        return subprocess.Popen(["docker", "start", "-ai", self.identity],
                                stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    def confirm(self):
        state = self.inspect()["State"]
        require(state["Status"] == "exited" and state["Running"] is False and state["Pid"] == 0
                and state["ExitCode"] == 0 and not state["OOMKilled"] and not state["Error"])

    def stop(self):
        # Share one command budget. Cancellation can race a clean exit.
        deadline = time.monotonic() + 5

        def remaining():
            left = deadline - time.monotonic()
            if left <= 0:
                raise TimeoutError("container stop deadline")
            return left

        state = self.inspect(remaining())["State"]
        if state["Running"]:
            try:
                self.command("kill", self.identity, timeout=remaining())
            except subprocess.CalledProcessError:
                # Only the exact container's terminal state resolves the race.
                pass
            state = self.inspect(remaining())["State"]
        require(state["Status"] == "exited" and state["Running"] is False and state["Pid"] == 0)


def pump(events, origin, stream, stopped=None):
    try:
        while True:
            frame = receive(stream)
            if stopped is not None and (frame is None or frame == {"schema": "agent.stop/1"}):
                stopped.set()
            events.put((origin, frame))
            if frame is None:
                return
    except Exception:
        if stopped is not None:
            stopped.set()
        events.put(("invalid", None))


def deliver(stream, writes, events, delivered):
    # Never let a full runtime stdin pipe block the stop path.
    try:
        while (frame := writes.get()) is not None:
            send(stream, frame)
            if frame["schema"] == "agent.stop/1":
                return
        delivered.set()
    except Exception:
        events.put(("invalid", None))


def relay(process, events, stopped, sink, start, mark=lambda _: None):
    # Observe disconnect even if the runtime never replies. The workload
    # cannot send a handoff, service result or more than one pending call.
    writes = Queue(1)
    delivered = threading.Event()
    writer = threading.Thread(target=deliver, args=(process.stdin, writes, events, delivered), daemon=True)
    writer.start()
    threading.Thread(target=pump, args=(events, "runtime", process.stdout), daemon=True).start()
    seq, pending = 1, None
    require(not stopped.is_set())
    writes.put_nowait(start)
    first = True
    while True:
        origin, frame = events.get()
        if origin == "host":
            if frame is None or frame == {"schema": "agent.stop/1"}:
                writes.put_nowait({"schema": "agent.stop/1"})
                writer.join(timeout=0.02)
                raise InterruptedError()
            require(pending and frame["schema"] == "agent.result/1" and frame["seq"] == seq
                    and frame["action"] == pending)
            writes.put_nowait(frame)
            seq += 1
            pending = None
            continue
        require(origin == "runtime" and pending is None and frame)
        if first:
            mark("first_frame")
            first = False
        if frame == {"schema": "agent.done/1"}:
            writes.put_nowait(None)
            require(delivered.wait(timeout=0.1))
            require(events.get(timeout=4) == ("runtime", None))
            while process.poll() is None:
                require(not stopped.wait(0.02))
            require(process.returncode == 0 and not stopped.is_set())
            return seq
        if frame["schema"] == "agent.invoke/1":
            require(type(frame["seq"]) is int and frame["seq"] == seq and seq <= 64)
            pending = frame["action"]
            require(pending in ("inference", "tool"))
        else:
            require(frame["schema"] == "agent.progress/1")
        send(sink, frame)


def run(deployment, root, factory=Container):
    # Private, bounded timing diagnostics survive a lost transport. The
    # supervisor alone decides readiness and enforces session deadlines.
    with (root / "startup.jsonl").open("x", buffering=1) as trace:
        begin = time.monotonic_ns()

        def mark(phase):
            us = (time.monotonic_ns() - begin) // 1000
            trace.write(json.dumps(dict(phase=phase, elapsed_us=us)) + "\n")

        exchange(deployment, root, factory, os.fdopen(os.dup(0), "rb"), sys.stdout.buffer, mark)


def exchange(deployment, root, factory, source, sink, mark):
    request = receive(source)
    session = binding(request["session"])
    require(request["schema"] == "workspace.open/1" and session["image_sha"] in deployment["images"])
    limit = session.get("workspace_bytes", 32768)
    mark("prepare")
    container = factory(session["image_sha"])
    directory = root / "workspace"
    directory.mkdir(mode=0o700)
    ready = {k: deployment[k] for k in ("run", "operation", "instance_sha", "environment_sha", "executor")}
    mark("ready")
    send(sink, dict(ready, schema="workload.ready/3", session_sha=sha(encode(session)),
                    harness=sha(Path(__file__).read_bytes())))
    frame = receive(source)
    require(frame["schema"] == "workspace.start/1")
    start = frame["start"]
    name = start["file"]
    require(re.fullmatch("[a-zA-Z0-9_-][a-zA-Z0-9_.-]{0,95}", name) and not name.endswith("."))
    path = directory / name
    initial = frame["initial"].encode()
    require(len(initial) <= limit)
    with path.open("xb") as file:
        file.write(initial)
    stopped, events = threading.Event(), Queue(4)
    threading.Thread(target=pump, args=(events, "host", source, stopped), daemon=True).start()
    process = container.launch(directory, stopped, mark)
    try:
        seq = relay(process, events, stopped, sink, start, mark)
        container.confirm()
    except BaseException as failure:
        try:
            container.stop()
        except Exception as error:
            failure.add_note(f"container stop unconfirmed ({type(error).__name__})")
        try:
            process.kill()
            process.wait(timeout=4)
        except Exception as error:
            failure.add_note(f"client stop unconfirmed ({type(error).__name__})")
        raise
    contents = collect(path, limit)
    send(sink, dict(schema="workspace.handoff/1", operation=ready["operation"], seq=seq,
                    file=name, contents=contents, sha256=sha(contents.encode())))


if __name__ == "__main__":
    # Fresh protected cwd and verified receipt supplied by the operator.
    run(json.loads(Path(sys.argv[1]).read_bytes()), Path.cwd())

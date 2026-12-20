"""One authenticated assignment pipe, with a fresh foreground adapter per call.

The supervisor waits for transport.closed before writing another start. The
worker alone reads the ordinary offer and activation. Its receipts, not this
transport's correlation fields, establish which exchange took place.
"""
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import threading
import time


def require(ok):
    if not ok:
        raise ValueError("invalid service transport")


def unique(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs))
    return obj


def control(reply, deadline):
    # No child owns the pipes here. Bound even a blocked control write or a
    # partial line on an otherwise idle channel.
    timer = threading.Timer(deadline - time.monotonic(), os._exit, (1,))
    timer.daemon = True
    timer.start()
    try:
        if reply is not None:
            data = json.dumps(reply, separators=(",", ":")).encode() + b"\n"
            require(os.write(1, data) == len(data))
        raw = bytearray()
        while len(raw) < 1024:
            # A single SSH packet can contain both start and offer. A buffered
            # readline would steal the beginning of the worker's input.
            byte = os.read(0, 1)
            if not byte:
                require(not raw)
                return None
            if byte == b"\n":
                frame = json.loads(raw.decode("utf-8"), object_pairs_hook=unique)
                require(type(frame) is dict)
                return frame
            raw.extend(byte)
        raise ValueError("oversize transport control")
    finally:
        timer.cancel()


starting = False
interrupted = False


def stop(signum, frame):
    # Defer unwinding until Popen has returned an owned process handle.
    global interrupted
    if not interrupted:
        interrupted = True
        if not starting:
            raise SystemExit(128 + signum)


def worker(command, deadline):
    # On older POSIX Python, wait(timeout) polls and delays every short call.
    # Block on the child instead. The pinned service has its own tighter lease.
    require(time.monotonic() < deadline)
    global starting
    starting = True
    proc = timer = None
    try:
        proc = subprocess.Popen(command, stdin=sys.stdin, stdout=sys.stdout, stderr=sys.stderr)
        starting = False
        require(not interrupted)
        timer = threading.Timer(deadline - time.monotonic(), proc.kill)
        timer.daemon = True
        timer.start()
        require(proc.wait() == 0 and time.monotonic() < deadline)
    finally:
        starting = False
        if timer is not None:
            timer.cancel()
        if proc is not None and proc.poll() is None:
            proc.kill()
            proc.wait(timeout=1)
    return proc.pid


def run(service, run_id, parent, instance, program, *args):
    require(service in ("chat", "tool") and Path(program).is_absolute()
            and all(re.fullmatch("[a-f0-9]{32}", key) for key in (run_id, parent))
            and re.fullmatch("[a-f0-9]{64}", instance))
    require(service != "chat" or "--keep-alive" not in args)
    require(os.name != "nt" or Path(program).suffix.lower() not in (".bat", ".cmd"))
    end = time.monotonic() + 310
    binding = dict(service=service, run=run_id, parent=parent, instance_sha=instance)
    require(control(None, time.monotonic()+10) == dict(schema="transport.open/1", **binding))
    reply = dict(schema="transport.ready/1", **binding)
    seen = set()
    while (start := control(reply, end)) is not None:
        require(set(start) == {"schema", "operation", "offer_sha"} and start["schema"] == "transport.start/1")
        op, digest = start["operation"], start["offer_sha"]
        require(re.fullmatch("[a-f0-9]{32}", op) and re.fullmatch("[a-f0-9]{64}", digest)
                and op not in seen and len(seen) < 64)
        seen.add(op)
        pid = worker([program, *args], min(end, time.monotonic()+40))
        reply = dict(schema="transport.closed/1", operation=op, offer_sha=digest, pid=pid)


if __name__ == "__main__":
    if os.name == "posix":
        signal.signal(signal.SIGTERM, stop)
        signal.signal(signal.SIGHUP, stop)
    try:
        run(*sys.argv[1:])
    except (TypeError, ValueError, OSError, subprocess.SubprocessError, RecursionError):
        sys.exit("service transport failed")

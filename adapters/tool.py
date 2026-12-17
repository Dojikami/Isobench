"""One bounded text exchange with an operator-installed worker on private pipes.

Only use trusted synchronous workers with independent time, descendant and
output limits. A lost pipe or reaped client cannot settle an unknown effect.
"""
import os
from pathlib import Path
import re
import runpy
import signal
import subprocess
import sys
import threading
import time

protocol = runpy.run_path(str(Path(__file__).with_name("chat.py")))
require, sha, decode, encode, save, send = (protocol[k] for k in
    ("require", "sha", "decode", "encode", "save", "send"))


def receipt(offer, digest, result, elapsed):
    require(len(result) <= 32768 and type(elapsed) is int
            and 0 <= elapsed <= offer["timeout_ms"] * 1000)
    return encode(dict(schema="tool.result/1", operation=offer["operation"], offer_sha=digest,
                       parameters_sha=offer["parameters_sha"], elapsed_us=elapsed,
                       text=result.decode(), text_sha=sha(result)))


def status(root, op, digest, destination):
    def entry(name):
        path = root / name
        require(not path.is_symlink() and path.is_file())
        with path.open("rb") as stream:
            data = stream.read(1048577)
        require(len(data) <= 1048576)
        return data

    require(not root.is_symlink())
    raw = entry("assign")
    offer = decode(raw)
    require(sha(raw) == digest and offer["operation"] == op and offer["schema"] == "tool.assign/1"
            and offer["destination"] == destination)
    if not (root / "finished").exists():
        return encode(dict(schema="tool.unknown/1", offer_sha=digest))
    accepted = decode(entry("accepted"))
    intent = decode(entry("dispatch_intent"))
    require(accepted["schema"] == "tool.accept/1" and intent["schema"] == "tool.activate/1"
            and intent["revision"] == 2 and accepted["offer_sha"] == intent["offer_sha"] == digest
            and accepted["challenge"] == intent["challenge"]
            and re.fullmatch("[a-f0-9]{32}", intent["challenge"])
            and sha(intent["body"].encode()) == offer["parameters_sha"]
            and 0 < intent["valid_ms"] <= offer["timeout_ms"]
            and intent["expires"] <= offer["exchange"]["expires"])
    final = entry("finished")
    elapsed = decode(final)["elapsed_us"]
    result = entry("response")
    require(receipt(offer, digest, result, elapsed) == final)
    return encode(dict(schema="tool.effect/1", operation=op, offer_sha=digest,
                       destination=destination, parameters_sha=offer["parameters_sha"],
                       source_sha=sha(final), terminal="completed", slot_available=True,
                       settlement="consumed", result_sha=sha(result), elapsed_us=elapsed))


def execute(command, body, root, deadline):
    # Keep the adapter alive on EOF so it can stop the direct worker. The
    # deployment must independently bound helpers and supervisor failure.
    disconnected = threading.Event()

    def watch():
        try:
            os.read(0, 1)
        finally:
            disconnected.set()

    threading.Thread(target=watch, daemon=True).start()
    require(not disconnected.is_set() and time.monotonic() < deadline)
    with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, start_new_session=os.name == "posix") as worker:
        try:
            while not disconnected.is_set() and time.monotonic() < deadline:
                try:
                    result, _ = worker.communicate(body, timeout=0.02)
                    break
                except subprocess.TimeoutExpired:
                    body = None
            else:
                raise TimeoutError("worker stop requested")
        except BaseException:
            if worker.poll() is None:
                if os.name == "posix":
                    # A trusted launcher may need to forward the stop across
                    # a user or process-group boundary before it exits.
                    try:
                        os.killpg(worker.pid, signal.SIGTERM)
                        worker.wait(timeout=0.2)
                    except subprocess.TimeoutExpired:
                        os.killpg(worker.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                else:
                    worker.kill()
            code = worker.wait()
            save(root / "stopped", encode(dict(exit_code=code, disconnected=disconnected.is_set())))
            raise
        if worker.returncode:
            save(root / "worker_exit", encode(dict(exit_code=worker.returncode)))
            raise ValueError("worker failed")
        return result


def run(destination, journal, *command):
    os.umask(0o077)
    raw = protocol["read"]()
    offer = decode(raw)
    op = offer["operation"]
    require(re.fullmatch("[a-f0-9]{32}", op))
    root = Path(journal) / op
    if offer["schema"] == "tool.status/1":
        require(set(offer) == {"schema", "operation", "offer_sha"})
        send(status(root, op, offer["offer_sha"], destination))
        return
    body, digest, intent, deadline = protocol["activate"](raw, offer, journal, destination)
    require(0 < len(body) <= 32768 and command and Path(command[0]).is_absolute())
    save(root / "dispatch_intent", intent)
    start = time.monotonic_ns()
    result = execute(command, body, root, deadline)
    elapsed = (time.monotonic_ns() - start) // 1000
    final = receipt(offer, digest, result, elapsed)
    save(root / "response", result)
    save(root / "finished", final)
    send(final)


if __name__ == "__main__":
    run(*sys.argv[1:])

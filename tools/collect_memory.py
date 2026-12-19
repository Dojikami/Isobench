"""Supervise the local memory sampler and deliver bounded, consecutive windows."""
import argparse
from contextlib import contextmanager
import json
from pathlib import Path
import secrets
import struct
import subprocess
import sys
import time


@contextmanager
def sampling(command):
    with subprocess.Popen(command, stdout=subprocess.PIPE) as worker:
        try:
            yield worker
        finally:
            if worker.poll() is None:
                worker.terminate()


def run(options):
    names = options.sources
    period = options.period_ms
    count = options.window
    if not (1 <= len(names) <= 8 and len(set(names)) == len(names)
            and 1 <= count <= 4096 and 1 <= period <= 60000):
        raise ValueError("invalid sampling bounds")
    source = json.loads(options.registration.read_bytes())
    if source["schema"] != "source/1" or options.directory.exists():
        raise ValueError("supply a registration and an unused private destination")
    config = source["registration"]
    cmd = [options.app, "--home", options.home, "--connect"]
    actor = config["collector"]
    sampler = [sys.executable, "-I", "-B", Path(__file__).resolve().parents[1] / "adapters/memory.py",
               options.directory, *names, "--period-ms", str(period), "--window", str(count),
               "--clock", config["clock"], "--resource", config["resource"]]

    def deliver(schema, **fields):
        change = dict(schema=schema + "/1", **fields)
        body = dict(command_id=secrets.token_hex(16), request=dict(
            schema="measurement.apply/1", experiment=options.experiment, change=change))
        if actor != "local" and schema != "source":
            body["on_behalf_of"] = actor
        data = json.dumps(body).encode()
        print("command_id", body["command_id"], file=sys.stderr, flush=True)
        reply = subprocess.check_output([*cmd, "command", "submit"], input=struct.pack(">I", len(data))+data)
        if len(reply) < 4 or int.from_bytes(reply[:4], "big") != len(reply)-4:
            raise RuntimeError("invalid receipt frame")
        receipt = json.loads(reply[4:])
        if receipt.get("command_id") != body["command_id"] or receipt.get("schema") != "receipt/1":
            raise RuntimeError(receipt.get("code", "unknown delivery outcome"))
        return receipt["references"]

    def register(index):
        registration = dict(config, id=names[index])
        if index:
            registration["continues"] = names[index-1]
        deliver("source", registration=registration)

    register(0)
    print(json.dumps({"registered": names[0]}), flush=True)
    with sampling(sampler) as worker:
        for index, name in enumerate(names):
            entry = worker.stdout.readline()
            if not entry:
                deliver("gap", source=name, first="1", last=str(count), reason="sampler_stopped")
                raise RuntimeError("sampler stopped before completing window")
            summary = json.loads(entry)
            path = options.directory / f"{index}.jsonl"
            rows = path.read_bytes().splitlines(keepends=True)
            if (summary["source"] != name or summary["tail"] != count or len(rows) != count
                    or int(summary["worst_read_ns"]) + 2 * summary["resolution_ns"] > 2 * int(config["accuracy_ns"])):
                deliver("gap", source=name, first="1", last=str(count), reason="unqualified_samples")
                raise RuntimeError("sampling outside registered limits")
            started = time.monotonic_ns()
            for first in range(0, count, 128):
                data = b"".join(rows[first:first+128]).decode("utf-8")
                ack = deliver("batch", source=name, data=data)
                if ack["loss"] or ack["conflicts"] or int(ack["through"]) != min(count, first+128):
                    raise RuntimeError("observation gap or conflict")
            result = deliver("close", source=name, tail=str(count))
            if not result["complete"]:
                raise RuntimeError("incomplete observation window")
            if index+1 < len(names):
                register(index+1)
            summary["delivery_ns"] = str(time.monotonic_ns()-started)
            print(json.dumps(summary), flush=True)
        if worker.wait():
            raise RuntimeError("sampler exited unsuccessfully")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("experiment")
    parser.add_argument("registration", type=Path)
    parser.add_argument("directory", type=Path)
    parser.add_argument("sources", nargs="+")
    parser.add_argument("--app", required=True, type=Path)
    parser.add_argument("--home", required=True, type=Path)
    parser.add_argument("--period-ms", required=True, type=int)
    parser.add_argument("--window", required=True, type=int)
    run(parser.parse_args())

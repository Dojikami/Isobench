"""Three-arm loopback timing control. Run from the built release under test.

The same committed driver can be invoked from an earlier tree. No live
service, credentials or user workload is accepted by this fixture.
"""
import argparse
import hashlib
import itertools
import json
from pathlib import Path
import subprocess
import sys
import time

ROOT = Path.cwd()
sys.path.insert(0, str(ROOT / "tools"))
import measure_agent
import test_runtime
from test_inference import ADAPTER, BIN, MODULE

# The HTTP helper persists for a series. Discovery and POST still have the
# adapter's ordinary connection lifetime. SQL keeps its per-call isolation.
WARM = """
import json, runpy, sys, time
exchange = runpy.run_path(sys.argv[1])["exchange"]
addr = ("127.0.0.1", int(sys.argv[2]), 5)
print("ready", flush=True)
for line in sys.stdin.buffer:
    body = line.rstrip(b"\\r\\n")
    start = time.monotonic_ns()
    model = json.loads(exchange(*addr))["data"][0]["id"]
    if model != json.loads(body)["model"]:
        raise ValueError("model mismatch")
    post = time.monotonic_ns()
    data = exchange(*addr, body)
    end = time.monotonic_ns()
    text = json.loads(data)["choices"][0]["message"]["content"]
    print(json.dumps([text,(post-start)//1000,(end-post)//1000]),flush=True)
"""


def elapsed(start):
    return (time.monotonic_ns() - start) // 1000


def inventory(case):
    result = {}
    for label, folder in [("store", case.home), ("checkpoints", case.root / "checkpoints"),
                          ("adapter", case.journal)]:
        for file in folder.rglob("*"):
            if file.is_file():
                path = file.relative_to(folder)
                key = label + "/" + path.parts[0] if label == "store" else label
                if key.startswith("store/") and "sqlite" in key:
                    key = "database"
                values = result.setdefault(key, [0, 0])
                values[0] += 1
                values[1] += file.stat().st_size
    return result


def frames(case, op):
    with (case.home / "supervisor" / (op + ".log")).open("rb") as file:
        while size := file.read(4):
            item = json.loads(file.read(int.from_bytes(size, "big")))
            if item["event"] in ("call_observed", "finished"):
                yield item["data"]


def measure(kind, count):
    agent = kind == "agent"
    case = test_runtime.Governed() if agent else test_runtime.Controller()
    helper = None
    try:
        case.setUp()
        if agent:
            case.actions = ["TEST\nSELECT 1"] * 4 + ["TEST\n" + measure_agent.QUERY, "SUBMIT"]
            case.binding["tool"]["calls"] = count * 6
        case.binding["inference"]["requests"] = count * (6 if agent else 1)
        case.profile.write_text(json.dumps(case.binding))
        case.start(count)
        port = str(case.server.server_port)
        helper = subprocess.Popen([sys.executable, "-I", "-B", "-c", WARM, ADAPTER, port],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        assert helper.stdout.readline().strip() == b"ready"
        orders = itertools.cycle(itertools.permutations(("governed", "cold", "persistent")))
        rows, replay = [], []
        for index in range(count):
            order = next(orders)
            row = dict(pair=index+1, order=order)
            row["sequence"] = int(case.cli("integrity")["sequence"])
            before = len(case.server.requests)
            for arm in order:
                if arm == "governed":
                    if index == 0:
                        row["before"] = inventory(case)
                    args = case.run_agent if agent else [*case.resume, "--steps", "1"]
                    start = time.monotonic_ns()
                    case.cli(*args)
                    row[arm] = elapsed(start)
                    if index == 0:
                        row["after"] = inventory(case)
                    start = time.monotonic_ns()
                    case.cli(*case.resume, "--steps", "3")
                    row["publication_assessment_check"] = elapsed(start)
                    view = case.show()
                    calls = view["agent_calls"][-12:] if agent else view["inference_calls"][-1:]
                    if agent:
                        records = list(frames(case, calls[0]["parent"]))
                        assert len(records) == 13
                        row["supervisor"] = records[-1]["elapsed_us"]
                    current = []
                    row["calls"] = []
                    for i, call in enumerate(calls):
                        folder = case.journal / call["operation"]
                        body = json.loads((folder / "dispatch_intent").read_bytes())["body"].encode()
                        assert hashlib.sha256(body).hexdigest() == call["parameters_sha"]
                        final = json.loads((folder / "finished").read_bytes())
                        current.append((call.get("action","inference"), body, final["text"]))
                        item = dict(action=current[-1][0], service=call["elapsed_us"])
                        if agent:
                            assert records[i]["operation"] == call["operation"]
                            item["supervisor_offsets"] = records[i]["supervisor_us"]
                        if (folder / "trace").exists():
                            item["phases"] = {t["phase"]:t["elapsed_us"] for t in
                                              json.loads((folder / "trace").read_bytes())["events"]}
                        row["calls"].append(item)
                    assert not replay or current == replay
                    replay = current
                else:
                    assert replay
                    times = []
                    start = time.monotonic_ns()
                    for action, body, expected in replay:
                        tick = time.monotonic_ns()
                        sample = {}
                        if action == "inference" and arm == "persistent":
                            helper.stdin.write(body + b"\n")
                            helper.stdin.flush()
                            value, sample["discovery"], sample["post"] = json.loads(helper.stdout.readline())
                        else:
                            command = (["-c", measure_agent.CLIENT, ADAPTER, port] if action == "inference"
                                       else [case.example / "query.py"])
                            value = subprocess.check_output([sys.executable, "-I", "-B", *command],
                                                            input=body,timeout=10).decode()
                        sample["wall"] = elapsed(tick)
                        assert value.replace("\r\n","\n") == expected.replace("\r\n","\n")
                        times.append(sample)
                    row[arm] = elapsed(start)
                    row[arm + "_calls"] = times
            posts = [body for action,body,_ in replay if action == "inference"]
            assert len(posts) == (6 if agent else 1) and len(replay) == (12 if agent else 1)
            assert case.server.requests[before:] == posts * 3
            assert view["inference_budget"]["consumed"] == len(posts)*(index+1)
            if agent:
                assert view["tool_budget"]["consumed"] == 6*(index+1)
            rows.append(row)
        case.cli("integrity")
        case.stop()
        files = [BIN, ADAPTER, case.module if agent else MODULE, Path(__file__)]
        if agent:
            files.extend([ADAPTER.with_name("tool.py"),case.example / "query.py"])
        return dict(schema="matched/1",unit="us",kind=kind,pairs=rows,
                    hashes={f.name:hashlib.sha256(f.read_bytes()).hexdigest() for f in files},
                    request_hashes=[hashlib.sha256(b).hexdigest() for _,b,_ in replay])
    finally:
        if helper:
            helper.stdin.close()
            if helper.poll() is None:
                helper.kill()
            helper.wait(timeout=10)
            helper.stdout.close()
        case.doCleanups()


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("kind", choices=["chat","agent"])
    cli.add_argument("--pairs", type=int, default=6, choices=range(1,65))
    args = cli.parse_args()
    if not __debug__:
        raise SystemExit("Enable assertions for qualification")
    print(json.dumps(measure(args.kind,args.pairs),indent=2))

"""Paired local trajectories. Export raw timings to a private destination."""
import argparse
import contextlib
import hashlib
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tests"))
from test_agent import AgentFixture, QUERY
from test_inference import ADAPTER, BIN

# Start one client per call. Include the same model discovery and SQLite
# worker. The direct arm consumes the recorded inputs without running roles.
CLIENT = """
import json,runpy,sys
exchange=runpy.run_path(sys.argv[1])['exchange']
address=('127.0.0.1',int(sys.argv[2]),5)
body=sys.stdin.buffer.read()
if json.loads(exchange(*address))['data'][0]['id']!=json.loads(body)['model']:
    raise ValueError('model')
print(json.loads(exchange(*address,body))['choices'][0]['message']['content'],end='')
"""


def measure(pairs, generations, resident=False):
    if resident:
        from test_runtime import Governed
        case = Governed()
    else:
        case = AgentFixture()
    try:
        case.setUp()
        case.actions = ["TEST\nSELECT 1"] * (generations-2) + ["TEST\n" + QUERY, "SUBMIT"]
        case.binding["inference"]["requests"] = case.binding["tool"]["calls"] = generations * pairs
        case.start(pairs)
        rows = []
        replay = []
        for index in range(pairs):
            row = dict(pair=index+1, direct_first=bool(index % 2))
            start = time.monotonic_ns()
            row["head"] = int(case.cli("integrity")["sequence"])
            row["verify"] = (time.monotonic_ns()-start)//1000
            run = case.show()["runs"][index]["run"]
            before = len(case.server.requests)
            for direct in [row["direct_first"], not row["direct_first"]]:
                start = time.monotonic_ns()
                if direct:
                    times = []
                    for action, body, result in replay:
                        cmd = (["-c", CLIENT, ADAPTER, str(case.server.server_port)] if action == "inference"
                               else [case.example / "query.py"])
                        t = time.monotonic_ns()
                        out = subprocess.check_output([sys.executable, "-I", "-B", *cmd], input=body, timeout=10)
                        times.append((time.monotonic_ns()-t)//1000)
                        if out.decode().replace("\r\n", "\n") != result.replace("\r\n", "\n"):
                            raise ValueError("direct response drift")
                    row["direct"] = (time.monotonic_ns()-start)//1000
                    row["direct_calls"] = times
                else:
                    case.cli(*case.run_agent)
                    row["governed"] = (time.monotonic_ns()-start)//1000
                    start = time.monotonic_ns()
                    case.cli(*case.resume, "--steps", "3")
                    row["publication_and_evaluation"] = (time.monotonic_ns()-start)//1000
                    folder = case.root / run
                    case.cli("export", run, folder, "--include-protected")
                    record = json.loads((folder / "record.json").read_bytes())
                    events = record["log"][1]["submission"]["events"]
                    current = []
                    row["calls"] = []
                    uri = (case.home / "controller.sqlite").as_uri() + "?mode=ro"
                    with contextlib.closing(sqlite3.connect(uri, uri=True)) as db:
                        checks = {}
                        decisions = 0
                        for seq, entry in db.execute("SELECT seq,entry FROM history ORDER BY seq"):
                            decisions += len(json.loads(entry)["checks"])
                            checks[seq] = decisions
                    for event in events:
                        data = event["data"]
                        journal = case.journal / data["operation"]
                        body = json.loads((journal / "dispatch_intent").read_bytes())["body"].encode()
                        result = json.loads((journal / "finished").read_bytes())["text"]
                        if hashlib.sha256(body).hexdigest() != data["parameters_sha"]:
                            raise ValueError("unmatched request")
                        current.append((data["action"], body, result))
                        begin, invoked, reserved, received, end = data.get("supervisor_us", data.get("controller_us"))
                        row["calls"].append(dict(action=data["action"], revision=data["revision"],
                            decisions=checks[data["revision"]], start=begin, end=end, wasm=invoked-begin,
                            reserve=reserved-invoked, dispatch=received-reserved, settle=end-received,
                            clock="supervisor" if "supervisor_us" in data else "controller",
                            reacquire=sum(data.get("reacquire_us", [])), service=data["service_us"]))
                    if replay and replay != current:
                        raise ValueError("trajectory drift")
                    replay = current
            posts = [body for action, body, _ in replay if action == "inference"]
            if (case.server.requests[before:] != posts * 2 or len(posts) != generations
                    or len(replay) != 2 * generations):
                raise ValueError("unmatched calls")
            row["delta"] = row["governed"] - row["direct"]
            rows.append(row)
        state = case.show()
        if any(state[k]["consumed"] != generations * pairs for k in ["tool_budget", "inference_budget"]):
            raise ValueError("wrong charges")
        if resident:
            case.stop()
        return dict(unit="us", resident=resident, generations=generations, pairs=rows,
                    hashes={p.name: hashlib.sha256(p.read_bytes()).hexdigest()
                            for p in [BIN, case.module, ADAPTER, ADAPTER.with_name("tool.py"), case.example / "query.py"]})
    finally:
        case.doCleanups()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pairs", type=int, default=4, choices=range(1, 17))
    parser.add_argument("--generations", type=int, default=6, choices=range(2, 33))
    parser.add_argument("--resident", action="store_true")
    args = parser.parse_args()
    print(json.dumps(measure(args.pairs, args.generations, resident=args.resident), indent=2))

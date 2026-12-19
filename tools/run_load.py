"""Bounded direct load client. The resident controller owns every decision."""
import argparse
from concurrent.futures import ALL_COMPLETED, FIRST_COMPLETED, ThreadPoolExecutor, wait
import json
from pathlib import Path
import secrets
import subprocess
import sys
from threading import Lock
import time


def run(command, experiment, expected):
    def query(verb):
        return json.loads(subprocess.check_output([*command, "experiment", verb, experiment]))

    schedule = query("load")
    initial = query("show")
    if (schedule["preview_sha"] != expected or initial["preview_sha"] != expected
            or initial["state"] != "active" or initial["operations"]
            or any(r["state"] != "pending" or r["predecessor"] for r in initial["runs"])):
        raise ValueError("supply a fresh load and the reviewed preview")
    runs = {(r["combination"], r["repetition"]): r["run"] for r in initial["runs"]}
    coordinates = [(p["combination"], n) for p in schedule["points"]
                   for n in range(1, p["repetitions"] + 1)]
    if (set(coordinates) != runs.keys() or len(coordinates) != len(runs)
            or len(runs) != len(initial["runs"])):
        raise ValueError("load does not match planned repetitions")
    print(json.dumps(schedule), flush=True)
    output_lock = Lock()

    def submit(phase, run_id):
        cmd_id = secrets.token_hex(16)
        with output_lock:
            print("command_id", cmd_id, phase, run_id, file=sys.stderr, flush=True)
        start = time.monotonic_ns()
        result = subprocess.run([*command, "experiment", "load-step", experiment,
                                 "--" + phase + "-load", run_id, "--command-id", cmd_id],
                                capture_output=True, text=True)
        record = dict(phase=phase, run=run_id, command_id=cmd_id, start_ns=str(start),
                      end_ns=str(time.monotonic_ns()), status=result.returncode, diagnostic=result.stderr.strip())
        if not result.returncode:
            record["receipt"] = json.loads(result.stdout)
        with output_lock:
            print(json.dumps(record), flush=True)
        result.check_returncode()
        receipt = record["receipt"]
        if (receipt["command_id"] != cmd_id or receipt["references"]["experiment"] != experiment
                or receipt["references"]["load"] != {phase: run_id}):
            raise RuntimeError("unexpected load receipt")

    offers = set()
    finishes = set()

    def check(active):
        state = query("show")
        executions = {op["id"]: op["run"] for op in state["operations"] if op["action"] == "execute"}
        calls = state["inference_calls"]
        # Only this driver's active workers can explain pending reconciliation.
        if any(not o["live"] or executions.get(o["id"]) not in active for o in state["unresolved_operations"]):
            raise RuntimeError("load stopped, inspect obligations before further work")
        # An accepted command or even a consumed allocation alone does not
        # prove a sealed response on its intended coordinate.
        responses = {executions[c["operation"]] for c in calls if c["allocation"] == "consumed"
                     and c["outcome"] == "response" and c["response_sha"] and c["slot"] == "released"}
        published = {p["run"] for p in state["publications"] if p["state"] == "verified"}
        if (state["state"] != "active" or len(state["runs"]) != len(runs)
                or state["capture_gaps"] or not offers <= published
                or any(c["allocation"] in ("returned", "unresolved") for c in calls)
                or len(calls) != len(set(executions.values()))
                or not offers <= responses or not set(executions.values()) <= offers | active
                or any(r["gap"] or (r["run"] in offers and r["state"] != "completed")
                       or (r["run"] in finishes and not r["outcome"]) for r in state["runs"])):
            raise RuntimeError("incomplete load, inspect the experiment and receipts")

    try:
        for point in schedule["points"]:
            batch = [runs[point["combination"], n] for n in range(1, point["repetitions"] + 1)]
            limit = point["concurrency"]
            mode = ALL_COMPLETED if point["pattern"] == "waves" else FIRST_COMPLETED
            with ThreadPoolExecutor(max_workers=limit) as clients:
                running = {}
                offered = 0
                while offered < len(batch) or running:
                    while offered < len(batch) and len(running) < limit:
                        if mode == FIRST_COMPLETED and any(job.done() for job in running):
                            break
                        run_id = batch[offered]
                        running[clients.submit(submit, "offer", run_id)] = run_id
                        offered += 1
                    done, _ = wait(running, return_when=mode)
                    for job in done:
                        job.result()
                        offers.add(running.pop(job))
                    check(set(running.values()))
            # Only these already executed coordinates may be finalized.
            for run_id in batch:
                submit("finish", run_id)
                finishes.add(run_id)
            check(set())
    except (ValueError, RuntimeError, subprocess.CalledProcessError):
        # A lost resident can also prevent inspection. Keep the original failure.
        try:
            state = query("show")
            report = dict(partial=state["runs"], unresolved=state["unresolved_operations"],
                          calls=state["inference_calls"])
        except (subprocess.SubprocessError, OSError, ValueError, KeyError, TypeError):
            report = dict(partial=None, inspection="unavailable")
        print(json.dumps(report), flush=True)
        raise
    return len(finishes)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("experiment")
    parser.add_argument("--app", required=True, type=Path)
    parser.add_argument("--home", required=True, type=Path)
    parser.add_argument("--profile", required=True, type=Path)
    parser.add_argument("--expect", required=True)
    parser.add_argument("--on-behalf-of")
    args = parser.parse_args()
    cmd = [args.app, "--connect", "--home", args.home, "--profile", args.profile]
    if args.on_behalf_of:
        cmd.extend(["--on-behalf-of", args.on_behalf_of])
    try:
        print(json.dumps({"completed": run(cmd, args.experiment, args.expect)}))
    except (ValueError, subprocess.CalledProcessError, RuntimeError) as err:
        sys.exit(str(err))

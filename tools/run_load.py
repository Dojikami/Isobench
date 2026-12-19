"""Bounded direct load client. The resident controller owns every decision."""
import argparse
from concurrent.futures import ThreadPoolExecutor, wait, FIRST_COMPLETED
import json
from pathlib import Path
import subprocess
import sys
import time


def run(command, experiment, expected):
    def query(verb):
        return json.loads(subprocess.check_output([*command, "experiment", verb, experiment]))

    schedule = query("load")
    initial = query("show")
    if (schedule["preview_sha"] != expected or initial["preview_sha"] != expected
            or initial["operations"] or any(r["state"] != "pending" or r["predecessor"]
                                            for r in initial["runs"])):
        raise ValueError("supply a fresh load and the reviewed preview")
    print(json.dumps(schedule), flush=True)

    def submit():
        start = time.monotonic_ns()
        result = subprocess.run([*command, "experiment", "resume", experiment, "--steps", "4"],
                                capture_output=True, text=True)
        record = dict(start_ns=str(start), end_ns=str(time.monotonic_ns()), status=result.returncode,
                      diagnostic=result.stderr.strip())
        if not result.returncode:
            record["receipt"] = json.loads(result.stdout)
        print(json.dumps(record), flush=True)
        result.check_returncode()

    completed = 0
    for point in schedule["points"]:
        left = point["repetitions"]
        with ThreadPoolExecutor(max_workers=point["concurrency"]) as clients:
            running = set()
            while left or running:
                while left and len(running) < point["concurrency"]:
                    running.add(clients.submit(submit))
                    left -= 1
                done, running = wait(running, return_when=FIRST_COMPLETED)
                for job in done:
                    job.result()
                if point["pattern"] == "waves":
                    for job in running:
                        job.result()
                    running.clear()
                state = query("show")
                if (state["unresolved_operations"] or state["state"] == "cancelled"
                        or any(c["allocation"] in ("returned", "unresolved") for c in state["inference_calls"])):
                    raise RuntimeError("load stopped, inspect obligations before further work")
        completed += point["repetitions"]
        if (len(state["inference_calls"]) != completed
                or any(r["state"] != "completed" or r["gap"] or not r["outcome"]
                       for r in state["runs"][:completed])):
            raise RuntimeError("incomplete load, inspect the experiment and receipts")
    return completed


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

"""Local controller cost including process launch. Uses disposable state and public fixtures."""
import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import tempfile
import time


def measure(controller, module, scale, resident=False):
    with tempfile.TemporaryDirectory() as temp, ExitStack() as stack:
        root = Path(temp)
        home, guard = root / "state", root / "checkpoints"
        env = dict(os.environ, ISOBENCH_HOME=str(home), ISOBENCH_CHECKPOINTS=str(guard))
        profile = root / "roles.json"
        spec = root / "matrix.json"
        times = {}

        def call(label, *args):
            start = time.perf_counter_ns()
            value = subprocess.check_output([controller, *args], env=env, timeout=180)
            times.setdefault(label, []).append(round((time.perf_counter_ns()-start)/1e6, 3))
            return json.loads(value)

        roles = call("bind", "bind", "classification.1", module, "--checker-key")
        profile.write_text(json.dumps(roles))
        call("register", "catalog", "register", "examples/catalog/definitions.json")
        if resident:
            start = time.perf_counter_ns()
            process = stack.enter_context(subprocess.Popen([controller, "serve"], env=env, stdout=subprocess.PIPE))
            def retire():
                if process.poll() is None:
                    process.kill()
            stack.callback(retire)
            assert json.loads(process.stdout.readline())["ready"]
            times["serve"] = [round((time.perf_counter_ns()-start)/1e6, 3)]
            env["ISOBENCH_CONNECT"] = "true"
        matrix = json.loads(Path("examples/catalog/preview.json").read_text())
        if scale:
            item = matrix["axes"][1]["values"][1][0]
            matrix["axes"][1]["values"] = [[dict(item, text=f"sample {i}")] for i in range(32)]
            matrix["exclude"] = []
            matrix["repetitions"] = 10
        else:
            matrix["repetitions"] = 8
        spec.write_text(json.dumps(matrix))
        flags = ["--profile", profile]
        source = [spec, "--key", "examples/labels/key.json"]
        preview = call("plan", *flags, "plan", *source)
        receipt = call("start", *flags, "experiment", "start", *source, "--expect", preview["fingerprint"])
        e = receipt["references"]["experiment"]
        assert len(receipt["references"]["runs"]) == (640 if scale else 24)

        def sample(label):
            call("warm", "experiment", "show", e)
            for _ in range(7):
                view = call("show"+label, "experiment", "show", e)
                assert call("get"+label, "command", "get", receipt["command_id"]) == receipt
            status = call("verify"+label, "integrity")
            print(json.dumps(dict(size=label, sequence=status["sequence"],
                                  operations=len(view["operations"]))), flush=True)
            return view

        sample("0")
        if scale:
            call("cancel", "experiment", "cancel", e)
            assert sample("cancel")["state"] == "cancelled"
        else:
            for n in range(1, 5):
                call("batch", *flags, "experiment", "resume", e, "--steps", "24")
                if n in (1, 4):
                    v = sample(str(n*6))
                    assert len(v["operations"]) == n*18
            assert not v["open_deliverables"]
        if resident:
            assert call("shutdown", "shutdown")["shutdown"]
            assert process.wait(10) == 0

        def size(path):
            sizes = [p.stat().st_size for p in path.rglob("*") if p.is_file()]
            return len(sizes), sum(sizes)
        print(json.dumps({"resident":resident,"scale":scale,"ms":times,
                          "median":{k:median(v) for k,v in times.items()},
                          "files_bytes":{p.name:size(p) for p in
                           (home, home/"records", guard, guard/"access")}}), flush=True)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("controller")
    cli.add_argument("module")
    cli.add_argument("--resident", action="store_true")
    args = cli.parse_args()
    for large in [False, True]:
        measure(args.controller, args.module, large, args.resident)

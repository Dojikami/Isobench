"""Opt-in Prime Agent session checks with deterministic replies and no model.

Run inside a disposable environment with external network access disabled,
loopback available and independent process containment. This tests the actual
CLI and kernel. It does not test controller authorization or guest isolation.
"""
import argparse
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time


ADAPTER = Path(__file__).resolve().parents[1] / "adapters" / "prime.py"
CELL = """PYTHON
from pathlib import Path
path = Path("report.txt")
value = tool("sample")
print(value)
"""
EDIT = """PYTHON
path.write_bytes(path.read_bytes().replace(b"unknown", value.encode()))
"""


def check(valid, case):
    if not valid:
        raise RuntimeError(f"Prime session check failed for {case}")


def run(case, command):
    start = time.perf_counter()
    with tempfile.TemporaryDirectory() as work:
        report = Path(work) / "report.txt"
        report.write_bytes(b"value=unknown\n")
        with subprocess.Popen(command, cwd=work, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.DEVNULL) as process:
            timer = threading.Timer(30, process.kill)
            timer.start()

            def send(**message):
                process.stdin.write(json.dumps(message).encode() + b"\n")
                process.stdin.flush()

            done, progress, calls = False, 0, []
            try:
                send(schema="agent.start/1", instructions="Replace unknown with the sample.",
                     file=report.name, tool="fixture", model="example-model", limit=768,
                     context_bytes=1 if case == "context" else 32768)
                for line in process.stdout:
                    frame = json.loads(line)
                    check(not done, case)
                    if frame["schema"] == "agent.progress/1":
                        progress += 1
                        continue
                    if frame == {"schema": "agent.done/1"}:
                        done = True
                        continue
                    seq = len(calls) + 1
                    check(frame["schema"] == "agent.invoke/1" and frame["seq"] == seq
                          and (case == "edit" or seq == 1), case)
                    calls.append(frame["action"])
                    if case == "stop":
                        send(schema="agent.stop/1")
                        continue
                    if case == "eof":
                        process.stdin.close()
                        continue
                    if seq == 2:
                        check(frame["body"] == "sample", case)
                    if seq == 3:
                        check("fixture-value" in frame["body"], case)
                    result = [CELL, "fixture-value", EDIT, "FINAL\nDone"][seq - 1]
                    send(schema="agent.result/1", seq=seq + int(case == "wrong-sequence"),
                         action=frame["action"], result="invalid" if case == "malformed" else result)
                code = process.wait(timeout=5)
            finally:
                timer.cancel()
                if process.poll() is None:
                    process.kill()
            check(0 < progress <= 32, case)
            if case == "edit":
                check(code == 0 and done and report.read_bytes() == b"value=fixture-value\n"
                      and calls == ["inference", "tool", "inference", "inference"], case)
            else:
                check(code == 1 and not done and report.read_bytes() == b"value=unknown\n"
                      and calls == ([] if case == "context" else ["inference"]), case)
    print(json.dumps(dict(case=case, calls=calls, done=done, exit_code=code,
                          elapsed_ms=round(1000 * (time.perf_counter() - start)))))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--prime", type=Path, required=True, help="absolute Prime Agent executable")
    parser.add_argument("--kernel", type=Path, required=True, help="absolute kernel Python executable")
    args = parser.parse_args()
    if not all(file.is_absolute() and file.is_file() for file in (args.prime, args.kernel)):
        parser.error("expected two absolute executable paths")
    for scenario in ("stop", "eof", "malformed", "context", "wrong-sequence", "edit"):
        run(scenario, [sys.executable, "-I", "-B", ADAPTER, args.prime, args.kernel])

"""Matched local overhead control, using the counting fixture, no model or lab."""
import argparse
import hashlib
import json
from pathlib import Path
import statistics
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tests"))
import test_inference as fixture


DIRECT = """
import runpy, sys, json
request = sys.stdin.buffer.read()
http = runpy.run_path(sys.argv[1])["exchange"]
args = ("127.0.0.1", int(sys.argv[2]), 5)
if json.loads(http(*args))["data"][0]["id"] != json.loads(request)["model"]:
    raise ValueError("wrong model")
print(json.loads(http(*args, request))["choices"][0]["message"]["content"].strip())
"""


def measure(n=10, resident=False):
    if resident:
        from test_runtime import Controller
        case = Controller()
    else:
        case = fixture.Inference()
    try:
        case.setUp()
        case.binding["inference"]["requests"] = n
        case.profile.write_text(json.dumps(case.binding))
        case.start(n)
        body = json.dumps(dict(messages=[dict(role="user", content="Reply with only the word BLUE.")],
                               max_tokens=64, model=case.server.model, stream=False, temperature=0),
                          separators=(",", ":"), sort_keys=True).encode()

        def direct():
            data = subprocess.check_output([sys.executable, "-I", "-B", "-c", DIRECT,
                                            fixture.ADAPTER, str(case.server.server_port)], input=body, timeout=15)
            if data.strip() != b"BLUE":
                raise ValueError("unexpected baseline reply")

        def governed():
            case.cli(*case.resume, "--steps", "1")

        pairs = []
        for i in range(n):
            start = time.monotonic_ns()
            head = case.cli("integrity")
            row = dict(integrity=(time.monotonic_ns()-start)//1000, sequence=int(head["sequence"]))
            for call in ((direct, governed) if i % 2 == 0 else (governed, direct)):
                start = time.monotonic_ns()
                call()
                row[call.__name__] = (time.monotonic_ns() - start) // 1000
            start = time.monotonic_ns()
            case.cli(*case.resume, "--steps", "3")
            row["publish_assess_check"] = (time.monotonic_ns()-start)//1000
            pairs.append(row)
        if case.server.requests != [body] * (2 * n) or case.show()["inference_budget"]["consumed"] != n:
            raise ValueError("unmatched observations")
        if resident:
            case.stop()
        return dict(unit="us", resident=resident, pairs=pairs, sha256={p.name: hashlib.sha256(p.read_bytes()).hexdigest()
                    for p in (fixture.BIN,fixture.ADAPTER,fixture.MODULE)}, median_paired_delta=statistics.median(
            row["governed"] - row["direct"] for row in pairs))
    finally:
        case.doCleanups()


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--pairs", type=int, default=10)
    cli.add_argument("--controller", type=Path, default=fixture.BIN)
    cli.add_argument("--module", type=Path, default=fixture.MODULE)
    cli.add_argument("--adapter", type=Path, default=fixture.ADAPTER)
    cli.add_argument("--resident", action="store_true")
    args = cli.parse_args()
    fixture.BIN, fixture.MODULE, fixture.ADAPTER = (
        p.resolve(strict=True) for p in (args.controller, args.module, args.adapter))
    print(json.dumps(measure(args.pairs, resident=args.resident), indent=2))

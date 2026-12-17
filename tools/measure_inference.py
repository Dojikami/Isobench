"""Matched local overhead control, using the counting fixture, no model or lab."""
import json
from pathlib import Path
import statistics
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tests"))
from test_inference import ADAPTER, Inference


DIRECT = """
import runpy, sys, json
request = sys.stdin.buffer.read()
http = runpy.run_path(sys.argv[1])["exchange"]
args = ("127.0.0.1", int(sys.argv[2]), 5)
assert json.loads(http(*args))["data"][0]["id"] == json.loads(request)["model"]
print(json.loads(http(*args, request))["choices"][0]["message"]["content"].strip())
"""


def measure(n=10):
    case = Inference()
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
                                            ADAPTER, str(case.server.server_port)], input=body, timeout=15)
            if data.strip() != b"BLUE":
                raise ValueError("unexpected baseline reply")

        def governed():
            case.cli(*case.resume, "--steps", "1")

        pairs = []
        for i in range(n):
            row = {}
            for call in ((direct, governed) if i % 2 == 0 else (governed, direct)):
                start = time.monotonic_ns()
                call()
                row[call.__name__] = (time.monotonic_ns() - start) // 1000
            pairs.append(row)
            case.cli(*case.resume, "--steps", "3")
        if case.server.requests != [body] * (2 * n) or case.show()["inference_budget"]["consumed"] != n:
            raise ValueError("unmatched observations")
        return dict(unit="us", pairs=pairs, median_paired_delta=statistics.median(
            row["governed"] - row["direct"] for row in pairs))
    finally:
        case.doCleanups()


if __name__ == "__main__":
    print(json.dumps(measure(), indent=2))

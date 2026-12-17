"""One bounded text exchange with an operator-installed worker on private pipes.

Only use trusted workers with independent time, descendant and output limits.
No shell, dynamic command selection or credentials from the workload.
"""
import os
from pathlib import Path
import runpy
import subprocess
import sys
import time

protocol = runpy.run_path(str(Path(__file__).with_name("chat.py")))


def run(destination, journal, *command):
    os.umask(0o077)
    raw = protocol["read"]()
    offer = protocol["decode"](raw)
    body, digest, intent, deadline = protocol["activate"](raw, offer, journal, destination)
    protocol["require"](0 < len(body) <= 32768 and command and Path(command[0]).is_absolute())
    op = offer["operation"]
    root = Path(journal) / op
    timeout = protocol["arm"](root, intent, deadline)
    start = time.monotonic_ns()
    result = subprocess.run(command, input=body, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                            timeout=timeout, check=True).stdout
    elapsed = (time.monotonic_ns() - start) // 1000
    protocol["require"](len(result) <= 32768)
    protocol["save"](root / "response", result)
    final = protocol["encode"](dict(schema="tool.result/1", operation=op, offer_sha=digest,
        parameters_sha=offer["parameters_sha"], elapsed_us=elapsed, text=result.decode(),
        text_sha=protocol["sha"](result)))
    protocol["save"](root / "finished", final)
    protocol["send"](final)


if __name__ == "__main__":
    run(*sys.argv[1:])

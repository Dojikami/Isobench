"""Fault injection at the controller end of a simulated remote chat service."""
import json
import runpy
import subprocess
import sys

fault, program, *args = sys.argv[1:-3]
run, parent, instance = sys.argv[-3:]
chat = runpy.run_path(program)
# Model a stable local launcher, SSH client and jump client. Remote children
# are exercised separately with the real transport in test_transport.
peers = [subprocess.Popen([sys.executable, "-I", "-c", "import time; time.sleep(30)"],
                          stdin=subprocess.DEVNULL) for _ in range(2)]


def serve(handle, *params):
    opening = json.loads(input())
    assert opening == dict(schema="transport.open/1", service="chat",
                           run=run, parent=parent, instance_sha=instance)
    opening["schema"] = "transport.ready/1"
    if fault == "binding":
        opening["parent"] = "0"*32
    print(json.dumps(opening), flush=True)
    handle.__globals__["read"] = lambda: input().encode()
    first = None
    for n in range(2):
        marker = json.loads(input())
        assert marker["schema"] == "transport.start/1"
        raw = input().encode()
        if n and fault == "stale":
            print(first, flush=True)
            return
        handle(raw, *params)
        marker.update(schema="transport.closed/1", pid=10+n)
        if fault == "mismatch":
            marker["offer_sha"] = "0"*64
        if fault == "loss":
            return
        first = json.dumps(marker)
        print(first, flush=True)
    input()


chat["run"].__globals__["serve"] = serve
try:
    chat["run"](*args)
finally:
    for p in peers:
        p.terminate()
        p.wait()

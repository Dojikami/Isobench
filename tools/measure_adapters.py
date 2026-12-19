"""Matched direct-generation sweep against a loopback service, no external work."""
from contextlib import ExitStack
import hashlib
import itertools
import json
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tests"))
from test_adapters import Direct, Origin, frames


def prepare(stack, mode, limits):
    client = Direct("test_optional_callback")
    stack.callback(client.doCleanups)
    client.setUp()
    client.server.RequestHandlerClass = Origin
    client.server.peers = []
    adapter = client.binding["inference"]
    adapter.update(persistent=mode != "single", requests=len(limits))
    if mode == "http":
        adapter["args"].append("--keep-alive")
    client.profile.write_text(json.dumps(client.binding))
    spec = json.loads((client.example / "preview.json").read_bytes())
    spec.update(axes=[dict(field="limit", values=[dict(unit="tokens", value=v) for v in limits])])
    file = client.root / "sweep"
    file.write_text(json.dumps(spec))
    args = [file, "--key", client.example / "key.json"]
    plan = client.cli("plan", *args)
    client.e = client.cli("experiment", "start", *args, "--expect", plan["fingerprint"])["references"]["experiment"]
    client.resume = ["experiment", "resume", client.e]
    client.policy("deny")
    client.cli(*client.resume, error="policy_denied")
    assert not client.server.paths and not client.show()["operations"]
    client.policy("allow")
    return client


def sample(c, index, limit):
    start = time.perf_counter_ns()
    c.cli(*c.resume, "--steps", "1")
    wall = (time.perf_counter_ns() - start) // 1000
    state = c.show()
    assert len(c.server.requests) == index and len(c.server.peers) == 2*index
    body = c.server.requests[-1]
    assert json.loads(body)["max_tokens"] == limit
    call = state["inference_calls"][-1]
    assert call["parameters_sha"] == hashlib.sha256(body).hexdigest()
    assert call["allocation"] == "consumed" and call["slot"] == "released"
    budget = state["inference_budget"]
    assert budget["committed"] == 0 and budget["consumed"] == index
    assert budget["available"] + index == budget["allocated"]
    op = call["operation"]
    journal = list(frames(c.home, op))
    assert [f["event"] for f in journal] == ["received","accepted","dispatch_intent","observed"]
    session = journal[0]["data"]
    trace = json.loads((c.journal / op / "trace").read_bytes())
    phases = {r["phase"]:r["elapsed_us"] for r in trace["events"]}
    assert "discovery_retry" not in phases
    c.cli(*c.resume, "--steps", "3")
    return dict(setup_us=session["setup_us"], session=session["adapter_session"],
                retained=journal[-1]["data"]["adapter_retained"],
                accept_us=journal[1]["data"]["accept_us"], wall_us=wall,
                discovery_us=phases["discovery_complete"]-phases["discovery_start"],
                exchange_us=call["elapsed_us"], connections=len({s for s,_ in c.server.peers}),
                request_sha=call["parameters_sha"], consumed=index, committed=0)


def main():
    if not __debug__:
        raise ValueError("requires assertions")
    # One cold row followed by all six orderings at matching history sizes.
    limits = [32,48,64,80,96,112,128]
    with ExitStack() as stack:
        arms = {mode:prepare(stack, mode, limits) for mode in ("single","session","http")}
        for i, (order, limit) in enumerate(zip([tuple(arms), *itertools.permutations(arms)], limits), 1):
            row = {mode:sample(arms[mode], i, limit) for mode in order}
            assert len({r["request_sha"] for r in row.values()}) == 1
            print(json.dumps(dict(index=i, limit=limit, order=order, samples=row)), flush=True)
        for c in arms.values():
            assert len(c.server.requests) == len(limits)
            assert all(r["state"] == "completed" for r in c.show()["runs"])
            c.cli("integrity")
            c.stop()


if __name__ == "__main__":
    main()

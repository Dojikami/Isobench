"""Independent example implementation of agent.session/1. No code generation."""
import json
import os
from pathlib import Path
import sys
import time


def send(**frame):
    print(json.dumps(frame), flush=True)


def call(seq, action, body, **extra):
    send(schema="agent.invoke/1", seq=seq, action=action, body=body, **extra)
    result = json.loads(input())
    assert result["seq"] == seq and result["schema"] == "agent.result/1"
    return result["result"]


def collaborate(mode, query):
    import hashlib
    # Only this synthetic guest exposes the position in its directory name.
    # No identity is sent by the runtime. Authorization uses the parent pipe.
    lead = Path.cwd().parent.name.startswith("guest-1")
    peer = "beta" if lead else "alpha"
    seq = 1

    def team(action, key, **fields):
        nonlocal seq
        seq += 1
        body = dict(action=action, key=key, peer=peer, **fields)
        return json.loads(call(seq, "tool", "team/1 " + json.dumps(body)))

    if mode == "team-cycle":
        team("wait", "missing", timeout_ms=15000)
        raise AssertionError("unexpected cycle delivery")
    if mode == "team-timeout":
        team("wait", "missing", timeout_ms=500)
        raise AssertionError("unexpected delivery")
    if mode in ("team-control", "team-failure", "team-held-reply", "team-late"):
        if lead:
            reply = team("wait", "missing", timeout_ms=2000 if mode == "team-late" else 15000)
            assert mode == "team-held-reply" and reply["text"] == query
            return seq + 1
        Path("held").touch()
        deadline = time.monotonic() + 9
        while not Path("release").exists():
            assert time.monotonic() < deadline
            time.sleep(0.02)
        if mode == "team-failure":
            sys.exit(42)
        if mode in ("team-held-reply", "team-late"):
            team("send", "missing", text=query)
            assert mode != "team-late"
        return seq + 1
    if mode == "team-spoof":
        team("send", "request", actor="reviewer", text=query)
        raise AssertionError("unexpected authority")

    def send_text(key, text):
        receipt = team("send", key, text=text)
        assert receipt["sha256"] == hashlib.sha256(text.encode()).hexdigest()
        assert receipt["key"] == key

    def wait(key):
        message = team("wait", key, timeout_ms=15000)
        assert message["from"] == peer and message["key"] == key
        assert message["sha256"] == hashlib.sha256(message["text"].encode()).hexdigest()
        return message["text"]

    if mode == "team-overwrite":
        send_text("request", query)
        send_text("request", "replacement")
        raise AssertionError("overwrote an immutable handoff")
    if mode == "team-double-read":
        if lead:
            send_text("request", query)
            return seq + 1
        assert wait("request") == query
        wait("request")
        raise AssertionError("consumed the same handoff twice")

    if lead:
        assert team("ready", "answer")["ready"] is False
        send_text("request", query)
        result = wait("answer")
        assert result == "checked:" + query
    else:
        request = wait("request")
        assert request == query
        send_text("answer", "checked:" + request)
    return seq + 1


def native_query(mode, instructions):
    fn = dict(name="query", description="Return development rows", parameters=dict(
        type="object", properties=dict(sql=dict(type="string")), required=["sql"],
        additionalProperties=False))
    request = dict(messages=[dict(role="system", content="Read the data."),
                             dict(role="user", content=instructions)],
                   tools=[dict(type="function", function=fn)])
    if mode == "native_options":
        request.update(model="different", stream=True, max_tokens=32768)
    if mode == "native_nested":
        request["messages"][1]["content"] = [dict(type="text", text="unexpected")]
    body = json.dumps(request)
    answer = call(1, "inference", body)
    if mode == "native_retry":
        # Any result delivery, even an empty string, lets this runtime issue
        # a new inference. The supervisor must terminate before delivery.
        Path("delivered").touch()
        call(2, "inference", body)
        raise AssertionError("unexpected second receipt")
    message = json.loads(answer)["message"]
    assert set(message) == {"role", "content", "tool_calls"}
    action, = message["tool_calls"]
    return json.loads(action["function"]["arguments"])["sql"]


mode = sys.argv[1] if len(sys.argv) > 1 else "normal"
start = json.loads(input())
assert set(start) == {"schema", "instructions", "file", "model", "limit", "tool", "context_bytes"}
assert start["schema"] == "agent.start/1"
path = Path(start["file"])
assert path.read_bytes() == b"latest=unknown\n"
if mode == "ignore":
    Path("running").write_text(str(os.getpid()))
    time.sleep(60)
if mode == "spoof":
    call(1, "tool", "inspect", actor="local")
if mode == "forge":
    send(schema="workspace.handoff/1", contents="forged")
if mode == "flood":
    for _ in range(33):
        send(schema="agent.progress/1", phase="working")
send(schema="agent.progress/1", phase="checking")
query = (native_query(mode, start["instructions"]) if mode.startswith("native")
         else call(1, "inference", start["instructions"]))
if mode == "replay":
    call(1, "inference", start["instructions"])
if mode == "repeat":
    query = call(2, "inference", start["instructions"])
ordinal = collaborate(mode, query) if mode.startswith("team-") else (3 if mode == "repeat" else 2)
if mode == "team-no-tool" and Path.cwd().parent.name.startswith("guest-1"):
    rows = [[51]]
else:
    rows = json.loads(call(ordinal, "tool", query))["rows"]
if mode == "overspend":
    call(3, "tool", query)
send(schema="agent.progress/1", phase="editing")
path.write_bytes(f"latest={rows[0][0]}\n".encode())
if mode == "link":
    os.link(path, "another")
if mode == "oversize":
    path.write_bytes(b"X"*32769)
if mode == "missing":
    path.unlink()
send(schema="agent.done/1")
if mode == "extra":
    send(schema="agent.done/1")
if mode == "crash":
    sys.exit(1)

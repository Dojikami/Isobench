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
rows = json.loads(call(3 if mode == "repeat" else 2, "tool", query))["rows"]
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

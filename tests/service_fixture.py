"""Synthetic installed provider and lookup tool for the frozen-build check only."""
from pathlib import Path
import runpy
import sys
import time

chat, destination, journal, backend = sys.argv[1:]
protocol = runpy.run_path(chat)
tool = runpy.run_path(str(Path(chat).with_name("tool.py")))
decode, encode, save = (protocol[k] for k in ("decode", "encode", "save"))


def handle(raw):
    offer = decode(raw)
    op = offer["operation"]
    root = Path(journal) / op
    model = "example-model" if backend == "provider" else None
    if offer["schema"].endswith(".status/1"):
        args = [root, op, offer["offer_sha"]]
        result = protocol["status"](*args) if model else tool["status"](*args, destination)
        protocol["send"](result)
        return
    body, digest, intent, deadline = protocol["activate"](raw, offer, journal, destination, model)
    save(root / "dispatch_intent", intent)
    started = time.monotonic_ns()
    protocol["require"](time.monotonic() < deadline and not protocol["disconnected"].is_set())
    # A second, independent target-side count. No command interpreter.
    with (Path(journal).parent / "effects").open("a") as f:
        print(backend, op, file=f)
    if model:
        text = "SUBMIT" if "Your action:" in decode(body)["messages"][0]["content"] else "TEST\nSELECT 1"
        data = encode(dict(id="fixture-" + op, model=model, usage=dict(prompt_tokens=8, completion_tokens=2),
                           choices=[dict(finish_reason="stop", message=dict(role="assistant", content=text))]))
        result = encode(protocol["observation"](data, offer, digest, (time.monotonic_ns()-started)//1000))
    else:
        data = {b"inspect": b"Fixture", b"SELECT 1": b'{"rows":[[1]]}'}[body]
        result = tool["receipt"](offer, digest, data, (time.monotonic_ns()-started)//1000)
    save(root / "response", data)
    save(root / "finished", result)
    protocol["send"](result)


protocol["serve"](handle)

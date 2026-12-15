"""Optional text-only adapter for one operator-approved loopback model.

The controller runs one process per assignment. The service must be trusted to
serve only the configured model, bound its own work, and keep its inputs local.
"""
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import sys
import time
import uuid

LIMIT = 1 << 20


def require(ok):
    if not ok:
        raise ValueError("invalid adapter contract")


def persist(path, value):
    """A partial journal entry fails closed on recovery."""
    with path.open("x", encoding="utf-8") as out:
        json.dump(value, out, allow_nan=False)
        out.flush()
        os.fsync(out.fileno())


def score(job, instance):
    return {
        "kind": "report",
        "instance": instance,
        "target": job["target"],
        "verdicts": [
            {"task": c["task"], "pass": c["output"] == c["expected"]}
            for c in job["checks"]
        ],
    }


def complete(port, model, variant, messages, task, role, path):
    request = {
        "model": model,
        "messages": messages,
        "temperature": 0,
        "max_tokens": variant["max_tokens"],
        "stream": False,
    }
    body = json.dumps(request).encode()
    persist(path.with_suffix(".request"), request)
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=60)
    try:
        start = time.monotonic_ns()
        conn.request("POST", "/v1/chat/completions", body, {"Content-Type": "application/json"})
        response = conn.getresponse()
        data = response.read(LIMIT + 1)
        elapsed = (time.monotonic_ns() - start) // 1000
        require(len(data) <= LIMIT)
        persist(path.with_suffix(".response"), {
            "status": response.status, "sha256": hashlib.sha256(data).hexdigest(),
            "elapsed_us": elapsed,
        })
        if response.status != 200:
            return None
        result = json.loads(data)
        require(result["model"] == model and len(result["choices"]) == 1)
        choice = result["choices"][0]
        require(not choice["message"].get("tool_calls"))
        output = choice["message"]["content"]
        require(isinstance(output, str) and len(output.encode()) <= 4096)
        usage = result.get("usage") or {}
        return {
            "task": task, "role": role, "output": output.strip(),
            "elapsed_us": elapsed, "finish": choice["finish_reason"],
            "input_tokens": usage.get("prompt_tokens"),
            "generated_tokens": usage.get("completion_tokens"),
        }
    finally:
        conn.close()


def classify(job, instance, port, model, runtime, hardware, journal):
    v = job["variant"]
    if v["method"] not in ("chat", "review") or model != v["model"]:
        return {"kind": "failed", "reason": "infrastructure"}
    calls = []
    for item in job["inputs"]:
        messages = [
            {"role": "system", "content": v["instruction"] + "\nExamples\n" + json.dumps(job["examples"])},
            {"role": "user", "content": item["text"]},
        ]
        roles = ["predict", "review"] if v["method"] == "review" else ["predict"]
        for role in roles:
            if role == "review":
                messages.extend([
                    {"role": "assistant", "content": calls[-1]["output"]},
                    {"role": "user", "content": "Review the proposed label. Return the correct label only."},
                ])
            call = complete(port, model, v, messages, item["id"], role, journal / str(len(calls)))
            if call is None:
                return {"kind": "failed", "reason": "infrastructure"}
            persist(journal / f"{len(calls)}.call", call)
            calls.append(call)
    return {
        "kind": "submission",
        "environment": {
            "instance": instance, "model": model,
            "runtime": runtime, "hardware": hardware,
        },
        "calls": calls,
    }


def main():
    port, model, runtime, hardware, root, mode = sys.argv[1:]
    port = int(port)
    require(1 <= port <= 65535 and Path(root).is_absolute())
    require(mode in ("execute", "recover"))
    raw = sys.stdin.buffer.read(LIMIT + 1)
    require(len(raw) <= LIMIT)
    req = json.loads(raw)
    op = req["operation"]
    require(req["schema"] == "request/1" and re.fullmatch("[0-9a-f]{32}", op))
    journal = Path(root) / op
    identity = hashlib.sha256(raw).hexdigest()
    reply = journal / "receipt.json"
    if mode == "recover":
        # Recovery can read a finished response. Never repeat inference.
        require(json.loads((journal / "input.sha").read_bytes()) == identity)
        sys.stdout.buffer.write(reply.read_bytes())
        return
    journal.mkdir(parents=True, mode=0o700, exist_ok=False)
    persist(journal / "input.sha", identity)
    instance = uuid.uuid4().hex
    job = req["job"]
    if job["kind"] == "evaluate":
        outcome = score(job, instance)
    else:
        require(job["kind"] == "work")
        outcome = classify(job, instance, port, model, runtime, hardware, journal)
    persist(reply, {
        "schema": "receipt/1", "operation": op, "run": req["run"], "outcome": outcome,
    })
    sys.stdout.buffer.write(reply.read_bytes())


if __name__ == "__main__":
    main()

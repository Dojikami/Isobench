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


def compact(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def panel_turns(v, examples, text, calls):
    policy = v["panel"]
    samples = compact([dict(text=e["text"], label=e["label"]) for e in examples])

    def context(instruction, user):
        return [{"role": "system", "content": instruction + "\nExamples\n" + samples},
                {"role": "user", "content": user}]

    # The caller appends exactly one result between turns. Only the arbiter
    # gets the other roles' proposals, as strings in a JSON array.
    yield "predict", context(v["instruction"], text)
    yield "peer", context(policy["peer_instruction"], text)
    first, peer = calls[-2:]
    agree = (first["finish"] == peer["finish"] == "stop"
             and first["output"] == peer["output"]
             and first["output"] in {e["label"] for e in examples})
    if policy["arbitration"] == "always" or not agree:
        user = compact([text, first["output"], peer["output"]])
        yield "arbitrate", context(policy["arbiter_instruction"], user)


def turns(v, examples, text, calls):
    if v["method"] == "reader":
        samples = compact([dict(text=e["text"], label=e["label"]) for e in examples])
        yield "predict", [{"role": "system", "content": v["instruction"] + "\nExamples\n" + samples},
                          {"role": "user", "content": text}]
        return
    if v["method"] == "panel":
        yield from panel_turns(v, examples, text, calls)
        return
    messages = [
        {"role": "system", "content": v["instruction"] + "\nExamples\n" + json.dumps(examples)},
        {"role": "user", "content": text},
    ]
    yield "predict", messages
    if v["method"] == "review":
        yield "review", messages + [
            {"role": "assistant", "content": calls[-1]["output"]},
            {"role": "user", "content": "Review the proposed label. Return the correct label only."},
        ]


def classify(job, instance, port, model, runtime, hardware, journal):
    v = job["variant"]
    if v["method"] not in ("chat", "review", "panel", "reader") or model != v["model"]:
        return {"kind": "failed", "reason": "infrastructure"}
    calls = []
    for item in job["inputs"]:
        for role, messages in turns(v, job["examples"], item["text"], calls):
            call = complete(port, model, v, messages, item["id"], role, journal / str(len(calls)))
            if call is None:
                return {"kind": "failed", "reason": "infrastructure"}
            if v["method"] in ("panel", "reader"):
                call["messages_sha"] = hashlib.sha256(compact(messages).encode()).hexdigest()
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


def main(programs=None):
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
    if programs is not None:
        if job["kind"] == "grade":
            outcome = programs.grade(job, instance)
        else:
            require(job["kind"] == "build" and job["variant"]["model"] == model)

            def infer(task, messages, index):
                return complete(port, model, job["variant"], messages, task, "build",
                                journal / str(index))

            outcome = programs.build(job, dict(instance=instance, model=model, runtime=runtime,
                                                hardware=hardware), infer,
                                     lambda i, c: persist(journal / f"{i}.call", c))
    elif job["kind"] == "evaluate":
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

"""Single-use trusted chat/1 adapter for a protected local inference gateway.

Run on a private pipe. The operator supplies the destination and journal,
never the workload. No URL handling, redirects, retries, shell or environment
proxy. Connection loss can leave an outstanding effect at the service.
"""
import hashlib
import http.client
import ipaddress
import json
import os
from pathlib import Path
import re
import sys
import threading
import time


def require(condition):
    if not condition:
        raise ValueError("invalid adapter exchange")


def sha(data):
    return hashlib.sha256(data).hexdigest()


def unique(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs))
    return result


def decode(data):
    return json.loads(data.decode("utf-8"), object_pairs_hook=unique)


def read():
    line = sys.stdin.buffer.readline(1048577)
    require(0 < len(line) <= 1048576 and line.endswith(b"\n"))
    return line[:-1]


def encode(obj):
    return json.dumps(obj, ensure_ascii=False, separators=(",", ":"), allow_nan=False).encode()


def send(data):
    require(len(data) < 1048576)
    sys.stdout.buffer.write(data + b"\n")
    sys.stdout.buffer.flush()


def save(path, data):
    with path.open("xb") as stream:
        stream.write(data)
        stream.flush()
        os.fsync(stream.fileno())
    if os.name == "posix":
        fd = os.open(path.parent, os.O_RDONLY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)


def exchange(address, port, timeout, body=None):
    conn = http.client.HTTPConnection(address, port, timeout=timeout)
    try:
        if body is None:
            conn.request("GET", "/v1/models")
        else:
            conn.request("POST", "/v1/chat/completions", body, {"Content-Type": "application/json"})
        res = conn.getresponse()
        require(res.status == 200 and res.headers.get_content_type() == "application/json")
        data = res.read(1048577)
        require(len(data) <= 1048576 and not res.length)
        return data
    finally:
        conn.close()


def bounded_count(n):
    return type(n) is int and 0 <= n <= 2**32 - 1


def observation(data, offer, digest, elapsed):
    reply = decode(data)
    choice, = reply["choices"]
    msg = choice["message"]
    require(reply["model"] == offer["model"] and msg["role"] == "assistant"
            and not msg.get("tool_calls") and not msg.get("function_call")
            and choice["finish_reason"] in ("stop", "length"))
    text = msg["content"]
    require(isinstance(text, str) and len(text.encode()) <= 65536)
    common = dict(operation=offer["operation"], offer_sha=digest, parameters_sha=offer["parameters_sha"],
                  provider_id=reply["id"], model=offer["model"])
    usage = reply.get("usage")
    if not (isinstance(usage, dict) and bounded_count(usage.get("prompt_tokens"))
            and bounded_count(usage.get("completion_tokens"))
            and usage["completion_tokens"] <= offer["max_tokens"]):
        # A final synchronous answer frees the one-call slot. It does
        # not supply the missing accounting evidence.
        return dict(schema="chat.effect/1", **common, source_sha=sha(data),
                    terminal="completed", slot_available=True, usage=None)
    obs = dict(schema="chat.observation/1", **common, response_sha=sha(data),
               text_sha=sha(text.encode()), finish=choice["finish_reason"],
               elapsed_us=elapsed, prompt_tokens=usage["prompt_tokens"],
               completion_tokens=usage["completion_tokens"])
    return dict(observation=obs, text=text)


def status(root, op, digest):
    def read_entry(name):
        path = root / name
        require(not path.is_symlink() and path.is_file())
        with path.open("rb") as stream:
            data = stream.read(1048577)
        require(0 < len(data) <= 1048576)
        return data

    require(not root.is_symlink())
    raw = read_entry("assign")
    offer = decode(raw)
    require(sha(raw) == digest and offer["operation"] == op)
    if not (root / "finished").exists():
        return encode(dict(schema="chat.unknown/1", offer_sha=digest))
    accepted = decode(read_entry("accepted"))
    intent = decode(read_entry("dispatch_intent"))
    require(accepted["offer_sha"] == intent["offer_sha"] == digest
            and accepted["challenge"] == intent["challenge"]
            and sha(intent["body"].encode()) == offer["parameters_sha"])
    final = read_entry("finished")
    elapsed = decode(final).get("observation", {}).get("elapsed_us")
    require(encode(observation(read_entry("response"), offer, digest, elapsed)) == final)
    return final


def activate(raw, offer, journal, destination, model=None, discover=None):
    fields = {"schema", "exchange", "run", "operation", "revision", "ownership",
              "requests", "destination", "parameters_sha", "adapter_sha", "timeout_ms"}
    protocol = "tool" if model is None else "chat"
    if model is not None:
        fields.update(("model", "max_tokens"))
        require(offer["model"] == model and 1 <= offer["max_tokens"] <= 32768)
    require(set(offer) == fields)
    require(re.fullmatch("[a-f0-9]{32}", offer["operation"]))
    root = Path(journal) / offer["operation"]
    scope = offer["exchange"]
    require(offer["schema"] == f"{protocol}.assign/1" and scope["schema"] == "local.exchange/1"
            and scope["generation"] == "1" and 0 < scope["expires"] - scope["issued"] <= 30
            and offer["ownership"] == offer["revision"] == offer["requests"] == 1
            and offer["destination"] == destination
            and 1 <= offer["timeout_ms"] <= 30000)
    for key in ("installation", "assignment", "target", "activity"):
        require(re.fullmatch("[a-f0-9]{32}", scope[key]))
    require(re.fullmatch("[a-f0-9]{32}", offer["run"]))
    require(re.fullmatch("[a-f0-9]{64}", scope["authorization"]))
    digest = sha(raw)
    root.mkdir(parents=True, exist_ok=False)
    save(root / "assign", raw)
    if discover:
        discover(root)
    challenge = os.urandom(16).hex()
    accepted = encode(dict(schema=f"{protocol}.accept/1", offer_sha=digest, challenge=challenge))
    save(root / "accepted", accepted)
    # Start before asking for activation. Charge the whole round trip
    # against the controller's remaining lease, without comparing host clocks.
    started = time.monotonic()
    send(accepted)

    raw = read()
    active = decode(raw)
    require(set(active) == {"schema", "offer_sha", "revision", "expires", "authority", "execution",
                            "challenge", "valid_ms", "body"})
    require(active["schema"] == f"{protocol}.activate/1" and active["revision"] == 2
            and active["offer_sha"] == digest and active["expires"] <= scope["expires"]
            and active["challenge"] == challenge and 0 < active["valid_ms"] <= offer["timeout_ms"])
    for key in ("authority", "execution"):
        require(re.fullmatch("[a-f0-9]{64}", active[key]))
    body = active["body"].encode()
    require(sha(body) == offer["parameters_sha"])
    return body, digest, raw, started + active["valid_ms"] / 1000


def arm(root, raw, deadline):
    save(root / "dispatch_intent", raw)
    # The controller keeps the channel open until it has the receipt. Losing
    # it ends this client. Neither EOF nor a deadline confirms backend stop.
    def watch():
        os.read(0, 1)
        os._exit(1)

    threading.Thread(target=watch, daemon=True).start()
    timeout = deadline - time.monotonic()
    require(timeout > 0)
    timer = threading.Timer(timeout, os._exit, args=(1,))
    timer.daemon = True
    timer.start()
    return timeout


def run(address, port, destination, model, journal):
    ip = ipaddress.IPv4Address(address)
    require(ip.is_private and not ip.is_unspecified and not ip.is_link_local)
    os.umask(0o077)
    raw = read()
    offer = decode(raw)
    op = offer["operation"]
    require(re.fullmatch("[a-f0-9]{32}", op))
    root = Path(journal) / op
    if offer["schema"] == "chat.status/1":
        require(set(offer) == {"schema", "operation", "offer_sha"})
        send(status(root, op, offer["offer_sha"]))
        return
    def discover(folder):
        models = exchange(address, port, 5)
        save(folder / "models", models)
        require(sum(m["id"] == model for m in decode(models)["data"]) == 1)

    body, digest, raw, deadline = activate(raw, offer, journal, destination, model, discover)
    request = decode(body)
    prompt = request["messages"][0]["content"]
    require(type(prompt) is str and 0 < len(prompt.encode()) <= 32768)
    require(request == dict(model=model, max_tokens=offer["max_tokens"], temperature=0, stream=False,
                            messages=[dict(role="user", content=prompt)]))
    timeout = arm(root, raw, deadline)
    start = time.monotonic_ns()
    data = exchange(address, port, timeout, body)
    elapsed = (time.monotonic_ns() - start) // 1000
    save(root / "response", data)
    finished = encode(observation(data, offer, digest, elapsed))
    save(root / "finished", finished)
    send(finished)


if __name__ == "__main__":
    run(*sys.argv[1:])

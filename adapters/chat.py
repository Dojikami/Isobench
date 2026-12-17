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
        digest = offer["offer_sha"]
        require(sha((root / "assign").read_bytes()) == digest)
        if (root / "finished").is_file():
            send((root / "finished").read_bytes())
        else:
            send(encode(dict(schema="chat.unknown/1", offer_sha=digest)))
        return
    require(set(offer) == {"schema", "exchange", "run", "operation", "revision", "ownership",
                           "requests", "destination", "model", "parameters_sha", "adapter_sha",
                           "max_tokens", "timeout_ms"})
    scope = offer["exchange"]
    require(offer["schema"] == "chat.assign/1" and scope["schema"] == "local.exchange/1"
            and scope["generation"] == "1" and 0 < scope["expires"] - scope["issued"] <= 30
            and offer["ownership"] == offer["revision"] == offer["requests"] == 1
            and offer["destination"] == destination and offer["model"] == model
            and 1 <= offer["max_tokens"] <= 32768 and 1 <= offer["timeout_ms"] <= 30000)
    for key in ("installation", "assignment", "target", "activity"):
        require(re.fullmatch("[a-f0-9]{32}", scope[key]))
    require(re.fullmatch("[a-f0-9]{32}", offer["run"]))
    require(re.fullmatch("[a-f0-9]{64}", scope["authorization"]))
    digest = sha(raw)
    root.mkdir(parents=True, exist_ok=False)
    save(root / "assign", raw)
    models = exchange(address, port, 5)
    save(root / "models", models)
    require(sum(m["id"] == model for m in decode(models)["data"]) == 1)
    challenge = os.urandom(16).hex()
    accepted = encode(dict(schema="chat.accept/1", offer_sha=digest, challenge=challenge))
    save(root / "accepted", accepted)
    # Start before asking for activation. Charge the whole round trip
    # against the controller's remaining lease, without comparing host clocks.
    started = time.monotonic()
    send(accepted)

    raw = read()
    active = decode(raw)
    require(set(active) == {"schema", "offer_sha", "revision", "expires", "authority", "execution",
                            "challenge", "valid_ms", "body"})
    require(active["schema"] == "chat.activate/1" and active["revision"] == 2
            and active["offer_sha"] == digest and active["expires"] <= scope["expires"]
            and active["challenge"] == challenge and 0 < active["valid_ms"] <= offer["timeout_ms"])
    for key in ("authority", "execution"):
        require(re.fullmatch("[a-f0-9]{64}", active[key]))
    body = active["body"].encode()
    require(sha(body) == offer["parameters_sha"])
    request = decode(body)
    prompt = request["messages"][0]["content"]
    require(type(prompt) is str and 0 < len(prompt.encode()) <= 32768)
    require(request == dict(model=model, max_tokens=offer["max_tokens"], temperature=0, stream=False,
                            messages=[dict(role="user", content=prompt)]))
    save(root / "dispatch_intent", raw)
    # The controller keeps the channel open until it has the receipt. Losing
    # it ends this client. Neither EOF nor a deadline confirms backend stop.
    def watch():
        os.read(0, 1)
        os._exit(1)

    threading.Thread(target=watch, daemon=True).start()
    timeout = started + active["valid_ms"] / 1000 - time.monotonic()
    require(timeout > 0)
    timer = threading.Timer(timeout, os._exit, args=(1,))
    timer.daemon = True
    timer.start()
    start = time.monotonic_ns()
    data = exchange(address, port, timeout, body)
    elapsed = (time.monotonic_ns() - start) // 1000
    save(root / "response", data)
    reply = decode(data)
    choice, = reply["choices"]
    msg = choice["message"]
    usage = reply["usage"]
    require(reply["model"] == model and msg["role"] == "assistant"
            and not msg.get("tool_calls") and not msg.get("function_call")
            and choice["finish_reason"] in ("stop", "length")
            and bounded_count(usage["prompt_tokens"]) and bounded_count(usage["completion_tokens"])
            and usage["completion_tokens"] <= offer["max_tokens"])
    text = msg["content"]
    require(isinstance(text, str) and len(text.encode()) <= 65536)
    obs = dict(schema="chat.observation/1", operation=op, offer_sha=digest,
               parameters_sha=sha(body), response_sha=sha(data), provider_id=reply["id"],
               model=model, text_sha=sha(text.encode()), finish=choice["finish_reason"],
               elapsed_us=elapsed, prompt_tokens=usage["prompt_tokens"],
               completion_tokens=usage["completion_tokens"])
    finished = encode(dict(observation=obs, text=text))
    save(root / "finished", finished)
    send(finished)


if __name__ == "__main__":
    run(*sys.argv[1:])

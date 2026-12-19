"""Trusted chat/1 adapter for a protected local inference gateway.

Run on a private pipe. The operator supplies the destination and journal,
never the workload. No redirects, generation retries, shell or environment
proxy. Only a stalled read-only discovery may use a second connection.
"""
import hashlib
import http.client
import ipaddress
import json
import os
from pathlib import Path
import re
import queue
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


# One reader owns stdin for the lifetime of the authenticated channel.
# Do not leave a per-call EOF watcher competing for the next request.
incoming = queue.Queue(maxsize=2)
disconnected = threading.Event()


def receive():
    buf = bytearray()
    try:
        while chunk := os.read(0, 65536):
            buf.extend(chunk)
            while (end := buf.find(b"\n")) >= 0:
                require(0 < end < 1048576)
                incoming.put_nowait(bytes(buf[:end]))
                del buf[:end+1]
            require(len(buf) < 1048576)
    finally:
        disconnected.set()
        incoming.put(None)


def read():
    line = incoming.get()
    require(line is not None)
    return line


def serve(handle, *args):
    threading.Thread(target=receive, daemon=True).start()
    raw = read()
    if raw != b'{"schema":"session.open/1"}':
        return handle(raw, *args)
    send(b'{"schema":"session.ready/1"}')
    while (raw := incoming.get()) is not None:
        require(not disconnected.is_set())
        handle(raw, *args)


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


def exchange(address, port, timeout, body=None, trace=None):
    conn = http.client.HTTPConnection(address, port, timeout=timeout)
    timer = None
    try:
        if body is None:
            # Socket timeouts alone reset on every read. Bound even a slowly
            # trickling response on this single-use discovery connection.
            deadline = time.monotonic() + timeout
            conn.connect()
            trace("connected")
            sock = conn.sock

            def expire():
                try:
                    sock.shutdown(2)
                except OSError:
                    pass

            timer = threading.Timer(max(0, deadline - time.monotonic()), expire)
            timer.start()
            conn.request("GET", "/v1/models", headers={"Connection": "close"})
        else:
            conn.request("POST", "/v1/chat/completions", body, {"Content-Type": "application/json"})
        if trace:
            trace("sent")
        res = conn.getresponse()
        if trace:
            trace("headers", res.status)
        require(res.status == 200 and res.headers.get_content_type() == "application/json")
        data = res.read(1048577)
        if body is None and time.monotonic() >= deadline:
            raise TimeoutError
        require(len(data) <= 1048576 and not res.length)
        return data
    except (OSError, http.client.HTTPException) as exc:
        if body is None and time.monotonic() >= deadline:
            raise TimeoutError from exc
        raise
    finally:
        if timer:
            timer.cancel()
            timer.join()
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


def handle(raw, address, port, destination, model, journal):
    ip = ipaddress.IPv4Address(address)
    require(ip.is_private and not ip.is_unspecified and not ip.is_link_local)
    os.umask(0o077)
    offer = decode(raw)
    op = offer["operation"]
    require(re.fullmatch("[a-f0-9]{32}", op))
    root = Path(journal) / op
    if offer["schema"] == "chat.status/1":
        require(set(offer) == {"schema", "operation", "offer_sha"})
        send(status(root, op, offer["offer_sha"]))
        return
    # Record phases in memory. Persist once outside the measured HTTP
    # interval, including on controlled failures. An abrupt process loss
    # can lose diagnostics, never the pre-dispatch intent.
    started = time.monotonic_ns()
    events = []

    def trace(phase, status=None):
        events.append(dict(phase=phase, elapsed_us=(time.monotonic_ns()-started)//1000, status=status))

    def flush():
        if events:
            save(root / "trace", encode(dict(schema="transport/1", operation=op, events=events)))

    try:
        result = request_reply(raw, address, port, destination, model, journal, offer, root, trace, flush)
    finally:
        flush()
    send(result)


def request_reply(raw, address, port, destination, model, journal, offer, root, trace, flush):
    def discover(folder):
        # Separate from generation. Keep both GETs inside a single budget
        # and the offered lease duration. The supervisor fences activation.
        scope = offer["exchange"]
        limit = min(5000, offer["timeout_ms"], 1000 * (scope["expires"] - scope["issued"]))
        end = time.monotonic() + limit / 1000
        trace("discovery_start", limit)
        for attempt in (1, 2):
            phase = "connect"

            def progress(stage, code=None):
                nonlocal phase
                phase = {"connected": "send", "sent": "headers", "headers": "body"}[stage]
                trace("discovery_" + stage, code)

            try:
                remaining = end - time.monotonic()
                if remaining <= 0 or disconnected.is_set():
                    raise TimeoutError
                models = exchange(address, port, remaining / (3 - attempt), trace=progress)
                phase = "validate"
                save(folder / "models", models)
                require(sum(m["id"] == model for m in decode(models)["data"]) == 1)
                if time.monotonic() >= end:
                    raise TimeoutError
                trace("discovery_complete")
                return
            except (OSError, http.client.HTTPException, ValueError, KeyError, TypeError) as exc:
                trace("discovery_error", dict(phase=phase, error=type(exc).__name__, attempt=attempt))
                if (attempt != 1 or phase != "headers" or disconnected.is_set()
                        or not isinstance(exc, (TimeoutError, ConnectionResetError))
                        or time.monotonic() >= end):
                    raise
                trace("discovery_retry")

    body, digest, raw, deadline = activate(raw, offer, journal, destination, model, discover)
    trace("activated")
    request = decode(body)
    prompt = request["messages"][0]["content"]
    require(type(prompt) is str and 0 < len(prompt.encode()) <= 32768)
    require(request == dict(model=model, max_tokens=offer["max_tokens"], temperature=0, stream=False,
                            messages=[dict(role="user", content=prompt)]))
    save(root / "dispatch_intent", raw)
    # A disconnected client cannot establish whether a submitted POST ran.
    done = threading.Event()

    def interrupt():
        while not done.wait(0.02):
            if disconnected.is_set() or time.monotonic() >= deadline:
                try:
                    trace("disconnected" if disconnected.is_set() else "lease_expired")
                    flush()
                finally:
                    os._exit(1)

    monitor = threading.Thread(target=interrupt, daemon=True)
    monitor.start()
    try:
        timeout = deadline - time.monotonic()
        require(timeout > 0 and not disconnected.is_set())
        trace("post_start")
        start = time.monotonic_ns()
        data = exchange(address, port, timeout, body, trace)
        elapsed = (time.monotonic_ns() - start) // 1000
        trace("post_complete")
    except (OSError, http.client.HTTPException, ValueError) as exc:
        trace("exchange_error", type(exc).__name__)
        raise
    finally:
        done.set()
        monitor.join()
    save(root / "response", data)
    finished = encode(observation(data, offer, digest, elapsed))
    save(root / "finished", finished)
    trace("receipt_saved")
    return finished


def run(*args):
    serve(handle, *args)


if __name__ == "__main__":
    run(*sys.argv[1:])

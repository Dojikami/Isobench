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
import select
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


class Gateway:
    """One serial connection owned by this pinned command, never a model cache."""
    def __init__(self, address, port):
        self.conn = http.client.HTTPConnection(address, port)
        self.idle_until = 0

    def acquire(self, timeout):
        conn = self.conn
        if conn.sock is not None:
            # EOF or unsolicited bytes invalidate an idle HTTP/1.1 stream.
            if time.monotonic() >= self.idle_until or select.select([conn.sock], [], [], 0)[0]:
                conn.close()
            else:
                conn.sock.settimeout(timeout)
        conn.timeout = timeout
        return conn


def exchange(address, port, timeout, body=None, trace=None, *, gateway=None, fresh_until=None, timing=None, route=""):
    deadline = time.monotonic() + timeout
    conn = gateway.acquire(timeout) if gateway else http.client.HTTPConnection(address, port, timeout=timeout)
    timer = None
    keep = False
    try:
        reused = conn.sock is not None
        if not reused:
            conn.connect()
        if trace:
            trace("reused" if reused else "connected")
        if body is None:
            # Socket timeouts alone reset on every read. Bound the entire GET.
            sock = conn.sock

            def expire():
                try:
                    sock.shutdown(2)
                except OSError:
                    pass

            timer = threading.Timer(max(0, deadline - time.monotonic()), expire)
            timer.start()
            conn.request("GET", route + "/v1/models", headers={
                "Connection": "keep-alive" if gateway else "close", "Cache-Control": "no-cache"})
        else:
            require(time.monotonic() < deadline and not disconnected.is_set()
                    and (fresh_until is None or time.monotonic() < fresh_until))
            conn.request("POST", route + "/v1/chat/completions", body, {"Content-Type": "application/json"})
            if timing is not None:
                timing["sent_ns"] = str(time.monotonic_ns())
        if trace:
            trace("sent")
        res = conn.getresponse()
        if trace:
            trace("headers", res.status)
        mime = "application/json" if timing is None else "text/event-stream"
        require(res.status == 200 and res.headers.get_content_type() == mime)
        if body is None:
            require(res.headers.get_all("Age", ["0"]) == ["0"])
        # Only retain a fully framed, unambiguous response on a trusted link.
        lengths = res.headers.get_all("Content-Length", [])
        if (gateway or timing is not None) and lengths:
            require(len(lengths) == 1 and lengths[0].isascii() and lengths[0].isdigit()
                    and not res.headers.get_all("Transfer-Encoding"))
        if timing is None:
            data = res.read(1048577)
        else:
            require(len(res.headers.get_all("Content-Type")) == 1
                    and res.headers.get_all("Content-Encoding", ["identity"]) == ["identity"]
                    and (lengths or (res.chunked and len(res.headers.get_all("Transfer-Encoding")) == 1)))
            data = read_stream(res, timing)
        if body is None and time.monotonic() >= deadline:
            raise TimeoutError
        require(len(data) <= 1048576 and not res.length)
        if gateway and conn.sock is not None and res.isclosed() and not res.will_close and lengths:
            gateway.idle_until = time.monotonic() + 5
            keep = True
        return data
    except (OSError, http.client.HTTPException) as exc:
        if body is None and time.monotonic() >= deadline:
            raise TimeoutError from exc
        raise
    finally:
        if timer:
            timer.cancel()
            timer.join()
        if not keep:
            conn.close()


def bounded_count(n):
    return type(n) is int and 0 <= n <= 2**32 - 1


def read_stream(res, timing):
    # read(n) can wait for n bytes, hiding the first token until the tail.
    # Save byte offsets so a status query can pair events with the original
    # receive boundaries without a second request or a clock comparison.
    buf = bytearray()
    reads = timing["reads"] = []
    while block := res.read1(65536):
        at = time.monotonic_ns()
        buf.extend(block)
        require(len(buf) <= 1048576 and len(reads) < 16384)
        reads.append([len(buf), str(at)])
    timing["end_ns"] = str(time.monotonic_ns())
    return bytes(buf)


def phase(timings, prefix, total, elapsed_ns):
    # The provider reports milliseconds and a count for this phase. Never
    # substitute total prompt tokens for the uncached prefill count.
    from decimal import Decimal
    tokens = timings.get(prefix + "_n")
    ms = timings.get(prefix + "_ms")
    require(tokens is None or bounded_count(tokens))
    require(ms is None or (type(ms) in (int, Decimal) and ms >= 0))
    if not tokens or tokens > total or not ms:
        return None
    _, digits, exponent = Decimal(ms).as_tuple()
    if not -6 <= exponent <= 0 or len(digits) > 16:
        return None
    resolution = 10 ** (6 + exponent)
    duration = int(Decimal(ms) * 1000000)
    if duration <= elapsed_ns + resolution:
        return dict(tokens=tokens, duration_ns=str(duration), resolution_ns=resolution)


def streaming(data, offer, timing, models_sha):
    from decimal import Decimal, InvalidOperation

    def nonfinite(_):
        raise ValueError("non-finite stream number")

    fields = ("clock", "resolution_ns", "start_ns", "sent_ns", "end_ns")
    stream = dict(schema="chat.stream/1", models_sha=models_sha, timing_sha=sha(encode(timing)),
                  **{k: timing[k] for k in fields}, chunks=[])
    reads = timing["reads"]
    require(0 < len(reads) <= 16384 and reads[-1][0] == len(data))
    idx, pos, done = 0, 0, False
    provider = finish = usage = timings = None
    parts = []
    for boundary in re.finditer(rb"\r?\n\r?\n", data):
        frame, pos = data[pos:boundary.start()], boundary.end()
        # A data event arrives at the read that completed its delimiter.
        while reads[idx][0] < pos:
            idx += 1
        lines = []
        for line in frame.split(b"\n"):
            line = line.removesuffix(b"\r")
            if not line or line.startswith(b":"):
                continue
            require(line.startswith(b"data:"))
            lines.append(line[5:].removeprefix(b" "))
        if not lines:
            continue
        require(not done)
        payload = b"\n".join(lines)
        if payload == b"[DONE]":
            done = True
            continue
        # No tool calls, attribution changes, alternate choices, post-finish
        # deltas or repeated usage. Empty role and reasoning frames do not
        # define a first text token.
        try:
            event = json.loads(payload.decode("utf-8"), object_pairs_hook=unique,
                               parse_float=Decimal, parse_constant=nonfinite)
        except InvalidOperation as error:
            raise ValueError("invalid stream number") from error
        if provider is None:
            provider = event["id"]
        require(isinstance(provider, str) and event["id"] == provider
                and event["model"] == offer["model"] and "error" not in event)
        if event["choices"] != []:
            choice, = event["choices"]
            delta = choice["delta"]
            require(finish is None and type(choice["index"]) is int and choice["index"] == 0
                    and delta.get("role") in (None, "assistant")
                    and delta.get("tool_calls") in (None, []) and delta.get("function_call") is None)
            content = delta.get("content")
            if content is not None:
                require(type(content) is str)
                if content:
                    require(len(parts) < 4096)
                    parts.append(content)
                    stream["chunks"].append(dict(at_ns=reads[idx][1], bytes=len(content.encode())))
            finish = choice.get("finish_reason")
            require(finish in (None, "stop", "length"))
        else:
            require(finish is not None and event.get("usage") is not None)
        if event.get("usage") is not None:
            require(finish is not None and usage is None)
            usage = event["usage"]
        if event.get("timings") is not None and finish is not None:
            require(timings is None and isinstance(event["timings"], dict))
            timings = event["timings"]
    require(done and finish and not data[pos:].strip(b"\r\n"))
    if isinstance(timings, dict) and isinstance(usage, dict):
        for key, prefix, n in (("prefill", "prompt", "prompt_tokens"),
                               ("generation", "predicted", "completion_tokens")):
            if bounded_count(usage.get(n)):
                p = phase(timings, prefix, usage[n], int(stream["end_ns"]) - int(stream["start_ns"]))
                if p:
                    stream[key] = p
    choice = dict(message=dict(role="assistant", content="".join(parts)), finish_reason=finish)
    return dict(id=provider, model=offer["model"], choices=[choice], usage=usage), stream


def function_call(call, spec):
    name, argument, seen = spec
    require(set(call) == {"type", "id", "function"} and call["type"] == "function"
            and re.fullmatch(r"[a-zA-Z0-9_-]{1,128}", call["id"]) and call["id"] not in seen)
    fn = call["function"]
    require(set(fn) == {"name", "arguments"} and fn["name"] == name and type(fn["arguments"]) is str)
    args = decode(fn["arguments"].encode())
    require(type(args) is dict and set(args) == {argument}
            and type(args[argument]) is str and args[argument].strip())
    return call["id"]


def function_calls(calls, spec):
    seen = spec[2]
    require(type(calls) is list and calls and len(seen) + len(calls) <= 64)
    for call in calls:
        seen.add(function_call(call, spec))


def conversation(request):
    # One local function with one string argument. This describes the
    # runtime's interface to the model. It grants no service capability.
    history, tools = request["messages"], request["tools"]
    require(not request["stream"] and type(history) is list and type(tools) is list
            and len(encode(dict(messages=history, tools=tools))) <= 32768
            and 2 <= len(history) <= 128)
    tool, = tools
    fn = tool["function"]
    name = fn["name"]
    argument, = fn["parameters"]["properties"]
    require(all(re.fullmatch(r"[a-zA-Z0-9_-]{1,64}", label) for label in (name, argument))
            and type(fn["description"]) is str
            and tool == dict(type="function", function=dict(name=name, description=fn["description"],
                parameters=dict(type="object", properties={argument:dict(type="string")},
                                required=[argument], additionalProperties=False)))
            and fn["parameters"]["additionalProperties"] is False)
    for role, msg in zip(("system", "user"), history):
        require(set(msg) == {"role", "content"} and msg["role"] == role
                and type(msg["content"]) is str and msg["content"].strip())
    seen = set()
    spec = name, argument, seen
    i = 2
    while i < len(history):
        assistant = history[i]
        i += 1
        require(set(assistant) == {"role", "content", "tool_calls"} and assistant["role"] == "assistant"
                and (assistant["content"] is None or type(assistant["content"]) is str))
        calls = assistant["tool_calls"]
        function_calls(calls, spec)
        require(i + len(calls) <= len(history))
        for call in calls:
            result = history[i]
            require(result == dict(role="tool", content=result["content"], tool_call_id=call["id"])
                    and type(result["content"]) is str)
            i += 1
    return spec


def native_result(msg, reason, spec):
    # Raw provider bytes stay in the protected journal. Do not pass
    # reasoning fields, provider extensions or a partial call to the runtime.
    try:
        require(type(msg) is dict and msg.get("role") == "assistant"
                and msg.get("refusal") is None and msg.get("function_call") is None)
        content = msg.get("content")
        result = dict(role="assistant", content=content)
        if reason == "tool_calls":
            require(content is None or type(content) is str)
            function_calls(msg["tool_calls"], spec)
            result["tool_calls"] = msg["tool_calls"]
        else:
            require(reason == "stop" and type(content) is str and content.strip()
                    and msg.get("tool_calls") in (None, []))
        data = encode(dict(message=result, finish_reason=reason))
        require(len(data) <= 65536)
        return data.decode()
    except (ValueError, KeyError, TypeError, RecursionError):
        # Still account for a witnessed completion with a malformed call.
        return ""


def observation(data, offer, digest, elapsed, timing=None, models_sha=None, spec=None):
    if timing is None:
        reply = decode(data)
    else:
        reply, stream = streaming(data, offer, timing, models_sha)
        elapsed = (int(stream["end_ns"]) - int(stream["start_ns"])) // 1000
    require(type(reply) is dict and reply["model"] == offer["model"] and type(reply["choices"]) is list)
    choice, = reply["choices"]
    require(type(choice) is dict)
    if spec is None:
        msg = choice["message"]
        require(msg["role"] == "assistant" and not msg.get("tool_calls") and not msg.get("function_call")
                and choice["finish_reason"] in ("stop", "length"))
        text = msg["content"]
    else:
        # Only an attributable terminal choice proves this synchronous
        # request ended. Its payload can still be unusable by the runtime.
        index = choice.get("index", 0)
        msg = choice.get("message")
        require(timing is None and type(index) is int and index == 0
                and reply.get("error") is None and choice.get("error") is None
                and (type(msg) is not dict or msg.get("error") is None)
                and type(reply.get("id")) is str
                and re.fullmatch(r"[A-Za-z0-9_-][A-Za-z0-9_.-]{0,95}", reply["id"])
                and choice["finish_reason"] in ("tool_calls", "stop", "length", "content_filter", "function_call"))
        text = native_result(msg, choice["finish_reason"], spec)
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
    if timing is not None:
        obs["stream"] = stream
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
    require(sha(raw) == digest and offer["operation"] == op and offer["schema"] == "chat.assign/1")
    prevented = (root / "prevented").exists()
    if not prevented and not (root / "finished").exists():
        return encode(dict(schema="chat.unknown/1", offer_sha=digest))
    accepted = decode(read_entry("accepted"))
    activation = read_entry("prevented" if prevented else "dispatch_intent")
    intent = decode(activation)
    require(accepted["schema"] == "chat.accept/1" and intent["schema"] == "chat.activate/1"
            and intent["revision"] == 2 and 0 < intent["valid_ms"] <= offer["timeout_ms"]
            and intent["expires"] <= offer["exchange"]["expires"]
            and accepted["offer_sha"] == intent["offer_sha"] == digest
            and re.fullmatch("[a-f0-9]{32}", intent["challenge"])
            and accepted["challenge"] == intent["challenge"]
            and sha(intent["body"].encode()) == offer["parameters_sha"])
    if prevented:
        require(not any((root / name).exists() for name in ("dispatch_intent", "response", "finished")))
        return encode(dict(schema="chat.effect/1", operation=op, offer_sha=digest,
                           parameters_sha=offer["parameters_sha"], model=offer["model"],
                           source_sha=sha(activation), terminal="prevented", slot_available=True))
    final = read_entry("finished")
    elapsed = decode(final).get("observation", {}).get("elapsed_us")
    timing = models_sha = None
    request = decode(intent["body"].encode())
    spec = conversation(request) if "tools" in request else None
    if request["stream"]:
        saved = read_entry("timing")
        timing = decode(saved)
        require(encode(timing) == saved)
        models_sha = sha(read_entry("models"))
    require(encode(observation(read_entry("response"), offer, digest, elapsed, timing, models_sha, spec)) == final)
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


def handle(raw, address, port, destination, model, journal, gateway=None, tracing=True, clock=None, route=""):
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
        if tracing:
            events.append(dict(phase=phase, elapsed_us=(time.monotonic_ns()-started)//1000, status=status))

    def flush():
        if events:
            try:
                save(root / "trace", encode(dict(schema="transport/1", operation=op, events=events)))
            except OSError:
                pass  # Optional diagnostics cannot invalidate a durable result.

    try:
        result = request_reply(raw, address, port, destination, model, journal, offer, root, trace, flush,
                               gateway, tracing, clock, route)
    finally:
        flush()
    send(result)


def validate_request(body, model, offer, clock):
    request = decode(body)
    stream = request["stream"]
    require(type(stream) is bool)
    expected = dict(model=model, max_tokens=offer["max_tokens"], temperature=0, stream=stream)
    spec = None
    if "tools" in request:
        spec = conversation(request)
        expected.update(messages=request["messages"], tools=request["tools"])
    else:
        prompt = request["messages"][0]["content"]
        require(type(prompt) is str and 0 < len(prompt.encode()) <= 32768)
        expected["messages"] = [dict(role="user", content=prompt)]
    timing = None
    if stream:
        import math
        expected["stream_options"] = dict(include_usage=True)
        resolution = math.ceil(time.get_clock_info("monotonic").resolution * 1_000_000_000)
        timing = dict(clock=clock, resolution_ns=resolution)
    require(request == expected)
    return timing, spec


def request_reply(raw, address, port, destination, model, journal, offer, root, trace, flush,
                  gateway, tracing, clock, route=""):
    fresh_until = models_sha = None

    def discover(folder):
        nonlocal fresh_until, models_sha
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
                phase = {"connected": "send", "reused": "send", "sent": "headers", "headers": "body"}[stage]
                trace("discovery_" + stage, code)

            try:
                remaining = end - time.monotonic()
                if remaining <= 0 or disconnected.is_set():
                    raise TimeoutError
                fresh_until = time.monotonic() + 5
                models = exchange(address, port, remaining / (3 - attempt), trace=progress, gateway=gateway, route=route)
                phase = "validate"
                save(folder / "models", models)
                models_sha = sha(models)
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
    try:
        timing, spec = validate_request(body, model, offer, clock)
    except (ValueError, KeyError, IndexError, AttributeError, TypeError, RecursionError):
        # A bad conversation is known to have failed before the POST.
        save(root / "prevented", raw)
        trace("invalid_request")
        raise
    now = time.monotonic()
    expired = now >= deadline or now >= fresh_until
    if expired or disconnected.is_set():
        # A positive prevention record is possible only before intent.
        # No new discovery or activation may replace the authorized offer.
        save(root / "prevented", raw)
        if expired:
            trace("lease_expired" if now >= deadline else "discovery_expired")
            raise TimeoutError("expired before dispatch")
        trace("disconnected")
        raise ConnectionAbortedError("disconnected before dispatch")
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
        if timing is not None:
            timing["start_ns"] = str(start)
        data = exchange(address, port, timeout, body, trace if tracing else None,
                        gateway=gateway, fresh_until=fresh_until, timing=timing, route=route)
        elapsed = (time.monotonic_ns() - start) // 1000
        trace("post_complete")
    except (OSError, http.client.HTTPException, ValueError) as exc:
        trace("exchange_error", type(exc).__name__)
        raise
    finally:
        done.set()
        monitor.join()
    save(root / "response", data)
    if timing is not None:
        save(root / "timing", encode(timing))
    finished = encode(observation(data, offer, digest, elapsed, timing, models_sha, spec))
    save(root / "finished", finished)
    trace("receipt_saved")
    return finished


def run(address, port, destination, model, journal, *options):
    # The installed command pins the same gateway path for discovery and
    # generation. There is no request-level routing or fallback.
    route = ""
    if "--route" in options:
        i = options.index("--route")
        require(i + 1 < len(options) and re.fullmatch(r"/[a-z][a-z0-9-]{0,31}", options[i+1]))
        route = options[i+1]
        options = options[:i] + options[i+2:]
    # Cross-process comparison requires a separately verified common clock
    # epoch. Omission deliberately creates a new ID on every process start.
    clock = os.urandom(16).hex()
    if "--clock" in options:
        i = options.index("--clock")
        require(i + 1 < len(options))
        clock = options[i+1]
        require(re.fullmatch("[a-zA-Z0-9_-][a-zA-Z0-9_.-]{0,95}", clock) and not clock.startswith("--"))
        options = options[:i] + options[i+2:]
    require(set(options) <= {"--keep-alive", "--no-trace"} and len(set(options)) == len(options))
    gateway = Gateway(address, port) if "--keep-alive" in options else None
    try:
        serve(handle, address, port, destination, model, journal, gateway, "--no-trace" not in options, clock, route)
    finally:
        if gateway:
            gateway.conn.close()


if __name__ == "__main__":
    run(*sys.argv[1:])

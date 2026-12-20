"""Offline semantic audit of complete reference records. No module execution."""
import argparse
from decimal import Decimal, InvalidOperation
import hashlib
import io
import json
from pathlib import Path
import re
import stat
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from audit_export import read, unique
from program_audit import digest, encode, interpret, need, parse, same


def ordered(value):
    return json.loads(json.dumps(value, sort_keys=True, ensure_ascii=False))


def request_hash(record, start, body):
    body = ordered(body)
    binding = dict(schema="method/1", method=record["definition"]["plan"]["method"],
                   run=record["run"], operation=start["operation"], role=start["role"],
                   request_sha=digest(body))
    return digest(dict(binding=binding, body=body))


def labels(config, inp, key):
    examples = config["examples"]
    policy = config["policy"]
    rows = [dict(text=e["text"], label=e["label"]) for e in examples]
    text = inp["text"]
    choices = [e["label"] for e in rows]
    seq = iter(inp["replies"])
    events = []

    def context(n, user):
        return [dict(role="system", content=config["instructions"][n] + "\nExamples\n" + encode(rows)),
                dict(role="user", content=user)]

    def step(role, messages, output):
        events.append(dict(role=role, messages=messages, output=output))

    def words(s):
        return {v.lower() for v in re.findall(r"[^\W_]+", s)}

    if policy in ("majority", "nearest"):
        if policy == "majority":
            answer = max(choices, key=choices.count)
        else:
            answer = max(rows, key=lambda e: len(words(text) & words(e["text"])))["label"]
        step("predict", text, answer)
    else:
        need(policy in ("panel", "chat", "review"))
        answer = next(seq)
        first = context(0, text)
        step("predict", first, answer)
        if policy == "review":
            messages = first + [dict(role="assistant", content=answer),
                                dict(role="user", content="Review the proposed label. Return the correct label only.")]
            answer = next(seq)
            step("review", messages, answer)
        if policy == "panel":
            peer = next(seq)
            step("peer", context(1, text), peer)
            if config.get("always") or answer != peer or answer not in choices:
                decision = context(2, encode([text, answer, peer]))
                answer = next(seq)
                step("arbitrate", decision, answer)
    need(not list(seq))
    return events, "label", answer.encode(), answer == key, "exact"


def tables(config, inp, key):
    manual = Path(__file__).resolve().parents[1] / "methods/table/src/manual.txt"
    sample = inp["sample"]
    interactive = config["interactive"]
    width = len(inp["columns"])
    context = [config["instruction"], manual.read_text(encoding="utf-8").strip(), interactive,
               inp["brief"], inp["columns"], sample]
    events, trials = [], []
    final = None
    cap = 4 if interactive else 1
    ready = not interactive
    need(1 <= len(inp["replies"]) <= cap and (key is None or 2 <= len(key) <= 8))
    for turn, raw in enumerate(inp["replies"], 1):
        need(final is None)
        action = parse(raw)
        cells, matched = [], True
        for case in [sample, *(key or [])]:
            rows = interpret(action, width, case["rows"])
            cells.append(rows if isinstance(rows, str) else digest(rows))
            matched &= rows == case["expected"]
        trials.append(cells)
        feedback = ["invalid"]
        if action and action[0] == "submit" and ready:
            final, feedback = raw, None
        elif interactive and action and action[0] in ("preview", "test"):
            ready = True
            rows = interpret(action, width, sample["rows"])
            if isinstance(rows, str):
                feedback = [rows]
            elif action[0] == "test":
                feedback = ["test", rows == sample["expected"], rows]
            else:
                feedback = ["preview", rows]
        events.append(dict(prompt_sha=digest(context), feedback=feedback, left=cap-turn, reply=raw))
        context.append([raw, feedback, cap-turn])
    need(final is not None or turn == cap)
    return events, "submission", encode(final).encode(), final is not None and matched, dict(trials=trials)


def reported_phases(timing, usage, elapsed_ns):
    """Reconstruct optional counters from the provider's exact JSON decimals."""
    phases = {}
    for name, prefix, total in (("prefill", "prompt", usage["prompt_tokens"]),
                                ("generation", "predicted", usage["completion_tokens"])):
        count = timing.get(prefix + "_n")
        millis = timing.get(prefix + "_ms")
        need(count is None or (type(count) is int and 0 <= count < 2**32))
        need(millis is None or (type(millis) in (int, Decimal) and millis >= 0))
        if not millis or not count or count > total:
            continue
        # Recover the integer coefficient and reported step independently
        # of the adapter's conversion, including significant trailing zeros.
        _, digits, exp = Decimal(millis).as_tuple()
        if len(digits) > 16 or exp not in range(-6, 1):
            continue
        step = 10 ** (6 + exp)
        nanos = int("".join(map(str, digits))) * step
        if nanos <= elapsed_ns + step:
            phases[name] = dict(tokens=count, duration_ns=str(nanos), resolution_ns=step)
    return phases


def check_stream(root, obs, text):
    """Independently reconstruct text, usage, phase reports and receive boundaries.

    This checks the recorded pairing, not the service's internal counters,
    physical placement or the accuracy of the adapter clock.
    """
    def nonfinite(_):
        raise ValueError("non-finite stream number")

    stream = obs["stream"]
    timing = read(root / "timing", stream["timing_sha"])
    models = read(root / "models", stream["models_sha"])
    need(sum(m["id"] == obs["model"] for m in models["data"]) == 1)
    need(stream["schema"] == "chat.stream/1")
    for key in ("clock", "start_ns", "sent_ns", "end_ns", "resolution_ns"):
        same(timing[key], stream[key], "timing mismatch")
    start, sent, end = (int(timing[key]) for key in ("start_ns", "sent_ns", "end_ns"))
    need(start <= sent <= end and (end - start) // 1000 == obs["elapsed_us"])
    path = root / "response"
    need(path.is_file() and not path.is_symlink())
    with path.open("rb") as f:
        data = f.read(1048577)
    need(0 < len(data) <= 1048576 and hashlib.sha256(data).hexdigest() == obs["response_sha"])
    reads = timing["reads"]
    need(0 < len(reads) <= 16384)
    size, prior = 0, sent
    for offset, stamp in reads:
        need(type(offset) is int and size < offset <= len(data) and prior <= int(stamp) <= end)
        size, prior = offset, int(stamp)
    need(size == len(data))
    content, chunks, fields = [], [], []
    received = position = 0
    done = False
    usage = finish = timings = None
    # Count the original bytes through the blank line. Fold only the data
    # fields, inserting one LF regardless of the wire delimiter.
    for line in io.BytesIO(data):
        position += len(line)
        need(line.endswith(b"\n"))
        line = line[:-1].removesuffix(b"\r")
        if line.startswith(b":"):
            continue
        if line:
            need(line.startswith(b"data:") and not done)
            fields.append(line[5:].removeprefix(b" "))
            continue
        if not fields:
            continue
        payload = b"\n".join(fields)
        fields.clear()
        if payload == b"[DONE]":
            done = True
            continue
        try:
            part = json.loads(payload.decode(), object_pairs_hook=unique, parse_float=Decimal,
                              parse_constant=nonfinite)
        except InvalidOperation as error:
            raise ValueError("invalid stream number") from error
        need(part["model"] == obs["model"] and part["id"] == obs["provider_id"] and "error" not in part)
        need(type(part["choices"]) is list)
        if part["choices"]:
            choice, = part["choices"]
            delta = choice["delta"]
            need(finish is None and type(choice["index"]) is int and choice["index"] == 0
                 and delta.get("role") in (None, "assistant")
                 and delta.get("tool_calls") in (None, []) and delta.get("function_call") is None)
            need(delta.get("content") is None or type(delta["content"]) is str)
            if delta.get("content"):
                need(len(chunks) < 4096)
                while reads[received][0] < position:
                    received += 1
                content.append(delta["content"])
                chunks.append(dict(bytes=len(content[-1].encode()), at_ns=reads[received][1]))
            finish = choice.get("finish_reason")
            need(finish in (None, "stop", "length"))
        else:
            need(finish is not None and part.get("usage") is not None)
        if part.get("usage") is not None:
            need(usage is None and finish is not None and type(part["usage"]) is dict)
            usage = part["usage"]
        if finish is not None and part.get("timings") is not None:
            need(timings is None and type(part["timings"]) is dict)
            timings = part["timings"]
    need(done and not line and finish is not None and finish == obs["finish"] and "".join(content) == text)
    need(usage is not None and all(type(usage.get(k)) is int and 0 <= usage[k] < 2**32
                                   for k in ("prompt_tokens", "completion_tokens")))
    same(chunks, stream["chunks"], "stream delta mismatch")
    phases = {k: stream[k] for k in ("prefill", "generation") if k in stream}
    same(phases, reported_phases(timings or {}, usage, end - start), "stream phase mismatch")
    return usage


def chat(record, work, sub, journal):
    d = record["definition"]
    pin, plan = d["pins"]["inference"], d["plan"]
    task, = plan["tasks"]
    item, = sub["items"]
    artifact, = item["artifacts"]
    event, = sub["events"]
    obs = event["data"]
    op = work["operation"]
    need(re.fullmatch("[0-9a-f]{32}", op) and obs["operation"] == op)
    need(obs["schema"] == "chat.observation/1" and obs["model"] == pin["model"])
    limit = plan["config"]["limit"]
    need(limit["unit"] == "tokens" and 0 < limit["value"] <= pin["max_tokens"])
    stream = pin.get("stream", False)
    need(stream is ("stream" in obs))
    body = dict(model=pin["model"], messages=[dict(role="user", content=task["input"])],
                temperature=0, stream=stream, max_tokens=limit["value"])
    if stream:
        body["stream_options"] = dict(include_usage=True)
    need(digest(ordered(body)) == obs["parameters_sha"] and obs["finish"] in ("stop", "length"))
    need(type(obs["completion_tokens"]) is int and 0 <= obs["completion_tokens"] <= limit["value"])
    need(type(obs["prompt_tokens"]) is int and obs["prompt_tokens"] >= 0)
    data = bytes(artifact["bytes"])
    text = data.decode("utf-8")
    need(hashlib.sha256(data).hexdigest() == obs["text_sha"])
    name, = task["outputs"]
    need(not task["needs"])
    expected = dict(items=[dict(task=task["id"], state="produced", inputs=[],
                                artifacts=[dict(name=name, bytes=list(data))])],
                    events=[dict(seq=1, task=task["id"], data=obs)])
    if journal is not None:
        root = journal / op
        need(not root.is_symlink())
        offer = read(root / "assign", obs["offer_sha"])
        need(offer["operation"] == op and offer["run"] == record["run"]
             and offer["adapter_sha"] == pin["adapter_sha"] and offer["destination"] == pin["destination"]
             and offer["parameters_sha"] == obs["parameters_sha"] and offer["model"] == pin["model"]
             and offer["exchange"]["request_sha"] == work["request_sha"])
        if stream:
            usage = check_stream(root, obs, text)
        else:
            reply = read(root / "response", obs["response_sha"])
            choice, = reply["choices"]
            need(reply["id"] == obs["provider_id"] and reply["model"] == pin["model"])
            need(choice["message"]["content"] == text and choice["finish_reason"] == obs["finish"])
            usage = reply["usage"]
        for key in ("prompt_tokens", "completion_tokens"):
            same(usage[key], obs[key], "usage mismatch")
    verdict = "inconclusive" if not isinstance(d["key"], str) else "pass" if text.strip() == d["key"] else "fail"
    return expected, [dict(task=task["id"], verdict=verdict, detail=dict(bytes=len(data)))]


def repair(record, sub, journal):
    """Reconstruct the tested artifact from the model and worker journals.

    Never execute SQL from an export. This checks the development assessment.
    A separate environment must run held-out data.
    """
    need(journal is not None, "repair requires the protected journal")
    d = record["definition"]
    task, = d["plan"]["tasks"]
    name, = task["outputs"]
    events = sub["events"]
    need(4 <= len(events) <= 64 and len(events) % 2 == 0)
    seen = set()
    query = b"inspect"
    actor = events[0]["data"]["actor"]
    for n, event in enumerate(events, 1):
        obs = event["data"]
        action = "tool" if n % 2 else "inference"
        pin = d["pins"][action]
        op = obs["operation"]
        need(event["task"] == task["id"] and event["seq"] == n and obs["actor"] == actor)
        need(obs["schema"] == "agent.observation/1" and obs["action"] == action)
        need(re.fullmatch("[0-9a-f]{32}", op) and op not in seen)
        seen.add(op)
        folder = journal / op
        need(not folder.is_symlink())
        offer = read(folder / "assign", obs["offer_sha"])
        exchange = offer["exchange"]
        need(offer["operation"] == op and offer["run"] == record["run"]
             and exchange["actor"] == actor and exchange["assignment"] == obs["assignment"]
             and exchange["request_sha"] == obs["parameters_sha"] == offer["parameters_sha"]
             and obs["destination"] == pin["destination"] == offer["destination"]
             and offer["adapter_sha"] == pin["adapter_sha"])
        if action == "tool":
            need(hashlib.sha256(query).hexdigest() == obs["parameters_sha"])
            text = obs["tool_result"]
            need(hashlib.sha256(text.encode()).hexdigest() == obs["result_sha"])
            result = read(folder / "response", obs["result_sha"])
        else:
            call = obs["inference"]
            for key in ("operation", "parameters_sha", "offer_sha"):
                need(call[key] == obs[key])
            reply = read(folder / "response", call["response_sha"])
            choice, = reply["choices"]
            need(reply["model"] == pin["model"] == call["model"] and reply["id"] == call["provider_id"])
            need(choice["finish_reason"] == call["finish"] and call["elapsed_us"] == obs["service_us"])
            for key in ("prompt_tokens", "completion_tokens"):
                same(reply["usage"][key], call[key], "usage mismatch")
            text = choice["message"]["content"]
            need(hashlib.sha256(text.encode()).hexdigest() == call["text_sha"] == obs["result_sha"])
            if n == len(events):
                need(text.strip() == "SUBMIT")
            else:
                command, query_text = text.strip().split("\n", 1)
                query = query_text.strip().encode()
                need(command == "TEST" and 0 < len(query) <= 4096)
    expected = dict(items=[dict(task=task["id"], state="produced", inputs=[],
                                artifacts=[dict(name=name, bytes=list(query))])], events=events)
    passed = encode(result.get("rows")) == encode(d["key"])
    verdict = "inconclusive" if not isinstance(d["key"], list) else "pass" if passed else "fail"
    detail = dict(scope="development_rows", query_sha=hashlib.sha256(query).hexdigest())
    return expected, [dict(task=task["id"], verdict=verdict, detail=detail)]


def workspace(record, work, sealed):
    """Assess the captured file independently of the runtime and its transcript."""
    d = record["definition"]
    for binding in (d["pins"]["session_sha"], d["pins"]["environment_sha"], work["instance_sha"]):
        need(re.fullmatch("[0-9a-f]{64}", binding), "missing session binding")
    need(sealed.get("capture") is not None, "workspace requires captured artifacts")
    task, = d["plan"]["tasks"]
    name, = task["outputs"]
    need(not task["needs"])
    sub = sealed["submission"]
    item, = sub["items"]
    file, = item["artifacts"]
    need(type(file["bytes"]) is list and len(file["bytes"]) <= 32768)
    data = bytes(file["bytes"])
    text = data.decode("utf-8")
    expected = dict(items=[dict(task=task["id"], state="produced", inputs=[],
                                artifacts=[dict(name=name, bytes=list(data))])],
                    events=sub["events"])
    reference = d["key"].get("expected") if type(d["key"]) is dict else None
    verdict = "inconclusive" if type(reference) is not str else "pass" if text == reference else "fail"
    detail = dict(scope="exact_utf8", sha256=hashlib.sha256(data).hexdigest())
    return expected, [dict(task=task["id"], verdict=verdict, detail=detail)]


def verify_manifest(folder, r, sealed):
    """Derive the complete handoff from the externally pinned record."""
    c = sealed.get("capture")
    if c is None:  # historical and standalone method records
        return

    def safe(path, directory=False):
        meta = path.lstat()
        need(not getattr(meta, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT)
        if directory:
            need(stat.S_ISDIR(meta.st_mode))
        else:
            need(stat.S_ISREG(meta.st_mode) and meta.st_nlink == 1 and not meta.st_mode & 0o222)

    for parent in (folder.absolute(), *folder.absolute().parents):
        safe(parent, True)
    safe(folder / "record.json")
    need({p.name for p in folder.iterdir()} == {"record.json", "objects", "manifests"})
    for part in ("objects", "manifests"):
        safe(folder / part, True)
    publication = c["publication"]
    need(re.fullmatch("[a-f0-9]{32}", publication))
    mid = digest(["manifest/1", publication])
    manifest = folder / "manifests" / (mid + ".json")
    need(list(manifest.parent.iterdir()) == [manifest])
    safe(manifest)
    with manifest.open("rb") as f:
        raw = f.read(4 * 1024 * 1024 + 1)
    need(len(raw) <= 4 * 1024 * 1024 and hashlib.sha256(raw).hexdigest() == c["manifest_sha"],
         "manifest seal mismatch")
    work = r["log"][0]
    sub = sealed["submission"]
    pins = r["definition"]["pins"]
    policy = pins.get("preservation", dict(boundary="submission", selection="final",
                                           milestones=[], max_artifact_bytes=None))
    op = work["operation"]
    attempts, entries, observations, gaps = [], [], [], []

    def add(task, n, source, name, data, media):
        aid = digest(["artifact/1", publication, len(entries)])
        path = folder / "objects" / aid
        safe(path)
        with path.open("rb") as f:
            need(f.read(len(data)+1) == data, "artifact mismatch")
        entries.append(dict(artifact=aid, task=task, attempt=n, source=source, name=name,
                            sha256=hashlib.sha256(data).hexdigest(), length=len(data), media_type=media))

    n = previous = 0
    for i, event in enumerate(sub["events"]):
        seq, data, task = event["seq"], event["data"], event["task"]
        live = "inference" in pins
        need(seq > previous and (not live or seq == previous+1))
        ref = dict(source=op, sequence=seq, task=task, index=i, sha256=digest(event),
                   scope="supervisor" if live else "method_report", missing_before=seq-previous-1)
        previous = seq
        if "tool" in pins:
            child = data["operation"]
            need(data["actor"] == c["actor"])
            ref.update(journal_sequence=3+3*seq, operation=child)
            if policy["boundary"] == "tool_then_submission" and data["action"] == "tool":
                n += 1
                selected = policy["selection"] == "all" or n in policy["milestones"]
                attempts.append(dict(task=task, number=n, source=child, boundary="tool",
                                     intent_sequence=2+3*seq, observation=i, selected=selected))
                if selected:
                    add(task, n, child, "result", data["tool_result"].encode(), "text/plain;charset=utf-8")
        observations.append(ref)
    for number in policy["milestones"]:
        if number > n:
            gaps.append(dict(task=sub["items"][0]["task"], boundary="tool",
                             number=number, reason="missing_milestone"))
    for index, item in enumerate(sub["items"]):
        if item["state"] == "produced":
            task = item["task"]
            attempts.append(dict(task=task, number=n+1, source=op, boundary="submission",
                                 item=index, selected=True))
            for a in item["artifacts"]:
                add(task, n+1, op, a["name"], bytes(a["bytes"]), "application/octet-stream")
    need({p.name for p in (folder / "objects").iterdir()} == {a["artifact"] for a in entries})
    expected = dict(schema="manifest/1", manifest=mid, publication=publication, experiment=c["experiment"],
                    activity=c["activity"], assignment=c["assignment"], actor=c["actor"], run=r["run"],
                    execution=op, instance_sha=work.get("instance_sha"), request_sha=work["request_sha"],
                    fingerprint=r["fingerprint"], seal=sealed["seal"], submission_sha=digest(sub),
                    collector="controller/1", controller=r["definition"]["controller"], rule="preservation/1",
                    policy=policy, access="restricted", retention="operator_managed", store="private_local_volume",
                    entries=entries, attempts=attempts, observations=observations, gaps=gaps,
                    terminal_sequence=len(observations) if "inference" in pins else None)
    if "collaboration" in c:
        expected["collaboration_sha"] = digest(c["collaboration"])
    need(raw == encode(ordered(expected)).encode(), "incomplete or substituted manifest")


def collaboration(proof, work, run, capture):
    """Check controller commitments. Neither payload possession nor use is inferred."""
    need(proof["schema"] == "collaboration/1" and proof["run"] == run
         and proof["parent"] == work["operation"] and proof["coverage"] == "controller_commits_only"
         and proof["peer_content"] == "not_included", "unbound team")
    versions = {h["revision"]: h["definition"] for h in proof["revisions"]}
    endpoints = {s["run"]: s for s in proof["endpoints"]}
    need(len(versions) == len(proof["revisions"]) and len(endpoints) == len(proof["endpoints"]))
    owner = endpoints[run]
    need(owner["assignment"] == capture["assignment"] and owner["principal"] == capture["actor"]
         and owner["parent"] == work["operation"])

    def member(r, version):
        seat = endpoints[r]
        definition = versions[version]
        need(definition["organization"] == proof["organization"])
        row, = [m for m in definition["members"] if m["run"] == r]
        original = versions[seat["joined"]]
        need(row in original["members"] and original["mode"] == definition["mode"])
        principal = proof["organization"] if definition["mode"] == "cooperative" else row["actor"]
        need(principal == seat["principal"] and row["name"] == seat["name"])
        return row

    def activation(r, revision):
        seat = endpoints[r]
        m = member(r, seat["joined"])
        decisions = [a for a in proof["authority"] if a["parent"] == seat["parent"]
                     and a["revision"] == revision]
        expected = {"execute", "inference"}
        if m.get("tools", True):
            expected.add("tool")
        need({d["action"] for d in decisions} == expected, "wrong service authority")
        for d in decisions:
            need(d["actor"] == seat["principal"] and d["caller"] and d["permitted"]
                 and d["grants"] and d["decision"] and isinstance(d["policies"], list))
            grants = {g["grant"] for g in d["grants"]}
            need(all(g["revision"] > 0 and (g["parent"] is None or g["parent"] in grants)
                     for g in d["grants"]), "missing grant path")

    activation(run, proof["activation"])
    need(len(proof["turns"]) <= 64)
    seen = set()
    sources = iter(proof["sources"])
    def check_turn(x):
        need(x["id"] not in seen and x["parent"] == endpoints[x["run"]]["parent"])
        seen.add(x["id"])
        need(x["actor"] == endpoints[x["run"]]["principal"] and "payload" not in x)
        need(x["start_us"] <= x["end_us"] and x["start_decision"] <= x["terminal_decision"])
        for version in (x["revision"], x["terminal_revision"]):
            route = [member(r, version)["name"] for r in (x["run"], x["peer_run"])]
            if x["action"] != "send":
                route.reverse()
            need(route in versions[version]["routes"], "route missing")
        activation(x["run"], x["authority"])

    for n, x in enumerate(proof["turns"], 1):
        check_turn(x)
        need(x["seq"] == n and x["run"] == run and x["authority"] == proof["activation"])
        need((x["action"], x["outcome"]) in (("wait", "received"), ("send", "sent"), ("ready", "observed")))
        if x["action"] == "wait":
            sent = next(sources)
            check_turn(sent)
            need(sent["action"] == "send" and sent["outcome"] == "sent" and sent["id"] == x["source"]
                 and x["end_us"] < x["deadline_us"] and sent["terminal_decision"] < x["terminal_decision"]
                 and sent["peer_run"] == run and sent["run"] == x["peer_run"]
                 and sent["key"] == x["key"] and sent["sha256"] == x["sha256"], "unbound receive")
        else:
            need(x["source"] is None)
    need(next(sources, None) is None, "excess source proof")


def audit(folder, seal, journal=None):
    file = folder / "record.json"
    need(not folder.is_symlink() and not file.is_symlink() and file.is_file())
    with file.open("rb") as f:
        data = f.read(4 * 1024 * 1024 + 1)
    need(len(data) <= 4 * 1024 * 1024 and hashlib.sha256(data).hexdigest() == seal, "external seal mismatch")
    r = json.loads(data, object_pairs_hook=unique)
    d = r["definition"]
    p = d["plan"]
    need(r["schema"] == "record/3" and p["schema"] == "workload/2" and digest(d) == r["fingerprint"])
    need(d["pins"]["method"] == p["method"] and d["pins"]["checker_key"] is True)
    work, sealed, judge, assessed, check, checked = r["log"]
    need([e["event"] for e in r["log"]] == ["start", "seal", "start", "assessed", "start", "checked"])
    need([s["role"] for s in (work, judge, check)] == ["executor", "assessor", "checker"])
    need(len({e["operation"] for e in (work, judge, check)}) == 3)
    sub = sealed["submission"]
    target = digest(["submission/2", r["run"], work["operation"], r["fingerprint"], sub])
    team = (sealed.get("capture") or {}).get("collaboration")
    if team is not None:
        collaboration(team, work, r["run"], sealed["capture"])
        target = digest(["submission/3", r["run"], work["operation"], r["fingerprint"], sub, team])
    need(target == sealed["seal"])
    verify_manifest(folder, r, sealed)
    t = dict(plan=p, submission=sub, seal=target, key=d["key"])
    a = assessed["assessment"]
    for start, body in [(work, p), (judge, t), (check, [t, a])]:
        need(request_hash(r, start, body) == start["request_sha"], "request mismatch")
    if p["method"] == "workspace.1":
        need(journal is None, "workspace audit covers the sealed handoff only")
        expected, findings = workspace(r, work, sealed)
        scope = "sealed_workspace_and_assessment" if team is None else "workspace_assessment_and_controller_collaboration"
    elif p["method"] == "repair.1":
        expected, findings = repair(r, sub, journal)
        scope = "journal_actions_and_development_assessment"
    elif p["method"] == "chat.1":
        expected, findings = chat(r, work, sub, journal)
        scope = "sealed_answer_and_assessment" if journal is None else "journal_response_and_assessment"
    else:
        need(journal is None, "unexpected journal")
        expected, findings = replay_tasks(p, d)
        scope = "execution_and_assessment"
    same(sub, expected, "execution mismatch")
    same(a, dict(target=target, findings=findings), "evaluation mismatch")
    need(checked == {"event": "checked", "agrees": True, "independence": "not_established"})
    need(checked["agrees"] is True and d["pins"]["contract"] == "method/1")
    return dict(method=p["method"], tasks=len(findings), events=len(expected["events"]), semantic_recheck="agreed",
                verification="independent_reference_replay", record_sha=seal,
                scope=scope, auditor="python-reference/1")


def replay_tasks(p, d):
    replay = {"classification.1": labels, "table.1": tables}[p["method"]]
    expected = dict(items=[], events=[])
    findings = []
    keys = {} if d["key"] is None else d["key"]
    names = {x["id"] for x in p["tasks"]}
    need(isinstance(keys, dict) and keys.keys() <= names and len(names) == len(p["tasks"]))
    need(all(value is not None for value in keys.values()))
    for task in p["tasks"]:
        label = task["id"]
        events, name, output, passed, detail = replay(p["config"], task["input"], keys.get(label))
        need(task["outputs"] == [name] and not task["needs"])
        for observation in events:
            expected["events"].append(dict(seq=len(expected["events"])+1, task=label, data=observation))
        expected["items"].append(dict(task=label, state="produced", inputs=[],
                                      artifacts=[dict(name=name, bytes=list(output))]))
        if label in keys:
            findings.append(dict(task=label, verdict="pass" if passed else "fail", detail=detail))
        else:
            findings.append(dict(task=label, verdict="inconclusive", detail="missing_reference"))
    return expected, findings


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--expect", required=True)
    parser.add_argument("--journal", type=Path, help="Private adapter journal root")
    args = parser.parse_args()
    print(json.dumps(audit(args.directory, args.expect, args.journal)))

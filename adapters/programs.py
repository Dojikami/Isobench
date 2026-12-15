"""Table/1 interpreter and interactive harness. Model text is data throughout."""
import hashlib
import json
import re


def compact(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def digest(value):
    return hashlib.sha256(compact(value).encode()).hexdigest()


def require(ok):
    if not ok:
        raise ValueError("invalid")


def action(raw):
    if (len(raw) > 4096 or "-0" in raw or raw.count("[") > 13
            or re.search(r"[0-9]{11}|[0-9]e", raw)
            or not re.fullmatch(r'[a-z0-9\[\]", \t\r\n-]+', raw)):
        return None
    try:
        obj = json.loads(raw)
    except ValueError:
        return None
    if type(obj) is list and 2 <= len(obj) <= 13 and obj[0] in ("test", "preview", "submit"):
        return obj
    return None


def run(program, rows, width):
    """Return a new table or a stable, non-sensitive diagnostic."""
    if program is None:
        return "invalid"

    def index(i):
        require(type(i) is int and 0 <= i < width)
        return i

    try:
        for step in program[1:]:
            require(type(step) is list)
            op, *args = step
            if op == "where":
                i, test, k = args
                index(i)
                require(type(k) is int and abs(k) <= 10**9)
                pred = {"eq": lambda x: x == k, "ne": lambda x: x != k,
                        "lt": lambda x: x < k, "le": lambda x: x <= k,
                        "gt": lambda x: x > k, "ge": lambda x: x >= k}[test]
                rows = [r for r in rows if pred(r[i])]
            elif op == "derive":
                f, i, j = args
                index(i)
                index(j)
                require(width < 12)
                fn = {"add": lambda a, b: a + b, "sub": lambda a, b: a - b,
                      "mul": lambda a, b: a * b}[f]
                rows = [r + [fn(r[i], r[j])] for r in rows]
                width += 1
            elif op == "group":
                key, f, i = args
                index(i)
                index(key)
                agg = {"sum": sum, "count": len, "min": min, "max": max}[f]
                groups = {}
                for r in rows:
                    groups.setdefault(r[key], []).append(r[i])
                rows = [[k, agg(values)] for k, values in sorted(groups.items())]
                width = 2
            elif op == "select":
                require(1 <= len(args) <= 12)
                fields = list(map(index, args))
                rows = [[r[i] for i in fields] for r in rows]
                width = len(args)
            elif op == "sort":
                i, direction = args
                index(i)
                require(direction in ("asc", "desc"))
                rows = sorted(rows, key=lambda r: r[i], reverse=direction == "desc")
            elif op == "take":
                n, = args
                require(type(n) is int and 1 <= n <= 64)
                rows = rows[:n]
            else:
                return "invalid"
            if any(abs(x) > 10**9 for r in rows for x in r):
                return "overflow"
    except (TypeError, KeyError, ValueError):
        return "invalid"
    return rows


def grade(job, instance):
    scores = []
    for ch in job["challenges"]:
        trials = []
        for raw in ch["candidates"]:
            candidate = action(raw)
            cells = []
            for fixture in ch["tests"]:
                actual = run(candidate, fixture["rows"], ch["width"])
                cells.append(actual if isinstance(actual, str) else digest(actual))
            trials.append(cells)
        expected = [digest(f["expected"]) for f in ch["tests"]]
        scores.append({"task": ch["task"], "trials": trials,
                       "pass": ch["submitted"] and trials[-1] == expected})
    return dict(kind="grades", instance=instance, target=job["target"], scores=scores)


def turns(job, item, calls):
    # Normalize field order even when an intermediary sorts its JSON keys.
    sample = item["sample"]
    brief = dict(id=item["id"], text=item["text"], columns=item["columns"],
                 sample=dict(rows=sample["rows"], expected=sample["expected"]))
    messages = [dict(content=job["system"], role="system"),
                dict(content=compact(brief), role="user")]
    limit = {"direct": 1, "interactive": 4}[job["variant"]["method"]]
    probed = False
    for left in reversed(range(limit)):
        yield messages
        call = calls[-1]
        raw = call["output"]
        proposal = action(raw) if call["finish"] == "stop" else None
        feedback = ["invalid"]
        if proposal and proposal[0] == "submit":
            if probed or limit == 1:
                return
        elif proposal and limit > 1:
            probed = True
            result = run(proposal, sample["rows"], len(brief["columns"]))
            if isinstance(result, str):
                feedback = [result]
            elif proposal[0] == "preview":
                feedback = ["preview", result]
            else:
                feedback = ["test", result == sample["expected"], result]
        messages = messages + [dict(content=raw, role="assistant"),
                               dict(content=compact([feedback, left]), role="user")]


def build(job, environment, infer, record):
    calls = []
    for item in job["inputs"]:
        for messages in turns(job, item, calls):
            call = infer(item["id"], messages, len(calls))
            if call is None:
                return dict(kind="failed", reason="infrastructure")
            call["messages_sha"] = digest(messages)
            record(len(calls), call)
            calls.append(call)
    return dict(kind="submission", environment=environment, calls=calls)


if __name__ == "__main__":
    import sys
    from pathlib import Path

    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import loopback

    loopback.main(sys.modules[__name__])

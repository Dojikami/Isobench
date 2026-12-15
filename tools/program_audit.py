"""Independent export audit. Neither loads the adapter nor invokes the controller."""
import hashlib
from itertools import groupby
import json
import math
import operator
from pathlib import Path
import re


def need(ok, reason="invalid program evidence"):
    if not ok:
        raise ValueError(reason)


def encode(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"), allow_nan=False)


def digest(value):
    return hashlib.sha256(encode(value).encode()).hexdigest()


def same(a, b, reason):
    need(json.dumps(a, sort_keys=True, allow_nan=False)
         == json.dumps(b, sort_keys=True, allow_nan=False), reason)


def parse(text):
    if (len(text) > 4096 or re.search(r'[^a-z0-9\[\]", \t\r\n-]|[0-9]{11}|[0-9]e|-0', text)
            or text.count("[") > 13):
        return None
    try:
        seq = json.loads(text)
    except ValueError:
        return None
    if isinstance(seq, list) and 2 <= len(seq) <= 13 and seq[0] in ("submit", "preview", "test"):
        return seq


def interpret(seq, width, rows):
    """Recompute results with an independent sort-and-group implementation."""
    def column(i):
        need(type(i) is int and 0 <= i < width)
        return operator.itemgetter(i)

    if not seq:
        return "invalid"
    try:
        for step in seq[1:]:
            match step:
                case ["where", i, cmp, n]:
                    get = column(i)
                    need(type(n) is int and abs(n) <= 10**9)
                    pred = dict(eq=operator.eq, ne=operator.ne, lt=operator.lt,
                                le=operator.le, gt=operator.gt, ge=operator.ge)[cmp]
                    rows = list(filter(lambda r: pred(get(r), n), rows))
                case ["derive", op, i, j]:
                    need(width < 12)
                    f = dict(add=operator.add, sub=operator.sub, mul=operator.mul)[op]
                    x, y = column(i), column(j)
                    rows = [[*r, f(x(r), y(r))] for r in rows]
                    width += 1
                case ["group", k, agg, i]:
                    key, value = column(k), column(i)
                    combine = dict(sum=sum, min=min, max=max, count=len)[agg]
                    rows = [[k, combine(list(map(value, g)))]
                            for k, g in groupby(sorted(rows, key=key), key=key)]
                    width = 2
                case ["sort", i, "asc" | "desc" as order]:
                    rows = sorted(rows, key=column(i), reverse=order == "desc")
                case ["select", *indices]:
                    need(1 <= len(indices) <= 12)
                    getters = list(map(column, indices))
                    rows = [[get(r) for get in getters] for r in rows]
                    width = len(getters)
                case ["take", n] if type(n) is int and 1 <= n <= 64:
                    rows = rows[:n]
                case _:
                    return "invalid"
            if any(abs(x) > 10**9 for row in rows for x in row):
                return "overflow"
    except (KeyError, ValueError, TypeError):
        return "invalid"
    return rows


def integer(n, low, high):
    return type(n) is int and low <= n <= high


def validate(plan, exp):
    def identifier(s):
        need(re.fullmatch(r"[-a-zA-Z0-9_./:@]{1,100}", s))

    def text(s, limit=4096):
        need(s.strip() and len(s.encode()) <= limit)

    need(set(plan) == {"schema", "benchmark", "objective", "repetitions", "timeout_s",
                       "problems", "variants", "criteria"})
    identifier(plan["benchmark"])
    text(plan["objective"])
    need(digest(plan) == exp["plan_sha"], "plan encoding mismatch")
    for key in ("id", "command_id"):
        need(re.fullmatch("[a-f0-9]{32}", exp[key]))
    if exp.get("parent") is not None:
        need(re.fullmatch("[a-f0-9]{32}", exp["parent"]))
    problems = plan["problems"]
    arms = plan["variants"]
    count = plan["repetitions"]
    need(exp["external"] is True and not {"examples", "tasks"}.intersection(plan))
    need(1 <= len(problems) <= 8 and 1 <= len(arms) <= 8 and integer(count, 1, 16))
    need(integer(plan["timeout_s"], 1, 1200) and len(encode(plan).encode()) <= 131072)
    need(len({p["brief"]["id"] for p in problems}) == len(problems))
    need(len({" ".join(p["brief"]["text"].split()).lower() for p in problems}) == len(problems))
    need(len({v["name"] for v in arms}) == len(arms))
    need(1 <= count * len(arms) <= 32)
    calls = tokens = 0
    for arm in arms:
        need(set(arm) == {"name", "instruction", "model", "method", "max_tokens"})
        identifier(arm["name"])
        identifier(arm["model"])
        text(arm["instruction"], 2048)
        cap = {"direct": 1, "interactive": 4}[arm["method"]]
        need(integer(arm["max_tokens"], 1, 2048) and "panel" not in arm)
        n = count * len(problems) * cap
        calls += n
        tokens += n * arm["max_tokens"]
    need(calls <= 128 and tokens <= 65536, "program budget exceeded")
    limits = plan["criteria"]
    need(set(limits) == {"min_accuracy_bps", "max_calls_per_task", "max_p95_us"})
    need(integer(limits["min_accuracy_bps"], 0, 10000)
         and integer(limits["max_calls_per_task"], 1, 4)
         and integer(limits["max_p95_us"], 1, 2**32-1))
    for p in problems:
        need(set(p) == {"brief", "hidden"})
        b = p["brief"]
        identifier(b["id"])
        text(b["text"])
        for c in b["columns"]:
            identifier(c)
        need(set(b) == {"id", "text", "columns", "sample"})
        need(len(set(b["columns"])) == len(b["columns"]) and 1 <= len(b["columns"]) <= 8)
        need(2 <= len(p["hidden"]) <= 8 and b["sample"]["rows"])
        out_width = len(b["sample"]["expected"][0])
        need(1 <= out_width <= 12)
        seen = set()
        for i, f in enumerate([b["sample"], *p["hidden"]]):
            need(set(f) == {"rows", "expected"})
            need(len(f["expected"]) <= len(f["rows"]) <= (64 if i else 8))
            need(digest(f["rows"]) not in seen)
            seen.add(digest(f["rows"]))
            for rows, w in ((f["rows"], len(b["columns"])), (f["expected"], out_width)):
                need(all(len(r) == w and all(integer(v, -10**9, 10**9) for v in r)
                         for r in rows))


def system(arm):
    manual = Path(__file__).resolve().parents[1] / "contracts/src/program/manual.txt"
    policy = "One turn. Use submit now."
    if arm["method"] == "interactive":
        policy = ("You have four turns. Feedback is [tool result, turns left]. "
                  "First use preview (returns sample output) or test (returns sample match and actual output). "
                  "Then submit a complete pipeline as soon as ready. You can try more previews or tests "
                  "before submitting. Submit by turn four.")
    return "\n".join([arm["instruction"], manual.read_text(encoding="utf8").strip(), policy])


def evaluate(problem, calls, arm, seconds):
    b = problem["brief"]
    width = len(b["columns"])
    tests = [b["sample"], *problem["hidden"]]
    messages = [dict(content=system(arm), role="system"), dict(content=encode(b), role="user")]
    cap = 1 if arm["method"] == "direct" else 4
    probed = submitted = False
    trials, raw, matches = [], [], []
    need(1 <= len(calls) <= cap)
    for turn, c in enumerate(calls):
        need(c["task"] == b["id"] and c["role"] == "build" and not submitted)
        need(c["messages_sha"] == digest(messages), "tool history mismatch")
        need(integer(c["elapsed_us"], 0, seconds * 1000000))
        need(len(c["output"].encode()) <= 4096)
        need(re.fullmatch(r"[-a-zA-Z0-9_./:@]{1,100}", c["finish"]))
        for key, high in (("input_tokens", 2**32-1), ("generated_tokens", arm["max_tokens"])):
            need(c.get(key) is None or integer(c[key], 0, high))
        raw.append(c["output"] if c["finish"] == "stop" else "")
        seq = parse(raw[-1])
        tables = [interpret(seq, width, t["rows"]) for t in tests]
        matches.append([v == f["expected"] for v, f in zip(tables, tests)])
        trials.append([v if type(v) is str else digest(v) for v in tables])
        sample = tables[0]
        feedback = ["invalid"]
        if seq and seq[0] == "submit":
            submitted = probed or cap == 1
        elif seq and cap > 1:
            probed = True
            if isinstance(sample, str):
                feedback = [sample]
            elif seq[0] == "test":
                feedback = ["test", matches[-1][0], sample]
            else:
                feedback = ["preview", sample]
        messages.extend([dict(content=c["output"], role="assistant"),
                         dict(content=encode([feedback, cap-turn-1]), role="user")])
    need(submitted or len(calls) == cap, "early program stop")
    challenge = dict(task=b["id"], width=width, tests=tests, candidates=raw, submitted=submitted)
    win = submitted and all(matches[-1])
    score = {"task": b["id"], "trials": trials, "pass": win}
    first = all(matches[0])
    stats = dict(assessed=1, submitted=int(submitted), accepted=int(win),
                 sample_only=int(submitted and matches[-1][0] and not win),
                 hidden_matches=sum(matches[-1][1:]) if submitted else 0,
                 hidden_planned=len(tests)-1, first_candidate_correct=int(first),
                 repaired=int(win and not first), lost=int(first and not win),
                 invalid_trials=sum("invalid" in t for t in trials),
                 overflow_trials=sum("overflow" in t for t in trials))
    return challenge, score, stats


def arm_stats(arm, plan, observations):
    calls, durations, scores = [], [], []
    results = {}
    for env, groups, counts in observations:
        for group in groups:
            calls.extend(group)
            durations.append(sum(x["elapsed_us"] for x in group))
        for row in counts:
            for k, value in row.items():
                results[k] = results.get(k, 0) + value
    for j, p in enumerate(plan["problems"]):
        scores.append(dict(task=p["brief"]["id"], accepted=sum(
            stats[j]["accepted"] for _, _, stats in observations)))
    normal = all(c["finish"] == "stop" for c in calls)
    stable = len({env for env, _, _ in observations}) == 1
    limits = plan["criteria"]
    p95 = sorted(durations)[math.ceil(0.95 * len(durations)) - 1] if stable else None
    peak = max(len(g) for _, groups, _ in observations for g in groups)
    eligible = (stable and normal and peak <= limits["max_calls_per_task"]
                and p95 <= limits["max_p95_us"]
                and results["accepted"] * 10000 >= results["assessed"] * limits["min_accuracy_bps"])

    def total(key):
        return sum(c[key] for c in calls) if all(c.get(key) is not None for c in calls) else None

    return dict(name=arm["name"], tasks=scores, outcomes=results, calls=len(calls),
                input_tokens=total("input_tokens"), generated_tokens=total("generated_tokens"),
                p95_task_us=p95, all_normal_stops=normal and stable,
                qualification=("pass" if eligible else "fail") if stable else "inconclusive")


def contrast(a, b):
    delta = [x["accepted"] - y["accepted"] for x, y in zip(a["tasks"], b["tasks"])]
    wins = sum(x > 0 for x in delta)
    losses = sum(x < 0 for x in delta)
    n = wins + losses
    tail = sum(math.comb(n, j) for j in range(min(wins, losses)+1))
    return dict(variant=a["name"], baseline=b["name"],
                paired=dict(task_wins=wins, task_losses=losses, task_ties=delta.count(0),
                            exact_sign_test=dict(numerator=min(2**n, 2*tail), denominator=2**n)))


def audit(manifest, exp, plan, obj, details=None):
    validate(plan, exp)
    variants = plan["variants"]
    width = len(variants)
    need("ablation" not in manifest and len(exp["runs"]) == width * plan["repetitions"])
    samples = [p["brief"] for p in plan["problems"]]
    evidence = [[] for _ in variants]
    ids = set()
    totals = []

    def identify(key):
        need(re.fullmatch("[0-9a-f]{32}", key) and key not in ids, "invalid record identity")
        ids.add(key)

    for position, run in enumerate(exp["runs"]):
        rep, slot = divmod(position, width)
        i = (slot+rep) % width
        v = variants[i]
        identify(run["id"])
        need(run["variant"] == i and run["repetition"] == rep+1)
        need(run["workload"] == run["evaluation"] == "completed")
        work, grade = run["operations"]

        def pair(op, stage):
            identify(op["id"])
            need(op["stage"] == stage and op["finished"] is not None)
            req, reply = obj(op["request_sha"]), obj(op["receipt_sha"])
            for doc, schema in [(req, "request/1"), (reply, "receipt/1")]:
                need(doc["schema"] == schema and doc["run"] == run["id"]
                     and doc["operation"] == op["id"])
            need(req["timeout_s"] == plan["timeout_s"])
            return req["job"], reply["outcome"]

        job, sub = pair(work, "work")
        check, grades = pair(grade, "evaluate")
        same(job, dict(kind="build", variant=v, system=system(v), inputs=samples), "build drift")
        env = sub["environment"]
        need(sub["kind"] == "submission" and env["model"] == v["model"])
        need(env["instance"] != grades["instance"] and grades["instance"].strip())
        need(all(0 < len(env[k].strip()) and len(env[k].encode()) <= 4096
                 for k in ("instance", "runtime", "hardware")))
        groups = [list(g) for _, g in groupby(sub["calls"], key=lambda c: c["task"])]
        need(len(groups) == len(samples))
        challenges, scores, stats = [], [], []
        for p, group in zip(plan["problems"], groups):
            ch, score, row = evaluate(p, group, v, plan["timeout_s"])
            challenges.append(ch)
            scores.append(score)
            stats.append(row)
        target = work["receipt_sha"]
        same(check, dict(kind="grade", target=target, challenges=challenges), "grade input drift")
        same(grades, dict(kind="grades", target=target, scores=scores, instance=grades["instance"]),
             "program observations or grade differ")
        totals.append(sum(s["pass"] for s in scores))
        same(totals[-1], run["accepted"], "accepted count drift")
        evidence[i].append(((env["runtime"], env["hardware"]), groups, stats))
    arms = [arm_stats(v, plan, obs) for v, obs in zip(variants, evidence)]
    measured = (all(a["all_normal_stops"] for a in arms)
                and len({e for rows in evidence for e, _, _ in rows}) == 1)
    report = dict(schema="program.report/1", experiment=exp["id"], plan_sha=exp["plan_sha"],
                  order_balanced=plan["repetitions"] % width == 0, arms=arms,
                  status="measured" if measured else "inconclusive",
                  contrasts=[contrast(a, arms[0]) for a in arms[1:]] if measured else [])
    same(manifest.get("programs"), report, "program report drift")
    if details is not None:
        details.update(plan=plan, experiment=exp, evidence=evidence)
    return dict(experiment=exp["id"], accepted_by_run=totals, accepted=sum(totals),
                assessed=len(samples)*len(totals), programs=report)

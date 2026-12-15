"""Independent audit of a complete experiment export, using Python stdlib only."""
import argparse
import hashlib
from itertools import groupby
import json
import math
from pathlib import Path
import re


def require(condition, message):
    if not condition:
        raise ValueError(message)


def unique(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs), "duplicate JSON field")
    return obj


def read(path, expected):
    require(re.fullmatch("[a-f0-9]{64}", expected), "invalid digest")
    require(path.is_file() and not path.is_symlink(), "expected regular file")
    with path.open("rb") as f:
        data = f.read(1048577)
    require(len(data) <= 1048576 and hashlib.sha256(data).hexdigest() == expected,
            "oversized or modified record")
    return json.loads(data, object_pairs_hook=unique)


def compact(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def context_digest(instruction, examples, user):
    samples = compact([{"text": e["text"], "label": e["label"]} for e in examples])
    messages = [dict(role="system", content=instruction + "\nExamples\n" + samples),
                dict(role="user", content=user)]
    return hashlib.sha256(compact(messages).encode()).hexdigest()


def audit_panel(v, examples, task, group, totals):
    policy = v["panel"]
    require(policy["arbitration"] in ("always", "on_disagreement"), "unknown policy")
    require(2 <= len(group) <= 3, "invalid panel size")
    first, peer = group[:2]
    agree = (first["output"] == peer["output"] and first["output"] in {e["label"] for e in examples}
             and first["finish"] == peer["finish"] == "stop")
    expected = [("predict", v["instruction"], task["text"]),
                ("peer", policy["peer_instruction"], task["text"])]
    if policy["arbitration"] == "always" or not agree:
        proposals = [task["text"], first["output"], peer["output"]]
        expected.append(("arbitrate", policy["arbiter_instruction"], compact(proposals)))
    require(len(group) == len(expected), "incorrect arbitration branch")
    for call, (role, instruction, user) in zip(group, expected):
        require(call["role"] == role, "incorrect panel role")
        require(call["messages_sha"] == context_digest(instruction, examples, user),
                "panel context mismatch")
        row = totals["roles"].setdefault(role, dict(calls=0, correct=0, call_us=0,
                                                   reported_generated_tokens=0))
        row["calls"] += 1
        row["correct"] += call["output"] == task["expected"]
        row["call_us"] += call["elapsed_us"]
        value = call.get("generated_tokens")
        prior = row["reported_generated_tokens"]
        row["reported_generated_tokens"] = None if None in (value, prior) else prior + value
    initial = first["output"] == task["expected"]
    final = group[-1]["output"] == task["expected"]
    totals["assessed"] += 1
    totals["agreements"] += agree
    totals["arbitrations"] += len(group) == 3
    totals["corrected"] += final and not initial
    totals["regressed"] += initial and not final


def paired(a, b, hits):
    delta = [x - y for x, y in zip(*hits)]
    wins = sum(d > 0 for d in delta)
    losses = sum(d < 0 for d in delta)
    n = wins + losses
    tail = sum(math.comb(n, i) for i in range(min(wins, losses) + 1))
    x, y = (row["reported_generated_tokens"] for row in (a, b))
    return dict(task_wins=wins, task_losses=losses, task_ties=delta.count(0),
                accuracy_delta=dict(numerator=sum(delta), denominator=a["planned"]),
                exact_sign_test=dict(numerator=min(2 * tail, 2**n), denominator=2**n),
                call_delta=a["calls"] - b["calls"],
                generated_token_delta=None if None in (x, y) else x - y)


def check_controls(plan, exp):
    require(exp["external"] is True and len(plan["variants"]) == 3, "invalid ablation")
    panel, first, peer = plan["variants"]
    require(panel["method"] == "panel" and plan["criteria"]
            and all(t["split"] == "validation" for t in plan["tasks"]), "invalid case split")
    rule = plan["criteria"]
    require(all(type(rule[k]) is int for k in ("min_accuracy_bps", "max_p95_us", "max_calls_per_task"))
            and 0 <= rule["min_accuracy_bps"] <= 10000 and 0 < rule["max_p95_us"] < 2**32
            and 1 <= rule["max_calls_per_task"] <= 3, "invalid ablation criteria")
    labels = {e["label"] for e in plan["examples"]}
    require(len(labels) >= 2 and all(t["expected"] in labels for t in plan["tasks"]),
            "unknown ablation label")
    material = [" ".join(e["text"].split()).lower() for e in plan["examples"] + plan["tasks"]]
    require(len(set(material)) == len(material), "overlapping material")
    require(len({v["name"] for v in plan["variants"]}) == 3, "duplicate controls")
    require(type(plan["repetitions"]) is int and 1 <= plan["repetitions"] <= 16
            and len(plan["tasks"]) <= 32 and len(plan["examples"]) <= 64, "invalid plan size")
    ceiling = len(plan["tasks"]) * 5 * plan["repetitions"]
    require(3 * plan["repetitions"] <= 32 and ceiling <= 128
            and type(panel["max_tokens"]) is int and 1 <= panel["max_tokens"] <= 2048
            and ceiling * panel["max_tokens"] <= 65536,
            "ablation budget exceeded")
    for name, control, instruction in [("first_only", first, panel["instruction"]),
                                       ("peer_only", peer, panel["panel"]["peer_instruction"])]:
        require(control == dict(name=name, model=panel["model"], method="reader",
                                instruction=instruction, max_tokens=panel["max_tokens"]),
                "unmatched ablation controls")


def score_ablation(plan, exp, observed):
    repeats = plan["repetitions"]
    tasks = plan["tasks"]
    rule = plan["criteria"]
    report = dict(schema="ablation.report/1", experiment=exp["id"], plan_sha=exp["plan_sha"],
                  parent=exp.get("parent"), order_balanced=repeats % 3 == 0,
                  status="inconclusive", contrasts=[], frontier=[])
    if len({(env["runtime"], env["hardware"]) for env, _, _ in observed.values()}) != 1:
        return report
    if any(c["finish"] != "stop" for _, groups, _ in observed.values()
           for _, group in groups for c in group):
        return report
    rows, hits = [], []
    for i, variant in enumerate(plan["variants"]):
        scores = [sum(observed[i, r][2][j]["pass"] for r in range(repeats))
                  for j in range(len(tasks))]
        groups = [g for r in range(repeats) for _, g in observed[i, r][1]]
        calls = [call for group in groups for call in group]
        usage = [call.get("generated_tokens") for call in calls]
        durations = sorted(sum(c["elapsed_us"] for c in g) for g in groups)
        p95 = durations[(95 * len(groups) + 99) // 100 - 1]
        eligible = (sum(scores) * 10000 >= rule["min_accuracy_bps"] * len(groups)
                    and max(map(len, groups)) <= rule["max_calls_per_task"]
                    and p95 <= rule["max_p95_us"])
        rows.append(dict(name=variant["name"], correct=sum(scores), calls=len(calls),
                         generated_tokens=None if None in usage else sum(usage),
                         eligible=eligible, p95_task_us=p95))
        hits.append(scores)

    report.update(status="measured", arms=rows)
    for i in (1, 2):
        changes = 0
        for r in range(repeats):
            for (_, panel), (_, solo) in zip(observed[0, r][1], observed[i, r][1]):
                require(panel[i-1]["messages_sha"] == solo[0]["messages_sha"], "unmatched context")
                changes += panel[i-1]["output"] != solo[0]["output"]
        counts = [dict(task=t["id"], panel_correct=hits[0][j], control_correct=hits[i][j])
                  for j, t in enumerate(tasks)]
        pair_rows = [dict(calls=rows[k]["calls"], planned=len(tasks) * repeats,
                          reported_generated_tokens=rows[k]["generated_tokens"]) for k in (0, i)]
        report["contrasts"].append(dict(control=rows[i]["name"], task_counts=counts,
                                        reader_output_changes=changes,
                                        paired=paired(*pair_rows, (hits[0], hits[i]))))
    qualified = [r for r in rows if r["eligible"]]
    for row in qualified:
        if not any(other["correct"] >= row["correct"] and other["calls"] <= row["calls"]
                   and (other["correct"], other["calls"]) != (row["correct"], row["calls"])
                   for other in qualified):
            report["frontier"].append(row["name"])
    return report


def audit(root, seal, details=None):
    for folder in [root, root / "objects", root / "records"]:
        require(folder.is_dir() and not folder.is_symlink(), "invalid directory")
    def obj(sha):
        return read(root / "objects" / sha, sha)

    manifest = read(root / "export.json", seal)
    require(manifest["schema"] == "export/1", "unknown manifest")
    exp = read(root / "records" / "experiment.json", manifest["record_sha"])
    require(exp["state"] == "concluded" and exp["plan_sha"] == manifest["plan_sha"],
            "missing conclusion or wrong plan")
    plan = obj(exp["plan_sha"])
    if plan["schema"] == "program/1":
        import sys
        sys.path.insert(0, str(Path(__file__).resolve().parent))
        import program_audit
        return program_audit.audit(manifest, exp, plan, obj, details)
    require("programs" not in manifest, "unexpected program report")
    tasks = plan["tasks"]
    width = len(plan["variants"])
    require(plan["schema"] in ("experiment/1", "confirmation/1", "ablation/1")
            and tasks and width and plan["repetitions"] > 0,
            "empty or unsupported experiment")
    ablation = plan["schema"] == "ablation/1"
    if ablation:
        check_controls(plan, exp)
    else:
        require("ablation" not in manifest, "unexpected ablation report")
    observed = {}
    panels = {}
    if details is not None:
        details.update(experiment=exp, plan=plan, observations=[], panels=panels)
    require(len(exp["runs"]) == width * plan["repetitions"], "missing planned run")
    require(len({t["id"] for t in tasks}) == len(tasks), "duplicate tasks")
    used = set()
    hits = []
    for position, run in enumerate(exp["runs"]):
        repetition, index = divmod(position, width)
        if ablation:
            index = (index + repetition) % 3
        require((run["repetition"], run["variant"]) == (repetition+1, index), "wrong matrix order")
        require(run["workload"] == run["evaluation"] == "completed", "incomplete coverage")
        variant = plan["variants"][index]
        require(run["id"] not in used, "duplicate run")
        used.add(run["id"])
        work, score = run["operations"]
        outcomes = []
        jobs = []
        for op, role in [(work, "work"), (score, "evaluate")]:
            require(op["stage"] == role and op["id"] not in used, "invalid operation")
            used.add(op["id"])
            req, reply = obj(op["request_sha"]), obj(op["receipt_sha"])
            require(req["timeout_s"] == plan["timeout_s"], "timeout drift")
            for doc, schema in [(req, "request/1"), (reply, "receipt/1")]:
                require(doc["schema"] == schema and doc["run"] == run["id"]
                        and doc["operation"] == op["id"], "wrong operation binding")
            jobs.append(req["job"])
            outcomes.append(reply["outcome"])
        inputs = [{"id": t["id"], "text": t["text"]} for t in tasks]
        require(jobs[0] == {"kind": "work", "inputs": inputs, "variant": variant,
                            "examples": plan["examples"]}, "workload differs from plan")
        submission, report = outcomes
        require(submission["kind"] == "submission" and report["kind"] == "report",
                "invalid result types")
        require(submission["environment"]["instance"] != report["instance"],
                "shared evaluation instance")
        require(submission["environment"]["model"] == variant["model"], "model drift")
        groups = [(k, list(g)) for k, g in groupby(submission["calls"], key=lambda c: c["task"])]
        require([k for k, _ in groups] == [t["id"] for t in tasks], "wrong task order")
        final = []
        for task, (_, group) in zip(tasks, groups):
            for call in group:
                usage = call.get("generated_tokens")
                require(usage is None or (type(usage) is int and 0 <= usage <= variant["max_tokens"]),
                        "invalid generated-token count")
                require(type(call["elapsed_us"]) is int
                        and 0 <= call["elapsed_us"] <= plan["timeout_s"] * 1000000, "invalid elapsed time")
            if ablation and index != 0:
                require(len(group) == 1 and group[0]["role"] == "predict", "wrong reader calls")
                expected = context_digest(variant["instruction"], plan["examples"], task["text"])
                require(group[0]["messages_sha"] == expected, "standalone reader context mismatch")
            elif variant["method"] == "panel":
                totals = panels.setdefault(variant["name"], dict(
                    assessed=0, agreements=0, arbitrations=0, corrected=0, regressed=0, roles={}))
                audit_panel(variant, plan["examples"], task, group, totals)
            else:
                require(variant["method"] in ("nearest", "majority", "chat", "review"), "unknown method")
                roles = ["predict", "review"] if variant["method"] == "review" else ["predict"]
                require([c["role"] for c in group] == roles, "call ledger differs")
            final.append(group[-1])
        checks = [{"task": t["id"], "output": c["output"], "expected": t["expected"]}
                  for t, c in zip(tasks, final)]
        require(jobs[1] == {"kind": "evaluate", "target": work["receipt_sha"], "checks": checks},
                "wrong scoring inputs")
        require(report["target"] == work["receipt_sha"], "wrong report target")
        verdicts = [{"task": c["task"], "pass": c["output"] == c["expected"]} for c in checks]
        require(report["verdicts"] == verdicts
                and all(type(v["pass"]) is bool for v in report["verdicts"]), "incorrect assessment")
        count = sum(v["pass"] for v in verdicts)
        require(run["accepted"] == count, "incorrect total")
        hits.append(count)
        if ablation:
            observed[index, repetition] = (submission["environment"], groups, verdicts)
        if details is not None:
            details["observations"].append((submission, verdicts))
    result = {"experiment": exp["id"], "accepted_by_run": hits,
              "assessed": len(hits) * len(tasks), "accepted": sum(hits)}
    if panels:
        result["panels"] = panels
    if ablation:
        report = score_ablation(plan, exp, observed)
        # Python considers True == 1. Check JSON types as well as numeric values.
        require(json.dumps(manifest.get("ablation"), sort_keys=True)
                == json.dumps(report, sort_keys=True), "ablation report drift")
        result["ablation"] = report
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--expect", required=True)
    args = parser.parse_args()
    print(json.dumps(audit(args.directory, args.expect)))

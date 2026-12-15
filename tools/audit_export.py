"""Independent exact-match audit of a *complete* export, using Python stdlib only."""
import argparse
import hashlib
from itertools import groupby
import json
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
    samples = compact([{"text": e["text"], "label": e["label"]} for e in examples])
    for call, (role, instruction, user) in zip(group, expected):
        messages = [dict(role="system", content=instruction + "\nExamples\n" + samples),
                    dict(role="user", content=user)]
        require(call["role"] == role, "incorrect panel role")
        require(call["messages_sha"] == hashlib.sha256(compact(messages).encode()).hexdigest(),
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
    tasks = plan["tasks"]
    width = len(plan["variants"])
    require(plan["schema"] in ("experiment/1", "confirmation/1") and tasks and width and plan["repetitions"] > 0,
            "empty or unsupported experiment")
    panels = {}
    if details is not None:
        details.update(experiment=exp, plan=plan, observations=[], panels=panels)
    require(len(exp["runs"]) == width * plan["repetitions"], "missing planned run")
    require(len({t["id"] for t in tasks}) == len(tasks), "duplicate tasks")
    used = set()
    hits = []
    for position, run in enumerate(exp["runs"]):
        repetition, index = divmod(position, width)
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
                require(usage is None or 0 <= usage <= variant["max_tokens"], "excess generation")
                require(0 <= call["elapsed_us"] <= plan["timeout_s"] * 1000000, "invalid elapsed time")
            if variant["method"] == "panel":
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
        require(report["verdicts"] == verdicts, "incorrect assessment")
        count = sum(v["pass"] for v in verdicts)
        require(run["accepted"] == count, "incorrect total")
        hits.append(count)
        if details is not None:
            details["observations"].append((submission, verdicts))
    result = {"experiment": exp["id"], "accepted_by_run": hits,
              "assessed": len(hits) * len(tasks), "accepted": sum(hits)}
    if panels:
        result["panels"] = panels
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--expect", required=True)
    args = parser.parse_args()
    print(json.dumps(audit(args.directory, args.expect)))

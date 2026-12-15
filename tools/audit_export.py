"""Independent exact-match audit of a *complete* export, using Python stdlib only."""
import argparse
import hashlib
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
    if details is not None:
        details.update(experiment=exp, plan=plan, observations=[])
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
        roles = ["predict", "review"] if variant["method"] == "review" else ["predict"]
        expected_order = [(task["id"], role) for task in tasks for role in roles]
        calls = submission["calls"]
        require([(c["task"], c["role"]) for c in calls] == expected_order, "call ledger differs")
        final = calls[len(roles)-1::len(roles)]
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
    return {"experiment": exp["id"], "accepted_by_run": hits,
            "assessed": len(hits) * len(tasks), "accepted": sum(hits)}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--expect", required=True)
    args = parser.parse_args()
    print(json.dumps(audit(args.directory, args.expect)))

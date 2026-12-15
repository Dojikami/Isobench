"""Independently score a complete two-stage study and check the recommendation."""
import argparse
import json
import math
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from audit_export import audit, read, require


def measure(records, rule, goal):
    plan = records["plan"]
    observations = records["observations"]
    width = len(plan["variants"])
    conditions = {(s["environment"]["runtime"], s["environment"]["hardware"])
                  for s, _ in observations}
    require(len(conditions) == 1, "inconsistent runtime")
    rows = []
    hits = []
    for i, variant in enumerate(plan["variants"]):
        calls = []
        durations = []
        peak = 0
        scores = [0] * len(plan["tasks"])
        for submission, verdicts in observations[i::width]:
            calls.extend(submission["calls"])
            for j, v in enumerate(verdicts):
                scores[j] += v["pass"]
                group = [c for c in submission["calls"] if c["task"] == v["task"]]
                peak = max(peak, len(group))
                durations.append(sum(c["elapsed_us"] for c in group))
        p95 = sorted(durations)[math.ceil(len(durations) * .95) - 1]
        normal = all(c["finish"] == "stop" for c in calls)
        tokens = [c.get("generated_tokens") for c in calls]
        generated = None if None in tokens else sum(tokens)
        feasible = (normal and p95 <= rule["max_p95_us"]
                    and sum(scores) * 10000 >= rule["min_accuracy_bps"] * len(durations)
                    and peak <= rule["max_calls_per_task"]
                    and (goal != "minimize_tokens" or generated is not None))
        rows.append(dict(name=variant["name"], correct=sum(scores), assessed=len(durations),
                         planned=len(durations), calls=len(calls), reported_generated_tokens=generated,
                         call_us=sum(durations), p95_task_us=p95, normal_stops=normal, eligible=feasible))
        if variant["method"] == "panel":
            rows[-1]["panel"] = records["panels"][variant["name"]]
        hits.append(scores)
    return rows, hits, conditions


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


def source(records, conditions):
    experiment = records["experiment"]
    runs = []
    for run in experiment["runs"]:
        row = {k: run[k] for k in ("id", "variant", "repetition", "workload", "evaluation")}
        row["receipts"] = [op["receipt_sha"] for op in run["operations"]]
        runs.append(row)
    return dict(experiment=experiment["id"], plan_sha=experiment["plan_sha"],
                backend=experiment["backend"], conditions=[list(c) for c in sorted(conditions)],
                runs=runs)


def check(root, seal):
    require(root.is_dir() and not root.is_symlink(), "invalid study directory")
    doc = read(root / "study.json", seal)
    require(doc["schema"] == "study.export/1" and re.fullmatch("[a-f0-9]{32}", doc["study_id"]),
            "wrong study format")
    design = doc["design"]
    plan = design["plan"]
    require(design["schema"] == "study/1" and plan["schema"] == "experiment/1"
            and {t["split"] for t in plan["tasks"]} == {"search", "validation"},
            "unsupported study design")
    goal = design["goal"]
    cost_field = {"minimize_tokens": "reported_generated_tokens",
                  "minimize_calls": "calls", "maximize_accuracy": None}[goal]

    def cost(row):
        return row[cost_field] if cost_field else 0

    def improves(row, base):
        if not row["eligible"] or row["correct"] < base["correct"]:
            return False
        if cost_field:
            return cost(row) < cost(base)
        return row["correct"] > base["correct"]

    choice, decision = doc["choice"], doc["decision"]
    require(choice["schema"] == "choice/1" and decision["schema"] == "decision/1",
            "unknown decision format")
    require(choice["goal"] == goal == decision["goal"], "wrong objective")
    material = [" ".join(x["text"].split()).lower() for x in plan["tasks"] + plan["examples"]]
    require(len(material) == len(set(material)), "overlapping cases")
    search = {}
    audit(root / "search", doc["search_sha"], search)
    expected = dict(plan, tasks=[t for t in plan["tasks"] if t["split"] == "search"])
    del expected["criteria"]
    require(search["plan"] == expected, "search differs from study")
    rows, _, conditions = measure(search, plan["criteria"], goal)
    require(search["experiment"].get("parent") is None
            and choice["source"] == source(search, conditions), "search provenance drift")
    require(rows == choice["metrics"] and rows[0]["name"] == choice["baseline"], "search drift")
    require(rows[0]["normal_stops"] and cost(rows[0]) is not None, "inconclusive baseline")
    candidates = [(cost(r), -r["correct"], i) for i, r in enumerate(rows)
                  if i and improves(r, rows[0])]
    require(candidates, "no qualifying search winner; two completed stages required")
    index = min(candidates)[2]
    require(rows[index]["name"] == choice["candidate"] and choice["status"] == "confirm",
            "selection drift")
    confirm = {}
    audit(root / "confirmation", doc["confirmation_sha"], confirm)
    expected = dict(plan, schema="confirmation/1",
                    variants=[plan["variants"][index], plan["variants"][0]],
                    tasks=[t for t in plan["tasks"] if t["split"] == "validation"])
    require(confirm["plan"] == expected, "unauthorized confirmation")
    require(confirm["experiment"]["id"] != search["experiment"]["id"]
            and confirm["experiment"]["parent"] == search["experiment"]["id"]
            and confirm["experiment"]["external"] == search["experiment"]["external"]
            and confirm["experiment"]["backend"] == search["experiment"]["backend"],
            "confirmation lineage mismatch")
    rows, hits, observed = measure(confirm, plan["criteria"], goal)
    require(decision["confirmation"] == source(confirm, observed), "confirmation provenance drift")
    a, b = rows
    require(conditions == observed and b["normal_stops"] and None not in (cost(a), cost(b)),
            "inconclusive confirmation")
    require(rows == decision["metrics"] and paired(a, b, hits) == decision["paired"],
            "confirmation measurement drift")
    if improves(a, b):
        expected_result = "confirmed", a["name"]
    elif b["eligible"]:
        expected_result = "retained", b["name"]
    else:
        expected_result = "no_eligible_change", None
    require(expected_result == (decision["outcome"], decision["recommended"]), "decision drift")
    return dict(study=doc["study_id"], outcome=expected_result[0], recommended=expected_result[1],
                paired=decision["paired"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--expect", required=True)
    args = parser.parse_args()
    print(json.dumps(check(args.directory, args.expect)))

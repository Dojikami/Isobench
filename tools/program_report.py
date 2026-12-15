"""Produce a private Markdown report from a complete, independently verified export."""
import argparse
import os
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from audit_export import audit, require


def available(n):
    return "unknown" if n is None else str(n)


def render(directory, seal):
    details = {}
    result = audit(directory, seal, details)
    require("programs" in result, "expected a program export")
    report, plan = result["programs"], details["plan"]
    lines = [
        "# Program synthesis",
        "",
        f"Private experiment `{report['experiment']}` · {len(plan['problems'])} problems · "
        f"{plan['repetitions']} repetitions per configuration",
        "",
        f"Export SHA-256 `{seal}`",
        "",
        "Each acceptance requires a submitted program to pass the sample and every hidden test. "
        "The first draft is evaluated retrospectively. A repair gains an acceptance after "
        "an unsuccessful first draft. A loss includes a correct draft left unsubmitted.",
        "",
    ]
    if details["experiment"].get("parent"):
        lines.extend(["This linked reproduction reuses the original fixtures.", ""])
    if not report["order_balanced"]:
        lines.extend(["The run order was not fully balanced across repetitions.", ""])
    if report["status"] != "measured":
        lines.extend(["Comparison is inconclusive. Inspect finish reasons and runtime identity.", ""])
    lines.extend([
        "| Configuration | Submitted | First correct | Repaired | Lost | Accepted | Sample only | Hidden matches | Gate |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |",
    ])
    for a in report["arms"]:
        r = a["outcomes"]
        lines.append(f"| `{a['name']}` | {r['submitted']} | {r['first_candidate_correct']} | "
                     f"{r['repaired']} | {r['lost']} | {r['accepted']}/{r['assessed']} | "
                     f"{r['sample_only']} | {r['hidden_matches']}/{r['hidden_planned']} | {a['qualification']} |")
    lines.extend([
        "",
        "## Recorded cost",
        "",
        "| Configuration | Calls | Input tokens | Generated tokens | Task p95 (µs) | Invalid drafts | Overflow drafts |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: |",
    ])
    for a in report["arms"]:
        r = a["outcomes"]
        lines.append(f"| `{a['name']}` | {a['calls']} | {available(a['input_tokens'])} | "
                     f"{available(a['generated_tokens'])} | {available(a['p95_task_us'])} | "
                     f"{r['invalid_trials']} | {r['overflow_trials']} |")
    lines.extend([
        "",
        "Latency sums serial model calls per problem. Token counts depend on provider reporting. "
        "An invalid or overflowing draft counts once per error type across all its tests.",
        "",
    ])
    for c in report["contrasts"]:
        p = c["paired"]
        sign = p["exact_sign_test"]
        lines.extend([f"**`{c['variant']}` versus `{c['baseline']}`**", "",
                      "| Problems won | Problems lost | Ties | Two-sided sign test p |",
                      "| ---: | ---: | ---: | ---: |",
                      f"| {p['task_wins']} | {p['task_losses']} | {p['task_ties']} | "
                      f"{sign['numerator']}/{sign['denominator']} |", ""])
    lines.extend([
        "## Per-problem results",
        "",
        "Each cell lists outcomes in repetition order. A dash means no submission. "
        "A sample-only result passed the demonstration and missed at least one hidden test.",
        "",
        "| Problem | " + " | ".join(f"`{a['name']}`" for a in report["arms"]) + " |",
        "| --- |" + " --- |" * len(report["arms"]),
    ])
    for j, problem in enumerate(plan["problems"]):
        cells = []
        for arm in details["evidence"]:
            outcomes = []
            for _, groups, stats in arm:
                row = stats[j]
                label = ("accepted" if row["accepted"] else "sample only" if row["sample_only"]
                         else "failed" if row["submitted"] else "–")
                n = len(groups[j])
                outcomes.append(f"{label} ({n} {'call' if n == 1 else 'calls'})")
            cells.append(", ".join(outcomes))
        lines.append(f"| `{problem['brief']['id']}` | " + " | ".join(cells) + " |")
    lines.extend(["", "The paired test counts each problem once. Repetitions and additional hidden "
                  "tables do not increase the number of independent problems.", ""])
    return "\n".join(lines)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--expect", required=True)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    report = render(args.directory, args.expect)
    with args.output.open("x", encoding="utf8", newline="\n") as f:
        f.write(report)
        f.flush()
        os.fsync(f.fileno())

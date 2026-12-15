"""Write a private Markdown comparison after independently auditing an ablation."""
import argparse
from itertools import groupby
import os
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from audit_export import audit, require


def label(name):
    # Keep prompts, responses and free-form text out of rendered reports.
    require(re.fullmatch(r"[A-Za-z0-9_./:@-]{1,100}", name), "unsafe identifier")
    return f"`{name}`"


def change_counts(details, index):
    """Separate the final decision from a different draw of the same reader."""
    rows = {}
    for run, (submission, _) in zip(details["experiment"]["runs"], details["observations"]):
        rows[run["repetition"], run["variant"]] = {
            key: list(group) for key, group in groupby(submission["calls"], key=lambda c: c["task"])
        }
    corrected = regressed = reader_delta = 0
    plan = details["plan"]
    for repetition in range(1, plan["repetitions"] + 1):
        for task in plan["tasks"]:
            calls = rows[repetition, 0][task["id"]]
            control = rows[repetition, index][task["id"]][0]
            embedded = calls[index - 1]["output"] == task["expected"]
            final = calls[-1]["output"] == task["expected"]
            solo = control["output"] == task["expected"]
            corrected += final and not embedded
            regressed += not final and embedded
            reader_delta += embedded - solo
    return corrected, regressed, reader_delta


def render(directory, seal):
    details = {}
    audited = audit(directory, seal, details)
    require("ablation" in audited, "expected an ablation export")
    report = audited["ablation"]
    plan = details["plan"]
    n, reps = len(plan["tasks"]), plan["repetitions"]
    unit = "repetition" if reps == 1 else "repetitions"
    lines = [
        "# Panel and standalone readers",
        "",
        f"Private comparison for experiment {label(report['experiment'])}.",
        f"The audit checked {n} distinct tasks across {reps} {unit} per configuration.",
        "",
        f"Export SHA-256 `{seal}`",
        "",
    ]
    if report["parent"]:
        lines.extend([f"Linked replay of {label(report['parent'])}. The cases were reused.", ""])
    if report["status"] != "measured":
        lines.append("Inconclusive. Check runtime consistency and finish reasons before comparing results.")
        return "\n".join(lines) + "\n"

    arms = report["arms"]
    policy = plan["variants"][0]["panel"]["arbitration"]
    balanced = ("Each configuration ran equally often in all three positions."
                if report["order_balanced"] else "The three positions were not fully balanced.")
    lines.extend([
        "## Outcomes", "",
        f"The panel used {label(policy)} arbitration. {balanced}",
        "",
        "| Configuration | Correct | Calls | Generated tokens | p95 task time (ms) | Eligible |",
        "| --- | ---: | ---: | ---: | ---: | --- |",
    ])
    for arm in arms:
        tokens = arm["generated_tokens"] if arm["generated_tokens"] is not None else "unknown"
        eligible = "yes" if arm["eligible"] else "no"
        lines.append(f"| {label(arm['name'])} | {arm['correct']}/{n*reps} | {arm['calls']} | "
                     f"{tokens} | {arm['p95_task_us']/1000:.3f} | {eligible} |")
    lines.append("")
    if report["frontier"]:
        names = ", ".join(map(label, report["frontier"]))
        lines.append(f"The accuracy and call-count frontier contains {names}. "
                     "No eligible alternative improves one of these measures without worsening the other.")
    else:
        lines.append("No configuration met all eligibility criteria.")
    lines.extend([
        "", "Generated tokens are provider reports. Task time sums serial call intervals and "
        "excludes provisioning and evaluation. Neither measure determines the frontier.",
        "", "## Where correct answers changed", "",
        "Each row compares the panel with one standalone reader. Corrections and regressions compare "
        "the panel's final answer with the same reader's proposal inside the panel. "
        "The reader difference counts correct proposals inside the panel minus correct standalone answers. "
        "The net difference equals corrections minus regressions plus the reader difference.",
        "",
        "| Reader | Corrections | Regressions | Reader difference | Net difference | Extra panel calls |",
        "| --- | ---: | ---: | ---: | ---: | ---: |",
    ])
    for index, contrast in enumerate(report["contrasts"], start=1):
        plus, minus, reader = change_counts(details, index)
        delta = contrast["paired"]
        net = delta["accuracy_delta"]["numerator"]
        require(plus - minus + reader == net, "inconsistent decomposition")
        lines.append(f"| {label(contrast['control'])} | {plus} | {minus} | {reader:+d} | {net:+d} | "
                     f"{delta['call_delta']:+d} |")
    lines.extend([
        "", "A changed answer can reflect sampling or service conditions. This arithmetic cannot "
        "establish why it changed.", "", "## Paired tasks", "",
        "Each distinct task contributes one win, loss or tie based on total correct answers across "
        "repetitions. The two-sided sign test excludes ties and assumes independent, equally likely "
        "win and loss signs. These two comparisons are unadjusted and descriptive.", "",
        "| Reader | Panel wins | Panel losses | Ties | Exact p | Reader outputs changed |",
        "| --- | ---: | ---: | ---: | ---: | ---: |",
    ])
    for contrast in report["contrasts"]:
        delta = contrast["paired"]
        p = delta["exact_sign_test"]
        lines.append(f"| {label(contrast['control'])} | {delta['task_wins']} | {delta['task_losses']} | "
                     f"{delta['task_ties']} | {p['numerator']}/{p['denominator']} | "
                     f"{contrast['reader_output_changes']}/{n*reps} |")
    lines.extend([
        "", "### Correct answers by task", "",
        f"| Task | {label(arms[0]['name'])} | First reader alone | Peer alone |",
        "| --- | ---: | ---: | ---: |",
    ])
    first, peer = report["contrasts"]
    for a, b in zip(first["task_counts"], peer["task_counts"]):
        lines.append(f"| {label(a['task'])} | {a['panel_correct']}/{reps} | "
                     f"{a['control_correct']}/{reps} | {b['control_correct']}/{reps} |")
    return "\n".join(lines) + "\n"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--expect", required=True)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    report = render(args.directory, args.expect)
    with open(args.output, "x", encoding="utf-8", newline="\n",
              opener=lambda path, flags: os.open(path, flags, 0o600)) as out:
        out.write(report)

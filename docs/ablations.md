# Does the panel earn its extra calls?

A panel's second reader can be correct even when the first reader needs a correction. The second reader's recorded proposal alone cannot tell you how that reader would perform in a separate run. An **ablation** measures the contribution of part of a system by running a comparison with that part removed.

Isobench compares the complete [panel](panels.md) with the first reader alone and the peer alone. All three configurations run on the same reserved cases. Isobench fixes both comparisons before the first assignment. No search winner determines which controls get measured.

## Run the example

1. Configure the local chat service and private profile in the [adapter guide](adapters.md). Use the adapter from this release. It must support both `panel` and `reader`.
2. Copy [ablation.json](../examples/ablation.json) outside the checkout. Replace `example-model` with the served identifier. Keep the profile, controller, journal and exports private.
3. Preview the expanded plan. In the commands below, substitute the paths to your profile and design for `PROFILE` and `DESIGN`.

```sh
isobench --adapter PROFILE plan DESIGN
```

Inspect `plan.variants`, `order` and `budget`. The example has six tasks, three repetitions and three configurations. Each panel task can consume three calls. Each control needs one. The total ceiling is nine runs, 90 calls and 11,520 requested output tokens. Every run also requires a separate evaluation. The preview checks the specification without opening the controller database. Admission checks case availability.

Use the preview's `plan_sha` and `backend` for `PLAN_SHA` and `BACKEND`. To inspect the first run and its evaluation before continuing, pass `--steps 2`. Omit the flag to run the complete trial.

```sh
isobench --adapter PROFILE run DESIGN --expect PLAN_SHA --expect-backend BACKEND --steps 2
isobench show ID
isobench --adapter PROFILE resume ID
isobench verify ID
isobench qualify ID
```

Use the returned `experiment_id` for `ID`. With a lost connection, find the experiment using `list` and reconcile it under its existing identity. A caller can also pin a unique `--command-id` and replay the original admission without advancing the experiment. Use `cancel ID` between assignments to stop remaining work. Cancellation consumes the reservation.

## What is held constant

Start with an `ablation/1` plan containing one panel, its examples, validation tasks only and explicit eligibility criteria. Reserve the names `first_only` and `peer_only` for the generated controls. The controls inherit the panel's model, per-call token cap, example order and corresponding reader instruction.

| Configuration | Inference per task | Input |
| --- | --- | --- |
| Panel | Two or three calls | Two reader contexts and, when required, an arbiter context |
| `first_only` | One call | The original first reader's complete message array |
| `peer_only` | One call | The original peer's complete message array |

The controls run as separate assignments with their own submissions and independent scoring. The controller reconstructs each expected context and checks its message digest. Different outputs from identical declared inputs are allowed and counted. A digest alone cannot establish what an untrusted adapter actually sent.

The saved plan and its digest include the three expanded variants. If you supply an expanded plan, both controls must match the generated configurations exactly. Use fresh validation texts for a new trial. The [case history rules](studies.md#reuse-migration-and-trust) cover ordinary experiments, studies, training examples and ablations in this controller directory. Two texts that differ only in case or whitespace count as the same input. The operator can inspect assigned cases and evidence. The controller cannot detect exposure outside its history.

## How the order rotates

| Repetition | First position | Second | Third |
| --- | --- | --- | --- |
| 1 | Panel | First reader | Peer |
| 2 | First reader | Peer | Panel |
| 3 | Peer | Panel | First reader |

This cycle repeats. In each full cycle every configuration occupies each position once. Other repetition counts are valid and leave `order_balanced` false. This is a deterministic rotation. It does not randomize task order or eliminate carryover, caching, server drift or sampling variability. The field describes the planned schedule. Check completion separately.

## Read the comparison

Look for `summary.ablation` in `verify` or `check`. A measured result requires a concluded experiment, full independent scoring, consistent runtime and hardware descriptions and normal stops. Incomplete coverage, a cancellation, a runtime mismatch or an abnormal finish leaves the comparison inconclusive. No partial comparison or frontier is shown. A fully measured arm can still fail its accuracy, latency or per-task call threshold.

* `arms` records correct answers, actual calls, generated tokens, p95 task time and eligibility. Missing token usage stays unknown.
* `frontier` lists eligible configurations for which no eligible alternative has at least as many correct answers and at most as many calls with a strict gain in either. Equal configurations on these two measures can both appear. The list can be empty. Token usage and latency are reported separately. The controller never promotes a configuration automatically.
* `contrasts` always compares the panel against each standalone reader. Positive accuracy deltas favor the panel. Positive call and token deltas mean the panel used more. `reader_output_changes` counts differences between each embedded proposal and its corresponding standalone prediction, including changes between two wrong answers.
* `task_counts` records the number correct for each configuration by task across repetitions. Each distinct task contributes one win, loss or tie. The paired exact sign test uses the same assumptions as [study analysis](studies.md#interpret-a-decision). Both comparisons are descriptive and unadjusted for multiple testing.

Use `reproduce ID` with the original adapter and executable for a linked replay. The new record has a parent and reuses the same cases. Use a fresh design for a new independent sample. The `select` command requires search cases and cannot rank an ablation.

## Verify and explain the result offline

Choose a new private directory for `DIRECTORY` and save the returned `export_sha` separately as `EXPORT_SHA`.

```sh
isobench export ID DIRECTORY
isobench check DIRECTORY --expect EXPORT_SHA
python -I -B tools/audit_export.py DIRECTORY --expect EXPORT_SHA
python -I -B tools/ablation_report.py DIRECTORY --expect EXPORT_SHA --output REPORT.md
```

The export binds the report to the plan, execution order, requests, submissions and verdicts. The Rust checker recomputes the report. The Python auditor independently reconstructs both controls, verifies the prompts and recalculates the results for a complete matrix. The optional report writer performs that audit before creating a new Markdown file. It refuses to overwrite an existing file. The report contains task identifiers, measurements and digests. Treat it as private even though it omits raw task texts, predictions and answer keys.

The Markdown report breaks the net difference in correct answers into two comparisons. First, count how often the panel corrected or spoiled the embedded reader's answer. Then compare the embedded reader's correct count with the standalone reader's count. Adding those differences gives the panel's net gain over the standalone reader. For example, if the panel corrected two errors and introduced one while the embedded reader scored one fewer correct answer than its standalone counterpart, the net difference is zero. This identity describes the observations. It cannot identify the cause of any difference.

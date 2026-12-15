# Prospective optimization studies

Use a study when you want to know whether an improvement found in a search holds up on fresh examples. Use a regular experiment for exploratory comparisons or to repeat a known matrix. The study controller commits to one choice before any confirmation assignment. It never deploys a configuration.

## Run a study

Start with [the reference design](../examples/study.json). It needs only the release executable. Use the same private controller directory throughout. In these commands replace uppercase placeholders with values from the preceding JSON responses.

```sh
isobench study plan examples/study.json
isobench study run examples/study.json --expect DESIGN_SHA --expect-backend BACKEND --search-only
isobench study list
isobench study show STUDY_ID
isobench study resume STUDY_ID
isobench study verify STUDY_ID
```

1. The preview returns `design_sha`, `backend` and `budget_ceiling`. It checks the design without opening the database. The controller checks case availability at admission.
2. Admission saves the design, registers the training and search inputs, and reserves every validation case. All variants run on search tasks alone. The optimizer receives only the search record, objective and criteria.
3. When a challenger qualifies, the controller saves the choice and the confirmation plan in one transaction. With `--search-only`, inspect `choice` and `phase` before resuming. At this pause `phase` is `confirmation`, `settled_operations` is zero for that phase and `decision` is null. If there is no winner, the study concludes without a confirmation experiment.
4. Resume runs the selected challenger first and the original baseline second on validation tasks only. This reverses their search order. It cannot eliminate time or order effects. Each workload has a separate evaluation assignment. The controller records one decision and its supporting run and receipt digests.

Omit `--search-only` to continue directly after selection. For a client that may lose the initial response, supply a unique `--command-id` of 32 lowercase hexadecimal characters to `study run`. Repeating it with the same design, backend and pause flag returns the current study.

After an interrupted search, use `study resume STUDY_ID --search-only` to stop at the choice. Plain `study resume STUDY_ID` continues through the decision. Use `study cancel STUDY_ID` to cancel remaining work between assignments. Uncertain external operations still require reconciliation. Manage both child experiments through study commands until the decision is recorded. The confirmation experiment has no search cases, so the ordinary `select` command cannot rank it.

## Write a design

A `study/1` document wraps an `experiment/1` plan and one `goal`. Put the baseline first and one to seven challengers after it. Include search and validation tasks, training examples and a `criteria` object. For chat or review workloads, pass `--adapter PROFILE` before `study` during planning, execution and resumption. See the [adapter guide](adapters.md).

| Goal | What must improve over the baseline |
| --- | --- |
| `maximize_accuracy` | Strictly more correct answers |
| `minimize_calls` | Strictly fewer calls with at least as many correct answers |
| `minimize_tokens` | Strictly fewer reported generated tokens with at least as many correct answers |

Search ranks eligible improvements by the selected resource cost where applicable, then by descending correct answers, then by declaration order. There is no second round with another challenger. The original baseline can serve as the comparator even if it falls short of the eligibility thresholds. It must meet the thresholds to be recommended.

The controller applies all three criteria separately in each phase. An eligible configuration must reach `min_accuracy_bps` (10,000 means 100%), use at most `max_calls_per_task`, finish calls normally and have a nearest-rank p95 no higher than `max_p95_us`. Task duration sums serial call intervals for one task in one repetition. Provisioning, gaps between calls and scoring are excluded.

Token optimization requires an external adapter and complete reported generated-token counts for the compared configurations. Missing usage stays unknown. The controller has no independent billing meter. The call objective counts recorded prediction and review calls. Neither cost objective measures monetary cost or energy.

The combined budget allows at most 32 runs, 128 calls and 65,536 requested output tokens. The run ceiling is `repetitions × (variants + 2)`. Each repetition reserves two runs for confirmation. Call and token ceilings conservatively include every variant on every task. A workload and its independent evaluation count as one run. Deployments must enforce their own capacity and spending limits.

[Cooperative panels](panels.md) reserve three calls per task. The decision uses the actual call count, including any skipped arbitration. A single three-call task exceeds a two-call qualification threshold even when other tasks require fewer calls. The optional `panel` measurements describe each role and the effect of arbitration. They are recomputed during verification.

## Interpret a decision

| `decision.outcome` | Interpretation |
| --- | --- |
| `confirmed` | The chosen challenger also met the criteria and improvement rule on the reserved cases. |
| `retained` | The challenger did not repeat a qualifying improvement. The baseline passed the criteria. |
| `no_eligible_change` | Neither a qualifying improvement nor an eligible fallback was available. |
| `stopped_after_search` | No eligible challenger improved on the baseline in search. No confirmation ran. |
| `inconclusive` | The comparison could not be established. Inspect coverage, cancellation, runtime and usage. |

Check `choice.metrics` for search and `decision.metrics` for confirmation. A comparison requires complete assessments and matching runtime and hardware descriptions. These descriptions depend on the adapter. The reported deltas subtract the baseline from the challenger. An accuracy delta of 2/6 means two more correct answers in six decisions.

For each validation task, compare the two counts of correct answers across repetitions. Each task contributes one win, loss or tie. The exact two-sided sign test omits ties and reports a rational probability under independent, equally likely win and loss signs. With no discordant tasks it returns 1/1. This measures accuracy differences only. It does not test cost savings, establish equivalence, correct for repeated studies or control promotion. Treat the recommendation as descriptive of the observed cases.

## Reuse, migration and trust

The first write with this version upgrades database schemas 1 and 2 to schema 3. Finish outstanding work with the original executable first. Preserve a consistent backup of the entire controller directory and the old executable while the controller is stopped. Older executables cannot open the upgraded database.

The version 1 migration checks prior plan digests and indexes task and training texts, including unfinished experiments. A missing or damaged prior plan blocks that step. Version 2 already has this index. Version 3 adds a record of which [ablation experiments](ablations.md) reserved each validation text. Read-only inspection of earlier records does not upgrade the database.

Validation texts for a new study or ablation must be new in this controller directory. The material index lowercases text and collapses whitespace before hashing. Changing identifiers or benchmark names cannot restore freshness. While a study or ablation is active, its reserved cases are also unavailable to ordinary experiments. After conclusion, including cancellation or early stopping, those texts remain ineligible for fresh validation. A linked replay of a completed ablation explicitly reuses its cases. Use new cases for an independent sample. Use the original evidence for offline rechecking.

The trusted operator can see the full design and answer keys. Search workers receive only their own inputs. The controller cannot detect paraphrases, information embedded in instructions, prior model training, other installations or a rollback of local state. Keep a single authoritative history for a research project.

## Verify without a model

Choose a new private export directory outside the checkout and save the returned `study_sha` separately.

```sh
isobench study export STUDY_ID DIRECTORY
isobench study check DIRECTORY --expect STUDY_SHA
python -I -B tools/audit_study.py DIRECTORY --expect STUDY_SHA
```

The root manifest binds the design, choice, decision and child export digests. The Rust checker can verify concluded studies including cancellation and early stopping. The optional Python auditor requires two complete, comparable phases. It independently checks predictions, verdicts, phase membership, provenance, ranking, paired measurements and the recommendation. Neither checker can establish historical freshness or authenticate the producer from an export alone. Exports contain prompts, answer keys and outputs. Keep them private.

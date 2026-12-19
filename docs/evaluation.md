# Evaluation and reassessment

A run records what executed. A checked judgment records what a particular
method could establish from the preserved inputs. A charge remains attributable
to the assignment that incurred it, even if the judgment changes later.

## Inspect an evaluation

Start with a [governed experiment](experiments.md). In the following examples
replace the capitalized arguments with values from the command output.
Keep the controller directory, reports and exports private.

```sh
"$app" experiment show EXP
"$app" experiment evaluation-report EXP EVALUATION
```

The run row retains the original evaluation and its submission seal
(`target`). The `evaluations` list includes the activity, method digest,
criterion, predecessor, reason, input digest, gap and verified report digest.
Use `assessments` to look up a target and verdict, then follow the `selected`
assessment ID and `predecessor` in `result_revisions`. Private reports require
current read and evaluate authority. Readback reconstructs the expected
report from the verified history and checks the exact protected bytes.

The report contains the method pins, scope, evidence reference, limitations,
funding reference, operations, request digests, raw findings, checker response
and effective judgments. Treat all method-supplied details as untrusted and
potentially sensitive. The executor receives only the workload plan. The
assessor receives the frozen reference inputs. The checker receives them
only when the installation permits it.

A missing or changed publication, missing required milestone or absent
submission gives an inconclusive result with a gap. No method consumes an
unverified handoff. A disagreeing checker preserves the original finding
and the disagreement. The effective verdict is inconclusive. A rejected,
interrupted or invalid method response leaves that activity unverified.
No result revision can use a failed publication. Neither outcome changes
execution, attribution, held capacity or unresolved service charges.

## Approve a method

The built-in diagnostic path pins the method name, role digests, controller,
plan and key in the original definition. It uses the method name as criterion
and reports unverified qualification. For a reviewed original method, add
`evaluation` to the operator installation before freezing the experiment.
Every reassessment requires an explicit approval. Example structure with
illustrative values to replace before use follows.

```json
{
  "evaluation": {
    "file": "review-evidence",
    "approval": {
      "revision": "comparison.2",
      "criterion": "classification.1",
      "scope": "submission",
      "scope_sha": "EVALUATION_SCOPE",
      "rule": "latest_checked",
      "issuer": "local-reviewer",
      "limitations": "Only for the specified workload and reference set",
      "evidence_sha": "EVIDENCE_SHA256",
      "expires": 1800000000,
      "assessor_sha": "ASSESSOR_SHA256",
      "checker_sha": "CHECKER_SHA256",
      "checker_key": true,
      "corrects": null
    }
  }
}
```

Use the `evaluation_scope` from a preview of the same plan and key, or
`approval.scope_sha` from the original report. It binds the exact workload
and protected reference inputs. A scoped approval must cover every selected
coordinate. Use a single matching configuration if settings vary. The file
is relative to the installation. Supply a real, nonempty review record
and its SHA-256, matching role bytes and an expiry in Unix seconds.
Review the module independently before installation. The operator controls
the trust decision. Hash matching alone cannot establish the quality of a
review, independence of the implementations or operational suitability.

## Issue a separate evaluation

Use an authorized operator with administer, read and evaluate authority to
commission work. Select the same workload method in the profile. Only the
assessor and checker need executable modules for reassessment. A retired
workload adapter can be absent. Use the latest evaluation ID for `PREVIOUS`
and the original submission seal for `SEAL`.

```sh
"$app" --profile "$review" experiment reassess EXP RUN --previous PREVIOUS --target SEAL --kind repeat --funding review --reason "Check reproducibility"
"$app" --profile "$review" experiment evaluate EXP NEW_EVALUATION
"$app" experiment evaluation-report EXP NEW_EVALUATION
```

The first receipt returns `references.evaluation` for `NEW_EVALUATION`.
Delivery of the same command ID returns the same receipt. Continue work
with a fresh command ID. Evaluation requires resume and evaluate authority.
It takes up to two steps. Use `--steps 1` to separate the two assignments.
Each role goes through the same position, budget, authorization, activation,
expiry, isolated supervisor and journal checks as the original roles.
The original experiment limits still apply. The funding label cannot increase
them. A concluded experiment retains its recorded findings. Cancelled
experiments cannot commission evaluations.

| Kind | Rule |
| --- | --- |
| `repeat` | Same criterion, scope, revision and role digests as the method of record. |
| `correction` | Same criterion and scope. Set `corrects` to the previous method digest and supply a changed, reviewed revision that restores the specified method. |
| `exploratory` | New criterion, changed scope or exploratory comparison. Leave `corrects` null. The method of record and credited tasks remain unchanged. |

## Stop an open evaluation

If approval expires before dispatch or between roles, no further role can
start under that approval. Use the experiment's `cancel` authority to close
just the open evaluation, including a reassessment after conclusion.

```sh
"$app" experiment cancel-evaluation EXP EVALUATION --command-id COMMAND_ID
```

The framed request is `evaluation.cancel/1` with `experiment` and
`evaluation`. Use a fresh command ID and retain it for receipt recovery.
The target must belong to this experiment and have a verified workload
handoff. Cancellation needs no profile or live method approval. It leaves
the experiment, findings, sealed work and earlier reports intact. An
already staged reply is preserved. A staged failure retains its reason.
A file without a committed report receipt cannot select a result.

The controller returns unused allocations. Consumed funds and unresolved
commitments remain attributable. An activated role without confirmed
cessation retains its method reservation pending reconciliation. Check
`experiment obligations EXP` separately. Replaying the same command ID
with read authority retrieves the receipt. A new cancellation of a
closed evaluation fails.

## Choose the next method and interpret results

Use the last commissioned evaluation as `--previous`, including a
cancelled, failed or exploratory evaluation. The most recent original or
approved correction supplies the method of record for that run. A correction
changes this method at commissioning even if it never publishes. To retry
it, obtain fresh approval for the same method, omit `corrects` and request
`repeat`. To change it again, name that method digest in `corrects`.

The result history advances only upon verified report publication. A new
nonexploratory revision links to the preceding published nonexploratory
result for its target and criterion, skipping failed, cancelled and
unfinished evaluations. Exploratory results remain separate.

The supported rule, `latest_checked`, selects one published assessment
per target and criterion. An inconclusive result can supersede an earlier
pass. The original revision stays addressable. The `diagnostic_passing_tasks` projection
groups passing, current, nonexploratory task judgments by planned run and
task. Retries share this counting unit. A run-level finding never adds
task credit. The compatibility field `credited_tasks` is the same diagnostic
list. A single passing judgment suffices, including an unqualified method
or a partial set of criteria. Neither field establishes verified work.
For [verified work metrics](measurement.md#count-verified-work), require
a separately authorized qualification against the selected report and method
digests. A replacement report needs its own evidence of qualification.
Metric eligibility requires separate evidence of qualification and
independence. No rate or statistical comparison is implied.

## Input and response contracts

The input digest binds the run, definition fingerprint, seal and manifest
digest. Each selected attempt also binds the entire manifest attempt entry,
including the source operation and boundary. The controller validates the
authenticated response against the pinned request and the database enforces
the attempt, target and evaluation references together.

- `submission` keeps the original `method/1` target and ordered findings for
  produced task IDs, or one run finding for a taskless plan. Only the final
  submission can support these task verdicts. A selected intermediate
  attempt without its own finding is explicitly inconclusive.
- `attempts` and `run` use an `evaluation/1` body containing `run`, `scope`,
  `method_sha`, `criterion`, `inputs` and the original `subject`. The checker
  receives the body paired with the assessment. Echo `inputs.input_sha`
  as the assessment target. For attempts, return one finding per entry
  in `inputs.attempts` in order, with that entry's target digest in the
  finding's `task` field. For run scope return a single null task. Each
  finding carries a verdict and method-specific supporting detail.

## Recovery

A verified checker response is recorded before protected report publication.
If publication is interrupted, continue with `experiment resume` for an
original evaluation or `experiment evaluate` for a reassessment. The
finalizing activity uses the stored response without reissuing tests.
Conflicting bytes fail closed. Keep the original files and investigate
the conflict. A fresh evaluation uses a fresh report identity. A workload
export contains its original method record only. Preserve the full private
installation for later evaluations and their verification.

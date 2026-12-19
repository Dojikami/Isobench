# Analyze and compare experiments

A finding answers a question about one or two **specific measurements**.
The left experiment owns the revision and supplies the reference. Match a
second experiment by combination and repetition to estimate a paired
difference. [Replication](replication.md) creates a fresh experiment from
an identical local plan. For an intentional change, start a separate
experiment under the selected configuration.

## Select the population

Use the same private home and protected checkpoints throughout. After
[computing a measurement](measurement.md), find its ID and check its
scope, qualification, coverage, time boundaries and reporting perspective.

```sh
isobench experiment show LEFT
isobench experiment measurements LEFT
isobench experiment measurement LEFT LEFT_CUT
```

Include all planned repetitions. The stored selection records the plan
preview, original coordinates, executions, retry predecessors, outcomes,
publication references and observed admissions. The cut pins the original
coverage, sources, clocks, task judgments, accounting context and
dependencies applicable to that metric. Even a reading collected for one
run can carry **whole-experiment context**. Do not distribute the cut as
an isolated reading.

Save this example as `study.json`, substituting the actual IDs. Use two
experiment-wide work cuts with the same counting rules and qualifications.

```json
{
  "schema": "analysis/1",
  "name": "accepted",
  "revision": 1,
  "reason": "Compare independently reviewed tasks across replications",
  "measurement": "LEFT_CUT",
  "comparison": {"experiment": "RIGHT", "measurement": "RIGHT_CUT"},
  "value": "count",
  "tolerance": "0",
  "treatments": []
}
```

Omit `comparison` for a descriptive analysis. The command returns a
receipt with `references.analysis` and the canonical revision digest
`references.sha`. Use a fresh command ID per write. The framed equivalent
is `analysis.create/1` with `experiment` and `specification`.

```sh
isobench experiment analyze LEFT study.json --command-id COMMAND_ID
isobench experiment analysis LEFT ANALYSIS
isobench experiment analysis LEFT ANALYSIS --detail
isobench experiment analysis LEFT ANALYSIS --replay
```

Read the `finding.status` and `current_limitations` together. A
`comparable` or `descriptive` finding is scoped to its inputs at the
recorded cutoff. A subsequent correction, additional execution,
superseding revision, changed coverage or essential collection hold can
make the recorded finding unusable. An `incomparable` finding lists
`offending_fields` and withholds the estimate. Missing or altered evidence
blocks normal read and replay.

## Choose a value and controls

| Input | Selection |
| --- | --- |
| Work | Use `count` or `rate`. Follow the metric's criteria, eligibility and original, retrospective or actual perspective. An interval cannot span unrelated process clocks. |
| Per-run observation | Use `value` on a metric grouped by run. A retry makes a single-run value ambiguous. Use an appropriate aggregate or work definition. |
| Experiment observation | Use `value`. There is one aggregate, even with many runs. Operation readings must cover the population. |
| Action, actor or resource | Use `value` with the exact `group` string, such as `"inference"`. Shared meters remain resource totals. No per-run credit is inferred. |

The controller compares effective fields by default. Examples include task
and protected input identity, applied configuration, controller and role
pins, catalog graph, measured operation types and actors, source scopes,
collection limits, metric revision, units, precision, timing and selected
evaluation methods. Source registrations may use the corresponding fresh
run IDs. The actual definitions and measurement artifacts remain pinned.

For work, the controller also compares the conditions and limitations of
the applicable, eligible evaluation qualifications at each cutoff. It
matches them by combination, repetition, execution order within the
repetition, criterion, task and attempt. Swapping the same conditions
between repetitions or retries can change the result. The fields
`evaluation.qualification.conditions` and
`evaluation.qualification.limitations` report differences without
disclosing the proof text. The comparison uses exact text. Use consistent
wording for equivalent qualifications. Reviewer identity, evidence
references and renewal dates can differ. Each qualification still has
to satisfy the work metric's selection rules at its own cutoff.

List only the variables intentionally changed in `treatments`. Supported
fields are `config.FIELD` for one top-level setting,
`pins.inference.adapter_sha`, `pins.inference.model`,
`pins.inference.destination`, `pins.tool.adapter_sha`,
`pins.tool.destination`, `pins.roles.executor`, `pins.workload_sha` and
`pins.environment_sha`. Changing an adapter pin permits the entire
opaque adapter binding to differ. Review its private configuration
independently. A changed catalog graph, admission policy or evaluator
cannot be waived by naming the adapter. Unobserved treatments are flagged.
The [loopback comparison](../tests/test_analysis.py) varies the bound
backend and then adds an undeclared timeout change.

Supply additional reviewer observations in `controls` when relevant.
Each requires a source evidence digest, a fixed format, the two readings,
an inclusive qualification range and an absolute tolerance. For example,
substitute the SHA-256 of the retained overhead evidence here.

```json
{
  "field": "collection_overhead",
  "format": {"unit": "ms", "precision": 12, "scale": 2, "rounding": "half_even"},
  "minimum": "0.00", "maximum": "1.00", "tolerance": "0.05",
  "reference": "0.90", "candidate": "0.95", "evidence_sha": "EVIDENCE_SHA"
}
```

The controller checks these declared bounds. The reviewer establishes
the evidence's origin, applicability and completeness. Missing external
conditions such as background load, cache history or physical placement
remain outside the comparison guarantee. Treat effects as observations.

## Interpret the calculation

`paired_mean/1` reports each combination separately. It assigns equal
weight to included repetitions, subtracts reference from candidate within
each pair and reports the mean and observed minimum and maximum. The
range describes these samples only. A single pair provides no estimate
of variability. An aggregate has one sample. There is no significance
test or automatic ranking.

Use the source scale for `tolerance`. The only unit conversion is identity.
For example, a difference of `"0.02"` joules against a tolerance of
`"0.02"` is within tolerance. Comparison uses the unrounded mean difference.
The [decimal rules](measurement.md#define-and-compute-a-metric) apply.
Counts default to at least three fractional digits for the mean. Other
values inherit the output format. Optional `summary_format` must keep the
unit and at least the source scale. Overflow, invalid precision or inexact
division under exact rounding refuses the calculation.

The cohort shows the planned denominator, execution states across retries,
exclusions, available samples and selected task outcomes. A failed task,
a confirmed unattempted task or an explicit eligible uncertain judgment
contributes zero credit. A gap, dispute or unsupported task prevents an
estimate. A cancelled or absent repetition stays visible.
Diagnostic work remains diagnostic. A correction requires the independent
selection rule and fresh qualification of affected reports.

For a justified outcome-independent exclusion, use an entry like the one
below in `exclusions`. It applies to the same coordinate on both sides.
An aggregate cannot be disaggregated to apply an exclusion. Exclusions
from the original plan remain separately identified. Keep the rule,
evidence and review supporting each exclusion. The controller cannot
establish that a reason was chosen independently of the observed outcome.

```json
{"combination":1,"repetition":2,"rule":"maintenance","reason":"Scheduled instrument outage","evidence_sha":"EVIDENCE_SHA"}
```

For a versioned baseline, attach a `baseline` object with `revision`,
`provenance_sha`, `validation` and an optional external `decision` ID.
`estimated` and `external` baselines are references only. `reviewed`
records the analyst's declaration of suitability. A finding cannot promote
a baseline or authorize a decision.

## Inspect evidence and correct a finding

The detail view includes the specification, field matches, selection IDs,
formats, per-repetition values, exclusions and exact measurement pins.
Condition flags indicate equality to the reference. Protected field values
and their individual digests stay private. Use each input's own experiment
and measurement ID to inspect its data. Follow selected judgment references
to the [protected report](evaluation.md), or observation keys to retained
source, sequence, offset, batch and event digests. Raw evidence transfer
requires a separate authorized [export](recovery.md#exchange-a-result).

```sh
isobench experiment measurement LEFT LEFT_CUT --replay
isobench experiment evaluation-report LEFT EVALUATION
isobench experiment impact LEFT method METHOD_SHA
isobench experiment impact LEFT measurement LEFT_CUT
isobench experiment impact LEFT experiment LEFT
```

Impact is scoped to the specified experiment. Check each affected scope.
Supported keys are `experiment`, `measurement`, `metric` (definition SHA),
`source`, `batch`, `operation`, `run`, `planned`, `manifest`, `method`,
`report`, `qualification` (proof SHA), `evaluation`, `target`, `assessment`,
`criterion` and `result`. Method lookup includes evaluations and targets,
even before measurement. Indexed cuts can be located even after evidence
loss. If an older index cannot answer the query, the controller checks
the original cut on demand. Inspect `unverified_legacy_cuts` before relying
on the scope. Withhold use until all evidence is verified.

Impact includes context. A work cut retains the original evaluation that
sets the time boundary even when a reassessment supplies the judgment.
An evaluation without selected judgments can still contribute its method
and report. A registered run can have no observation yet. A later analysis
of that cut may also refer to a newly recorded operation, manifest or
original evaluation. In that case the finding can appear in `analyses`
without a corresponding entry in `measurements`. Follow each link at
its own cutoff before interpreting what was credited.

To correct an analysis, review affected submissions, comparisons and
baseline decisions. Reassess and qualify consistently. Compute new cuts,
then retain the analysis name, value and experiment pair, increment
`revision`, set `previous` to the prior analysis ID and record a new
reason. A stale predecessor cannot create a fork. The previous ID always
addresses the original revision.

Keep the same named metric and quantity on each side. Changes to the
event, unit, time boundary names, grouping, attribution, selected group,
source coverage (run, action, resource, capture and multiplicity), work
criteria or excluded coordinates require a new named series. An
independently qualified series cannot be downgraded to diagnostic work.
A revised reduction, corrected evaluator, renewed proof, retrospective
selection or revised exclusion evidence for the same coordinates can
support a correction. The controller checks these structured fields.
Reviewers still need to assess the scientific intent of a change.

## Authority and limits

Grant [read and analyze](governance.md) on every selected experiment.
Work selections and judgment traces also require evaluation access.
These checks apply to the receipt, findings, details and impact queries.
Restricted linked experiments can block an entire query. The local owner
can additionally use `--replay` to repeat measurement reductions, supplying
the exact approved profile for an external reducer. Ordinary finding
inspection already verifies evidence, rebuilds the selected inputs and
checks the analysis arithmetic. No read authorizes dispatch or export.

Specifications are limited to 64 KiB, 32 treatments and 32 controls.
Canonical revisions are limited to 1 MiB. Revisions and replication
links are local records covered by installation recovery. The portable
format continues to exchange the authorized underlying selections only.
Keep free text and independent references suitable for the audience.
Use the [held-out fixture](independence.md) to check the distinction
between agreement, independent evidence and deployment qualification.

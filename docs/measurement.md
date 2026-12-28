# Observations and metrics

Use the experiment controller to register sources, publish observations and
compute immutable measurements. The workflow below uses a synthetic shared
meter. Give the represented researcher `meter` the [permissions](governance.md)
`read` and `collect` on the experiment. Use the local administrator for setup,
calculation and replay. Supply the usual private home and checkpoint location.
Replace `EXP` with the experiment ID. Keep the measurement ID for
[analysis, comparison and impact review](analysis.md). A reading tied
to one execution can still include experiment-wide context in its
measurement evidence.

For streamed requests, continuous resource windows and the joint
quality and hardware reduction, see [direct load qualification](load.md).

## Set a collection limit and register the source

Save each JSON document in its own UTF-8 file. Apply each setup document
with `isobench experiment measure EXP FILE`. For reliable redelivery, give
each change a distinct `--command-id` and retain the receipt. The first
document fixes the experiment's raw batch allowance in bytes. The reserve
stays available to essential sources when optional traces fill their share.

```json
{"schema":"collection/1","maximum":1048576,"reserve":65536}
```

The source fixes its collector, scope, clock, declared accuracy, supported
event kinds and priority. A numeric kind requires a format. A boundary with
no numeric value uses `null`.

```json
{
  "schema":"source/1",
  "registration":{
    "id":"probe","collector":"meter","resource":"board",
    "clock":"ticks","accuracy_ns":"100","priority":"essential",
    "kinds":{"energy":{"unit":"joule","precision":18,"scale":2,"rounding":"half_even"}},
    "qualification":{
      "issuer":"lab","conditions":"fixture only","limitations":"bounded",
      "evidence":"Known samples checked against a separate local reference",
      "evidence_sha":"0760e7475ec12bc14a616215c49a2bdfbbdca5626b788d2a79b2d2a96a9eb9a4",
      "expires":2000000000
    }
  }
}
```

Use real, independently reviewed evidence for the intended conditions and
uncertainty before relying on a source. The example proof only exercises the
protocol. Each proof contains the SHA-256 of the exact UTF-8 evidence text,
an issuer ID, conditions, limitations and an expiry in Unix seconds. Keep
each text field within 2,048 bytes. Keep sensitive details outside these
documents. The owner vouches for the issuer, the evidence and its scope.
The controller checks the digest and validity window. It cannot certify a
physical instrument, the truth of a statement or separation of people behind
represented actors. A collector cannot issue its own source proof. Sources
without qualification can retain observations. Their metrics are unsupported,
as are measurements based on readings received after qualification expiry.

For operation scope omit `resource`. Set `run` on the source to restrict
collection to one execution or omit it for experiment scope. Each event then
requires a matching run and operation ID. An optional request reference must
match the operation ID or request digest. The controller resolves the actor,
assignment, task links, reservations and dependencies. A resource-only source
cannot name an operation. Cross-host ordering needs explicit dependencies.

## Deliver and acknowledge

Save these lines as `samples.jsonl`.

```jsonl
{"schema":"observation/1","source":"probe","seq":"1","resource":"board","clock":"ticks","t_ns":"1000000","event":"energy","value":"1.25","unit":"joule"}
{"schema":"observation/1","source":"probe","seq":"2","resource":"board","clock":"ticks","t_ns":"2000000","event":"energy","value":"0.45","unit":"joule"}
```

Deliver the batch, save the closure below as `close.json`, then inspect
the acknowledgement and inventory.

```json
{"schema":"close/1","source":"probe","tail":"2"}
```

```sh
isobench --on-behalf-of meter experiment ingest EXP probe samples.jsonl
isobench --on-behalf-of meter experiment measure EXP close.json
isobench experiment measurements EXP
isobench experiment measurements EXP --detail
```

Use `experiment measurements EXP` to find source registrations, configured
storage limits, metric definitions, measurement IDs and qualification
history. This administrative inventory leaves independent confirmation
eligibility unchanged.

Add `--detail` to check observation coverage before computing a measurement.
Only the detailed view shows each source's predecessor (`sources[].previous`).
It also shows batch counts, retained bytes, preparation time, current storage
use and collection failures. A newly registered source with no activity
reveals no Result. Once collection records observations, gaps, a closure
or a break, a represented read can reveal a Result. The controller records
possible delivery before returning the details. If the reader can influence
selection, this affects [independent confirmation](optimization.md#record-earlier-results).
To read one calculation, continue to use `experiment measurement EXP ID`.

The framed command uses `measurement.apply/1` with `experiment` and `change`.
For ingestion the change is `batch/1` with `source` and a `data` string
containing the exact lines. During supervised work use `ingest` or a framed
batch, gap or closure. To report lost continuity during execution, submit
the replacement `source/1` with `previous` through the framed command as an
administrator. Schedule reductions while the controller is idle.

A batch contains 1–128 records, at most 128 KiB total and 4,096 bytes per
line including delimiters. Avoid blank lines. Sequence numbers are canonical
decimal strings from 1 through 4,096 per source. Use a new registration for
each subsequent window. Keep a durable spool until acknowledgement. Send the
same command ID and bytes after losing a reply. New commands can retry
overlapping ranges. Inspect the status of each record.

| Outcome | Meaning |
| --- | --- |
| `accepted` | First valid payload for this sequence. The controller can index it above a hole. |
| `delayed` | First valid payload fills an earlier hole or a missing tail after closure. |
| `duplicate` | Same decoded record at this source and sequence. No additional observation. |
| `conflict` | Different content at a used key or contradictory evidence for a declared loss. Retain the discrepancy and invalidate dependent metrics. |
| `lost` | Bytes could not be retained under the storage policy. Inspect the loss and coverage before advancing the collector. |

`through` covers the contiguous prefix including declared losses. Missing
ranges remain open for delivery. A closure fixes the expected tail, including
an empty stream with tail `"0"`. Without a tail the stream stays incomplete.
For irrecoverable holes, submit a change such as
`{"schema":"gap/1","source":"probe","first":"3","last":"4","reason":"spool_loss"}`
before closing at 4. The gap and source priority stay visible. If clock or
sequence continuity fails, register a fresh identity with `previous` and
`break_reason`. This marks the previous source broken. Never restart a
counter under its old ID.

The writer validates the full batch, publishes and reads back the protected
bytes, then commits offsets, digests, coverage, storage usage and the receipt
together. After a stop before commit, identical delivery can reuse intact
bytes. For interrupted commits follow [publication recovery](experiments.md#finish-an-interrupted-publication).
Replaying a command returns its historical decision. Fresh duplicate commands
recheck referenced bytes. A changed, linked or missing object fails verification.
The receipt's `batch_sha` identifies the submitted bytes. A duplicate-only
or lost delivery creates no new batch index.

The logical quota charges whole retained batches. Optional loss records gaps.
A contradictory payload, a continuity break or a recorded loss on an
essential source blocks the affected experiment. The controller commits the
hold together with the evidence, refuses new admission and activation and
stops active work through the existing supervisor checks. The interrupted
source determines priority even if its successor is optional. The hold
survives restart. Preserve any unresolved effects for reconciliation.

Use the coverage record to distinguish conflicts, broken continuity and
declared gaps. Contradictions retain both payloads when storage permits.
Optional source failures affect dependent metrics without imposing a hold.
A temporary hole awaiting delivery does not by itself establish loss.
No command clears an essential evidence hold.
Protect free space separately for the database, recovery, measurement outputs
and checkpoints. Corrupt storage or a failure to commit can prevent even a
gap acknowledgement. Stop and recover the installation in that case.
Per-source `prepare_us` covers validation and file preparation for retained
batches. It excludes database commit, publication of history and client delay.

### Use a sealed supervisor reading

Register a single-run source with `collector` set to `local`, `clock` set to
`sequence`, `accuracy_ns` set to `"0"` and `capture` set to the single numeric
kind. Supported fields are `completion_tokens` and `prompt_tokens` in `tokens`,
or `elapsed_us` and `service_us` in `us`, all at scale zero. Apply
`{"schema":"capture/1","source":"SOURCE"}` as the owner. This verifies the
original publication and supervisor event digests and closes the stream.
Only use fields present on every captured event that fit one batch. These
records have no usable time boundary. The caller cannot fill them manually.
A preserved provider counter still requires evidence of its reliability.

For mixed trajectories set the optional source field `action` to
`inference` or `tool`. Use one source per action and field. Both kinds
of child expose `service_us`. Inference also exposes the nested
`elapsed_us`, `prompt_tokens` and `completion_tokens`. Direct chat uses
the executor operation and its top-level elapsed time and token fields.
The service request digest, operation, original `capture_seq` and event
digest remain linked to each reading. Selected rows receive contiguous
source sequence numbers. An empty selection or missing field fails capture.
Omitting `action` preserves the original all-events interpretation.

For externally supplied action readings include `request` with the service
parameters digest or operation ID. The collector cannot assign a service
reading to an unrelated parent or a different action. Shared resource
meters cannot select an action. A source declaration alone provides no
independent observation guarantee.

## Define and compute a metric

Apply the following two documents in order. Each new definition of the same
name increments the revision by one. The initial example produces `1.70`
joules for the board, with no allocation to a user or run.

```json
{
  "schema":"metric/1",
  "metric":{
    "name":"energy","revision":1,"sources":["probe"],"event":"energy",
    "reduction":"sum","group":"resource","attribution":"shared","missing":"strict",
    "output":{"unit":"joule","precision":18,"scale":2,"rounding":"half_even"},
    "qualification":{
      "issuer":"lab","conditions":"fixture only","limitations":"bounded",
      "evidence":"Known samples checked against a separate local reference",
      "evidence_sha":"0760e7475ec12bc14a616215c49a2bdfbbdca5626b788d2a79b2d2a96a9eb9a4",
      "expires":2000000000
    }
  }
}
```

```json
{"schema":"compute/1","name":"energy","revision":1}
```

- Use 1–18 decimal digits of precision and scale 0–9 up to the precision.
  A value is a string with exactly the specified fractional digits. At scale
  zero omit the decimal point. No exponent, plus sign, leading zero padding,
  negative zero or JSON floating-point values. Ingestion rejects excess
  precision. Built-in calculations use checked integer arithmetic and one
  final rounding step. Choose `half_even`, `toward_zero` or `exact`. Inexact
  results under `exact`, overflow and out-of-range values fail the calculation.
- Choose `sum`, `mean`, `count` in events, `duration`, `rate`, `external` or
  `work`. Shared meters group by resource, one meter per resource and one
  reading per clock tick. For `operation` attribution group by `operation`,
  `run`, `actor` or `experiment`. With action-bound sources, use `group`
  set to `action` for separate totals. Use one total per operation and kind.
  Corroboration counts once. Differing reported totals invalidate a numeric
  reduction. Self-reported operation performance is unsupported.
- Use `strict` to withhold incomplete values. For untimed reductions,
  `available` can report estimates over available observations. Unknown,
  invalid and unsupported inputs remain distinct. Recorded charges and the
  maximum unresolved amounts remain separate from the measured values.
- For a duration, omit `event`, select `ns`, `ms` or `s` and supply a `timing`
  object like the one below. For a rate, select the numeric total via
  `event` and use its unit followed by `_per_s`. Pair boundaries on the same
  operation from one registered observer and clock. Declare both event kinds.
  Use `merge` for elapsed coverage or `sum` for cumulative intervals.

```json
{"start":"sent","end":"first","observer":"meter","clock":"ticks",
 "time":"event","max_error_ns":"100","overlap":"merge"}
```

With `time` set to `receipt`, also specify a reviewed `receipt_accuracy_ns`
bound as a positive decimal string in the metric. Receipt time is one
controller reading per batch. Source event time uses the registered accuracy.
Keep the original observer and source clock pins in either case. Missing
boundaries withhold a rate. Clock changes, regressing event time, ambiguous
boundaries or nonpositive durations invalidate timing. No cross-clock
subtraction or estimation through gaps is supported.

## Count verified work

Define a `work` metric with empty `sources`, no `event`, group `planned_run`,
attribution `planned_task`, strict missing data and output unit `tasks`.
Supply a `work` object, for example

```json
{"criteria":["classification.1"],"eligibility":"diagnostic","perspective":"original",
 "rate":{"unit":"tasks_per_hour","precision":18,"scale":3,"rounding":"half_even"}}
```

For each planned repetition, count a task once across retries if a selected
attempt on one target passes every criterion. Never combine passes on
different targets. Without such a pass, an ineligible required judgment
makes the task unsupported. A missing attempt record, missing verdict or
inconclusive verdict leaves the task inconclusive even if another criterion
failed. Failure requires a complete failure on every applicable eligible
attempt. Unattempted requires affirmative evidence of no attempt.

New selections record `complete_criteria/2`. Each judgment carries
`applicable`, derived from the verified approval scope and its preserved
input boundary. A submission-only method excludes intermediate tool
outputs, even when all attempts were preserved. A target outside any
required scope cannot satisfy the combined rule and contributes no
verdict or eligibility requirement. A missing judgment alone never
establishes exclusion. Gaps and absent submissions retain uncertainty.
Keep the original report and its limitations, including
`no_matching_finding`. Replay of unversioned M14 and `complete_criteria/1`
measurements keeps their original interpretations. Compute a fresh
measurement to apply the corrected rule.

Use the controller's first
work activation and last required original report receipt. Include waits,
verification and retry delays. Missing times or different controller process
clocks suppress the rate while keeping counts. `original` selects the original
results. `retrospective` uses the latest published nonexploratory selections
with original intervals. `actual` extends the end through selected later
verdicts. No cross-repetition weighting is implicit.

Diagnostic credit can include unqualified judgments. For `independent`
eligibility, require a separately reviewed, approved evaluation. A represented
evaluator with `read`, `evaluate` and `qualify` submits a `qualification/1`
document with `evaluation`, `method_sha`, `report_sha` and `proof` in the
format above. The issuer must match the reviewing actor and differ from
the approval issuer, execution and evaluation actors. Operator approval
alone, exploratory work and built-in diagnostic judgments are insufficient.
Qualifications expire and bind exactly one report. Reassessment cannot
inherit a previous report's qualification.

Renew an unchanged report by submitting `qualification/1` with the same
report and method digests, a fresh reviewed proof and a new command ID.
The controller repeats the authority and independence checks, appends a
revision and returns its number. Redelivery of the same command returns its
receipt. No execution or reassessment is required. Inspect `qualifications`
in `experiment measurements EXP` for reviewer and revision history.
New measurements select the latest revision and check its expiry at the
cutoff. An expired revision confers no independent credit. Replay verifies
the retained proof against the selected revision even after expiry or renewal.

Selecting a metric never changes
the [method of record or result revisions](evaluation.md).

## Verify a calculation

Use the measurement ID in the compute receipt.

```sh
isobench experiment measurement EXP ID
isobench experiment measurement EXP ID --replay
```

A read verifies retained evidence. Replay also runs the reduction and
compares the entire output against the original selection. Work evidence
requires evaluation authority. A new calculation takes a new snapshot.
`coverage_changed_since_cutoff` flags source changes after the selection.
Retain the protected `measurements` files, controller store, original
publications and reports, recovery history and approved code together.
Limits include eight sources per metric, 4,096 indexed payloads and
16 MiB of raw input per source for a reduction and 4 MiB per stored
measurement object. An oversized selection cannot commit a measurement.

Version 0.16.0 keeps reading inline `measurement/1` artifacts unchanged.
New `measurement/2` artifacts pin selected data by `data_sha`.
Identical selections can share one protected data file. The result still
records its own cutoff, computation time, controller, output and definition
pin. Both new objects use `canonical-json/1` with UTF-16 key ordering,
interoperable integers and strings for exact measured values. Readers
reconstruct the full input before checking its original logical digest.
A damaged shared file affects every dependent result. Keep it even if
newer calculations select different data. [Portable selections](recovery.md)
carry both objects and referenced evidence.

### Add a reduction

Build a separate import-free Wasm module like the [fixture](../tests/reducer/src/lib.rs).
Keep the reviewed binary outside the installation. Pin `external` to an object
with `revision` and `sha256`. Supply the exact binary via `--profile FILE` on
definition, computation and replay. Only the operator selects executable
bytes. Each of up to 16 groups runs in a fresh supervised invocation under
the existing method limits.

The `reduction/1` input contains `body` and its digest `input_sha`. The
body contains both formats (`input`, `output`), the reducer `revision`, a
`selection` digest of the input digest and group, and `values` as signed
integer coefficient strings at input scale in counting-key order. Return
`reduction-result/1` with the same `input_sha` and `revision`, the output
`unit` and one canonical `value` string. Limit the reply to 4,096 bytes.
The controller checks the binding and format. Review the algorithm,
including rounding and uncertainty, independently before approving it.

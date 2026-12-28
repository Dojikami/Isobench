# Qualify a direct inference load

This procedure measures an exact text workload under a reviewed configuration.
Each trial is a regular experiment with one execution, one service request
and a checked assessment per included repetition. The range is a set of
covered points. It can have holes. A qualified point describes that sample
under its stated evidence and quality conditions.

## Pin a workload and an installation

Start with the [direct chat setup](inference.md#configure-the-path) and a
new private home. Use the resident controller. Complete the following steps
on private copies before contacting a service.

1. Register the [chat definitions](../examples/chat/definitions.json) with
   the intended service alias and destination. Register
   [the model and load profile](../examples/load/definitions.json) in the
   same catalog. The repeated digits in the example artifact hash are a
   synthetic placeholder. Supply the approved model digest and settings.
   Record engine version and settings, allocation, context in tokens,
   resource identity, prompt length in UTF-8 bytes and thresholds. Batching,
   quantization, caching and device choices are deployment descriptions.
   Only the installed adapter can apply provider controls. Verify actual
   placement, weights and settings separately. A discovery digest identifies
   the returned model list. An alias alone cannot establish deployment identity.
2. Enable [stream capture](inference.md#capture-a-direct-stream) and set
   `requests` to at least four for the [example matrix](../examples/load/preview.json).
   Give the adapter and meter the same unique clock epoch only when they are
   on the same verified monotonic timebase. The example uses `--clock shared-epoch`.
   Change the ID on restart of that clock. An arbitrary matching string
   cannot synchronize hosts. Do not run the host meter against a remote
   accelerator and label the values as accelerator memory.
3. The profile binds one prompt and one output. The method must return
   exactly that prompt and resolved token ceiling. Vary the ceiling with
   the `limit` axis. Use new profile, model, engine or workload revisions
   for other changes. Provide a protected answer and select an applicable
   quality criterion. Use `independent` only with [qualified
   evaluation](measurement.md#count-verified-work). The example checks
   the original diagnostic judgment. A diagnostic range cannot certify
   independently verified task quality.
4. Match `resource` to the physical resource mapping in admission policy,
   or to the logical destination when no mapping is configured. Concurrency
   is 1 through 8, bounded by the repetition count and the reviewed pool.
   The default pool has one position. [Shared positions](admission.md)
   need exact enforcement and observation reviews for each included point.
   Confirm storage, stop behavior, other users and the authorized spend
   before accepting the preview.

Use the normal `plan` and `experiment start` commands with the private
matrix and `--key examples/chat/key.json`. Pass the preview fingerprint
to start with `--expect`. Planning and starting make no service calls.
The commands below assume a running controller, the usual private checkpoint
location and shell variables for the executable, home, binding, experiment
ID and preview fingerprint.

```sh
"$app" --home "$home" --connect experiment load "$exp"
```

## Start collection, then offer requests

Apply a [collection allowance](measurement.md#set-a-collection-limit-and-register-the-source)
with enough reserve for every essential batch. Review the
[example memory registration](../examples/load/memory.json). Replace the
fixture proof with independently checked evidence for this collector,
counter, resource and clock. Include capacity, read uncertainty, sampling
overhead and the reviewed epoch. Confirm clock resolution and the largest
read bracket fit the declared accuracy. Use a new private destination
outside the installation.

```sh
python -I -B tools/collect_memory.py "$exp" "$private/memory.json" "$private/samples" ram1 ram2 \
    --app "$app" --home "$home" --period-ms 10 --window 512
```

The operator registers windows. The submission path uses the registered
collector identity for deliveries, including represented collectors with
`read` and `collect`. Keep the control process in the trusted operator
session. The sampler reads OS counters only. It needs no service binding or
authority over the controller. Windows uses physical total minus available
from `GlobalMemoryStatusEx`. Linux uses `MemTotal` minus `MemAvailable`
from procfs, converted from KiB. The OS definitions differ. This is a shared
host reading, including unrelated use. A container may see host values.
No per-request memory allocation or device counter follows.

The independent process samples at a requested cadence. It records each
scheduled time, actual read bracket, total and available bytes in `.times`
files. The event uses the midpoint rounded down to a nanosecond. Windows
share one sampler lifetime. The client sends up to 128 records per batch
once a window completes, retaining raw files and printing receipts and
delivery cost. Keep standard output and standard error. The raw readings
and receipt data contain private evidence.

Once samples are arriving, start the following client in a second shell.
Size the windows to bracket the entire workload and allow at least one
interior sample per request. The example covers approximately ten seconds.

```sh
python -I -B tools/run_load.py "$exp" --app "$app" --home "$home" \
    --profile "$roles" --expect "$preview"
```

Use the matching driver and resident controller with one driver per fresh
experiment. The driver binds each offer to the original run ID for its
combination and repetition. With `closed_loop`, a completed worker frees a
slot after a status check. With `waves`, the client waits for the entire
group, including a smaller last group. Each point finishes before the next.

The resident command `experiment load-step EXP --offer-load RUN` executes
only that pending coordinate and publishes its sealed submission. Publication
closes the workload activity so unused funds can return before another offer.
Command preparation, publication and status checks affect pacing. After all
offers for a point have returned verified responses, the driver uses
`experiment load-step EXP --finish-load RUN` to finish outstanding publication,
assessment and checking for each executed coordinate. This phase cannot
start service work. Both commands use ordinary resume authorization and
receipts. A generic `experiment resume` may advance unrelated steps within
that experiment. Do not use it to assign a request to a worker.

Retain both output streams privately. The driver writes the command ID, phase
and run before launch on standard error. Standard output includes the schedule,
timed client outcomes, accepted receipts and a final completion count on
success. A receipt records acceptance only. The driver checks sealed responses,
verified publication, allocations and original evaluations against controller state. A pending
operation counts as a live sibling only while the resident owns the invocation
and the driver still has the corresponding worker. A restarted writer cannot
infer liveness from stored state. Only a resident reports `live` on
unresolved operations. Offline reports retain their historical fields.

After a publication conflict or a recorded capture gap, the controller
rejects new load offers for the experiment with `load_interrupted`.
Pending publication alone does not block offers. An accepted sibling can
still finish its work.

On failure, the driver stops refilling slots and prints partial state if the
controller remains readable. If inspection fails, it reports `partial: null`
and `inspection: unavailable` and retains the original command error.
Inspect command IDs, `experiment show` and
`experiment obligations`. The driver cannot renew an expired grant, settle
a hold or retry a POST. Already accepted commands can finish after an error
or client loss. Cancel the experiment explicitly to stop further execution.
Do not restart the driver on a partial installation.

## Verify continuity and coverage

A registration with `continues` names one complete, nonempty predecessor.
It must keep the same collector, resource, priority, event formats, clock
and accuracy. The controller refuses forks. Select the entire chain in
order. A continuity claim also requires increasing timestamps, eligible
source proofs, closed and conflict-free windows and bounded spacing across
every transition. For a lost clock or collection break use `previous`
and `break_reason` instead. Keep the broken source. Essential loss blocks
affected work. A missing tail, failed client or unreported sample cannot
prove completeness. On interruption stop the load, check the last receipt,
preserve the partial files and declare any known missing sequences. Do
not infer a healthy meter from a successful workload.

The framed command path permits batches, gaps, closure and linked source
transitions during active work. A refused or ambiguous delivery stops the
collector. Inspect `experiment measurements EXP --detail` before redelivery. Duplicate
payloads retain one reading. Contradictions remain indexed. Limits include
eight selected sources, 4,096 readings per source and 4 MiB per measurement
object. Large combinations of raw stream captures and index references
can reach the object limit first.

## Compute and query a range

Copy the [metric template](../examples/load/metric.json) and supply the
reviewed preview fingerprint. Match the profile's criterion and eligibility.
Use only essential hardware sources. A load uses one profile and one
deployment, with only the output limit varied across points. The result
records each point's distinct `models_sha` values. Changed model-list
bytes anywhere in the load leave the common deployment unverified.
Replace the example proof with the operator's evidence covering adapter,
configuration, resource, clock and any provider counter used. Set
`provider_phases` only if both phase counters have independent support
under the tested conditions. Select `require_phases` in the profile before
planning when missing engine rates must disqualify the point. The reported
decimal step in `resolution_ns` describes the precision of a serialized
duration. Evidence of timer accuracy must come from a separate check.

Apply the metric with `experiment measure EXP METRIC_FILE`. Apply
the following compute document the same way. Each change needs its
own command ID. Register a higher metric revision to change a definition.

```json
{"schema":"compute/1","name":"range","revision":1}
```

Use the returned measurement ID and the exact configuration digest
from `experiment load`. Replay and the range query require administration.
The mixed measurement also requires read and evaluation access.

```sh
"$app" --home "$home" --connect experiment measurement "$exp" "$id" --replay
"$app" --home "$home" --connect experiment range "$exp" "$id" \
    --configuration "$configuration" --context-tokens 256 --max-tokens 32 --concurrency 1
```

| Observation | Definition and limitations |
| --- | --- |
| First-token latency | POST send completion to receipt of the first complete nonempty visible text delta. Reasoning, headers and empty role frames do not count. The adapter cannot see a token inside a delta. |
| End-to-end time | Start of the POST exchange through complete framed response including terminal usage. This includes connection work inside the exchange. Discovery, authorization, durable publication and evaluation are separate. |
| Prefill | Approved provider prompt-phase token count divided by its own elapsed seconds. Cached input can make this count smaller than total prompt tokens. |
| Generation | Approved provider generation-phase token count divided by its own elapsed seconds. Chunk counts and first-token latency cannot supply this rate. |
| Occupancy | Maximum sampled shared occupied bytes safely inside the exchange, with readings bracketing the exchange. Unobserved peaks remain unknown. The meter also reports its whole-window peak separately. |
| Reliability | Planned repetitions, execution positions including retries, controller offers, dispatch evidence, sealed responses and quality passes. A sealed response can lack a first token or fail its quality check. |

In `operating-range/2`, each position has a dispatch status. An offer is
an attempt recorded by the controller. A discovery refusal can use one
offer and zero provider requests. The `dispatched` count requires a settled
response digest. A returned allocation counts as `prevented`. All other
offers count as `uncertain_dispatch` until settled. A position without
an offer has status `no_offer`. No count estimates unobserved provider
effects. Retain unresolved charges and inspect obligations before acting.

The immutable selection binds operations, parameter digests, numbered text
deltas, source references, selected reports and charge state. Inspect the
selected raw integers and units before rounding. Rates use exact integer
arithmetic and one final rounding in the specified format. Engine durations
keep the precision of the supplied decimal. Adapter intervals use an error
allowance of twice the declared accuracy. The cross-source margin sums
adapter and meter uncertainty. Peak concurrency counts overlapping intervals
from send to end, reduced by the adapter error at both edges. It establishes
observed peak overlap only. Review the client log for pacing and sustained
load. Never subtract unrelated clocks.

A point qualifies only with complete, unambiguous coverage, a matching
observed peak, acceptable quality, context and thresholds. Check
`limiting_constraints` for latency or memory pressure and `gaps` for
missing evidence. Changed model-list bytes across requests, repeated provider
IDs, retries, unresolved charges and unsupported required phases prevent
qualification. A binding constraint does not establish a physical cause.
Energy, cache and device data remain unsupported. These measurements
cannot be used as inputs to comparison analysis.

### Review an evaluator change

Use `experiment measurement` with `--replay` to reconstruct the exact
judgments and observations selected at the cutoff. Historical replay
preserves earlier qualification, including version 1 outputs.
`experiment range` checks present eligibility as well. New execution
history, changed source coverage, essential capture loss, expiry,
superseding judgments and known defects in a selected method invalidate
current use. Commissioning a correction is enough to flag that method
wherever it was used. The scope of an unrelated review stays private.

For an independent range, a newer proof revision for any selected
evaluation makes the whole cut stale (`qualification_changed`), even if
the renewal extends validity or only changes conditions. Compute a fresh
cut with a higher metric revision to use the new proof. This requires no
new inference request. Renewals for unselected evaluations and diagnostic
profiles do not trigger this check. Replay keeps the original proof.

Review the affected records with `experiment impact`. After a corrected
evaluation is complete, obtain independent qualification for the exact
report. Register a higher metric revision with `work.perspective` set
to `retrospective` and compute again. The latest non-exploratory result
for the same target and criterion supplies the verdict. Its applicability,
method approval, report qualification, expiry and actual verdict still
matter. An unqualified replacement cannot fall back to its predecessor.
An `original` calculation retains the old selection and records any
known limitations. A diagnostic profile cannot promote a corrected
method to independently reviewed status. A new attempt cannot repair
a missing coordinate in the original load.

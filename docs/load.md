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

Use one driver per fresh experiment. With `closed_loop`, each completed
client frees a slot for another offer after a status check. With `waves`,
the client waits for the entire group. Each resume has at most four steps
and can start at most one new load request. Controller steps can advance
other pending publication or evaluation work. A busy service, failed
request, other writer activity or exhausted budget may underfill a point.
Review command IDs, `experiment show` and `experiment obligations`.
The driver cannot renew an expired grant, settle a hold or retry a POST.
Already accepted commands can finish after an error or client loss. Cancel
the experiment explicitly to stop further execution. Do not restart the
driver on a partial installation.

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
collector. Inspect `experiment measurements` before redelivery. Duplicate
payloads retain one reading. Contradictions remain indexed. Limits include
eight selected sources, 4,096 readings per source and 4 MiB per measurement
object. Large combinations of raw stream captures and index references
can reach the object limit first.

## Compute and query a range

Copy the [metric template](../examples/load/metric.json) and supply the
reviewed preview fingerprint. Match the profile's original quality rule.
Replace the example proof with the operator's evidence covering adapter,
configuration, resource, clock and any provider counter used. Set
`provider_phases` only if both phase counters have independent support
under the tested conditions. Select `require_phases` in the profile before
planning when missing engine rates must disqualify the point.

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
| Reliability | Planned repetitions, execution positions including retries, issued requests and sealed responses. A response can still lack a first token or fail its quality check. Retain failures, pending work and unresolved charges. |

The immutable selection binds operations, parameter digests, numbered text
deltas, source references, original reports and charge state. Inspect the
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
missing evidence. Changed model-list bytes within a point, repeated provider
IDs, retries, unresolved charges and unsupported required phases prevent
qualification. A binding constraint does not establish a physical cause.
Energy, cache and device data remain unsupported. The range query refuses
uncovered settings, expired evidence and changed source coverage. It
describes the original cutoff. Later corrections require fresh measurement
and impact review. Historical replay keeps the selected interpretation.
There is no interpolation, ranking, automatic deployment or change to service
authority.

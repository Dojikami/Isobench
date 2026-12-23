# Governed text generation

An inference-only binding supports a single bounded chat request for a single text
artifact in each registered workload execution. The existing experiment
owns the run, activity, task, assignment, operation and evaluation. No agent
or general scheduling service is required. The controller remains Rust.
The [example adapter](../adapters/chat.py) uses the Python standard library.
See [agent execution](agents.md) for a binding with both inference and a tool.

## Configure the path

For repeated work [start the controller](implementation.md#resident-controller)
and use `--connect` for stateful commands. Set `"persistent": true` in
each compatible service binding before planning. The supervisor then
negotiates `session.open/1` and `session.ready/1` on the private pipe
and can reuse the pinned adapter, including its command transport, across
operations. Omit the field for a single-use command. Each call retains
its own discovery, challenge, deadline and journal. The supplied HTTP
adapter defaults to a fresh HTTP connection per request. A changed pin requires
a new binding and plan.

Discovery uses a separate monotonic budget bounded by five seconds,
the offered timeout and the offered lease duration. The delegated
supervisor also fences acceptance by the remaining child and parent
deadlines and a ten-second setup ceiling. Each offer requires a new
model-list GET with cache revalidation. Half the budget is reserved for one fresh GET if
the first times out or disconnects waiting for headers. A refused
connection, invalid response, wrong model or failed validation stops
discovery. A nonzero or ambiguous Age header also fails discovery. The
adapter checks a five-second freshness limit from the successful GET's
start through the fence immediately before sending. This bounds local
observation age. Only a trusted origin can attest the served deployment.
No generation, activation or tool dispatch is retried.

Append any of these options **after the journal path** in the private
chat command before planning. Tool commands keep their existing arguments.

- `--keep-alive` permits one serial HTTP connection per adapter process.
  The adapter can use the discovery connection for generation. With a
  persistent command, later calls can reuse it after checking for idle EOF,
  unexpected input and a five-second idle cutoff. Only a complete response
  with an explicit, unambiguous length is retained. A server can require
  close. A dropped request after intent can leave a hold.
- `--no-trace` suppresses optional transport events. Discovery deadlines,
  intent, controller and supervisor decisions, raw service evidence and
  settlement remain mandatory. Treat a missing trace as a diagnostic gap.
- `--clock ID` identifies the monotonic clock epoch for streaming capture.
  Without this argument the adapter generates a fresh ID per process.
  Only reuse an ID across processes when an independent check establishes a
  shared monotonic time base. Change the ID after an epoch or host change.

The private transport trace records the budget in milliseconds on
`discovery_start`, elapsed microseconds, phase, exception class and
attempt on `discovery_error`. The supervisor retains its own phase,
failure category and elapsed time on a trajectory error. These diagnostics
convey no authority to activate, settle or infer service cessation. An
abrupt loss can still prevent a final trace write. A trace write error
does not invalidate a saved reply.

Immediately before recording dispatch intent, the chat adapter checks
the activation lease, discovery freshness and controller connection. On
known expiry or disconnect it saves the exact activation as `prevented`
and sends no POST. Only the pinned status path may use this evidence to
return the request during [reconciliation](#reconcile-a-terminal-run).
An interruption after intent can leave the request committed even if
the POST never reached the service. Keep the hold until the original
operation has independently verified evidence.


Use a fresh private installation with the [release builds](../README.md#build).
The following example uses a trusted loopback service with model discovery
at `GET /v1/models` and non-streaming `POST /v1/chat/completions`. Confirm
its identity, model, capacity, idle state, limits and handling of input data
before use. The operator must secure the network path. Never expose an
unauthenticated endpoint to an untrusted network.

```sh
private=$(mktemp -d)
app=target/release/isobench
export ISOBENCH_HOME="$private/state"
export ISOBENCH_CHECKPOINTS="$private/checkpoints"
"$app" bind chat.1 target/wasm32-unknown-unknown/release/method_chat.wasm --checker-key > "$private/method.json"
cp "$private/method.json" "$private/installed.json"
cp examples/chat/definitions.json "$private/definitions.json"
```

Merge this object into `installed.json` at the top level. Replace paths, port
and served model in the private copy. Match the engine's `model` and
`destination` in the private definitions. Use a new immutable engine revision
when settings change. The example budgets one request for each experiment.

```json
{
  "inference": {
    "program": "/usr/bin/python3",
    "args": ["-I", "-B", "/opt/isobench/chat.py", "127.0.0.1", "8000",
             "local-chat", "example-model", "/private/adapter-journal"],
    "dependencies": ["/opt/isobench/chat.py"],
    "destination": "local-chat",
    "model": "example-model",
    "requests": 1,
    "max_tokens": 128,
    "timeout_ms": 15000
  }
}
```

Treat this profile as permission to execute trusted software under the OS
account. Provide absolute program and dependency paths. Include all local
behavior-changing files. The installation digest covers command, arguments,
settings and those file hashes. Pin and verify any remote deployment
separately. For a remote adapter, use a protected command channel with
pinned hosts, no agent forwarding and a fixed operator-supplied invocation.
Only the operator may choose the command. Keep secrets out of arguments,
definitions, logs and prompts. The example supports a private numeric IPv4
address, no redirects or automatic retries, and no credential handling.
Use a separate protected journal. It contains raw requests and responses
which can include sensitive provider fields.

```sh
roles="$private/installed.json"
"$app" catalog register "$private/definitions.json"
"$app" --profile "$roles" plan examples/chat/preview.json --key examples/chat/key.json
"$app" --profile "$roles" experiment start examples/chat/preview.json --key examples/chat/key.json --expect PREVIEW_SHA
"$app" --profile "$roles" experiment resume EXP --steps 1
"$app" experiment show EXP
"$app" --profile "$roles" experiment resume EXP --steps 3
"$app" show RUN
"$app" experiment obligations EXP
"$app" integrity
```

Substitute the preview fingerprint and the start receipt's experiment and
run IDs. Plan and start issue no service requests. One step executes and
seals. The next three publish, assess and check. Inspect the result even
when the CLI succeeds. A receipt proves acceptance only. The [example
method](../methods/chat/src/lib.rs) compares trimmed text with a protected
string. A missing answer is inconclusive. The controller never interprets
the answer as code. The assessment can fail even when the checker agrees.

## Controls and evidence

1. Resolve one engine declaring `generate`, `inference/1`, `chat/1`. Match
   the served name and logical destination with the installation. Require
   a positive `limit` in tokens within the operator maximum. The bound is
   on the requested setting. Model discovery and the reply can corroborate
   a service alias. Neither establishes a weight digest or physical placement.
   The local `probe` checks the Wasm installation. Discovery happens at
   offer time. An unsupported mandatory capability blocks the plan.
2. At resume, recheck execution permission for the experiment and inference
   permission for the destination, including representation and delegation.
   Issue and reserve in one immediate transaction. A partial unique index
   prevents duplicate claims on a position. The default is exclusive.
   The [shared ledger](admission.md) commits the activity allocation and
   assignment share against the original experiment, including retries. A refusal leaves pending work without a dispatchable
   assignment. An accepted batch can stop at a later refusal.
3. The import-free executor can return `generate` with only `prompt` and
   `max_tokens`. This prepares arguments. It gives the guest no transport,
   credentials or ability to claim service usage. The trusted path sets
   the model, a single user message, temperature zero and the installed
   streaming mode. For a load profile the prompt must also equal the
   registered task input.
   An ordinary submission cannot substitute for a live result.
4. Commit the offer digest and linked authorization check. The adapter
   journals an exclusive operation ID, checks the served name and returns
   acceptance with a random challenge. Recheck current authority, ownership,
   state and reservation. Confirm activation only after durable publication.
   Bind the exact request bytes, both permission decisions, challenge and
   remaining request budget. The adapter counts time from before acceptance
   on its monotonic clock, including confirmation latency. After durable
   activation the direct supervisor requires a fresh challenge and response
   for the same owner and active authority revision before recording dispatch
   intent. The 1,500 ms contact lease includes that round trip. Neither the
   request deadline nor the grant expiry moves. A second process cannot
   reuse the operation directory. Dispatch intent precedes the only POST.
5. Check the observation against the operation, offer, parameters, model,
   token ceiling and text digest. A valid result consumes one request in
   the same transaction as the sealed result. The adapter records HTTP
   elapsed microseconds through receipt of the body, provider request ID,
   response digest, finish reason and reported token counts. Counts include
   provider-defined subsets. Do not add cached or reasoning tokens twice.
   The basic binding enforces request count only. Additional token, time
   and cost ceilings need [scoped evidence](admission.md#review-additional-controls).
   Independent billing remains unavailable.

`experiment show` and `experiment obligations` expose the ledger and
`allocated − consumed − committed` balance. Manual charge reports have
separate identities. Manual settlement cannot free an inference reservation.
The hard budget is per experiment. Granting broad start authority permits
new experiments. This is unsuitable for a shared spending pool.

## Capture a direct stream

Add `"stream": true` inside the private `inference` binding before planning.
The default remains a synchronous response. Streaming is available for
direct requests only. The controller pins the mode and includes
`"stream":true` and `"stream_options":{"include_usage":true}` in the
authorized POST. Preserve the exact earlier adapter and its dependencies
for earlier plans and unsettled calls.

The example adapter accepts an uncompressed UTF-8 `text/event-stream`
with a single Content-Length or chunked transfer. Each data frame identifies
the same provider request and served model. Require one assistant choice
at index zero, a terminal `stop` or `length`, one final usage report and a
delimited `[DONE]`. A text delta may omit its role or send `null`.
Only `assistant` is valid for a named role. Tool and function calls are
unsupported. Multiple `data:` fields in the same event are joined with
one newline. Usage may accompany the finish or follow in a frame with
an empty choices list. The adapter closes a chunked connection after
the body. Limits are 1 MiB of framed data, 16,384 body reads, 4,096
nonempty text deltas and 65,536 UTF-8 text bytes.

One `chat.observation/1` records the operation, authorized parameters
digest, response digest, text digest, token totals and a `chat.stream/1`
capture. Keep the private `models`, `response` and `timing` files. The
capture pins their digests even with `--no-trace`. Timing records pair each
read's cumulative body length with the local monotonic nanosecond reading.
The adapter retains the clock ID and nominal resolution. A resolution
alone cannot establish accuracy.

| Measurement | Boundaries and limits |
| --- | --- |
| Time to first text token | From `sent_ns` immediately after the POST write to the read completing the first nonempty text event. Ignore empty deltas, assistant role announcements, comments and separate reasoning fields. Withhold this duration for an empty answer. Multiple events from one read can share a timestamp. |
| End-to-end HTTP time | From `start_ns` before connection acquisition through `end_ns` after the full framed body, including the usage footer. Excludes discovery, activation, durable writes, parsing the saved body and evaluation. Accounting retains the whole microseconds in `elapsed_us`, rounded down. |
| Prefill | The adapter can pair a provider's final `timings.prompt_n` with `prompt_ms`. This counts work reported for prompt processing, which can exclude cached input. |
| Generation | The separate pair `timings.predicted_n` and `predicted_ms` describes generation under the provider's counting convention. A text delta need not be one token. |

Provider timing fields are optional. The adapter converts decimal
milliseconds exactly to integer nanoseconds and retains the reported
decimal step as `resolution_ns`. This describes the number in the response.
It cannot establish the precision or accuracy of the engine timer.
Counts must be positive and within the corresponding usage total. A phase
with an unsupported duration or missing counter has no derived rate.
Malformed counters and non-finite JSON numbers invalidate the exchange.
Leave `provider_phases` disabled until the provider's definitions and
timing accuracy are independently qualified. Token counts, text arrival
times and total HTTP latency alone cannot establish either engine phase.
Hardware occupancy requires a separate [measurement source](measurement.md).

An incomplete stream or identity change can leave the request and slot
held. A completed stream without usable counts can establish cessation
during reconciliation while the charge remains committed. Recovery
reconstructs the reply from the saved exchange and read boundaries.
No part of a stream grants permission for a second POST.

## Recovery

Use `experiment cancel EXP` or change authority through [governance](governance.md).
The resident controller processes controls on the original writer while
waiting for discovery and the response. Live run ownership excludes
competing recovery while allowing independent [admissions](admission.md).
The one-shot path releases the session lock and reopens the verified
installation. A separate operation lock excludes competing offline recovery.
A cancellation before activation returns the request. A cancelled
run can still have a closing assignment and an unconfirmed provider effect.
The controller interrupts the client after observing a stop. The example
adapter closes on channel loss or its local deadline. A receipt, process exit
or idle gateway alone cannot verify provider cessation. Mandatory live
revocation and provider stop guarantees remain unsupported.

After controller interruption, inspect `command get ID` and the original
experiment. Redelivery returns the original receipt. Resume active work
with a new command ID and unchanged profile. A staged result takes precedence.
After activation the only remote recovery request is a status lookup against
the original operation and offer digest. A matching journaled reply can
finish settlement. Recovery never resends a completion. Missing final evidence,
malformed usage or uncertain delivery can leave the request and slot held.
Preserve the store, original adapter, journal and authority evidence.

### Reconcile a terminal run

After the run stops, use the operation ID in `inference_calls` and the
original installed profile. This also works after cancellation or conclusion.
If the controller died while the run was still executing, use the recovery
procedure above first. Wait for any supervising process to finish.

```sh
"$app" experiment obligations EXP
"$app" --profile "$roles" experiment reconcile EXP OPERATION
"$app" experiment show EXP
"$app" integrity
```

The command requires `account` and `read` on the experiment. It invokes
only the original pinned adapter's status query with the original operation
and offer digest. It sends no prompt or activation. The adapter checks the
offer, challenge, dispatch intent, raw reply and final journal entry.
Only the original trusted adapter and its protected evidence can establish
facts. There is no manual override, time-based release or operator-supplied
status file. Preserve the response journal for independent inspection.

| Check | Positive evidence | What remains open |
| --- | --- | --- |
| Operation | A verified final outcome replaces `unconfirmed` on the operation. | The original run, activities, failure reason, findings and method record stay unchanged. A late answer earns no credit. |
| Resource | The supervisor has relinquished control and the adapter confirms the single-call slot can be released. | No physical accelerator reservation or guarantee of remote capacity is implied. |
| Accounting | Verified final usage consumes the original request. Only verified prevention can return an activated request unused. | Incomplete or invalid usage leaves the request committed even after slot release. Separate reported charges keep their own identities. |

For this synchronous adapter a valid final response establishes completion
and frees the logical slot. A valid answer without usable counts can establish
those two facts alone. The adapter cannot supply a missing provider receipt.
Client death, a stop request, an expired lease, an idle gateway or a journal
ending at dispatch intent supplies neither termination nor settlement proof.

The assignment remains `closing` until all three checks succeed. A held slot
excludes that position even if accounting is complete. A released slot permits
other funded work while an unpaid commitment still counts against the original
experiment. The original run cannot be retried while reconciliation remains
open. Cancelled and concluded experiments stay terminal.

Inspect `inference_evidence` for the evidence digests, command, assignment
revision and controller observation time (Unix seconds). Replaying an accepted
command ID returns its receipt subject to read authority. Use a fresh command
ID to request newer evidence. Missing or conflicting status cannot free a
commitment. Preserve conflicts for investigation.

### Verify a completed submission

For a completed run, export and verify using the record digest from `show`.
Keep that digest independently. Use the original method-only binding after
retiring the service connection.

```sh
"$app" export RUN "$private/export" --include-protected
"$app" --profile "$private/method.json" check "$private/export" --expect SEAL
python -I -B tools/audit_method.py "$private/export" --expect SEAL --journal /private/adapter-journal
```

The independent calculation checks the expected request, answer and
assessment. With the optional journal it checks the offer, raw response
digests and reported usage. For a stream it also reconstructs the text,
its receive boundaries and any provider phases from the raw frames and read
offsets. It checks the presence, count, duration and reported decimal step
of both optional phases independently of the adapter. This check
does not qualify a clock or the engine's internal counters. It cannot prove
that a provider executed the call or that the journal covers all traffic.
Experiment state and accounting remain in the authenticated installation.

## Qualification

The earlier synchronous live checks covered successful assessment and
offline journal replay, denial before reservation, revocation during
discovery, budget exhaustion,
interruption after a durable reply and cancellation during an active request.
Recovery obtained the original reply without another generation. In a second
case cancellation won the race with a durable answer. A later status query
settled that request once while the cancelled method record stayed fixed.
Cancellation before a reply left an unconfirmed effect. A failed offer
during discovery returned its reservation without dispatch.

The counting fixture also covers invalid usage, timeouts, capacity exclusion,
missing evidence and independent release and settlement. With a real adapter
binding, mandatory unsupported controls on the workload, benchmark and
profile block both preview and experiment creation. A live revocation
requirement at the service destination blocks admission before discovery.

Live timings varied enough to obscure the cost of the controller.
Matched local tests showed lower overhead after reducing redundant file
checks, with continuing growth across calls in the same installation.
See the [writer protocol](implementation.md#why-a-service-call-changes-the-writer-protocol)
for the design tradeoff. No service latency or throughput guarantee follows.

Run the [synchronous](../tests/test_inference.py) and
[streaming](../tests/test_streaming.py) integration tests and
`python -I -B tools/measure_inference.py --pairs 24` after the release build. The local
timing control alternates a fresh direct Python client with a governed
one-step resume using a counting loopback fixture, compares exact POST bytes
and checks the final request total. Each row also times a separate full
integrity check before the pair and publication, assessment and checking
after it. Add `--resident` to measure a resident installation. Use `--controller`, `--module` and `--adapter` together to compare
an archived build on a fresh store. Compare signed within-pair differences
at matching history sizes. No model or lab access is needed.

For live qualification, use the same deployed route, model, message bytes,
sampling, upper bound and connection lifetime on both arms. Alternate order,
run serially and retain every pair. Report controller-to-seal wall time,
direct client wall time and nested HTTP time separately. Exclude planning,
provisioning and evaluation from that comparison. Measure publication and
assessment separately. Record the paired difference and spread. Variation
in transport startup and service latency remains part of the comparison.
Keep deployment identities, workload data, raw journals, measurements and
the operational review private as described in [CONTRIBUTING](../CONTRIBUTING.md).

### Transport measurements

The chat adapter persists intent before sending a generation request.
It samples discovery, send completion, response headers and body timing in
memory and writes one `transport/1` trace after receipt or on a controlled
error. A hard kill may leave no diagnostic trace. Missing diagnostics
cannot establish prevention. The saved result and status checks remain
independent of this trace. Synchronous elapsed time includes the HTTP
exchange through body receipt and connection retention or close. It excludes discovery,
intent, response and trace writes. Earlier adapters timed synchronous
phase writes inside the exchange. Keep the original method with each
observation.

Run `python -I -B tools/measure_adapters.py` for a direct seven-coordinate
loopback sweep with equal request budgets and the same authorization
checks. It compares single-use commands, persistent commands with fresh
connections and persistent commands with HTTP reuse. Each arm first
exercises policy denial. The first row includes startup. The next six
rotate order. Compare signed differences at matching limits. The counting
origin records actual connections. Setup includes pin checks, process
launch and any session handshake. Without a handshake, interpreter startup
can continue into offer acceptance. Acceptance includes discovery and
journal persistence. The exchange is nested in wall time through sealing.
Never add these intervals or infer live throughput from this control.

For a migrated held reservation with a missing resource column, an
operation-specific availability report must still match the frozen
destination, original call or tool budget, offer, request and installed
status route. A verified release changes capacity only. Settlement and
terminal evidence remain separate.

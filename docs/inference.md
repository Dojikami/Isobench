# Governed text generation

Vertical Test 1 supports a single bounded chat request for a single text
artifact in each registered workload execution. The existing experiment
owns the run, activity, task, assignment, operation and evaluation. No agent
or general scheduling service is required. The controller remains Rust.
The [example adapter](../adapters/chat.py) uses the Python standard library.

## Configure the path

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
   holds one installation slot across all budgets. The one-call activity
   and assignment share a single allocation row keyed by operation. Count
   each non-returned row once against the experiment's fixed request limit,
   including retries. A refusal leaves pending work without a dispatchable
   assignment. An accepted batch can stop at a later refusal.
3. The import-free executor can return `generate` with only `prompt` and
   `max_tokens`. This prepares arguments. It gives the guest no transport,
   credentials or ability to claim service usage. The trusted path sets
   the model, a single user message, temperature zero and streaming off.
   An ordinary submission cannot substitute for a live result.
4. Commit the offer digest and linked authorization check. The adapter
   journals an exclusive operation ID, checks the served name and returns
   acceptance with a random challenge. Recheck current authority, ownership,
   state and reservation. Confirm activation only after durable publication.
   Bind the exact request bytes, both permission decisions, challenge and
   remaining lease. The adapter counts time from before acceptance on its
   monotonic clock, including confirmation latency. A second process cannot
   reuse the operation directory. Dispatch intent precedes the only POST.
5. Check the observation against the operation, offer, parameters, model,
   token ceiling and text digest. A valid result consumes one request in
   the same transaction as the sealed result. The adapter records HTTP
   elapsed microseconds through receipt of the body, provider request ID,
   response digest, finish reason and reported token counts. Counts include
   provider-defined subsets. Do not add cached or reasoning tokens twice.
   There is no hard token or monetary budget, independent billing, time to
   first token measurement or automatic qualification.

`experiment show` and `experiment obligations` expose the ledger and
`allocated − consumed − committed` balance. Manual charge reports have
separate identities. Manual settlement cannot free an inference reservation.
The hard budget is per experiment. Granting broad start authority permits
new experiments. This is unsuitable for a shared spending pool.

## Recovery

Use `experiment cancel EXP` or change authority through [governance](governance.md).
The controller yields the writer while waiting for discovery and response.
A separate operation lock prevents another resume from performing recovery
during this interval. After reacquiring the writer it verifies the installation
again. A cancellation before activation returns the request. A cancelled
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
malformed usage or uncertain delivery can leave the request and slot held,
blocking further inference and unsafe retries. Preserve the store, journal
and authority evidence for review. There is no general late reconciliation
or administrative override for an unresolved call in this slice.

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
digests and reported usage. It cannot prove that a provider executed the
call or that the journal covers all traffic. Experiment state and accounting
remain in the authenticated installation.

## Qualification

The live exercise covered a successful assessment and offline journal
replay, denial before reservation, revocation during discovery, rejection
of a retry after budget exhaustion, interruption after a durable reply and
cancellation during an active request. Recovery obtained the original reply
without another generation. Cancellation stopped the client and left the
effect unconfirmed. The counting fixture additionally covers invalid usage,
timeouts, failed discovery, capacity exclusion and missing final evidence.

Live paired times varied enough to obscure the cost of the controller.
The counting fixture consistently measured additional time and showed
growth across calls in the same installation. See the [writer protocol](implementation.md#why-a-service-call-changes-the-writer-protocol)
for the design tradeoff. No service latency or throughput guarantee follows.

Run [the integration tests](../tests/test_inference.py) and
`python -I -B tools/measure_inference.py` after the release build. The local
timing control alternates a fresh direct Python client with a governed
one-step resume using a counting loopback fixture, compares exact POST bytes
and checks the final request total. No model or lab access is needed.

For live qualification, use the same deployed route, model, message bytes,
sampling, upper bound and connection lifetime on both arms. Alternate order,
run serially and retain every pair. Report controller-to-seal wall time,
direct client wall time and nested HTTP time separately. Exclude planning,
provisioning and evaluation from that comparison. Measure publication and
assessment separately. Record the paired difference and spread. Variation
in transport startup and service latency remains part of the comparison.
Keep deployment identities, workload data, raw journals, measurements and
the operational review private as described in [CONTRIBUTING](../CONTRIBUTING.md).

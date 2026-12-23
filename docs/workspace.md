# Governed workspace sessions

An operator selects a session runtime in the installation. The workload
declares the interface it needs. Each represented agent can edit one
UTF-8 file and request inference or a tool in any order. The controller
requires at least one observed generation before accepting the file.
[The example](../examples/workspace/definitions.json) uses a development
database. Its protected reference checks exact bytes including the final LF.

## Decision and trust boundary

Prime Agent 0.10.7 supplies the actual agent loop, persistent Python kernel
and context within a session. The [adapter](../adapters/prime.py) translates
between its local streaming provider and Isobench's structured chat interface.
The [second runtime](../tests/fixture/session_runtime.py) uses a different
strategy and the same interface. Neither is linked into the controller.

| Concern | Decision |
| --- | --- |
| Calls and retries | Use a single offline CLI process, a fresh home, an internal loopback provider and a serial pipe. Disable provider retries, automatic compaction, session persistence, skill loading and context files. Count every forwarded invocation, including an unexpected one. A failed exchange ends the session. |
| Memory and tools | Prime retains cell state. Forward the assigned conversation and local function declaration up to the configured byte ceiling. Excess context fails closed. Local computation and editing are sandbox activity. Only the separately admitted external tool is charged as an invocation. |
| Identity and authority | Actor Management supplies the represented identity. The supervisor binds the protected channel to its owner, assignment and revision. It creates child operations and reserves funds before forwarding. Runtime claims cannot select an actor, service, model, budget or assessment. |
| Isolation and stop | Treat the whole runtime image, kernel and internal endpoint as untrusted. The trusted guest broker runs outside the container. It checks the engine and image, controls the writable mount and can kill the container. An independent environment deadline covers broker or transport loss. |
| Packaging | Pin the upstream Linux release, its license and notices, kernel dependencies, Python base and adapter in a private offline image. Prime's MIT license and third-party licenses travel with the image. No upstream fork is required. Repeat the adapter checks on every upgrade. |
| Evidence | Supervisor observations and receipts establish calls. Only the broker reads the file after clean exit. Assessment runs in separate restricted method invocations. An independent Python reader verifies the export. Runtime progress and summaries confer no authority. |

## Check locally

Build the [release and methods](../README.md#build). Run the synthetic
fixtures in a disposable test location with hard-link support.

```sh
python -I -B -m unittest discover -s tests -p 'test_workspace*.py' -v
python -I -B -m unittest discover -s tests -p 'test_prime*.py' -v
python -I -B tools/check_prime.py --prime /absolute/prime-agent --kernel /absolute/kernel/bin/python
```

The first command uses a local process fixture by default. It exercises
the broker and supervisor with known inputs. It provides no OS isolation.
The second checks the provider protocol. The last uses the real CLI
and scripted replies. Run it only with
external containment, offline dependencies and loopback available.
For the unchanged-controller comparison set both `ISOBENCH_PRIME` and
`ISOBENCH_KERNEL` to those absolute executable paths before discovery.
Never attach a live model to these fixtures.

For the optional Linux container tests set `ISOBENCH_LINUX_IMAGE` to
the local 64-character image ID without its prefix. The test fixture
requires the local `desktop-linux` Docker context, creates containers by
ID with no external network and removes only its own test containers.
It uses Docker Desktop in place of the operational rootless daemon.
The tests exercise real edits, a blocked kernel, refusal, network and
mount restrictions, a hidden reference sentinel and sealed readback.
A passing fixture cannot qualify a deployment.

## Install and run

1. Build a private Linux image from verified inputs. Install the Prime
   archive with its companion files, the runtime shim, skill packages and
   kernel dependencies offline. Check the interpreter can start the kernel
   without fetching packages. Include `prime.py` read-only. Set the
   entrypoint to `python -I -B /opt/prime.py /opt/prime/prime-agent /opt/kernel/bin/python`
   using absolute executable paths. Use no declared volumes, credentials,
   user profiles, external listeners or resident sessions. Verify the archive
   checksum and the loaded image identity separately on the target engine.
2. Bind `workspace.1` with `method_workspace.wasm` and `--checker-key`.
   Save the method-only profile for offline checks. In a separate private
   installation configure the [represented agent, engine and tool](agents.md#bind-a-private-deployment).
   Use the matching definitions from `examples/workspace`. Set both
   adapters to single use. The example uses `examples/repair/query.py`.
3. Configure the [disposable launcher](agents.md#disposable-instances),
   a pinned [observer](preservation.md#verify-retirement-of-a-workspace-session)
   and the following top-level selection, replacing the image placeholder.
   Bind `workload.harness` to the local copy of
   [session.py](../adapters/session.py), `bridge` to the trusted transport
   implementation and dependencies to the files that implement it.

```json
{
  "session": {
    "schema": "agent.session/1",
    "runtime": "prime-agent",
    "image_sha": "REPLACE_WITH_LOADED_IMAGE_ID",
    "context_bytes": 24576,
    "workspace_bytes": 4096,
    "max_calls": 8,
    "duration_ms": 180000,
    "turn_ms": 20000,
    "inference_format": "native"
  }
}
```

4. Use a fresh private home and separate checkpoints. Register
   `definitions.json`, plan with `preview.json --key key.json` and start
   with the returned fingerprint. The `edit@1` workload requires
   `session` with contract `agent.session/1` and input `workspace/1`.
   Provision includes this operation only for a session installation.
   Changing runtime requires a fresh plan. Keep the workload, environment
   inventory and method unchanged when testing substitution.
5. For an authorized assignment, bind one fresh instance and resume once
   as the represented agent. Use `experiment show EXP` to check progress,
   calls and commitments. After a verified handoff resume separately with
   evaluation authority. Export with `--include-protected` only to an
   approved private destination. Compare `check EXPORT --expect SEAL`
   with `python -I -B tools/audit_method.py EXPORT --expect SEAL` using
   the controller's independent record digest. The Python audit checks
   file capture and judgment. It does not certify runtime behavior.
   For offline method verification use the saved method-only profile with
   `--profile`. It may omit the session's admission policy and retired
   service bindings. The original policy remains part of the verified
   record. Checking an export neither invokes a service nor establishes
   that the recorded limits were enforced.
6. Verify the full export or independently establish preactivation refusal.
   Check the ledger, service journals and any ambiguous effects. Follow
   the [attended retirement procedure](preservation.md#verify-retirement-of-a-workspace-session).
   After activation, a failed or cancelled handoff requires a separately
   authorized rejection, verified custody and settlement of each effect.
   Preserve the hold whenever the evidence is incomplete.
   A retry requires a new run and a distinct instance. Never retry generation
   automatically or release capacity from runtime exit alone.

### Session controls

The installation owns the following limits. Supply positive integers.
The supervisor checks limits independently of the runtime. Reducing a
limit changes the session pin. Omit optional fields to retain the earlier
defaults. Explicit null, unknown and out-of-range fields fail validation.

| Field | Maximum | Scope |
| --- | ---: | --- |
| `context_bytes` | 32,768 | Required. UTF-8 bytes in one inference body, including structured history and tool declaration. The service has its own context and completion token limits. |
| `workspace_bytes` | 32,768 | Defaults to the maximum. Applies separately to seed and collected file. Enforce scratch disk usage outside the runtime. |
| `max_calls` | 64 | Defaults to the maximum. Counts inference, external tool and team requests together. Service and actor allocations can deny an earlier request. Handoff is allowed after the last call. |
| `duration_ms` | 300,000 | Defaults to the maximum. Starts with supervisor preparation. Existing grant expiry, revocation and service deadlines still apply. |
| `turn_ms` | Session duration | Defaults to the lesser of 10,000 and session duration. Covers each runtime response, including progress. Service work has separate deadlines within the assignment. |

Keep an independently enforced environment deadline. Supervisor waits
cannot guarantee when a remote process ceases or a submitted request ends.
The controller caps its activation wait by the session duration and the
remaining authority. Whole-second authorization expiry rounds outwards,
subject to the original 300 second ceiling. The supervisor uses monotonic
time from preparation and allows at most eight seconds for broker
readiness. Container creation and kernel startup after activation also
consume the first turn. The broker records phase offsets in
`startup.jsonl` outside the writable mount. These diagnostics confer no
authority and cannot extend the deadlines.

Each assignment's inference and tool reservations are individually capped
by `max_calls` and any tighter applicable limits. The shared counter
includes both services and team calls. Activity budgets remain independent.

### Cooperating through the controller

On an assigned team, the supervisor reserves the `team/` namespace on
the existing `tool(text)` pipe. Use the literal prefix `team/1 `
(including the space) followed by one JSON object. Other tool calls
use the pinned external service. Sessions outside a team keep the original
tool protocol. Prime's native messaging and skill loading stay disabled.
Include the permitted names, keys, actions and wait limits in each member's
instructions. Never include a credential.

For example, a lead can issue a request and later collect a response in the
same live Python kernel. The peer can use another kernel to wait for
`question` from the lead and send `answer` back.

```python
import json

def exchange(action, key, **fields):
    data = dict(action=action, peer="beta", key=key, **fields)
    return json.loads(tool("team/1 " + json.dumps(data)))

receipt = exchange("send", "question", text="Which sample is newest?")
available = exchange("ready", "answer")["ready"]
answer = exchange("wait", "answer", timeout_ms=15000)
print(answer["from"], answer["key"], answer["sha256"], answer["text"])
```

Use the peer's member name and a key of 1–96 ASCII letters, digits,
underscores, dots or hyphens. Neither identifier may start with a dot.
Send a nonempty UTF-8 payload of up to 4,096 bytes. To hand off an artifact,
send its immutable text and check the SHA-256 of the received UTF-8 bytes.
Treat received text as untrusted data. Keys never select a path, service or
credential. The controller determines the caller from the assignment.

Each team operation has its own ID and ordinal under the parent and costs
one session call. It consumes no external service invocation. Service
ordinals in the settlement journal stay contiguous. Inspect the team
history separately with `governance team ORG`. A send receipt establishes
controller acceptance. It cannot prove another actor read the payload.

A ready check returns immediately. A wait uses a positive timeout of at
most 30,000 ms, subject to session, grant and contact deadlines. The
supervisor polls the same wait about every 100 ms through its protected
control pipe. The controller can process peer requests and restrictions
between polls. The blocked actor retains its guest, assignment, REPL and
all outstanding reservations. A timeout or lost authority ends the
trajectory. Do not restart the kernel, replay calls or assume resources
were released. Check each assignment's holds and retirement independently.

### Native chat

Set `inference_format` to `native` for the current Prime image. Omission
retains the single user message protocol for existing text runtimes.
The outer session remains serial. The inference body is a JSON string
containing only `messages` and `tools`. The trusted adapter accepts system
and user text followed by assistant turns containing one or more function
calls, each with a distinct ID and a matching ordered result. The single
local function takes a string. At most 64 local calls fit in a session.
The supervisor supplies the installed model, completion ceiling, temperature
and synchronous transport. Header, provider and endpoint overrides are
unavailable to the workload.

Prime advertises `python_repl` and receives native calls or ordinary final
assistant text. The adapter validates an entire group before delivering
any cell to Prime. It injects the local `tool(text)`
helper into the kernel while preserving the original model message in
history. The kernel can invoke the assigned external tool only through a
separate governed request. The gateway never executes the local function.
No prefix, Markdown extraction or model-specific code parser is involved.
The local endpoint translates completed replies to streaming frames for
Prime. Direct streaming remains separate.

The supervisor checks the conversation before reserving the service.
The adapter validates the request independently. An attributable single
terminal choice with valid usage is chargeable even when delivery fails.
Only a valid `stop` or `tool_calls` payload can continue the session.
`length`, `content_filter` and legacy `function_call` terminate it without
delivering content. A verified terminal response without reliable usage
can establish slot availability on reconciliation while the charge stays
unresolved. Unknown finish reasons, ambiguous choices and error envelopes
cannot establish termination. Never resend a generation
to repair a reply. Keep the original session binding for late observation
checks. Tool and model usage can be verified independently of the edit.

An operator can pin one path segment in the trusted chat command with
`--route /alternate`. Discovery and generation use the same prefix.
The default is the existing path. A route must be a slash followed by a
lowercase letter and up to 31 lowercase letters, digits or hyphens.
Pin the exact mapping in the launcher and requalify it with the gateway.
Keep backend credentials outside the guest and require fresh discovery.

### Operator launcher contract

The supervisor appends run, parent operation and instance digest to the
installed command. An explicitly configured guest pool adds its one-based
position to the workload launcher arguments. The launcher authenticates
the transport and verifies the exact instance, ownership, environment and
staged bytes against its independent receipt. Inside that disposable guest it runs the pinned
broker in a fresh protected working directory with an absolute path to
that receipt. Supply `run`, `operation`, `instance_sha`, `environment_sha`,
`executor` (the method digest) and `images` (allowed loaded image IDs).
Keep the receipt, container ID, service journals and daemon socket outside
the workspace. The broker relies on the operator for those bindings.

Use a dedicated rootless engine, a trusted command search path, an
independent storage quota, bounded lifetime and external reaper. The
broker requires a read-only root, private writable temporary storage,
one workspace mount, no network beyond loopback, dropped capabilities,
no privilege escalation, 128 processes, two CPUs and 1 GiB of memory.
Verify effective resource limits independently, including cgroup support.
Verify inventory before each admission. Without a qualified concurrent
deployment keep capacity at one. With a [guest pool](admission.md), verify
all held positions and the assignment, instance and available host
resources for each new guest before starting it.
Keep credentials and assessment inputs off the runtime filesystem.

The supervisor sends `workspace.open/1` containing `session`. Before
activation the broker must return `workload.ready/3` with the version 2
identity fields, harness digest and `session_sha`. Hash compact UTF-8 JSON
in the field order shown above. Activation sends `workspace.start/1` with
`initial` and `start`. Only the latter reaches runtime stdin. A preparation
failure retains the instance hold. A journal created during an interrupted
acceptance with no committed checkpoint still blocks backup. Preserve it
for investigation. Do not delete it to force recovery.

### Optional assignment transport

The default launcher starts once per call. On a Windows controller, set
`"run_transport": true` on the installed inference or tool adapter to
keep its authenticated pipe open for this disposable assignment. Leave
`persistent` false. Pin the command, the remote transport and worker bytes,
the service destination and the environment in the deployment. A change
requires fresh admission. To roll back, install the single-call launcher
and omit the field for a new assignment.

For each selected service the launcher starts one remote process outside
the workload, equivalent to the following command.

```text
python3 -I -B transport.py SERVICE RUN PARENT INSTANCE PROGRAM [ARG ...]
```

Use `chat` or `tool` for the service. Supply the appended identifiers from
the supervisor and an absolute worker program with its ordinary arguments.
Keep the upstream connection fresh. In particular, omit `--keep-alive`.
Apply an independent deadline to the remote command and preserve the
worker journal outside the runtime.

1. The controller and launcher exchange `transport.open/1` and
   `transport.ready/1` with the same service, run, parent and instance.
   The controller checks the local job and caps it at its current size
   (launcher, client and optional jump client). Any process exit or
   replacement invalidates reuse.
2. Each `transport.start/1` identifies the operation and offer digest.
   A fresh foreground worker receives the ordinary offer. Discovery,
   challenge, reservation, activation, effect verification and charging
   still apply independently. The transport cannot authorize a call.
3. After the reply, the controller requires `transport.closed/1` matching
   the operation and digest with a worker PID. The marker correlates
   worker exit and cannot settle an effect. Inspect `adapter_session` and
   `adapter_pid` on call intent and `worker_pid` on observation. The
   service adapter itself must never be retained.

Loss, unexpected input or a changed binding ends the session. Never replay
a generation or retry a missing receipt. Preserve ambiguous commitments
for reconciliation. Local channel closure cannot prove remote termination
or release guest custody.

### Interruption evidence

Cancellation and revocation fence the admitted journal under the same
lock used for dispatch. After the stop marker the protected allocation
witness can receive one bounded teardown observation. Its digest binds
the operation, final sequence, admitted head, owner, authority revision,
elapsed time, stop and local transport observations and pending progress.
This leaves the admitted head unchanged. No new call, response, handoff
or settlement can be imported from the observation.

Read `transport_ceased` as an aggregate observation of local processes.
The supervisor owns each service tree from startup, including during
discovery, active calls and receipt checks. It retires a one-use tree
only after confirmed termination. At shutdown it stops the workload,
chat and tool trees in parallel and includes prior failed stops in the
result. False means at least one tree lacked confirmation. A missing
observation is unknown.

A negative allocation close may include `stop_failures` by local role
(harness, chat or tool). `child_active` and `tree_occupied` describe
activity sampled at or after the confirmation deadline. Group membership
can include unreaped processes. `late_confirmation` records when both
exit and emptiness were observed, without dating the exit. An unavailable
or inconsistent sample and a lost worker leave cessation unknown.
`request_failed` records an observed failure of the final stop request.
None of these diagnostics authorizes release. Historical observations
without diagnostics retain their original meaning and seals.

During execution, service retirement polls the lease through cooperative
close and tree confirmation. Losing the lease leaves that slot owned for
terminal cleanup. A stalled write signals the receiving tree and fences
execution before waiting for termination, with the activation guard still
held when dispatch is in progress. This transition is one-way. It cannot
renew the lease, replay an offer or restart the cleanup clock. Controller
EOF and an unresponsive supervisor retain independent emergency exits.

After fencing its lease, the supervisor can spend 40 ms sending a stop,
allow a failed workload launcher 850 ms to report exit and give service
launchers 160 ms to cooperate. Local tree termination polls for up to
500 ms. A failed write can trigger a separate immediate abort and tree
check. These attempts share the [watchdog budget](implementation.md).
Retain missing launcher times as gaps even with a clean local stop.

Preserve both the journal and its separate witness. Once the supervisor
has exited, acknowledge and back up the exact pair using the offline
integrity commands. Verification rejects changes to covered observations.
Before acknowledgement the protection depends on the independent witness
store. A bare stop marker leaves shutdown unobserved. A torn or altered
observation fails verification. A watchdog or lost pipe may prevent
reporting. In every case independently establish remote exit, settle each
service effect from its own evidence and verify disposal before release.

### Runtime exchange

Use newline-delimited UTF-8 JSON objects under 1 MiB. Unknown fields,
duplicate keys, unsupported actions and out-of-order calls are rejected.

| Frame | Data and effect |
| --- | --- |
| `agent.start/1` | `instructions` up to 8,192 bytes, `file` (a single relative name), `model`, `limit` in generated tokens, `context_bytes` and `tool`. The file is seeded with at most 32,768 bytes. |
| `agent.progress/1` | `phase` is working, editing or checking. At most 32 notices. Batch them into the next witnessed reservation or finish with the supervisor receive time. A crash can lose pending reports. |
| `agent.invoke/1` | `seq` starts at 1 across both actions. Send `action` of inference or tool and a nonempty `body` of at most 32,768 bytes. Only one call may be pending. The supervisor also enforces the configured inference prompt bound. |
| `agent.result/1` | Matching `seq`, `action` and verified string `result`. Native inference encodes `message` and `finish_reason` as JSON. A failed or uncertain call stops the trajectory. |
| `agent.stop/1` or EOF | Stop immediately. The supervisor can close the transport and the broker can kill the runtime independently. Verify remote cessation separately. |
| `agent.done/1` | No payload. Exit successfully and close stdout. Extra data, missing files, links, non-UTF-8 or oversized output invalidate the attempt. |

Only the broker emits `workspace.handoff/1` with the operation, next
sequence, file, contents and SHA-256. The supervisor checks these against
the assignment and constructs the submission. The controller seals the
bytes and adds its own observed events. It never imports runtime code or
a runtime-supplied verdict. Service deadlines and session limits apply. Progress cannot
extend them. Contact loss, revoked grants and blocked handoffs fail closed.
The installation must enforce exclusive access independently of these
protocol checks.

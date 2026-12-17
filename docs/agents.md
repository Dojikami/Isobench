# Governed single-agent execution

Vertical Test 2.1 runs a serial agent within one registered experiment. The
[executor module](../methods/repair/src/lib.rs) owns the prompt, action
grammar, context selection and stopping rule. The
[controller](../src/inference/agent.rs) accepts a generation request, a
bounded string for the installed tool or a final submission. The controller
has no SQL parser, model-specific action parser or VM credentials in its
method contract. This release supports one task with one output, one engine
and one tool. The example repairs a latest-reading query.

## Try it locally

Build the controller and modules per the [build instructions](../README.md#build).
Run the following from the repository root with Python 3.11 or newer.

```sh
python -I -B -m unittest discover -s tests -p test_agent.py -v
python -I -B tools/measure_agent.py --pairs 4 --generations 6
```

The test uses a counting loopback model fixture and synthetic SQL.
It exercises the release controller, isolated roles, actual service
adapters and a read-only, in-memory SQLite worker. **Run model-generated
SQL only in a disposable environment.** The worker's authorizer, statement
limits and progress handler are additional controls. They cannot isolate
the database engine from its host.

## Bind a private deployment

1. Create a private home and independent checkpoints. Bind the release
   module with `bind repair.1 /absolute/path/method_repair.wasm --checker-key`.
   Preserve this method-only binding for later offline checks.
2. Add the [chat binding](inference.md#configure-the-path) and a top-level
   `tool` to a private copy. Set the allowed request count for the whole
   experiment and `max_tokens` at least as high as the resolved per-call
   `limit`. Use a protected, pinned command channel to trusted adapters.
   Verify deployed code separately. The example below illustrates a local
   test binding for **synthetic data only**.

```json
{
  "tool": {
    "program": "/usr/bin/python3",
    "args": ["-I", "-B", "/opt/adapter/tool.py", "development-db",
             "/private/journal", "/usr/bin/python3", "-I", "-B",
             "/opt/worker/query.py"],
    "dependencies": ["/opt/adapter/tool.py", "/opt/adapter/chat.py",
                     "/opt/worker/query.py"],
    "destination": "development-db",
    "calls": 6,
    "timeout_ms": 5000
  }
}
```

3. Keep [tool.py](../adapters/tool.py) beside [chat.py](../adapters/chat.py).
   Give both a common private journal, inaccessible to the worker. Use
   a fixed worker command with independent lifetime, output, memory and
   descendant limits. Only the adapter receives the private activation.
   Only the UTF-8 body goes to worker stdin. The sample adapter buffers the
   trusted worker's output before checking its size. Never configure a
   shell or general command interpreter as the worker.
4. Copy the [definitions](../examples/repair/definitions.json) privately.
   Match the engine model and both logical destinations to the installation.
   Reference the engine first, then the tool. Give changed definitions new
   revisions. Register them, plan and start with the
   [preview](../examples/repair/preview.json) and [key](../examples/repair/key.json)
   as in the [chat walkthrough](inference.md). Keep the returned experiment
   ID, run ID, profile, preview digest and build identities.
5. Use [governance](governance.md#delegation-and-policy) to create a
   `kind: agent` actor with the researcher role. For each row below issue
   a representation and grant with suitable expiry. The single trusted
   account invokes the controller on behalf of the actor. The agent
   receives neither a login nor permission to choose its identity.

| Action | Target |
| --- | --- |
| `resume`, `execute`, `read` | Experiment ID |
| `inference` | Engine destination |
| `tool` | Tool destination |

Use the private installed profile, home and checkpoints. Substitute the actual
IDs. The following split leaves publication and evaluation to the trusted
owner. To use a separate evaluator, publish first with execution permission,
then give the evaluator only resume and evaluation authority.

```sh
"$app" --profile "$installed" --on-behalf-of coder experiment resume EXP --steps 1
"$app" experiment show EXP
"$app" --profile "$installed" experiment resume EXP --steps 3
"$app" show RUN
"$app" experiment obligations EXP
"$app" integrity
"$app" export RUN "$private/export" --include-protected
"$app" --profile "$method" check "$private/export" --expect SEAL
python -I -B tools/audit_method.py "$private/export" --expect SEAL --journal "$journal"
```

Read `SEAL` from the trusted run's `record_sha`. A CLI receipt alone
establishes acceptance of the command. Check outcomes and open operations
before advancing. On a failed run the agent ledger and protected journals
can be the only per-call evidence. Archive them before retiring a guest.

## What crosses each boundary

The first executor message contains the visible plan. Each subsequent
invocation starts a fresh supervised Wasm instance with the plan and an
ordered `turns` array of `{action, result}`, both strings. An executor reply
can request `generate` with the same bounded generation as chat, or
`tool` with a nonempty UTF-8 string up to 32,768 bytes. A submission
requires at least one inference and an empty event list. The controller
inserts its own events and applies the ordinary handoff limits. The example
asks to inspect a fixture, then accepts `TEST` followed by SQL or `SUBMIT`
for the last tested query. A malformed model action fails the harness.

The controller derives the actor from the authorized invocation. The parent
operation binds the original request and task. The local supervisor validates
the Issued offer under the supervisor lock. Before the first Wasm turn the
controller rechecks authority, commits Active revision 2 and checks the active
binding. Every continuation needs that same owner and revision, a fresh
dispatch decision and a checked message digest. Before launching an adapter,
the controller assigns a new child operation and assignment, links the
parent and sequence, checks execution and destination grants, and reserves
the call in one transaction. The adapter journals the offer and returns a
one-use challenge. Activation checks the active parent and both permissions
again, binds the exact body digest and lease, and commits before sending the body. The
adapter recomputes the digest. The controller validates a response against
the child, offer, request, limits and text digest before settling it.
Workload events and prospective governance checks cannot authorize calls.

The sample tool protocol uses `tool.assign/1`, `tool.accept/1` and
`tool.activate/1` with the chat exchange fields except model and token
limit. The single `tool.result/1` returns operation, offer and parameter
digests, elapsed microseconds, text and its SHA-256. Use
`experiment show` to join `agent_calls` to operations, assignments,
inference usage and the two budgets. Each child has its own indexed
authority. A logical tool count covers a single invocation irrespective
of its application-level result.

## Evidence, limits and recovery

- The call budgets cover all repetitions and retries in the experiment.
  The loop checks a 64-call ceiling and a five-minute elapsed limit before
  starting another turn. This is a turn admission cutoff. A final turn or
  storage wait can extend past it. Individual adapter leases are at most
  30 seconds. Token usage is provider-reported. There is no hard total
  token or monetary cap.
- The controller yields its writer during offer and response waits. A
  separate operation lock excludes competing recovery. Cancellation or
  revocation can interrupt a wait. Wasm and publication still serialize
  writes. Mandatory live stop bounds remain unsupported.
- Cancel with `experiment cancel EXP`. After a crash inspect the original
  command and resume with a new command ID and the original installation.
  A staged result can finish publication. Otherwise recovery interrupts
  the harness and preserves settled calls. It never reruns a prior turn.
  Pre-activation failure returns the reservation. Unconfirmed activated
  effects keep their commitments. Use [late inference reconciliation](inference.md#reconcile-a-terminal-run)
  with the **child** ID. A late reply cannot change the submitted artifact.
- The parent is responsible for the local harness. It passes through Closing
  to Closed when that work ends. Each child owns its separate obligations.
  A revoked parent stays closed to new work even if access is restored
  while an offer is in flight. Resolving a child cannot reopen the parent.
- The Wasm assessor and checker compare the observed development rows for
  the submitted query with the key. The independent Python audit checks
  journal responses, actions, submission and that calculation without
  executing SQL. Acceptance on unseen data requires a separate evaluator
  using the sealed bytes, protected cases and a fresh environment. Keep
  that report linked to the run, source hash and seal. The controller
  records neither deployment qualification nor implementation independence
  from a passing development test.

### Reconcile a tool operation

Inspect `experiment obligations EXP` and use the **child** operation ID.
Keep the original installation, adapter code and protected journal available.
With read and accounting authority, use the existing status command.

```sh
"$app" --profile "$installed" experiment reconcile EXP OPERATION
"$app" experiment show EXP
```

The controller takes the supervisor lock and checks the original pins.
Only an activated, unresolved tool under its original Closing assignment
is eligible. The pinned adapter receives `tool.status/1` with the operation
and offer digest. It receives no workload body or activation. The supplied
adapter reads its protected journal without invoking the worker. It checks
the offer, challenge, intent, response and final receipt. An intact
synchronous result establishes completion, a released slot and one consumed
call under the trusted worker contract. It returns digests and elapsed time
without forwarding result text. A missing final receipt leaves the effect
unknown. Corrupt or conflicting evidence fails the command.

| Inspect | Meaning |
| --- | --- |
| `operations.state` | Confirmed execution outcome, or `unconfirmed` if the effect is unknown |
| `agent_calls.tool_slot` | A held slot blocks other tool calls across the installation |
| `agent_calls.tool_allocation` | A reserved or unresolved call remains committed to the experiment |
| `tool_evidence` | Late reports linked to the child, receipt command, source and assignment revision |

An installed adapter with its own qualified source can report `tool.effect/1`
with `operation`, `offer_sha`, `parameters_sha`, `destination`, `source_sha`,
`terminal` and `slot_available`. Only positive availability releases the slot.
For `completed`, `failed` or `cancelled`, a separate optional `settlement`
of `consumed` confirms a charge. Only verified prevention uses `prevented`
and `returned`. A result digest requires completion. Elapsed time is optional.
Use a distinct source digest for new evidence. These partial reports are
covered by fixtures. The supplied adapter only resolves complete results.
The controller preserves established facts, deduplicates reports and closes
the assignment once all three obligations are resolved. Late status leaves
the original run, findings, method record and evaluation intact.

### Stop and preserve evidence

On cancellation, revocation or lease expiry, the local supervisor closes
the pipe and allows up to 500 ms for cooperative tool shutdown before
terminating the client. The adapter also watches for controller loss. It
requests termination of the POSIX worker group, escalating after 200 ms
if the direct child is still alive. Windows targets the direct worker.
Use an independent environment deadline and verify helper cessation,
including across privilege and process-group boundaries. A stopped launcher,
nonzero exit, deadline, missing journal or retired VM cannot settle an
unknown effect. Keep the slot held and preserve the journal. There is no
manual release or automatic redelivery.

On failure, cancellation or interruption, inspect `agent_calls` by parent
and sequence. Each reservation and activation records its controller
revision. A verified reply commits the result digest, service interval,
observation revision, first four controller offsets and both reacquisition
intervals with settlement. Join inference usage by operation ID. Only a
successful seal carries the fifth offset taken after commit. An absent
`observed_revision` means the live observation did not commit, even if
late evidence subsequently supplies a digest. Missing timings remain null.
Preserve the controller store, checkpoints and protected adapter journals
together. A failed method record alone cannot reconstruct the trajectory.

### Check the corrective checkpoint

Run the [agent suite](../tests/test_agent.py) above after rebuilding the
release binaries. Check both the state transition and the effect at the
worker boundary. Keep deployment evidence separate from the repository.

| Exercise | Evidence to compare |
| --- | --- |
| Revoke execution during discovery and restore it before acceptance | The parent goes from Active to Closing. The pending child returns its reservation without submitting input. |
| Cancel before and after tool activation | Only the former can release automatically. Compare intent, worker exit, parent disposition and child obligations. |
| Lose the controller or withhold a completed reply | Check the original command, then compare run seals, worker count and the late evidence after status lookup and duplicate receipt delivery. |
| Stop mid-trajectory or reject an action | Reopen the store and match earlier committed digests and timings to the protected journal. Check the incomplete tail separately. |
| Supply partial, duplicate or conflicting reports through a pinned fixture | Verify both settlement orders, rejection of mismatched bindings and blocked admission while a slot remains held. |

The counting service and fault injection in the tests are fixtures. Repeat
containment checks on the actual worker identity with an independent deadline.
Observe the worker separately from the client and preserve the protected
journal before retiring the environment. A single passing deployment
exercise cannot qualify future adapter or isolation changes.

## Measuring cumulative cost

Each sealed `agent.observation/1` gives the service interval and five
controller offsets in microseconds from one monotonic clock. In order they
mark turn start, executor return, reservation commit, adapter return after
reopening, and settlement commit. `reacquire_us` contains the two writer
reacquisition durations inside the adapter interval, including lock waits,
full history verification and actor restoration. Never add nested times to
the total. The tool measures worker execution, while chat measures the POST
through response receipt. The remaining time includes launch, discovery,
transport, journal writes, durable decisions and harness work.

[The timing control](../tools/measure_agent.py) alternates direct and
governed order, replays identical requests and checks results and charges.
Direct uses a fresh Python HTTP client with discovery or the same SQL worker.
It omits the harness, adapter journal and controller. The governed arm times
a one-step resume through sealing. Planning, collection of the export and
subsequent publication and assessment are outside it. Retain signed
differences and compare like positions in the trajectory across history
sizes. Use a single longer pair to study growth within a run. Repeated test
actions here are synthetic load, independent of live agent quality.

Each completed call adds three transactions and normally five decisions.
Two full writer reopens per call make repeated prefix verification grow
with prior history. Summing a linear per-call verification cost over a
growing trajectory can give quadratic cumulative work. This is a consequence
of the current writer protocol. A proposed optimization must preserve checks
for changed historical evidence, ownership, grants, revocation and unfinished
publication. An unchanged database head alone cannot establish those facts.
Keep measurements, private configuration and operational reports outside
the public checkout.

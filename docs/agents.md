# Governed single-agent execution

For a workspace-capable runtime, use the [versioned session interface](workspace.md).
The bounded executor example below shares its authorization, accounting
and recovery path with workspace sessions.

Each agent trajectory issues its calls in order. Separate trajectories can overlap. The
[executor module](../methods/repair/src/lib.rs) owns the prompt, action
grammar, context selection and stopping rule. The
[supervisor](../src/inference/supervisor/allocation.rs) accepts a generation request, a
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

## Disposable instances

Use the existing workload binding for a single fixed launcher. To select a
different disposable environment for each execution, pin a stable operator
adapter before planning. Provide a SHA-256 digest of the environment
definition in `workload.environment_sha` and configure the independent
`observer`. The definition must cover the required image, isolation policy,
staged modules, transport and deployment checks. Keep the launcher, bridge,
harness, service commands and dependency bytes stable. Changes to these
pins or the required capabilities require a new plan.

After planning, the operator obtains a fresh guest through the authorized
lifecycle. The operator records the immutable mapping from its unique
identity to the deployment receipt, run, environment definition, credentials
and transport configuration in protected storage. The private installation
profile for that resume adds only the following top-level selection.

```json
{
  "instance": {
    "run": "0123456789abcdef0123456789abcdef",
    "instance_sha": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
  }
}
```

Use the digest of a unique, immutable instance identity from the lifecycle
authority. Never derive a fresh identity by changing the run, path or
credential on a retired guest. The controller validates the selected run
and atomically records the digest on the admission and executor start
event. Each digest is single-use across the installation, including failed
starts and retries. Guest capacity defaults to one. A retry receives
a new run ID and needs its own selection. A multi-step resume can complete
follow-up stages but stops before a second disposable execution.

For this mode the supervisor appends three arguments to the pinned
workload, tool and inference launcher commands in order. They are the run
ID, parent operation ID and instance digest. For an explicit
[guest pool](admission.md#configure-disposable-guest-capacity), only the
workload launcher receives a fourth argument, the one-based position.
Check it against the protected instance receipt. Only trusted adapters receive
these arguments. Resolve the exact protected receipt and verify ownership,
freshness, credential binding, environment definition and module hashes
before use. Reject missing, stale or substituted mappings. The trusted
workload adapter verifies guest readiness and sends `workload.ready/2`
with the original `harness` and `executor` digests plus `environment_sha`,
`instance_sha`, `run` and `operation`. A mismatch blocks activation.
The supervisor scopes persistent service sessions to the selected
execution. A transport with additional Windows job members cannot be
retained. Unix adapters always use a [fresh process](adapters.md#why-reuse-is-conditional).
Do not bypass containment to obtain reuse.

Inspect `experiment show EXP`. Join `admissions.operation` to
`operations.id` for the run and assignment, and compare `instance_sha`
with the exported start event and the supervisor allocation. Preserve
the instance, private receipt and evidence until collection and export
are verified. Obtain [retirement authorization](preservation.md#authorize-attended-retirement)
before disposal. Independently verify teardown
and credential retirement. The pinned observer must echo the same
`instance_sha` in its cessation report. The controller does not provision
or erase guests, certify provider identities, or decide when it is safe to
discard evidence. Correct mapping of an opaque ID to an actual guest is a
trust obligation of the qualified adapter and lifecycle authority.

## What crosses each boundary

The first executor message contains the visible plan. The [Isobench harness](../supervision/src/harness.rs) runs in a separate
workload process for the trajectory. It compiles the pinned module once.
Each invocation starts a fresh supervised Wasm instance with the plan and an
ordered `turns` array of `{action, result}`, both strings. An executor reply
can request `generate` with the same bounded generation as chat, or
`tool` with a nonempty UTF-8 string up to 32,768 bytes. A submission
requires at least one inference and an empty event list. The controller
inserts its own events and applies the ordinary handoff limits. The example
asks to inspect a fixture, then accepts `TEST` followed by SQL or `SUBMIT`
for the last tested query. A malformed model action fails the harness.

The controller derives the actor from the authorized invocation. It binds the
activity, caller, assignment, request and service pins to one supervisor.
Acceptance precedes a single activation decision covering execution and both
destinations. Its lifetime ends at the earliest grant expiry or trajectory
deadline. Each invocation has a separate operation ID, one-use challenge,
body digest and local reservation. The supervisor checks these and the active
permissions before sending a body. Only validated results reach the harness.

During execution, `supervisor_allocations` lists each live parent, its most
recent call and last witnessed event. For a single allocation the same
entry is available as `supervisor_allocation`. The `committed` total includes unused
`delegated` shares and `in_flight` calls. Subtract consumed and committed
from allocated to recover the available balance. Never subtract subsets twice. The controller imports all child records at the parent transition,
including any call that still needs a status lookup. Authorization is indexed
on the parent. Follow `agent_calls.parent` and the shared authorization revision
to find it.

The sample tool protocol uses `tool.assign/1`, `tool.accept/1` and
`tool.activate/1` with the chat exchange fields except model and token
limit. The single `tool.result/1` returns operation, offer and parameter
digests, elapsed microseconds, text and its SHA-256. Use
`experiment show` to join `agent_calls` to operations, assignments,
inference usage and [funding balances](admission.md). A logical tool count covers a single invocation irrespective
of its application-level result.

## Evidence, limits and recovery

- The call budgets cover all repetitions and retries in the experiment.
  The loop checks a 64-call ceiling and a five-minute elapsed limit before
  starting another turn. This is a turn admission cutoff. A final turn or
  storage wait can extend past it. Individual adapter leases are at most
  30 seconds. The basic profile has provider-reported token usage.
  To require additional ceilings use [reviewed controls](admission.md#review-additional-controls).
  The controller reserves both service positions at issue. A denied or
  unavailable tool leaves the run pending before the first turn.
- The resident controller serves controls on the same writer during waits.
  It protects live runs from competing recovery. The offline path uses a
  separate operation lock. Cancellation or revocation interrupts preparation
  and service waits. See [supervisor limits](implementation.md#concurrent-execution)
  for storage, containment and contact loss. Mandatory live stop bounds remain unsupported.
- Cancel with `experiment cancel EXP`. After a crash inspect the original
  command and resume with a new command ID and the original installation.
  A staged result can finish publication. Otherwise recovery interrupts
  the harness and preserves settled calls. It never reruns a prior turn.
  Pre-activation failure returns the reservation. Unconfirmed activated
  effects keep their commitments. Use [late inference reconciliation](inference.md#reconcile-a-terminal-run)
  with the **child** ID. A late reply cannot change the submitted artifact.
- A fence stops admission. The execution assignment can remain Closing
  after the run ends. A local private harness can be confirmed stopped
  through its OS process handle. A remote client exit, terminal submission,
  lease expiry or settled child cannot prove cessation of a guest workload.
  A subsequent grant never reopens a fenced assignment. Reassessment
  revalidates the previous path first, then considers independent paths.
  A shorter replacement ends the existing allocation. The original
  deadline still limits the supervisor if a longer path becomes available.
- The Wasm assessor and checker compare the observed development rows for
  the submitted query with the key. The independent Python audit checks
  journal responses, actions, submission and that calculation without
  executing SQL. Acceptance on unseen data requires a separate evaluator
  using the sealed bytes, protected evaluation data and a fresh environment. Keep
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
| `agent_calls.tool_slot` | A hold excludes that tool position across budgets |
| `agent_calls.tool_allocation` | A reserved or unresolved call remains committed to the experiment |
| `tool_evidence` | Late reports linked to the child, receipt command, source and assignment revision |

An installed adapter with its own qualified source can report `tool.effect/1`
with `operation`, `offer_sha`, `parameters_sha`, `destination`, `source_sha`,
`terminal` and `slot_available`. Only positive availability releases the slot.
For `completed`, `failed` or `cancelled`, a separate optional `settlement`
of `consumed` confirms a charge. Only verified prevention uses `prevented`
and `returned`. A result digest requires completion. With a service time
budget, missing `elapsed_us` leaves the time commitment open even after a
consumed invocation and positive release.
Use a distinct source digest for new evidence. These partial reports are
covered by fixtures. The supplied adapter only resolves complete results.
The controller preserves established facts, deduplicates reports and closes
the assignment once all three obligations are resolved. Late status leaves
the original run, findings, method record and evaluation intact.

### Check delegated authority and parent cessation

Use `governance affected --grant ID --revision REV` or `--policy REV`
to inspect the indexed decision and its matching child operations.
`provenance` distinguishes the allocating decision from later reassessments
of the same action and destination. A reassessment can deny authority.
It does not authorize a completed call retroactively. The journal projects
pending calls until the controller imports their actual assignment,
operation and reconciliation states. Historical directly authorized calls
keep their original decisions.

An installation may bind a trusted status-only observer before planning.
Use `experiment reconcile EXP OPERATION` for an unconfirmed local
executor, assessor, checker, direct request preparation or delegated
execution. A pinned execution observer can be used without installing
a service adapter. For a dispatched request, use service status instead.
The observer receives `execution.status/1` with `operation`, `assignment`,
`ownership`, `run` and `request_sha`. It must independently establish
cessation for that exact identity. Its `execution.ceased/1` response
echoes the fields and adds the SHA-256 of the protected source as
`source_sha` and a verified `terminal`. An unconfirmed operation can report
`completed`, `failed` or `cancelled`. An operation with a sealed result
can only confirm `completed`. A late success can close the parent and release
its remaining method and guest positions. Disposable instances additionally
require a matching [prior disposition](preservation.md#authorize-attended-retirement).
The original run outcome, submission, evaluation and child effects stay
unchanged. Replaying the command ID returns
the receipt. A new command cannot reconcile the closed parent again.
No operator-supplied status or substitution of observers is supported.
The example adapter archive alone cannot attest guest cessation.
An `execution.unknown/1` response yields `execution_evidence_unavailable`
and preserves all holds. Confirmed cessation reports record
`slot_available = 1` for execution capacity. Check the individual
`released_by` references separately from any child or financial state.
Keep the obligation open without a qualified source.
No successor transfer is implemented.

### Stop and preserve evidence

On cancellation, revocation or lease expiry, the local supervisor closes
the pipe and allows up to 160 ms for cooperative tool shutdown before
terminating the local tree. The adapter watches the pipe and kills its direct
worker on disconnect. The supervisor owns the Windows job or Unix process
group and checks for termination. A failed activation write skips the
cooperative delay. A Windows adapter with a surviving descendant is stopped
before reuse, including when the descendant redirected its output.
On Unix the supervisor stops the adapter group after each reply.
Use an independent environment deadline and verify helper cessation,
including across privilege and process-group boundaries. A stopped launcher,
nonzero exit, deadline, missing journal or retired VM cannot settle an
unknown effect. Keep the slot held and preserve the journal. There is no
manual release or automatic redelivery.

On failure, cancellation or interruption, inspect `agent_calls` by parent
and sequence. The reservation and activation revisions now identify the same
controller allocation. Journal order separates them. The observation revision
identifies the import transaction. A missing observation revision means there
was no verified receipt at import. Late evidence remains separate. Keep both
supervisor journal and witness files, the controller store, checkpoints and
protected adapter journals together.

### Run the harness in a guest

Build the optional portable host with the existing Wasm target.

```sh
cargo build --locked --release -p isobench-supervision --lib --target wasm32-unknown-unknown
```

A private top-level `workload` binding takes `program` and `args` for a protected
pipe into the isolated environment, `dependencies` for its local pinned files,
`harness` for the absolute local path to `isobench_supervision.wasm` and
`bridge` for [workload.mjs](../adapters/workload.mjs). Deploy verified copies
under an independent read-only identity. The guest command runs Node with
the bridge, harness path, harness SHA-256, executor path and executor SHA-256
in order. Restrict its file reads to the deployment, deny other capabilities
and apply independent process limits. Check the authenticated transport,
remote file hashes and runtime identity separately. The ready frame checks
module identity within that trust boundary. Failure cannot select a local
fallback. Omitting the binding selects the local restricted process.

Both hosts run the same Rust loop and Wasmi interpreter. Only the Rust
harness is instantiated by the portable host. Fresh inner method instances
retain the memory, fuel and import restrictions. The supervisor checks the controller's time bounds before admission.
The portable harness validates the scope with that admission time.
Guest wall time cannot grant authority or prolong the supervisor lease.
The peer receives neither
service credentials nor assessment inputs. A ready frame or closed pipe
cannot establish remote process termination. Check the guest externally.

### Status after retirement

Before planning, an operator may install a separate `observer` with `program`,
`args` and `dependencies`. Its pinned identity is used only for explicit
reconciliation. Route by the exact schema before resolving an instance.
An execution status query binds a parent. The `chat.status/1` and
`tool.status/1` queries instead bind a child operation and its offer digest.
Use the original verified service journal for that child. If its status
cannot be established, return the matching `chat.unknown/1` or
`tool.unknown/1` and echo `offer_sha`. Rehearse all three protocols
before binding. A rejection reason describes the handoff. A conflict
after a seal still requires evidence of a completed execution.

The [archive reader](../adapters/archive.py) takes the
protected export directory and the independently collected SHA-256 inventory
as arguments. Pin the reader and both adapters. Inventory keys are relative
`operation/filename` paths. Keep both inputs inaccessible to workloads.
Verify origin and completeness through the trusted export path before
retirement. Comparing two mutable copies alone cannot establish provenance.
The reader checks the offer, activation, response and saved result. A missing
result gives no release or settlement. Without a prebound observer, status
requires the original installation. Never replace the lost launcher in a
frozen plan.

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

Each sealed `agent.observation/1` includes service time and five
`supervisor_us` offsets from one monotonic clock. They mark turn start,
executor return, durable local reservation, adapter return and validation.
The final offset precedes observation publication. Earlier controllers used
`controller_us` and nested writer reacquisition intervals. Do not add these
intervals or compare validation time directly with settlement time.

[The timing control](../tools/measure_agent.py) alternates direct and
governed order, replays identical requests and checks results and charges.
Direct uses a fresh Python HTTP client with discovery or the same SQL worker.
It omits the harness, adapter journal and controller. The governed arm times
a one-step resume through sealing. Planning, collection of the export and
subsequent publication and assessment are outside it. Retain signed
differences and compare like positions in the trajectory across history
sizes. Use a single longer pair to study growth within a run. Repeated test
actions here are synthetic load, independent of live agent quality.

Use `--resident` to include supervisor reuse and, where containment allows,
adapter reuse. One-shot agent execution reacquires the writer once for
the trajectory. The standalone chat path still commits its own one-call
activation. Explicit full verification is timed separately. Keep
measurements and operational records private.

[The three-arm control](../tools/measure_matched.py) runs from the release
under test. Use `python -I -B tools/measure_matched.py agent --pairs 12` or
replace `agent` with `chat`. It rotates all six orders. The persistent
direct arm reuses its Python process while repeating discovery, HTTP
connections and the same isolated SQL worker launches. The cold arm
starts a fresh interpreter per call. The original two-arm drivers retain
their historical definitions. Compare signed differences within a sample.
Inventory snapshots include the database and sidecars, checkpoints,
records, recovery, supervisor and adapter trees. Changes in file sizes
are not physical I/O counts.

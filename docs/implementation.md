# Implementation and qualification

## Boundary decision

A workload method determines how an input becomes an artifact and how that
artifact is judged. The controller owns identity, limits, transitions, coverage
and integrity. It must be possible to change the method without introducing
a new controller job variant, verdict rule, SQL column or export field.

Isobench uses a Rust controller, local SQLite, file evidence and a separate Rust
host process for each role. The process runs an import-free WebAssembly module
using a bounded interpreter. This supplies an enforceable interface even on a
machine where an ordinary child process would share the operator's filesystem
access. Native programs and general-purpose tools cannot run through this
interface. An explicit [inference binding](inference.md) lets the executor
request one text artifact. Adding a [tool binding](agents.md) enables serial
executor continuations. Trusted commands outside Wasm handle service
exchanges. Never install workload code as an adapter.

```text
operator profile -> module identities and per-role grants
                              |
visible plan -> validator -> controller <-> SQLite decisions
                              |        <-> create-only method events
                              |
                 fresh supervised instances
                              |
              executor -> sealed submission
                              |
              assessor -> assessment
                              |
               checker -> verification state

reader <- permitted states and verdicts only
```

The arrows between stages denote data transfers through the controller.
There is no shared mutable workspace between roles. See the
[method contract](methods.md) for rights, limits and wire shapes.

### Agreement and implementation independence

In `record/3`, a checked event records agreement or disagreement and explicitly
marks implementation independence as `not_established`. The installation pins
the logical contract separately from the mechanism. Even distinct binaries
could share the same algorithm or defect. The Python auditor implements the
reference calculations separately and emits a receipt tied to the record
digest. Its scope excludes installation, deployment and sensor behavior. It
never changes the run's recorded decision.

## Registry and provision decisions

The [catalog](../src/catalog.rs) stores typed data in the controller
database. A method's logical operation includes its contract and input
versions. Executable paths belong to the [installation](../src/installation.rs).
The current runner provides a [description](../src/provision.rs) tied to
the controller and binding hashes. A future runner must separately establish
isolation and declare its own capabilities. It can carry the same logical
messages without changing a benchmark definition.

```text
catalog register -> SQLite definitions and dependency digests
                                   |
resolve/1 + protected input -> read-only snapshot -> configuration matrix
                                   |                       |
installation -> describe + reviewed coverage -> compatibility checks
             -> probe (expires separately)                 |
                                             isolated validation
                                                          |
                                   preview digest + selected coordinate
                                                          |
                                   run -> record/3 with frozen inputs
```

[Resolution](../src/planning.rs) is deterministic over a closed set of
revisions. [Matrix expansion](../src/planning/matrix.rs) preserves order
and exclusions. Standalone records and portable exports include the
resolution. Experiment records reconstruct it from the frozen plan and
selected coordinate, so successive events no longer repeat the definition.
The Python auditor checks execution and assessment without implementing
the registry resolver independently.

The [reader](../src/storage.rs) uses a read-only SQLite connection with a
pinned WAL transaction. A short shared lock protects snapshot selection
against publication. Experiment monitoring and receipt lookup release it
after verification. The authorization checks and returned data use the
same snapshot. Full readers, including backups, can delay publication.
SQLite may maintain WAL sidecars. Never remove journals by hand.

## Resident controller

Run `serve` as the installation owner with the intended checkpoint path
and private directories. Wait for the ready message. The server owns the
SQLite connection, session lock and verified row index until shutdown.
Use the same executable and account for clients. Windows named pipes reject
remote clients and check the peer account in both directions. Linux uses a
private Unix socket and peer credentials. Keep these processes in the same
privilege context. No command channel is provided to a method or adapter.

`--connect` sends one bounded local request. Client paths are made absolute
before delivery. The server fixes the home and uses its own checkpoint
configuration. Representation is selected afresh for each command. A
lost connection does not withdraw a delivered command. Capture the printed
experiment command ID, use `command get` with the same representation
and redeliver with the same ID if needed. Only an explicit cancellation
requests a stop. The controller processes controls during service waits and
between steps. A competing launch can receive `inference_in_progress`.
Use `shutdown` while idle. Offline CLI operation remains available when the
server is stopped. An unavailable server never triggers automatic fallback.

Startup performs full recovery verification. Directory watches cover the
archive, checkpoints, supervisor segments and permission evidence. Changes to published files
require revalidation. A lost notification stream, unexpected inventory,
external SQLite commit or failed publication invalidates the writer.
Keep the database on a local volume with reliable notifications. Protect
the installation, its parents, auxiliary files and service identities from
untrusted writes. These checks cannot defend against a compromised host.
Explicit `integrity` and snapshot commands still perform full verification.
Stop the service before upgrading, repairing or resolving an intent.

## State and failure handling

The controller serializes writers with `session.lock`. The separate
`writer.lock` binds the installation and gates publication. The controller
writes schema 1000 and uses SQLite
WAL, FULL synchronization, foreign keys and immediate write transactions.
The [local identity binding](../src/identity.rs) uses the process token's
user SID on Windows and the effective UID on Unix. A single account owns the
installation. The command fingerprint covers the submitted inputs and
options. The preview and execution fingerprints also cover resolved data
and the installed implementation. The [command handler](../src/experiment.rs)
checks for a receipt before planning and again inside the decision.
Generated IDs are random 128-bit values.

### Admission and accounting

The [admission decision](../src/admission.rs) runs inside the existing
method-start transaction. The frozen installation and selected configuration
bind the contract, price schedule and exact review digests. The controller
reserves capacity and [funds](../src/admission/funds.rs) before dispatch.
The same [cost function](../src/admission/policy.rs) computes the worst case
for the supervisor and verifies the import. Each reservation in the witnessed
journal includes the complete bound. Import atomically transfers uncertain
positions to the responsible child. There is no background scheduler.

The [schema](../src/admission.sql) retains adapter-specific response details.
Read-only projections preserve request and tool vocabulary. All spending
decisions use the same balances and operation charges. Actor ceilings
constrain a path without contributing a second charge. The controller can
return unused funds while an execution, release or publication obligation
remains open. See [operator settings and interpretation](admission.md).

### Actor management and governance

The authenticated owner is the only local login. [Actor management](../src/governance/management.rs)
records the identities it can represent and the actions authorized for each
actor. [Policy resolution](../src/governance.rs) checks roles, current
representation, matching restrictions and every link to a root grant.
A grant ID names one immutable grant. The database sequence of its issue
is the grant revision. Revocation preserves the grant and appends a separate
record. [Administrative commands](governance.md) have their own receipts
and reject ID collisions with experiment and direct run commands.

```text
OS principal -> installation binding -> caller and represented actor
                                       |
                         roles, grants, policy revisions
                                       |
                     protected access decision or refusal
                            |                      |
            local assignment and operation    prospective call review
                            |                      |
            recheck before method dispatch    no admission or forwarding
                            |
              private one-child role exchange
```

[Assignment checks](../src/governance/assignment.rs) index both
delegation and policy revisions within the assignment transaction. The
controller checks the request again after commit. The parent pins the
[exchange digest](../wire/src/authority.rs) on a single local process
invocation. The [child](../supervision/src/lib.rs) checks that digest, the
destination module, request, identity fields and a maximum 30-second
admission window before providing role data to the module. The reply travels
on the dedicated output pipe with the original method binding. This trust
model depends on the OS-protected local process and channel. A digest
supplied on an untrusted connection would provide no sender authentication.

The controller records query decisions separately from the pinned
SQLite snapshot. It refuses access if it cannot publish the decision.
Database writes retain their sequenced recovery log. The access log can
grow with every query and has no automatic retention service. See
[governance boundaries](governance.md#trace-a-decision) for the limits of
reassessment and reporting.

### Why separate execution from publication

```text
command -> authenticated receipt lookup -> frozen plan and pending work
                                              |
                     planned repetition -> original run -> retry run
                                              |
                              workload activity and task records
                                              |
                        assignment -> operation -> sealed handoff
                                              |
                               run completed, work finalizing
                                              |
                          published submission or evidence gap
                                              |
                       dependent evaluation, separate funding
                                              |
                           terminal activities + findings
                                              |
                                      conclusion

charge references -> original operation -> open or settled, even after conclusion
```

The [decision code](../src/experiment/decision.rs) and
[constraints](../src/schema.sql) commit the plan, all original runs,
tasks, required activities, dependencies and receipt together. The plan
is stored once. Execution reconstructs the selected coordinate from this
frozen copy. Each retry is linked to a single terminal predecessor.

[Execution](../src/experiment/execution.rs) separates the sealed local
handoff from publication. An executor reply ends the run and starts
finalization. Publication creates a separate submission file and checks
its digest before the activity completes. Missing required evidence yields
a documented gap. Verification and export recheck the published bytes.
The [inspection queries](../src/experiment/query.rs) preserve the difference
between current obligations and the recorded findings.

### Activity storage and execution

[Storage](../src/schema.sql) accepts bounded activity kind identifiers and
same-experiment dependency edges. Keys reject duplicate edges, a recursive
ancestor check rejects cycles and an edge cannot be retargeted in place.
This permits chains, branching and several predecessors without adding a new
database constraint for each kind.

The [local template](../src/experiment/decision.rs) creates one required
workload and one required evaluation per run. The
[executor](../src/experiment/execution.rs) checks both kinds, deliverables,
required flags and the exact incoming edges before issuing assignments.
Unsupported pairs cannot fall back to standalone execution. Additional
activities can appear in inspection and gate conclusion. The CLI has no
general graph submission or scheduling interface. The frozen plan, execution,
evaluation and operation records still describe this run-based workflow.
A new executable activity needs its own planning and dispatch semantics.

### Publication after a decision

[Integrity checks](../src/integrity.rs) verify a protected intent for each
sequence. A `.intent` file pins the candidate checkpoint bytes before
commit. The matching `.json` checkpoint confirms publication after commit.
Both are create-only and retained. The local marker identifies unfinished
work. Only the independent digest can corroborate the candidate outside
SQLite. The [completion command](experiments.md#finish-an-interrupted-publication)
requires the original lock and account, an intact prefix, exactly the
expected files and a full match between recovered rows and current state.
It accepts at most the last committed entry. No independent intent can
establish that an absent SQLite decision committed.

From schema 906 the writer records logical row changes in `recovery/4`. The SQLite update
hook collects rowids. The writer reads only those rows in the transaction
and uses an in-memory rowid to primary key mapping to identify removals.
The mapping is rebuilt at open. All tables must have rowids. Avoid
`REPLACE`, rowid mutation and writes outside the instrumented connection.
Initialization and schema upgrades rescan everything. After an uncertain
publication the writer must reopen and verify the installation.

Each change retains its logical key, before and after digests and exact new
values. To authenticate live state, group SHA-256 key hashes by their first
two bytes. Hash each nonempty group in key hash order with the prefix
`rows/1`, raw key hashes and lowercase hex row digests. Hash ordered,
nonempty children with the prefix `branch/1`, two-byte big-endian group
numbers and raw group hashes. The root uses `state/1`, one-byte branch
numbers and raw branch hashes. Updating a row rehashes that group and its
ancestors. Older entries retain their original encoding and checks.

Offline experiment monitoring and receipt lookup under the current schema verify the
owner, current checkpoint, tail archive, intent, head checks, sequence
coverage, file inventory and all live rows against that digest. This
detects a changed policy or receipt even without replaying older entries.
Use `integrity` for full historical verification, including prior files
and referenced authorization decisions. Writer open, upgrade, repair,
backup and ordinary full readers also perform that verification.

Read cost still grows with live state and inventory size. Recovery entries
are limited to 64 MiB. Each permission check still writes a separate
protected file. There is no compaction or online failover. To measure
local controller costs from the repository root, run
`python -I -B tools/measure_controller.py CONTROLLER MODULE` with a release
controller and the classification Wasm module. It uses disposable stores,
times complete CLI calls, runs a 24-run fixture in four batches and separately
plans, starts and cancels a 640-run matrix without dispatching it.

### Why a service call changes the writer protocol

The resident writer processes controls while waiting. Standalone chat
commits its offer and rechecks permission after discovery. For agent work
the controller commits one bounded delegation. Both CLI modes use a separate
supervisor process. A one-shot caller releases the writer during a service
wait and reopens the verified store before settling.

### Execution supervision

The [supervisor](../src/inference/supervisor.rs) authenticates its caller by
the private process pipe. It checks the installation, generation, actor,
activity, plan, activation challenge, deadlines, remaining counts, destination
and token ceiling. It serializes delivery with the stop fence. Controller
loss ends admission. A supervised invocation may still be executing remotely.

The [journal](../src/inference/supervisor/journal.rs) has a length-prefixed
hash chain per parent. Its first two frames are pinned at activation. For
each subsequent trajectory frame the supervisor flushes a matching digest
in the independent checkpoint directory under `allocations/`. It holds the
witness lock through durable intent and the bounded local send. Revocation,
cancellation and recovery use this lock to fence further admission. The
immutable logical prefix is checked against both stores. A mismatch prevents
settlement and leaves the allocation outstanding. With sound storage a
replacement controller can import the witnessed sequence once. It never
restarts the old trajectory. All child facts and the processed head commit
with the parent disposition. Keep the entire journal and witnesses. No
pruning, takeover across generations or remote failover is enabled.

A pending allocation can have one interrupted publication beyond its
verified prefix. Preserve both originals. Under the witness lock the
controller appends the stop fence, checks every witnessed frame and
validates the available framing and partial digest. It imports no
unwitnessed result. If the suffix follows a reserved call, the controller
keeps that destination and commitment unresolved. An already witnessed
intent without a result also remains open. A clean reservation without
any intent can be returned under the ordered dispatch protocol.

For interrupted import, the stored head is the canonical digest of
`["supervision.interruption/1", operation, sequence, prefix_head,
sha256(journal_suffix), sha256(witness_fragment)]`. The fragment excludes
the fence. The sequence counts only complete witnessed frames. Ordinary
heads retain their original meaning. Recovery is idempotent across a
second interruption before commit. A missing or contradictory prefix,
more than one trailing frame, or any subsequent change to a settled
head or suffix fails verification. Reopen with the original installation,
inspect obligations and use the ordinary resume and status commands.
Never trim either file. This assumes independent storage with at least one
intact record of each admitted effect. Joint storage loss needs restoration.

See [guest placement and offline status](agents.md#run-the-harness-in-a-guest)
for transport bindings and what remains a deployment responsibility.

The [adapter](../adapters/chat.py) treats activation as the point after
which a request may have escaped. An assignment challenge and a relative
lease avoid depending on synchronized clocks for dispatch. An incomplete
journal cannot prove the absence of a charge, even if the process exited.
The corresponding allocation stays committed.

### Resolving late effects

The [reconciliation path](../src/inference/reconciliation.rs) operates
only on an unresolved operation under its original closing assignment.
The controller checks the stored plan and adapter pin before status
lookup and rechecks access inside the receipt transaction. The authenticated
offer digest binds the assignment, actor, ownership, installation and exact
request. The adapter is trusted to check evidence from the original service.
A digest alone grants no authority.

The normal final response uses the same binding, text, elapsed time and
usage checks as live execution. A pinned adapter can instead return
`chat.effect/1` to a `chat.status/1` lookup. This report binds `operation`,
`offer_sha`, `parameters_sha`, `model` and `source_sha` to a terminal
observation. A completed, failed or cancelled operation requires a provider
ID. Only proof of prevention before dispatch permits `prevented`, without
a provider ID or usage. A positive `slot_available` asserts cleanup and
availability. Optional `usage` carries cumulative prompt and completion counts
and the response digest. It is final unless explicitly marked provisional.
See [per-unit settlement](admission.md#trace-a-decision) for partial reports
and separate `elapsed_us` evidence. An absent fact provides no new authority. The example
adapter can establish completion from a synchronous reply. Separate status
reports for prevention or subsequent usage require a source with those
capabilities and have only been exercised with controlled fixtures.

The shared [ledger](../src/supervision.sql) associates late reports with the
original operation, receipt and assignment revision. Each report can add a
fact once. Conflicting outcomes, identities and charges fail the transaction.
The assignment stays closing until execution, slot release and settlement
of every applicable unit are confirmed. A partial index excludes duplicate holds on
the same position. Manual charge reports remain independent.
No late report changes method events or turns a cancelled run into a success.

A [tool lookup](agents.md#reconcile-a-tool-operation) uses the same supervisor
lock, pinned status channel, receipt transaction and revision checks.
[Tool evidence](../src/supervision.sql) records the original operation and each new
source. Only a positive availability report frees the reserved tool position.
Late evidence cannot create another invocation or furnish input to the agent.

An operator-pinned status adapter with independent evidence of reclaimed
capacity may return `resource.available/1` with `operation`, `offer_sha`,
`parameters_sha`, `destination`, `source_sha` and `available: true`.
Only the original held slot can change. The report supplies no outcome
or usage. Later evidence can still establish these. Command callers cannot
provide the report themselves. Neither stock adapter infers availability
from a transport failure.

### Local operation protocol

Offline assignments in this local protocol move from `issued` to `closed` when
the operation is reconciled. An issued assignment supports the local
exchange only. There is no remote supervisor activation or closing handshake.
Guest rejection reports a bounded failure category. The controller does
not copy unrestricted guest diagnostics into reports.

The controller records the start of each work, assessment and verification
operation before invoking the child. Separate unique indexes limit running
work to one method operation and one service call. Each operation binds its role, ID and complete request
hash. The controller accepts an output of the expected kind only when its
binding matches. It seals submitted bytes together with the run, work
operation and definition fingerprint. The assessor receives only that fixed
target. Verification reruns the method calculation using the selected checker.

The method record is a bounded evidence log. Each SQLite revision pins
the cumulative digest. Each new event has its own file. Readback reconstructs and verifies every prefix. Starts and
standalone cancellations use digest-qualified filenames so an uncommitted
event cannot authorize work. Only an already running operation may recover
a matching staged result. A missing result becomes an interruption.
No role is relaunched by recovery.

For experiment runs, executions and activities own lifecycle state.
`show RUN` also covers planned executions without an evidence record.
`lifecycle` shows the distinct run, workload and evaluation states.
`method_stage` reports the available evidence. Cancellation of outstanding
work can leave completed execution and a sealed submission intact.
The portable method record preserves just the original evidence. It
cannot establish experiment cancellation, publication or accounting.

The CLI can stop between operations. Cancellation requires the writer lock
and leaves sealed evidence intact. A failed assessment cannot change an earlier
successful handoff. A failed checker leaves the assessment unverified. A
disagreement remains visible. Independent replay cannot overwrite a prior
decision. Use a new run for a fresh execution.

## What was checked

| Scope | Evidence | Remaining limit |
| --- | --- | --- |
| Local governance | Delegation, expiry, issuer and scope substitution, read and replay after revocation, policy precedence, alternate paths, copy refusal and protected decision integrity | One trusted OS account. No authenticated remote actors or guaranteed in-flight stop |
| Command and storage | Canonical ordering and numeric bounds, bad frames, duplicate delivery without bindings, conflict, foreign key rollback, lock substitution, snapshot readback, missing checkpoint, failed checkpoint publication and altered rows | Local effective account only. Independent administration of checkpoint storage depends on deployment permissions. |
| Experiment | Six planned repetitions, stop between phases, publication conflict, lost evidence, interrupted assignment, retry lineage, findings, cancellation and late charge reporting | One writer, no automatic billing or general remote recovery |
| [Admission](admission.md) | Shared and exclusive positions, failed issue rollback, actor ceilings, delegated token, time and price checks, late per-unit settlement, historical upgrades | Controlled fixtures. No concurrent live service dispatch, physical resource enforcement or cross-experiment spending pool |
| [Inference](inference.md) | One admitted request, independent service and execution permissions, activation, interruption, recovery, settlement and denial | One trusted command, exclusive by default, reported tokens and no provider stop proof |
| Registry | Atomic batch rollback, provenance and transitive pins, conflicting revisions, read-only queries and malformed journal refusal | One local controller, trusted storage and operator, no distributed catalog |
| Configuration | Layering, typed units, ordered combinations, exclusions, preview drift, selected resume and portable revalidation | One coordinate per run, sequential scheduling by explicit resume. Preview reserves nothing |
| Provision | Local description and expiring preflight, exact evidence scope, incompatible program preparation, missing service operations and unverified cancellation, stop and attribution requirements | One engine and one optional tool. VM lifecycle remains external |
| [Agent](agents.md) | Parent activation, serial reservations, interruption, tool stop, late evidence, independent release and accounting | One represented actor and controlled harness. No agent login, hard live stop or general recovery of external effects |
| Verification | Same binary, different binary hashes for the same code and a separate Python calculation | Checker agreement alone never establishes implementation independence |
| Workload independence | A separate Cargo workspace builds a fixture against the wire crate. The integration suite checks the same release executable and shared sources before and after the suite and inspects the controller dependency tree. | Only bounded data and observation handoffs are covered. |
| Data shapes | Byte transfer, JSON and multiple binary outputs, skips, two consumers sharing a producer, blocked work and run-level event gaps | No live workspace capture or general task scheduler |
| Role boundary | Host import refusal, input projection, reply substitution, exhausted fuel, missing checker and reader | The host, interpreter, installation, OS and operator remain trusted. Guest file, network and environment stubs do not exercise OS containment. |
| Activity constraints | Additional kinds, branching, multiple predecessors, cycles, retargeting, cross-experiment edges and unsupported local templates | Storage and inspection only for additional kinds |
| Recovery and integrity | [Process exit tests](../src/experiment/publication_tests.rs) before and after commit, archive, checkpoint and reply, repeated interruption, forged history, conflicting files and unresolved work | No power-loss, backup restore, remote takeover or hostile storage qualification |
| Calculation | Offline methods, direct and interactive paths, classification policies, chat response verification and independent Python readback | Supplied responses cannot establish provider behavior, service usage or timing. |

These are local checks. Every run reports deployment qualification as
`unqualified`. A successful chat invocation does not promote a deployment,
authenticate an independent agent, verify billing or establish resource
telemetry. A recorded tool event carries no call authority.

## Preservation and limits

The controller's operational store, profile and export require OS access
controls. Snapshots include protected inputs, and files are unencrypted.
Digests require a trusted external reference. The local database and snapshots
share a failure boundary. This release cannot detect rollback of the entire
installation or prove a module's honesty. The interpreter is part of the
trusted computing base. Pin approved binaries and treat all author-supplied
data, including report content, as untrusted.

Use the [historical readback guide](history.md) for earlier method, study, panel,
ablation and program records.
The [schema 1000 upgrade](history.md#admission-and-accounting) accepts 9 and 901 through 908.
The older command paths, service adapters and their original regression suites
are preserved at the tagged checkpoints.

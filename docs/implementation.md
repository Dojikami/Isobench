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
access. The cost is that native programs, model endpoints and general-purpose
agent tools cannot run through this interface. Installing a native program
as the operator would violate that boundary.

```text
operator profile -> module identities and per-role grants
                              |
visible plan -> validator -> controller <-> SQLite decisions
                              |        <-> create-only snapshots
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
two reference calculations separately and emits a receipt tied to the record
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
and exclusions. Each selected run stores the resolution so offline checking
can recompute it without a registry. This trades space for portability and
bounds the size of a plan. The Python reference audit checks execution and
assessment. It does not independently implement the registry resolver.

The [catalog reader](../src/storage.rs) takes a shared guard against the
controller writer and opens a local immutable SQLite snapshot. An ordinary
read-only open can create WAL sidecar files. The snapshot is safe only
under the single-writer contract and with no pending journal data. An
active writer or nonempty journal blocks catalog queries. Let the original
writer finish recovery before retrying. Never remove journals by hand.

## State and failure handling

The controller locks a private directory, requires schema 9 and uses SQLite
WAL, FULL synchronization, foreign keys and immediate write transactions.
The [local identity binding](../src/identity.rs) uses the process token's
user SID on Windows and the effective UID on Unix. A single account owns the
installation. The command fingerprint covers the submitted inputs and
options. The preview and execution fingerprints also cover resolved data
and the installed implementation. The [command handler](../src/experiment.rs)
checks for a receipt before planning and again inside the decision.
Generated IDs are random 128-bit values.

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

The controller records query decisions separately from the immutable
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

This adds a protected write and a local marker per decision. A crash with
only an intent may require operator investigation. For the small
single-writer deployment the controller computes deltas by scanning the
application tables inside the write transaction and verifies history at
open. This favors a simple reconstruction check over throughput. Large
histories and matrices can increase lock duration substantially. Recovery
batches are capped at 64 MiB. There is no compaction or online failover.

### Local operation protocol

The controller records the start of each work, assessment and verification
operation before invoking the child. A unique index limits outstanding
operations to one. Each operation binds its role, ID and complete request
hash. The controller accepts an output of the expected kind only when its
binding matches. It seals submitted bytes together with the run, work
operation and definition fingerprint. The assessor receives only that fixed
target. Verification reruns the method calculation using the selected checker.

Each revision is a bounded snapshot. The controller stages, syncs and publishes
the file without replacement before committing the revision pointer and digest.
Reads check the prefix history against the recorded hashes. Recovery reconciles
one pending snapshot against the last committed prefix. A matching published
reply can finish the interrupted commit. An unresolved start without a reply
records an interruption and never relaunches the operation. The child cannot
initiate external effects. An abandoned child may finish computing within its
fuel limit, without a channel to publish a result to a new controller.

The CLI can stop between operations. Cancellation requires the writer lock
and leaves sealed evidence intact. A failed assessment cannot change an earlier
successful handoff. A failed checker leaves the assessment unverified. A
disagreement remains visible. Independent replay cannot overwrite a prior
decision. Use a new run for a fresh execution.

## What was checked

| Scope | Evidence | Remaining limit |
| --- | --- | --- |
| Local governance | Delegation, expiry, issuer and scope substitution, read and replay after revocation, policy precedence, alternate paths, copy refusal and protected decision integrity | One trusted OS account. No authenticated remote actors or in-flight control |
| Command and storage | Canonical ordering and numeric bounds, bad frames, duplicate delivery without bindings, conflict, foreign key rollback, lock substitution, snapshot readback, missing checkpoint, failed checkpoint publication and altered rows | Local effective account only. Independent administration of checkpoint storage depends on deployment permissions. |
| Experiment | Six planned repetitions, stop between phases, publication conflict, lost evidence, interrupted assignment, retry lineage, findings, cancellation and late charge reporting | One writer, no mid-call preemption, remote recovery or automatic accounting |
| Registry | Atomic batch rollback, provenance and transitive pins, conflicting revisions, read-only queries and pending journal refusal | One local controller, trusted storage and operator, no distributed catalog |
| Configuration | Layering, typed units, ordered combinations, exclusions, preview drift, selected resume and portable revalidation | One coordinate per run, sequential scheduling by explicit resume. No resource reservation |
| Provision | Local description and expiring preflight, exact evidence scope, incompatible program preparation, missing service operations and unverified cancellation, stop and attribution requirements | Service definitions are data only. No native or VM runner, provider execution, agent integration or live enforcement |
| Verification | Same binary, different binary hashes for the same code and a separate Python calculation | Checker agreement alone never establishes implementation independence |
| Workload independence | A separate Cargo workspace builds a fixture against the wire crate. The integration suite checks the same release executable and shared sources before and after the suite and inspects the controller dependency tree. | Only bounded data and observation handoffs are covered. |
| Data shapes | Byte transfer, JSON and multiple binary outputs, skips, two consumers sharing a producer, blocked work and run-level event gaps | No live workspace capture or general task scheduler |
| Role boundary | Disallowed imports, synthetic file, network and credential probes, input projection, reply substitution, exhausted fuel, missing checker and reader | The host, interpreter, installation, OS and operator remain trusted. This is no general native sandbox. |
| Activity constraints | Additional kinds, branching, multiple predecessors, cycles, retargeting, cross-experiment edges and unsupported local templates | Storage and inspection only for additional kinds |
| Recovery and integrity | [Process exit tests](../src/experiment/publication_tests.rs) before and after commit, archive, checkpoint and reply, repeated interruption, forged history, conflicting files and unresolved work | No power-loss, backup restore, remote takeover or hostile storage qualification |
| Calculation | Both reference methods, direct and interactive paths, classification policies and independent Python readback | Supplied responses cannot establish provider behavior, service usage or timing. |

These are local checks. Every run reports deployment qualification as
`unqualified`. There is no live service enforcement, independent agent authentication,
independent billing, resource telemetry or automatic promotion in this release.
A future integration must establish actual call identity, authorization,
reservation, mediation, cancellation and settlement before claiming those
controls. A recorded tool event cannot establish any of them.

## Preservation and limits

The controller's operational store, profile and export require OS access
controls. Snapshots include protected inputs, and files are unencrypted.
Digests require a trusted external reference. The local database and snapshots
share a failure boundary. This release cannot detect rollback of the entire
installation or prove a module's honesty. The interpreter is part of the
trusted computing base. Pin approved binaries and treat all author-supplied
data, including report content, as untrusted.

Use the [historical readback guide](history.md) for earlier method, study, panel,
ablation and program records. The M9 store does not upgrade or resume them.
The older command paths, service adapters and their original regression suites
are preserved at the tagged checkpoints.

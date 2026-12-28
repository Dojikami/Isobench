# Portable records and installation recovery

Use a portable record to share an authorized result. Use an installation
backup to repair missing data under the original, surviving owner.
Both operations require private storage and independent trust decisions.
Run offline after stopping the resident controller. Example names below
denote operator-supplied paths, identifiers or digests. Keep destinations
new, directly beside the source home. Set `ISOBENCH_CHECKPOINTS` to each
installation's original protected checkpoint store when using its home.

## Exchange a result

Obtain both installation IDs from `integrity` on trusted systems. Review
the recipient, sensitivity, purpose, retention, permitted evidence and
the transfer channel before exporting. A protected selection includes
answer inputs. A metric cut can disclose information about the **entire
experiment**, including other runs, sources, batches, costs and reports.
Use a summary if only the recorded stage may leave the installation.

```sh
isobench --home SOURCE portable export RUN PACKAGE --recipient RECEIVER --include-protected --measurement CUT
isobench --home SOURCE portable export RUN SUMMARY --recipient RECEIVER --summary
isobench portable inspect PACKAGE --sender SENDER --recipient RECEIVER --expect MANIFEST_SHA
isobench --home TARGET portable import PACKAGE --sender SENDER --expect MANIFEST_SHA --origin SOURCE_GUARD --release RELEASE
isobench --home TARGET portable show NAMESPACE --receipt RECEIPT
```

- Export requires read and export access in the run's scope. Omit
  `--measurement` or repeat it for specific calculations in the same
  experiment. Observation-only cuts require no evaluator role. Each
  report-based cut also requires evaluation permission. A denied cut
  blocks the whole selection before writing the package. Summaries omit the
  protected body and carry a new ID and the original revision digest.
- Before writing the package, the controller records possible delivery to
  the recipient. For an export with measurements, the disclosure identifies
  the Run revision and maps each selected measurement ID to its artifact
  digest. Different selections for the same Run have distinct disclosure
  revisions. If writing stops, the record survives even without a release.
  Treat a partial package as private and incomplete.
- Supply `manifest_sha`, `release` and the expected identities through
  a trusted channel independent of the package. A new manifest and
  matching object hashes can be constructed by anyone. Offline inspection
  verifies the supplied pin and reports coverage. It cannot establish
  the provenance of that pin.
- Import is local owner administration. Independently select the real
  sender checkpoint directory with `--origin`. Its binding and immutable
  access decision must confirm sender, generation, authorized scope,
  checkpoint, release digest and intended recipient. Never use a sender
  directory supplied with the transfer. This implementation requires
  access to both protected stores under the same trusted OS account.
  It supplies no network authentication, encryption or key distribution.
- Keep the receiving installation's `receipt` and `namespace`. Only
  admitted copies can be opened through `portable show`. Each import
  uses a fresh directory under `imports/`. The controller rechecks the
  package against the local receipt. Original IDs never become local
  commands, grants, profiles, spending capacity or operational records.
  Failed copies are restricted, even if some files were published.

Before an imported Result becomes available to influence selection,
[record its source](optimization.md#record-earlier-results) with the receiving
installation's `receipt`. An aggregate can link to the original Tasks
even when the selector sees only the score. If the score cannot be
traced to its Tasks and there is no known exposure, independence is
unknown. A private import or a report kept separate from selection
and advancement leaves independence intact.

### Complete an interrupted import

Retain the source package, release receipt and access to the same trusted
sender checkpoint store. The receiving owner writes and checks a private
copy outside `imports/` before committing an `import/1` decision. A
successful decision pins the namespace, sender, release and manifest.
The controller publishes the entire directory with a no-replace rename.
The receiving home and `imports/` must share a volume.

If the reply was lost, inspect the receiving owner's restricted audit.
Match the allowed local administrative decision to the exact release,
manifest and sender. Use the access entry's digest as `RECEIPT`. Review
the namespace too, since separate imports of one release are permitted.

```sh
isobench --home TARGET governance audit --actor local
isobench --home TARGET portable import PACKAGE --sender SENDER --expect MANIFEST_SHA --origin SOURCE_GUARD --release RELEASE --resume RECEIPT
```

* With no committed admission and an intact audit store, repeat the
  original import. Unreceipted scratch remains private and excluded
  from recovery sets. It never authorizes a read or a transfer.
* With the matching receipt, repeat the command with `--resume`. It
  checks current owner permissions and the original release again,
  rechecks the staged package before publication or verifies the
  already published copy, and returns the original references. Without
  `--resume` a successful new import gets a different namespace.
* Complete outstanding admissions before backup. A missing admitted
  namespace blocks backup. Do not remove receipts, substitute a package
  or move an unreceipted directory into place. If either copy conflicts,
  the original authorization cannot be established, or the audit is
  incomplete, retain the materials under restriction for operator review.
  Older unreceipted directories inside `imports/` remain untrusted.

### Format and repeatability

`export.json` uses `export/1` and `canonical-json/1`. It describes
the run revision, checkpoint, dependencies, omissions, coverage and the
exact lengths, versions and SHA-256 digests of files. One LF-terminated
record in `records/run.jsonl` preserves `record/3` bytes or the transformed
`summary/1`. Optional `records/measurements.jsonl` lines identify the
calculation, input digest, definition and output artifact. The
`objects/` directory holds digest-named bytes. Each object or record file
is bounded by 4 MiB and the aggregate payload by 64 MiB. The reader rejects
unsafe paths, links, substitutions, extraneous files and unresolved
references in supported selections.

A summary permits no recalculation. A full selection lets an authorized
reader check the run and selected input cuts, including original service
attribution. Preserve trusted method, reducer, proof and service
dependencies separately. Offline checks do not run a reducer, infer
method correctness or reconstruct a provider response. For a semantic
check use trusted local inputs and code at the originating installation.
Unknown record revisions inside a supported envelope retain their bytes,
with `readable=false` and opaque coverage. Unknown envelopes fail closed.

## Protect an installation

### Transition to external locks

Use the original account on the original host. Keep the home, its parent
and the independent checkpoint store private and stable. The controller
creates a sibling directory named `.isobench-` followed by the SHA-256 of
the canonical home path in UTF-8, lowercased before hashing on Windows.
Protect this directory separately from the home. Preserve the actual
files in place, including their filesystem identities. Restoring a copy
of the directory cannot re-establish ownership.

1. Complete older repairs, pinned operations and incomplete publication
   using their original releases. Quiesce every writer, resident service
   and offline invocation. Preserve and verify the previous set with
   its original executable and dependencies. Inspect current integrity
   and outstanding obligations before changing the writer.
2. For pre-transition schema 1401 through VT5.1, run
   `isobench --home HOME integrity --migrate-locks` offline as the
   original owner. Follow this with [integrity --upgrade](history.md#upgrade-to-schema-2100).
   Installations on 0.16.4 and schemas before 1401 use the upgrade directly.
   Check the original home and checkpoint paths before either command.
   Existing `control/1` review stores are outside this transition.
3. With the legacy locks and a database writer reservation held, the
   controller verifies the database and history, pending publication,
   idle state and the owner's current administrative authority. Finish or
   cancel pinned work under the original release before transitioning.
   A denied check can leave an independent audit receipt. It cannot
   publish ownership or change the legacy binding.
4. The controller publishes a sibling containing three locks and an
   immutable `control/2` binding. A protected copy at
   `ISOBENCH_CHECKPOINTS/control` commits the transition. The legacy gate
   gains a permanent version suffix. After interruption, repeat the same
   offline command. Before the pin, a historical writer might have
   advanced the installation. The retry checks current state again.
   After pinning, acquisition starts with the external session, then
   supervisor and writer gates, before checking the local gates.
   Isolate partial or conflicting bindings. Never remove the independent
   pin or truncate any gate by hand.
5. Verify integrity again. Create and rehearse a new recovery set before
   relying on this release. Retain prior sets with their exact controller
   executables, dependencies and verification receipts.

#### Exclude historical executables

Enforce exclusion **before** admitting work, throughout repair and after
restart. Restrict the installation account, executable directories, data
paths and their parents to the approved deployment. Use host application
control that permits only the qualified controller digest for this role.
Keep historical controllers and dependencies offline and inaccessible
to the deployment. For historical verification use an isolated machine or
account with private copies and no access to live state, shared resources
or service credentials. Record binary digests, the applied policy and a
denied launch test. Restrict every executable path, including copies,
scheduled tasks, services and maintenance tools. If exclusion cannot be
established, do not activate the installation.

Historical code with access to the parent of an absent home can recreate
files before it notices a conflicting external owner. With the guard
omitted it may even initialize a different installation. The external
lock cannot constrain code that ignores it. Treat any such attempt as a
possible competing owner. Stop and fence all controllers, isolate
adapters, preserve original paths, identities, journals, independent
records and a full inventory of the competing tree. Check for commands,
effects and resource use under both identities. Freeze uncertain scope.
Only after the accountable recovery authority documents exclusion,
reconciles both histories and approves isolation may an operator move the
**entire** conflicting home intact to protected quarantine. Never merge
histories, delete conflicting files or move the stable external locks.
Verify the original guard and review the original recovery point again.
If an external fence is already pending, only its exact approved retry
can proceed, and only if the approval still covers the facts. Otherwise
keep the installation isolated for independent investigation.

The external `session.lock` excludes other writers. `writer.lock` gates
publication and reader snapshots. `inference.lock` preserves exclusion
across service waits when the one-shot writer releases its session to
allow control changes. Recovery acquires all three. File identity uses
volume and file index on Windows, device, inode and creation time on
Unix. Require stable identities, private local storage and OS locking.
Linux requires `statx` with birth time. Unsupported filesystems fail closed.
The default in-home checkpoint directory cannot support whole-home recovery.

### Create a set

1. At creation, configure an external, independently protected checkpoint
   store as described in [installation verification](experiments.md#verify-the-installation).
   Retain original account, lock files, paths, volume keys, approved
   executable, configuration and local dependencies. Secure all ancestors,
   sibling directories and scratch space against other writers. Backup
   contents are sensitive plaintext at the application layer.
2. Schedule sets according to loss and downtime objectives. Make a set
   before administrative changes. Quiesce execution, finish any pinned
   [publication](experiments.md#finish-an-interrupted-publication) and
   account for interrupted work with the original controller. Busy work,
   unknown journals and incomplete publication block backup. Open costs,
   held resources and unresolved external effects can remain outstanding.
3. Inspect `integrity` and each `experiment obligations EXP`. Use the
   [journal acknowledgements](implementation.md) when due. Processed
   records confirm ingestion. A separate verified journal copy records
   recovery coverage. Neither implies cessation, settlement or permission
   to discard evidence. A full set records the actual acknowledgement
   state, including absent acknowledgements.
4. Create a set and save its returned `receipt` separately. The local
   owner requires backup, administration, catalog, integrity, read and
   export permissions, including scoped read and export grants. Recovery
   checks evaluation evidence and work measurements for integrity without
   returning their contents or granting evaluation access.
   The protected receipt authenticates `recovery.json` independently of
   the backup media.

```sh
isobench --home HOME recovery backup SET --rpo-seconds 3600 --rto-seconds 120
isobench --home HOME recovery verify SET --receipt RECEIPT
```

The `recovery-set/3` manifest binds the installation, generation,
configuration, controller executable digest, schema, objectives,
checkpoints, journals, assignments, current obligations, retention and
exact file and directory inventories. Empty directories are significant.
For example, every imported summary requires an empty `objects/` directory.
Verification reconstructs the recorded directories in staging. Restore
creates only missing directories and rejects unexpected entries. The
report counts missing directories separately from missing files. For a full backup, `controller.blocks` stores a consistent
SQLite image as ordered, indexed 4 KiB blocks. `evidence.pack` concatenates
the manifest's sorted files, including controller archives, supervisor
journals, witnesses, access records, imports and protected evidence.
Separate retained copies of guard records are checked against the originals.
They can never replace the independent store.

For [workspace teams](organization.md), the database image includes team
revisions, run bindings, exchange payloads and receipts. Protect those
payloads as carefully as the workload inputs. Retain the independent
physical inventory, credential retirement records and service evidence
under their original custody controls. Before backup compare
`governance team ORG` with each experiment's assignments and obligations.
Record the parent, instance, position, authority revision and unresolved
effects for every participant. Preserve earlier membership and routes.
Restoring the database neither reconstructs a Prime kernel nor proves
whether a guest, provider call or pending delivery has ceased.

For [optimization](optimization.md), compare `positions.optimization` across
the exact cut and a replay to the same head. Backup, rehearsal and repair
check branch predecessors, command receipts, baseline revisions and heads,
paired evidence links, arm funding and Task membership. Inspect each
family's remaining budget, commitments and unresolved amounts alongside
the operation holds. `open_proposals` includes unanswered offers and accepted
nominations without trials. Check the branch stop and current head before
acting on either. Review open comparisons, both arms of each pending pair
and the retained or released material. Disclosure counts and a digest bind
the proposal views, recorded disclosures, unclassified catalog access and
import receipts without returning protected Task inputs or feedback.

Recovery checks the entire installation and preserves earlier decisions.
Review the family's selectors and recorded Result sources before resuming
work. The [confirmation checks](optimization.md#check-prior-disclosure)
follow Result disclosures across branches, retries and resumed work,
including Results available to selection before the search opened.
Recovery alone cannot certify independence, settle external
effects or grant fresh execution authority.

For an incremental image keep a separate `integrity --snapshot BASE`,
its independently recorded SHA-256 and the earlier verified set. Append
`--base BASE --base-sha SHA` to backup and `--base BASE` to both verify
and restore. The base must anchor the same history. Only changed blocks
are stored for this image. The set still carries full logical history
and evidence. Reconstruct exact SQLite bytes and validate every committed
change in order, including predecessor, row fingerprints, state roots
where recorded and independent checkpoints. No archived SQL or adapter
is executed. The final database must agree with the replay.

### Advance a snapshot with the recovery log

Create a set and run the exact-cut verification above at N **before**
further work. Retain the returned `verification` as `EARLIER` separately
from the backup receipt. Independent checkpoint storage must survive
the intended failure, including loss of the whole home. Provide the same
protected storage and confidentiality as the primary evidence store.
Size it for the entire retained log, evidence and independent records.
Losing both copies, losing the external locks or requiring a new host or
controller generation is outside this procedure.

Each decision uses the existing SQLite history and local archive. Before
publishing its committed checkpoint, the writer retains the canonical
transaction bytes in the protected `forward` directory of the independent
store, with the final rowids and an inventory of referenced evidence.
Files are copied by digest and reused. A receipted portable import has
its own independent namespace inventory. The guard's create-only storage
and custody protect order metadata and inventories. Internal checksums
detect corruption. The independent intent and commit authenticate the
original transaction. No copy by itself establishes a commit. A failed
publication withholds success and dependent work. Preserve the original
intent and follow [publication recovery](experiments.md#finish-an-interrupted-publication).
Independent copies never imply a supervisor recovery acknowledgement
or permission to discard data.

After unexpected loss, preserve survivors and exclude writers. For a
block-difference set append `--base BASE` to both commands. No later
target database, set or preselected digest is required.

```sh
isobench --home HOME recovery verify SET --receipt RECEIPT --forward EARLIER
# Review the returned point and positions using the procedure below.
isobench --home HOME recovery restore SET --receipt RECEIPT --forward EARLIER --approve VERIFICATION --policy POLICY --evidence INVENTORY
```

Forward recovery targets the latest independently witnessed head M.
When N is still current, use exact-cut verification unless an independent
portable import has advanced the evidence store. In that case forward
verification restores the later admission with zero SQLite changes. The verifier reconstructs the
authenticated image at N in isolation and requires a contiguous
`recovery/4` suffix under schema 2100. Earlier formats can occur in the
prefix. After the [schema upgrade](history.md#upgrade-to-schema-2100),
rehearse a new full set. For each sequence it checks
installation, generation, predecessor, authority, intent, checkpoint,
changes and before values. Authorized abandonment advances history
without applying the abandoned candidate. Replay vacates all changed
keys before inserting final typed values at witnessed rowids under
deferred foreign keys. It compares the observed changes, order and
state root before committing each step. No archived SQL is executed.

Only disposable scratch relaxes SQLite synchronization. An interruption
discards that attempt. Repair syncs the completed image and every missing
file, then verifies the installed stores before lifting the fence.
Approval binds the earlier verification, recovered head, exact inventory,
row order and positions. A later decision requires a fresh verification
and review. No rollback or automatic dispatch is authorized.

A higher unmatched intent, missing payload, missing admission, ambiguous
journal, busy operation, conflicting survivor or unmet authority
requirement blocks activation. Preserve unacknowledged journal suffixes
independently and check for later observations before approving repair.
A guard copy covers recorded data, never unreported physical effects.
If the last writer or supervisor may still act or authority to resume
cannot be established, remain offline.

### Rehearse and repair

Retain the exact executable that created each set. Both verification and
restoration compare its SHA-256 with the authenticated manifest before
staging. A different executable fails even at the same version and
database schema. There is no override. Make and rehearse a new set for
each build. Preserve earlier sets and their original executables
separately. For an interrupted restore begun with an older release,
isolate the installation and preserve all evidence for operator review.
The current executable cannot take over that repair.

`verify` performs an isolated rehearsal under the external locks. Only
private staging receives replayed database writes. The final validation
uses a read-only connection for SQLite and reference checks. No supervisor starts and no request is delivered. The independent
store records access and successful verification. The report identifies
the verified checkpoint, journal and file coverage, absent objects, open
charges, outstanding manual obligations, unresolved operations, held
capacity, elapsed time and a
`verification` receipt. Keep reports and failure diagnostics externally.
Only the current confirmed head is eligible. A refusal after selecting
the range reports the highest observed sequences and the unverified
range. Unknown loss and time remain null. A refusal gives no RPO credit. Successful verification
therefore covers zero lost confirmed controller decisions even for a
nonzero RPO. Backup age is reported separately. A newer intent blocks
recovery, even within the requested loss window. The RTO result measures
that operation only. Record the selected range, actual replay count,
`image_ms` (included in `isolated_ms`), `repair_ms` on repair, and total
`elapsed_ms`. Zero uncovered time applies to confirmed controller
decisions through the protected head. External effects can remain
unknown. Measure service recovery separately from the failure to the
first authorized use of the required capability, including operator
review and dependency recovery. The controller leaves
`service_recovery_ms` unset because it cannot observe this interval.

For loss under **unchanged ownership**, preserve surviving stores first.
Exclude all concurrent work. Rehearse again. Compare the returned
`positions`, checkpoint and policy history with current resource managers,
supervisors, external receipts, restrictions, holds and independent
authority records. Resolve discrepancies before proceeding. Never infer
cessation from silence or allocate an uncertain slot. Keep a private
external inventory of the findings, including the authorization to
resume only under current restrictions. Hash its actual bytes. Record
a separate UTF-8 JSON policy with these fields.

| Field | Value |
| --- | --- |
| `schema`, `scope` | `resumption/1` and `same_host_retain_all` |
| `verification`, `positions_sha` | Exact values from the rehearsal |
| `external_evidence_sha` | SHA-256 of the nonempty operator inventory |
| `holds` | Array of hold reference digests. Include all `retained_holds` from verification and any subsequent holds. |
| `removals` | Empty array required. Any outstanding removal blocks access restoration. |
| `reason` | Nonempty operator rationale, up to 1,024 bytes |

Keep both inputs outside the home and set. The authenticated operator
is responsible for their accuracy. The controller verifies the binding
and digest but cannot establish physical occupancy or external facts.
If additional effects cannot be bounded, new restrictions are missing,
authority is uncertain or removal decisions conflict, **keep the
installation offline**. Preserve the preceding verified set and all
original records. Follow the [disposition and retention policy](disposition.md)
for permanently unresolved positions and retained evidence.

```sh
isobench --home HOME recovery restore SET --receipt RECEIPT --approve VERIFICATION --policy POLICY --evidence INVENTORY
isobench --home HOME integrity
```

Restore repeats verification before filling absent files. It rejects
changed survivors, missing independent pins, outstanding SQLite writes,
unexpected journals and conflicting allocations. The controller syncs
the approved intent digest on the external publication lock first.
If the home or its local locks were lost, reviewed repair can recreate
them under this fence at the original path. Verification alone leaves
them absent. Repair mirrors the fence on the local writer lock before
publishing `recovery.pending`. It rechecks the installed stores and
current permissions, records the protected resumption decision, removes
the marker and then clears the local and external intent suffixes in
that order. Both locks retain the permanent version binding.

During replay or repair, a crash can leave private scratch directories
and unpublished files, including read-only copies. The controller recognizes
only regular single-link staging files named `.stage-` followed by 16 ASCII letters or digits.
These have no authority and are left untouched. Portable directories
retain exact inventories, so repair stages their files outside those
directories. Backups exclude publisher scratch. Keep the installation
private and allow space for retained scratch after interruption.

After inspecting survivors, retry with the exact executable, set, receipt,
approval, policy bytes and evidence, even if the process exited between
any of the lock and marker updates. Replay restarts on a new copy of
the same snapshot. A partial or conflicting lock binding
requires investigation. Never edit or replace a lock, remove a marker
or discard damaged files to force activation. No execution starts
automatically. Recheck permissions and obligations before issuing a fresh
authorized command. Reconcile each outstanding operation by its original
identity.

This procedure covers local data loss with surviving ownership. It
cannot replace a controller, mint a generation, recover an independent
store, detect coordinated rollback of all trust anchors or fence another
host. Preserve copies on separate protected media outside the failure
boundary. Verify coverage again after moving copies back. A successful
rehearsal on one volume establishes no power-loss or site-loss guarantee.

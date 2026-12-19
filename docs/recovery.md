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
2. On schema 1401, the first writer using this release transitions the
   locks automatically. Use `governance init` on the existing installation
   with the **original** home and checkpoint store. Confirm the paths and
   existing database first because that command can also create a new
   installation. On earlier schemas use the [upgrade procedure](history.md).
   Read-only inspection alone leaves the old protocol intact.
3. The controller excludes old writers through the original session and
   publication locks, including the service gate when present. It publishes
   a new sibling with three lock files and `binding.json`. The `control/1`
   binding pins the owner record and file identities. An immutable copy
   at `ISOBENCH_CHECKPOINTS/control` makes old checkpoint inventories
   ineligible even if an older home returns. The local writer binding also
   gains a permanent suffix. A retry can finish a transition interrupted
   after sibling creation, independent publication or the complete suffix.
   Keep partial, missing or conflicting bindings offline for investigation.
4. Check the checkpoint again. Create and rehearse a new recovery set
   before relying on the new release. Keep old binaries and verified
   sets separately. Once transitioned, earlier controllers cannot resume
   operation here. Never remove the control record to allow a downgrade.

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
isobench --home HOME recovery backup SET --rpo-seconds 3600 --rto-seconds 300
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

Take a verified snapshot at sequence N. Record the returned checkpoint,
retain the file independently and record the SHA-256 of its main file.
After subsequent decisions, quiesce the writer and inspect the later
checkpoint M with `integrity`. Confirm M against the independent store.
Use its `digest` as `TARGET`. Review current access and obligations at M.

```sh
isobench --home HOME integrity --snapshot BASE
# After subsequent work, select and verify the latest confirmed point.
isobench --home HOME integrity
isobench --home HOME recovery backup SET --rpo-seconds 0 --rto-seconds 300 --base BASE --base-sha SHA --replay-to TARGET
isobench --home HOME recovery verify SET --receipt RECEIPT --base BASE
```

Supply the same `--base BASE` to restore. The manifest binds the base
digest, size, sequence and anchor, the target checkpoint, row order
and the complete archive inventory. There is no `controller.blocks` in
this mode. Retain BASE separately from both the home and set. Never
substitute a copy of a live database or discard SQLite sidecars.

Backup first exercises the advancement on a private copy. Verification
and restoration each repeat it using the packed archives and surviving
independent pins. The verifier authenticates the schema and all prefix
rows at N, then applies exactly N+1 through M in order. It requires the
committed checkpoint and corresponding intent, predecessor, installation,
generation, original authority references and before values for each
change. An authorized abandonment advances history without applying the
abandoned candidate. The controller binds typed values to local statements
and rechecks the actual changes and state root before committing each
transaction. No archive supplies executable SQL. The final staged open
independently checks the complete history, database, row ordering, journals
and evidence against the selected target. A failed replay has no authority.

Use a current schema 1401 snapshot in WAL mode and a contiguous
`recovery/4` suffix. Earlier formats may occur in the verified prefix.
Take a new base after any migration. This procedure requires a protected
set through the current confirmed head. A stale set, a later intent,
a history gap or conflicting survivor blocks restoration. It cannot
recover a newer point from loose logs alone or authorize rollback.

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
Only an exact current checkpoint is eligible. Successful verification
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

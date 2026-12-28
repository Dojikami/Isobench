# Read historical records offline

The previous release tags preserve their source, dependency locks, tests,
commands and method semantics. Keep each original manifest, external seal,
deployment record, provenance and the matching trusted executable and dependencies
in private storage. Keep the earlier decision even if a later method disagrees.
A missing input stays missing.

| Tag | Record interpretation |
| --- | --- |
| milestone-1 | Classification matrix, ordering, exact matches and linked reproduction |
| milestone-2 | Frozen search and confirmation with separately sealed children |
| milestone-3 | Reader contexts, conditional arbitration and role costs |
| milestone-4 | Rotated controls, matched validation Tasks and ablation reports |
| milestone-5 | Table/1 actions, hidden trials, paired outcomes and draft reports |
| milestone-6 | Direct offline methods with `installation/1`, schema 6 and `record/2`. The historical `verified` stage records checker agreement. |
| milestone-7 | Catalog, selected coordinates and frozen configuration under schema 7. Method records use `record/3`. |
| milestone-8 | Version 0.8.0 experiment lifecycle and command receipts under schema 8, with post-commit archives and checkpoints. |
| milestone-8.1 | Version 0.8.1 uses schema 801, independent pre-commit intents and verified publication completion. |
| milestone-9 | Schema 9 adds local governance, role and policy checks and protected access decisions. The history entry can reference only the last actor check. |
| milestone-9.1 | Schema 901 adds event storage, ordered access checks and authenticated publication recovery. |
| vertical-test-1 | Schema 902 adds governed one-request inference. Unresolved allocations also hold the installation slot. |
| vertical-test-1.1 | Schema 903 separates inference effect, slot release and accounting evidence. |
| vertical-test-2 | Schema 904 adds a represented agent, serial service calls and a tool budget. |
| vertical-test-2.1 | Schema 905 tracks tool slot release and tool evidence separately from settlement. |
| runtime-consolidation-1 | Schema 907 collects supervisor checkpoints and late effects. |
| runtime-consolidation-2, runtime-consolidation-2.1 | Schema 908 retains the delegated journal, witness and activation revision. |
| milestone-10 | Schema 1000 uses common position, allocation and charge records. |
| milestone-11 | Schema 1100 scopes live operations to each run and records physical resource identities and explicit journal acknowledgements. |
| milestone-11.1 | Schema 1100 retains unconfirmed execution positions and accepts independently verified late success. Prior release evidence remains intact. |
| vertical-test-3 | Same runtime, schema and interpretation as milestone-11.1. Adds a contention regression and a [qualification procedure](qualification.md). |
| vertical-test-3.1 | Version 0.11.2, schema 1101. Disposable instance digests and independent cessation for unconfirmed local roles. |
| vertical-test-3.1-final | Same schema and version. Verified cessation after preparation cancellation resolves the execution without dispatch. |
| milestone-12 | Version 0.12.0, schema 1200. Governed seals include a publication intent and authenticated manifest digest. |
| milestone-13 | Version 0.13.0, schema 1300. Evaluation history, verified reports and explicit result revisions. |
| milestone-13.1 | Version 0.13.1, schema 1300. Governed cancellation of an evaluation after handoff. No migration or retroactive result selection. |
| milestone-14 | Version 0.14.0, schema 1400. Ordered observations, metric definitions, measurement receipts and independent result qualification. |
| milestone-14.1 | Version 0.14.1, schema 1401. Essential evidence holds, independent qualification revisions and complete-criteria work decisions. |
| vertical-test-4, vertical-test-4.1 | Schema 1401. Preserve the original 0.14.1 work selection and the 0.14.2 scope-aware selection separately. |
| milestone-15 | Version 0.15.0, schema 1401. Optional service action selection, mediation reviews and adapter transport controls. |
| milestone-16 | Version 0.16.0, schema 1401. Versioned measurement inputs, data-only imports, suffix coverage and original-owner recovery. |
| milestone-16.1 | Version 0.16.1, schema 1401. Recovery sets bind directories and require the recorded controller. Interrupted repairs fence earlier writers through the installation lock. |
| vertical-test-5.1 | Version 0.16.2, schema 1401. Publication retry, receipted import completion, scoped measurement access and conservative adapter lifecycle checks. |
| milestone-16-completion | Version 0.16.3, schema 1401. Pre-loss replay exercise and first external lock protocol. |
| milestone-16-completion.1 | Version 0.16.4, schema 1401. Forward recovery after loss and explicit offline ownership transition. |
| milestone-17.1 | Schema 1700. Scoped qualification comparison and complete historical impact links. |
| milestone-18-rc.1 | Version 0.18.0, schema 1700. Direct streams, linked observation windows and original operating ranges. |
| milestone-18.1 | Version 0.18.1, schema 1700. Targeted offers, version 2 operating ranges, checkpointed direct refusals and offline liveness rules. |
| milestone-19.1 | Version 0.19.2, schema 1700. Single-use workspace sessions, grouped native calls and protected interruption evidence. |
| milestone-19.2 | Version 0.19.3, schema 1700. Optional assignment-scoped Windows service transport with fresh workers. Preserve original transport and teardown observations. |
| milestone-20-rc.1 | Version 0.20.0, schema 2000. Initial organization and exchange records. |
| milestone-20.1 | Version 0.20.1, schema 2001. Organization funding, exchange decisions and team teardown observations. |
| milestone-21-rc.1 | Version 0.21.0 introduced schema 2100. Earlier search histories can lack disclosure provenance. |
| milestone-21.1-c1-c2-rc.1 | Disclosure tracking and corrected selection. Earlier policies lack the later per-arm allocation marker. |
| milestone-21.1 and milestone-21 | Accepted source at `5cd4c92`, also tagged `milestone-21.1-c6-rc.1`. Controller 0.21.1-c6.1, schema 2100. |

## Upgrade to schema 2100

**From 0.20.1 or earlier**, follow the offline transition below. An
outstanding guest reservation blocks the change from schema 2001.
If the original installation cannot establish release, preserve it with
its original controller and independent store. A new installation cannot
settle those positions.

**From a schema 2100 candidate**, there is no new schema migration.
Keep the original reader and executable for each history and recovery set.
A shared schema number cannot establish that two controllers enforce the
same search rules. Preserve old comparisons as recorded. Searches without
`arm-ceilings/1` still allow restriction, release, abandonment and reversal.
Start a new search for new trials.

New independent confirmation requires a home initialized with
`material.view/5`. Earlier homes, including `material.view/4`, cannot
establish complete coverage of Result disclosures and advancement
decisions. Preserve individual receipts from those homes. For an unverifiable
historical confirmation, `experiment search` adds
`"historical_independence":"unknown"` beside the original record.
The decision, baseline and command receipt retain
their original meaning. Upgrading the schema cannot supply missing evidence.

Before relying on a new executable, follow the
[same-owner rehearsal](recovery.md#rehearse-and-repair) with a fresh full
set. Check the checkpoint, restrictions, receipts, inventory and obligations
with dispatch disabled. Keep the old sets, dependencies and ownership
records. The original authority must reconcile any pending external effect.

Version 0.21.0 adds [optimization and baseline records](../src/optimization.sql).
Earlier analysis baseline references retain their recorded validation status.
The upgrade creates no searches, implicit disclosure records, authority grants
or promoted revisions from these references. Earlier controllers counted
ordinary experiments and standalone runs across the installation as prior
exposure. The [current check](optimization.md#check-prior-disclosure)
follows previous Results available to influence the choice, wherever
they originated. It also checks which Results determined advancement
in the same search family. A prior Run or knowledge of the Task alone
leaves independence intact.

Version 0.20.1 adds [exchange timing and decision references](../src/exchange.sql).
Schema 2000 rows retain their wall times and identifiers. New fields are
unknown for those rows. An earlier seal has its original coverage even
when the installation still contains separate exchange records.
Never infer a missing collective limit from historical member grants.
A cooperative team without a budget is for historical readback and
restriction only. Use a fresh authorized definition under a new identifier
for new work. As with schema 1700, a guest hold blocks this upgrade.

Version 0.20.0 adds [team revisions, seats and exchanges](../src/organization.sql)
to the controller database. Existing assignments acquire no inferred
membership, communication history or isolation guarantee. Prior guest
reservations retain their original meaning. A schema 1700 installation
with any guest hold cannot upgrade, even after a successful workload.
Retire and reconcile each guest using the original controller first.
Preserve every unknown stop, unresolved charge and original release
decision.

For new execution prefer a fresh private home with independent checkpoints.
For an existing installation the [upgrade](../src/storage.rs) accepts
verified schemas 9, 901 through 908, 1000, 1100, 1101, 1200, 1300, 1400,
1401, 1700, 2000 and 2001. It applies the necessary earlier transitions in order.

1. Rehearse offline on a disposable installation. Preserve the original
   executable, dependencies, profiles, ownership records, checkpoints and
   verified recovery sets. Compare original seals and historical readback.
2. Use the pinned controller to finish or cancel pending work, including
   standalone runs, assessments and reassessments. Resolve unfinished
   publications and reconcile external effects. Record all outstanding
   commitments and holds. Stop the resident writer and exclude other
   processes and older builds from the installation.
3. Preserve the original OS owner and checkpoint binding. For legacy
   schema 1401 through VT5.1, perform the [external lock transition](recovery.md#transition-to-external-locks)
   first. Keep 0.16.3 `control/1` stores isolated with their original build.
   A schema 1700 installation already uses the external lock protocol.
4. With the new executable offline, run the following commands. Verify
   the checkpoint after the recorded `schema.upgrade` decision, then
   compare the historical runs, grant revisions, seals and outstanding
   obligations against the original inventory.

   ```sh
   isobench --home DIR integrity
   isobench --home DIR integrity --upgrade
   isobench --home DIR integrity
   ```

5. Create and rehearse a [new full recovery set](recovery.md#create-a-set)
   with the exact new binary. Forward replay cannot cross the schema change.
   Keep all preceding sets and executables. Replan with the new bindings
   and review the deployment before using [concurrent guests](admission.md#configure-disposable-guest-capacity)
   or [workspace teams](organization.md). A change of controller never
   authorizes replay of an earlier effect.

The following sections document historical transitions with the named
executables. Use the procedure above for the current writer.

## Moving from 0.19.0 to 0.19.1

Schema 1700 remains in use. Keep the original executable, runtime image,
bindings and evidence with each earlier installation. Exclude old writers.
The original session pin is stable when the optional controls are omitted.
Do not change the conversation format on an existing assignment.

Build a fresh Prime image with the current adapter. Pin the image,
synchronous chat adapter, broker, observer and approved launcher in a
new installation. Use [native chat and bounded sessions](workspace.md#native-chat).
Replan and recheck the assignment, gateway and guest together. Rehearse
restoration with the actual new executable before relying on it. A matching
schema does not transfer qualification or settle previous commitments.

## Moving from 0.18.1 to 0.19.0

Use a fresh installation and independent checkpoints for a new session.
The schema remains 1700. Exclude older writers. Old definitions and
allocations omit the optional session fields and retain the earlier
workload handshake and observer rules. Do not add a session pin to an old
plan or upgrade an old cessation report. Existing results, refusals,
commitments and recovery sets remain bound to their original evidence.

Keep the original controller, dependencies, approved access and lifecycle
records. Resolve pending work under that installation before a separately
authorized transition. Verify offline readback on copies. Rebuild, pin and
rehearse a fresh [recovery set](recovery.md) with the exact new binary
before relying on it. Requalify the environment, image, broker, provider,
tool and observer together before operational use.

## Moving from 0.18.0 to 0.18.1

Use the new client and resident together. Complete or reconcile prior work
with its pinned executables. Retain those installations, recovery sets and
independent checkpoints. Use a fresh home and review changed adapter pins
before a new load. Test historical readback and restoration on isolated
copies. A new build needs a fresh recovery set and restoration rehearsal.
The database schema remains 1700. Keep older writers away from new commands
and results.

An `operating-range/1` output remains available through measurement replay.
Its `issued` count includes controller attempts that never sent a request.
The current range query requires a new calculation under
[`operating-range/2`](load.md#compute-and-query-a-range). Review any
corrections, changed coverage and essential source requirements first.
An old optional window cannot supply a mandatory occupancy measurement.
The historical cut, its dependencies and the original accounting stay
unchanged.

## Moving from 0.17.1 to 0.18.0

Schema 1700 remains unchanged. The direct streaming flag defaults to
false. Older definitions omit the load, window continuation, stream and
inference metric fields on reserialization. Existing work and analysis
selections keep their original interpretation. A synchronous elapsed time
cannot establish first-token or engine-phase timing.

Close or reconcile old work using its original controller and adapter.
Exclude old writers. Preserve the original store, checkpoint location,
executable, dependencies and verified recovery set. Rehearse readback on
copies before any change. Keep older readers away from installations that
have recorded new variants even when the schema number matches. Use a fresh
home for qualification. Rebind new executable and adapter identities, review
their [configuration and measurement coverage](load.md) and rehearse a full
backup and restore with the exact new executable. An older backup remains
bound to the original executable.

## Moving from 0.17.0 to 0.17.1

Both use schema 1700. Finish pending work with its original bindings,
stop the resident controller and exclude older writers before switching.
No SQL upgrade is required. Keep the original executable and verified
sets. Create and rehearse a new full set with the new executable before
relying on it for recovery.

The 0.17.1 controller writes `analysis-revision/2` and marks complete
dependency indexes at measurement time. Older controllers lack the new
comparison and revision checks. They cannot verify the new revision
format. Historical `analysis-revision/1` findings retain their original
inputs, digest and calculation. A newly detected qualification mismatch
appears in `current_limitations` and prevents current use. Existing
successor links remain historical. The new series checks apply to each
proposed successor, including a correction of a version 1 finding.
See [analysis and impact review](analysis.md).

## Upgrade to schema 1700

Version 0.17.0 adds [analysis revisions and their inputs](../src/analysis.sql)
and [replication lineage](../src/replication.sql). The upgrade grants
`analyze` to the local owner only. It leaves old approvals, measurements,
run identities, receipts and interpretation rules intact. No prior run
acquires a replication link or a finding automatically.

1. Use the exact original controller to finish or cancel pending work,
   including reassessments and standalone runs. Resolve unfinished
   publications. Stop the resident writer. Preserve the original verified
   sets, binaries, dependencies and independent checkpoints. Rehearse on
   a disposable installation first.
2. Use the offline owner session and its existing checkpoint binding.
   Inspect the verified history with `isobench --home DIR integrity`.
   For an installation through VT5.1 on schema 1401, complete the
   [external lock transition](recovery.md#transition-to-external-locks)
   with `isobench --home DIR integrity --migrate-locks` first. This step
   preserves the schema and history. Version 0.16.4 already uses these
   locks. Version 0.16.3 used a different protocol. Keep its `control/1`
   installations isolated with that exact build.
3. Run `isobench --home DIR integrity --upgrade`. The upgrade accepts
   verified schema 9, 901 through 908, 1000, 1100, 1101, 1200, 1300, 1400
   and 1401. For earlier schemas than 1401 this command also transitions
   the locks. Check `integrity` again. Verify the original seals, selected
   measurement replays and outstanding obligations against the records
   retained before migration.
4. Make and rehearse a [fresh full recovery set](recovery.md) under the
   exact new executable before relying on it. Forward replay cannot cross
   a schema upgrade. Retain the earlier verified sets with their original
   readers. Never expose historical binaries to a live installation or its
   recovery path.

## Earlier transitions within schema 1401

No SQL upgrade is needed from 0.16.1. Preserve its controller, service
scripts and recovery sets. Complete pending work with its original pins.
The revised chat adapter has a new digest. Use fresh bindings for new
work. Rehearse a new set with the exact 0.16.2 executable before relying
on it. See [interrupted imports](recovery.md#complete-an-interrupted-import).

Keep the exact 0.16.0 controller and original recovery sets for historical
inspection. Version 0.16.1 can read the same operational database. Create
and rehearse a fresh [recovery set](recovery.md) before relying on the
new procedure. Do not use older tools on an installation under repair.

No SQL upgrade is needed from 0.15.0. Keep the earlier executable for
its pinned work. The reader accepts original inline measurements and
older journal acknowledgements with no suffix. Use the new reader for
shared cuts and suffix acknowledgements. Do not downgrade a store with
new evidence. The [installation procedure](recovery.md) keeps old
snapshots, records, manifests and disagreements intact. A new backup
never supersedes historical operational qualification.

No database migration is required from 0.14.2. Keep the original executable,
launch dependencies, checkpoint store, observer and service journals for
existing work. Authorize and reconcile retirement with the original
controller. Use a new binding and plan for changed commands or dependencies.
New local plans with inference record `executor_mediation` in the
resolution. Earlier resolutions retain their original capability list and
fingerprints. Older readers cannot interpret that marker or newly selected
action streams. Existing source registrations and event digests omit the
new fields when absent.
Never substitute a rebuilt controller for a pinned operational binary.

## Identify the historical executable

The original RC2.1 qualification used its archived release executable.
The M10 and M11 upgrade rehearsals used a separate offline build of the
same tag. Their executable digests differ. Keep the original manifest
and the later build records separate. Match each SHA-256 to the relevant
private qualification record before launching an archived controller.
A matching version, commit or code section alone cannot identify the file.
The upgrade tests print the version and executable digest for each input.

M11.1 keeps the schema and existing reservation history. An earlier release
remains attributed to its original evidence. Reconciliation can free only
positions still held by the named operation.

## Admission and accounting

Version 0.14.1 reads verified schema 9, 901 through 908, 1000, 1100, 1101,
1200, 1300 and 1400 installations. The [schema 1401 migration](../src/measurement_revision.sql)
applies missing holds for recorded essential conflicts and broken sources.
It preserves each original qualification as revision one with its exact proof
and an unknown review time. A prior measurement keeps its original verdict
rule and proof. Replay never substitutes a newer qualification. The original
controller binding still applies to earlier executions.

The [schema 1400 migration](../src/measurement.sql)
adds collection and measurement records and grants the new actions to the
local owner. Older runs acquire no synthetic readings, clock boundaries
or independent qualifications. Preserve the private `measurements` directory
with the installation and retain separately approved reducer binaries by digest.
See [measurement replay](measurement.md#verify-a-calculation).

The [schema 1300 migration](../src/evaluation.sql) retains each original
evaluation row and permits linked reassessments. Historical findings retain
their original method log and outcome. No report receipt, assessment or result
revision is synthesized. A new evaluation requires a verified publication
from schema 1200 or later. Preserve the private `reports` and `records`
directories alongside the workload evidence and independent checkpoints.
Finish active work with the pinned controller before upgrading.

The [schema 1200 migration](../src/preservation.sql) adds pending publications,
receipts, attempt gaps and retirement authorizations. It leaves historical
publications and attempts as recorded. No earlier submission acquires new
provenance. Keep pre-1200 single-file records with their original reader.
Current offline checks also support historical `record/3` exports. Earlier
readers cannot interpret the new capture field. For new backups retain
the entire `published` tree with the event log and all original protections.
An SQLite snapshot alone cannot restore a handoff.

The upgrade from 1100 adds a nullable instance digest to admissions and a
unique index for non-null values. Existing records have no inferred instance.
Original release and availability facts stay intact. A historical direct
preparation can have a closed assignment and a held method position.
A report from its originally pinned observer can release that position
without changing the prior disposition. No observer can be added retroactively.
Upgrading from 1000 keeps balances and charges intact. The [migration](../src/concurrent.sql)
uses the recorded service destination for physical identity, keeps unknown
identities unknown and leaves both acknowledgement fields empty. Historical
checksums and evidence keep their original meanings. No new enforcement,
ownership or cessation guarantees apply retroactively.
Use the original controller to reconcile busy work and finish publication.
Keep the original program, adapters, full installation, protected decisions,
independent checkpoints, allocation witnesses, journals and a verified
snapshot offline. Rehearse the upgrade with disposable copies under the
same installation identity and original path bindings. Stop the resident
controller and ensure one owner before cutover.

1. With the new controller inspect `integrity` and `experiment obligations EXP`.
   Preserve the operation IDs, slot state and commitments for comparison.
2. Run `integrity --upgrade` once under the owner. An unverified or busy
   installation cannot upgrade. For pre-1000 sources, the audited transaction replaces service
   counters with [common balances](admission.md), keeps protocol details,
   and projects historical request and tool states through read-only views.
   A pre-existing hold remains a hold. A previously released position stays
   free even with unpaid usage. A `legacy` marker references the old decision
   history. No new token, time or money claims attach to earlier work.
3. Run `integrity` and inspect the same obligations and receipts. Compare
   sealed records with the pinned reader. Keep old evidence and all original
   checkpoints. Never run an old writer against the upgraded installation.

The upgrade does not authorize a changed controller to resume old plans.
Late evidence still requires original operation bindings and status sources.
For interrupted publication use the [recovery procedure](experiments.md#finish-an-interrupted-publication).

## Controller consolidation

Schema 908 extends supervisor checkpoints for delegated trajectories.
Keep their independent allocation witnesses with the original journals.
Schema 907 stores from `runtime-consolidation-1` retain their original
per-operation checkpoint semantics.

Schema 908 requires an explicit offline `integrity --upgrade` for verified
schema 9 and 901–907 stores. Preserve the original binaries and a verified
backup first. Reconcile running work with its original build. A new build
does not acquire the right to resume old pinned plans. The upgrade checks
the original history and appends the new logical state. Keep prior entries,
intents and checkpoints. Never reopen an upgraded store with an older writer.

In schema 908 tool and inference slots are exclusive per operator-defined destination
and service kind. Aliases that share capacity must use the same destination.
An older held slot with no resource identifier blocks that kind across all
destinations until reconciled. An unresolved cost alone does not occupy a
released slot.

Schema 906 introduced the incremental recovery digest. Schema 907 also
preserves the original reports from both service ledgers in a single
[effect ledger](../src/supervision.sql). The historical readers use their
original tables. Back up the entire home including the supervisor directory,
the independent checkpoints and the external adapter journals. Preserve any
unacknowledged journal tail for investigation.

## Vertical Test 2.1

The Vertical Test 2.1 build writes schema 905. It reads schemas 9 and 901 through 904.
Back up and verify the private installation, checkpoints, protected journals
and matching executables. Finish busy operations with the original controller.
On the original paths run `integrity --upgrade`, then `integrity`. Compare
the run seals, original dispositions and remaining obligations with the backup.

The [migration](../src/tool.sql) separates the tool slot from the call count.
It maps consumed and returned calls to released slots and preserves holds on
uncertain calls. It leaves historical turn timings and revision fields empty.
The original tool adapter had no status contract. Calls without a recorded
activation revision remain ineligible for status lookup. Keep the original
evidence and containment measures. Upgrading does not authorize replacement
adapters, release uncertain capacity or enable execution of older frozen plans.

## Vertical Test 2

The Vertical Test 2 build writes schema 904 and reads 9, 901, 902 and 903. Prefer a fresh
installation. Verify and back up the original installation and checkpoints
using the matching controller. Finish busy work first. Preserve the original
programs, profiles, adapter scripts and journals. Run `integrity --upgrade`
on the original paths, then `integrity` and check prior records and obligations.
The migration creates empty agent and tool ledgers and allows one outstanding
service operation alongside the method operation. It applies earlier migrations
as needed. Existing grants, plans and charges retain their meanings. An upgrade
does not transfer a plan to a new controller or change the pinned adapter.

## Vertical Test 1.1

The Vertical Test 1.1 build reads schemas 9, 901 and 902. It writes schema 903. Keep the
original installation, checkpoint directory, binding, journal and binaries.
Verify the original store with its matching controller and take a verified
backup. Finish any busy operation with the original controller before
upgrading. A frozen plan still requires that controller for execution.
An upgrade provides no authority to resume it under a different build.

Use `integrity --upgrade` with the original home and checkpoint paths.
Run `integrity` and check receipts, open operations and obligations.
The upgrade creates an empty late evidence table. It maps every unresolved
request to a held slot and every settled request to a released slot. It
preserves prior records and never infers cessation from elapsed time.
For [reconciliation](inference.md#reconcile-a-terminal-run) keep the exact
pinned adapter. Replacing the script changes its identity. A retired
connection without a trusted status path can leave the original obligation
unresolved. No upgrade writes to the original adapter journal.

## Vertical Test 1

Prefer a fresh private home. The Vertical Test 1 build reads schemas 9 and 901 and writes
schema 902. Use the three steps below with the original matching binaries
and a verified backup. Its `integrity --upgrade` goes directly to
902 from either supported source. It refuses busy operations. Finish or
cancel all old work with its original release first. A controller change
still invalidates resume even if the store has been upgraded.

The upgrade retains old row values and receipts. It replaces the assignment
authority key so one revision can index execution and inference independently,
adds service state guards and creates request budgets and a call ledger.
It creates no service bindings or budgets for old experiments. Keep old
installations and their evidence under their original readers.

## Moving from 0.9 to 0.9.1

Keep the [original 0.9 executable](https://github.com/Dojikami/Isobench/tree/milestone-9)
and role binaries. Finish pending work under the pinned controller first.
Version 0.9.1 can read a verified schema 9 home. It requires an explicit
upgrade before ordinary writes. An upgrade cannot make a different
controller match a frozen plan. Check pending work and reconcile issued
operations before committing to the change.

1. Stop writers and retain the original home, external checkpoints, evidence,
   bindings and a verified `integrity --snapshot NEW_FILE` in private storage.
2. From the original account and paths, run `integrity`, then
   `integrity --upgrade`. Keep the reported checkpoint. Preserve the old
   snapshot offline. Replacing the active database with it would be a rollback.
3. Verify `integrity` and re-read known receipts. The upgrade installs
   lifecycle guards and schema 901 in one audited transaction. Earlier
   `recovery/2` entries, cumulative method snapshots and `record/3` exports
   retain their hashes and interpretation. New entries use `recovery/3`.
   Start new work under the current controller.

The upgrade is one-way. The controller refuses unsupported versions.
An interrupted upgrade uses the same publication procedure as a command.
No migrations from pre-0.9 releases are supplied.

## Moving from 0.8.1 to 0.9

Keep the [0.8.1 release](https://github.com/Dojikami/Isobench/tree/milestone-8.1)
with its schema 801 home and checkpoint directory. Finish any pending
publication under the original owner and version. Version 0.9 uses schema
9, `owner/3`, `recovery/2` and a protected directory of access decisions.
The schema numbers identify distinct formats. They are tested for equality.

Initialize a fresh private home and empty checkpoint directory. Review
actor identities, grants and policies under the new owner. No earlier
receipt or role is a grant in the new installation. The controller can
check compatible `record/3` method exports independently of access to the
original store. Preserve the original decisions separately.

## Moving from 0.8.0 to 0.8.1

Preserve the [original M8 controller](https://github.com/Dojikami/Isobench/tree/milestone-8),
its entire home, checkpoints, role bindings, evidence and external seals.
Use it for prior stores and outstanding work. Version 0.8.1 requires a
fresh schema 801 home and an empty checkpoint directory. The owner binding
changes to `owner/2`. Existing method exports keep their `record/3`
interpretation.

The earlier writer left no independent digest for a transaction interrupted
immediately after commit. Retrofitting such a digest from the database would
assume the history that needs verification. The corrected controller refuses
old stores and cannot finish their publications. Preserve any uncertain
installation for independent review. Never reset its version or copy
receipts into a new installation.

## Moving from 0.7 to 0.8

Keep the [M7 release](https://github.com/Dojikami/Isobench/tree/milestone-7)
for its original installation, command semantics and unfinished work.
M8 reads compatible exported `record/3` files. It refuses the schema 7
controller directory. Preserve the old binaries, definitions, evidence and
bindings before creating a new private home and checkpoint directory.

Register the original validated definitions in dependency order. Generate a
fresh preview and check the installation identity. Command fingerprints
now cover the entire request, including step limits. Do not reuse old command
IDs to recreate unfinished work. A historical standalone run is never
silently converted into a new experiment. Read the
[checkpoint and snapshot requirements](experiments.md#verify-the-installation)
before relying on a new installation.

## Moving from 0.6 to 0.7

Use a new private home. Preserve the original controller, role binaries,
bindings, receipts, stores and external digests. Use the
[M6 CLI and auditor](https://github.com/Dojikami/Isobench/tree/milestone-6)
on offline copies for M6 records. Confirm that a wrong seal is rejected.
A previous `verified` stage cannot establish that the checker was independently
implemented. Keep historical interpretations as recorded.

For new runs, regenerate operator bindings with `bind`. Review all five
role grants and the checker input grant again. The logical `method/1`
messages and `workload/2` files remain usable with compatible modules.
New records use `record/3`, `installation/2` and database schema 7.
Recheck the preview after changing binaries or definitions. There is no
in-place upgrade or cross-version resume.

## Earlier records

Consult the versioned [example plans](https://github.com/Dojikami/Isobench/tree/milestone-5/examples),
[adapter guide](https://github.com/Dojikami/Isobench/blob/milestone-5/docs/adapters.md)
and [historical regression suites](https://github.com/Dojikami/Isobench/tree/milestone-5/tests)
at the original tag. Keep that checkout independent of the current controller.

Use a known reader obtained independently of the submission. In an offline
environment without service credentials, copy the record into a private
directory and keep the original immutable. For example, with a trusted M5
binary in an isolated directory, run the applicable pair below. Use an empty
controller home. Never supply the old operating directory or an adapter.

```sh
./isobench --home scratch check COPY --expect SEAL
python -I -B tools/audit_export.py COPY --expect SEAL

./isobench --home scratch study check STUDY_COPY --expect STUDY_SEAL
python -I -B tools/audit_study.py STUDY_COPY --expect STUDY_SEAL
```

The separately implemented Python readers cover complete records. For studies
retain the design and both child exports where present. Test a wrong digest
and compare decisions to the original reports. Use the original tag's reader
for any interpretation the M5 reader cannot verify. Preserve the bytes and
report the gap if that reader is unavailable. Opening a bundle, checking its
method and reproducing the experiment are distinct operations.

A backend fingerprint includes the original controller binary. Reconcile
pending effects using the original owner before changing releases. Preserve
reservations for unknown outcomes. Never rewrite a digest or repeat a launch
to make a migration succeed. Snapshot all stores and rehearse recovery using
copies before cutting over. New releases can retire execution commands without
reinterpreting old evidence.

# Qualify concurrent work and recovery

Use the same release, modules and reviewed bindings throughout a trial.
Keep deployment records and results private. Record the configuration digest,
binary and source identities, observations, command receipts and evidence
hashes with the trial. An installation can enforce its own position count.
It cannot infer that a service has spare physical capacity from this count.

## Establish the boundary

1. Check the deployed identity, service limits, other users, unresolved holds
   and approved workload ceiling. Count occupied capacity across installation
   boundaries before assigning the test share. Stop if ownership or spare
   capacity is uncertain. Keep the single-guest default until the
   [guest pool](admission.md#configure-disposable-guest-capacity), deployment
   controls and compatible services are approved for concurrent qualification.
2. Require [scope-matched reviews](admission.md) for enforcement and
   observation. Test missing and partial reviews and an unsupported control
   bound before supplying complete evidence. A rejected plan must prevent
   dispatch. Keep local fixtures separate from deployment evidence.
3. Pin an independent cessation observer before planning. Establish how to
   verify its source after the workload and temporary credentials are gone.
   Keep each operation, assignment, ownership generation, request digest and
   run linked to the environment receipt. A stop request or a closed pipe
   does not establish cessation.

## Qualify a live optimization decision

Freeze the controller, modules, strategy programs and private service
bindings. Exercise [workspace execution](workspace.md) with a synthetic
service first. Keep that evidence separate from the live runs. Use a fresh
[search family](optimization.md) for each installed model route.

1. Check discovery from the actual guest, including the configured model
   and available capacity. Send a bounded direct request. Match the
   dispatch, service journal, provider usage and operation charge.
2. Give each strategy only its recorded proposal input. Compare two
   settings on common exploratory material. Check the requested limit in
   every dispatched request. Join the service charges to the funded arm
   and compare their distinct totals with the family balances.
3. Freeze the comparison before validation. For independent confirmation,
   verify that no previous Result for the Tasks was available to influence
   selection or determined whether a candidate in the same family
   advanced to confirmation. Check for `Clear` at reservation and again
   at promotion.
   Verify the validation limits separately. Record a rejection if the
   evidence fails the rule. Exercise promotion and reversal on a
   deterministic fixture even when live results are inconclusive.
4. Interrupt separate assignments. Record the cancellation or revoked
   grant, the last authorized call, and independent workload observations.
   Withhold a service reply after dispatch. Verify the unresolved charge
   and held capacity across recovery before consulting the pinned status
   channel. Replay the reconciliation receipt and check for a single
   effect in the original journal.
5. Verify each export or retain an audited failure. Match the retirement
   receipt to the instance and credential removal, then verify the final
   inventory. Report outstanding custody and accounting separately. Limit
   conclusions to the observed work, deployment and time interval.

## Separate capacity from funding

Run [test_guest_capacity.py](../tests/test_guest_capacity.py) for the synthetic
guests. Repeat on the designated deployment before claiming physical capacity.
Occupy a higher guest position first, check the recorded instance at each
position, refuse an occupied position while another is free, then fill both
and refuse a third. Retire one and reclaim its position under a fresh
identity while the other is still executing. Verify the remaining actor's
progress, holds and charges. Test stale identity, mismatched local and
physical positions, incompatible profiles, interrupted work and restoration
of unresolved holds.

The regression in [test_concurrent.py](../tests/test_concurrent.py) uses a
counting loopback service. Run it after the [release build](../README.md#build).

```sh
python -I -B -m unittest discover -s tests -p test_concurrent.py -v
```

For two reviewed positions and three funded requests, hold two replies
while a third admission competes. Verify capacity refusal with one free
request. Finish one operation and take its position while the other stays
active. Finish the replacement. The fourth admission now has a position
but no uncommitted request. Repeat after the peer finishes and the writer
restarts. Check exactly three service requests. Compare runs, reservations,
charges and all funding levels across each refusal.

On a deployment, identify where a delay was injected. Holding acceptance
tests reserved capacity before dispatch. Holding a completed response
tests uncertainty at the controller. Check overlap with independent
observations from the service. A connection count alone cannot establish
parallel execution of a particular pair of requests.

## Challenge recovery and measure the cost

- Revoke permission before activation. Inspect the remote journal for any
  dispatch intent. Check the refunded balance and original terminal reason.
- Withhold delivery after durable output. Cancel one trial and interrupt
  the resident writer in another. Look up the original command ID, recover
  from the same installation and reconcile from the pinned status path.
  Count dispatches independently. Check that replay preserves each terminal
  outcome, seal, assessment and child obligation.
- For a completed guest run, inspect held positions before and after a
  restart and try another admission. Verify refusal without credible
  cessation evidence. Export and independently check records and journals
  and record the [operator authorization](preservation.md#authorize-attended-retirement)
  before retiring the owned guest. Verify retirement and credential cleanup.
  Reconcile and compare the release references with the observer report.
  A retired binding cannot authorize work on a replacement guest.
- Measure refusal latency separately from the time a position remains
  unavailable. Record time spent waiting for evidence and operator actions.
  A single unconfirmed owner can block the only guest position indefinitely.
  Never clear a hold on elapsed time alone.
- Use [matched controls](agents.md) for identical requests. Report signed
  within-pair differences, observed reuse and service timings separately.
  Wall time outside a service exchange includes process startup, transport,
  supervision and storage. It cannot be attributed entirely to controller
  CPU time. Keep optional instrumentation and deliberate delays visible.

## Qualify a preserved run through measurement and retirement

Use a private experiment with a single disposable position. Choose a task
whose intermediate tool results and final submission can be checked
independently. Establish whether the assessment covers development examples
or held-out inputs. Record the counting unit and the approved evidence for
each metric before dispatch.

1. Pin the [deployment and observer](agents.md#disposable-instances). Rehearse
   both a completed export and a rejected handoff with no published submission.
   An observer that requires a successful assessment cannot attest every
   cessation. A replacement observer cannot resolve an existing assignment.
2. Bind a fresh instance and run one executor step. Preserve the command ID.
   Interrupt the writer while publication is pending. After restart compare
   the receipt, operation, seal, attempted boundaries and service journals
   before resuming. Verify that each selected object matches its own source.
3. Check the [protected export](preservation.md#protect-and-verify-a-copy)
   against the controller digest and the independently collected service
   journals. Join the instance receipt to the admission, supervisor allocation,
   record and manifest. Remove one object, substitute a manifest and withhold a
   journal response in separate test copies. Keep the originals intact.
4. Request [attended retirement](preservation.md#authorize-attended-retirement).
   Check the decision against the exact run, instance and record. Confirm
   that authorization alone leaves the reservations held. After external
   disposal, verify ownership, cessation, credential removal and inventory.
   Reconcile twice with one command ID. Only the held positions of that
   execution should gain the observer report as their release reference.
5. [Reassess](evaluation.md#issue-a-separate-evaluation) after disposal.
   Compare the input digest and attempt targets. Require fresh assessment
   and checker operations, unchanged workload and service call counts,
   immutable prior reports and linked revisions. Check a repeat before
   and after its own qualification. Renew a proof after expiry and replay
   the earlier measurements at their original cutoffs.
6. Retry under the same plan on a fresh instance. Count a passing task
   once across both runs. Compare [measurements](measurement.md) with an
   independent reduction of the preserved bytes. Delay one sequence past
   closure, repeat one delivery, then contradict a separate optional copy.
   Check the incomplete, complete and invalid results and replay each.
   Withhold a rate across unrelated process clocks.

The [discovery failure regression](../tests/test_instances.py) uses a
simulated guest and a loopback service. It checks that a consumed inspection
survives a prevented generation, rejected handoff, restart and retry. Physical
retirement and the trustworthiness of the observer require deployment checks.

## Corrective qualification

Before a new deployment, exercise a refused connection, stalled headers,
one recovered discovery and a valid reply for the wrong model. Check the
phase trace against the supervisor reservation and activation sequence.
Only read-only discovery can repeat. A timed-out generation remains an
uncertain effect until a separate verified observation resolves it.

Rehearse each supported rejection and its execution terminal state. Include
a completed executor whose publication conflicted, a cancellation with
an outstanding child, a missing authorization and a lost publication.
Check that the pinned observer answers both service protocols from verified
journals or returns the corresponding unknown response. Preserve a dated
record of authorization, instance identity, export or diagnostic digests
and inventory before disposal. Keep host cleanup receipts separately.

Use a failing final submission with all tool attempts preserved. Confirm
the fresh failure and the historical inconclusive result against the same
evidence. Supply the pinned 0.14.1 executable in `ISOBENCH_VT4` for the
[compatibility test](../tests/test_upgrade.py). The [golden vectors](../tests/golden)
freeze ordered serialization bytes for existing fingerprints. These vectors
do not establish canonical JSON compliance.

## Carry a service result through installation recovery

Use two independently protected installations on the original host. Keep
each controller executable, its dependencies and the original checkpoint
store. Set the loss and downtime objectives before the first backup.
Follow the [recovery procedure](recovery.md) for the operator decisions.
Perform fault injection only on installations created for the exercise.

1. Run a bounded task with at least two calls to each service. Independently
   count activations and compare each request with the reservation, service
   journal and protected submission. A successful separate probe cannot
   establish discovery for an offer. If discovery fails before acceptance,
   compare the adapter's assignment with the supervisor's reserved offer.
   The activation digest can be absent. Check for a returned allocation,
   no dispatch intent and unchanged earlier charges on replay. Preserve the
   failed run and use the appropriate rejection procedure.
2. For a verified handoff, back up and verify the sender while the original
   positions remain held. Record the independent retirement evidence.
   Restore before reconciliation and compare the exact holds, authorization,
   seal and service charges. Reconcile twice with one command ID. Check the
   release references and reject the older recovery point.
3. Capture [service readings](measurement.md) by action. Join each input
   to the original operation, request, actor and turn. Repeat delivery and
   calculation. Count unique raw batches, shared inputs and result objects
   separately. Compare the sums with a separate reduction of the journal
   bytes, then replay every selection after recovery.
4. In the receiver, withhold a counted local worker's reply after its durable
   result. Preserve the commitment and slot. Transfer a protected selection
   and a summary from the sender. Verify the manifest pin and origin
   independently. Compare each admitted namespace with offline inspection
   and verify that the local balances and operational checkpoint did not
   change. Keep the summary's empty object directory in the inventory.
5. Preserve the original files before simulating loss. Challenge missing
   recovery history and the writer fence separately. To isolate the fence,
   keep the database and history intact, withhold only the imports and
   interrupt the repair after the pending marker appears. Check the
   recorded head and lock identity across earlier writer attempts and a
   changed policy. Retry the identical approved intent. Never clear the
   marker or edit the lock manually.
6. Recheck both namespaces and the unresolved worker operation. Reconcile
   from the pinned status channel and replay the receipt. Require one
   worker start, one charge and the original terminal record. Check parent
   cessation separately. Record remaining holds and the actual time to
   restore service, including investigation and verification.

The [instance tests](../tests/test_instances.py) cover discovery failure
before the first and second generations. The [receiving installation
test](../tests/test_recovery.py) covers a measured import and a local tool
commitment in the same repair. These fixtures use local services. A real
deployment requires its own gateway, containment and retirement evidence.

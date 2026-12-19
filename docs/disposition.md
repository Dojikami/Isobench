# Unresolved obligations and evidence retention

**Keep unresolved obligations open, even indefinitely.** When the original
evidence can no longer be obtained, the installation owner may suspend
routine status checks and retain the case for review. Record this
administrative decision privately outside the controller. No current
grant or command can write off a commitment, override a hold or retire
retained evidence.

## Review an open case

1. With current read access, run `experiment obligations EXP` and
   `experiment show EXP` on the originating installation. Match each
   operation to its assignment, run and [reservations and charges](admission.md#trace-a-decision).
   Check parent execution and each child call separately. A settled tool
   call can leave the method and guest held. A released service slot can
   still have an outstanding commitment.
2. Seek independent evidence for each missing fact. With `account` and
   `read` authority, use `experiment reconcile EXP OPERATION` with the
   original pinned [inference adapter](inference.md#reconcile-a-terminal-run),
   [tool adapter](agents.md#reconcile-a-tool-operation) or
   [execution observer](agents.md#check-delegated-authority-and-parent-cessation).
   Never repeat a dispatch to discover what happened.
3. Compare the resulting receipts and open positions. Preserve verified
   costs, outstanding amounts in each unit, freezes and reservations with
   no `released_by`. Keep resources with uncertain ownership unavailable.
   If the maximum exposure cannot be bounded, suspend spending from the
   affected budget. Escalate conflicts for investigation.
4. If the source is permanently unavailable, document why and what checks
   failed. Carry the gap into findings and subsequent reviews. Age, silence,
   cancellation and conclusion cannot establish an outcome. Reopen review
   on new evidence, changed authority or recovery. Append the new decision
   and reconcile through the original operation where possible. Preserve
   the original run, costs, findings and history of uncertainty.

## Record the decision

The [installation owner](governance.md#who-can-act) is accountable for the
review. Keep a protected, append-only record of approvals and refusals.
Include the time, authenticated caller, represented actor and delegation,
decision maker, scope and effective policy and grant revisions. Bind the
installation, generation, checkpoint, experiment, run, operation, assignment
revision and affected positions to the evidence references, missing facts,
requested action, reason, outcome and next review trigger.

Refuse a request with missing or revoked authority, stale scope, conflicting
evidence or an unsupported action. Retain the case and restrictions.
Imported records confer no local authority. A review cannot establish
physical cessation, release capacity, settle a charge, return funds or
classify an unknown outcome as successful or cancelled.
`experiment settle` records a reference for a separately reported charge.
[Attended source retirement](preservation.md#authorize-attended-retirement)
requires its own prior decision. Neither substitutes for status evidence.

## Retain the evidence

Apply the same controls to every outcome, including failures, cancellations
and inconclusive runs. Inventory originals, journals, witnesses, partial
captures, decision records, exports, backups and their dependencies. Record
custody, access restrictions, investigation holds and dependent findings.
Record who imposed each hold and why. Require a separately authorized,
recorded decision to lift it. A review date triggers reassessment only.
Limit collection and copies to what the purpose and recovery needs justify.
Decline work or copies requiring disposal guarantees the installation
cannot enforce. Protect released copies separately.

Keep all retained material under restriction. A
[processed acknowledgement](implementation.md#journal-acknowledgements)
confirms ingestion. A recoverable acknowledgement identifies verified
coverage. Neither permits pruning. Before restoring access, recheck current
permissions, holds and removal decisions against independent records. Keep
removed material inaccessible. Any outstanding removal blocks
[restoration of access](recovery.md#rehearse-and-repair).

## Requirements before enabling new actions

Administrative changes to unresolved positions and retirement of retained
evidence each require separate approval and independent qualification
before use. Require explicit authority for each action and independent
supporting evidence. At commit, recheck current policy, revocation and
the exact target revision.
Record denials and bind each accepted request to a durable receipt.
Demonstrate safe retries, interruption, restart, concurrent reconciliation
and late evidence without duplicate effects or lost restrictions.

Removal also requires a distinct controller authorization for exact artifact
IDs after checking permissions, retention rules, dependencies and recovery
coverage. An active investigation or outstanding need blocks removal.
Only the evidence store's retention process may act on that authorization.
It may neither publish nor replace content. Require its verified outcome
before recording what became unavailable, why and which references and
findings are affected. Test interrupted removal and restoration from older
copies without reviving access.

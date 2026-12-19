# Unresolved obligations and evidence retention

**Keep unresolved obligations open, even indefinitely.** When the original
evidence can no longer be obtained, the installation owner may suspend
routine status checks and retain the case for review. Record this
administrative decision privately outside the controller. No current
grant or command can write off a commitment, override a hold or retire
retained evidence. All open positions from RC1, RC2, VT4, VT5 and VT5.1
retain their original status and interpretation.

## Review an open case

1. With current read access, run `experiment obligations EXP` and
   `experiment show EXP` on the originating installation. Match each
   operation to its assignment, run and
   [reservations and charges](admission.md#trace-a-decision).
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
4. Report accounting as incomplete while costs are unresolved. Show
   verified consumption and outstanding commitments separately by unit
   and funding source. Keep commitments unavailable for spending. Identify
   the evidence gap in each affected finding.

## Allowed dispositions

The following list is exhaustive for administrative review, including
any future controller implementation under this policy.

| Decision | When permitted | Effect |
| --- | --- | --- |
| Continue review | A fact remains uncertain or disputed | Keep the case open, assign responsibility and schedule the next check. Escalate conflicts for independent investigation. |
| Suspend routine checks | The reviewer documents the unavailable source, failed checks and exhaustion of permitted alternatives. No mandatory check is due. | Keep the case open with a responsible reviewer, a reassessment date and triggers for earlier review. Continue required monitoring and containment. |
| Resume review | The date arrives, new evidence appears, authority changes or recovery occurs | Reassess restrictions and seek evidence against the original operation. Append any subsequent decision. |

These decisions preserve the original run, costs, reservations, findings
and history of uncertainty. They cannot classify an unknown outcome,
transfer liability, settle a charge or return funds. No write-off is
allowed, even after permanent source loss. A timeout, cancellation,
conclusion, backup, operator attestation or out-of-band observation
cannot substitute for verified status. An observation can trigger
reconciliation. Release capacity only through the applicable evidence
path once it is no longer needed and its availability is verified. An
unsettled charge alone cannot keep it held.
`experiment settle` records a reference for a separately reported charge.
[Attended source retirement](preservation.md#authorize-attended-retirement)
requires its own prior decision. Neither resolves an unknown effect.

## Record the decision

The [installation owner](governance.md#who-can-act) is accountable for the
review. Keep a protected, append-only record of requests, approvals,
refusals and execution outcomes. Give each request a unique identifier
and link it to the prior decision and resulting receipt, if any.
Include the time, authenticated caller, represented actor and delegation,
decision maker, scope and effective policy and grant revisions. Bind the
installation, generation, checkpoint, experiment, run, operation, assignment
revision and affected positions to the evidence references, missing facts,
requested action, reason, outcome, before and after state and next review
trigger.

Refuse unsupported actions, stale targets, missing or revoked authority,
conflicts of interest and unmet preconditions. Imported records confer
no local authority. Record the exact failed check. If evidence conflicts
or the decision cannot be recorded durably, retain all restrictions and
escalate. Never infer approval from silence or an expired review date.

## Investigation holds and independent decisions

An investigation hold protects evidence and its dependent copies. It is
separate from a reservation of execution or service capacity. Impose one
on a documented preservation need, including suspected tampering. Keep
disputed material out of use pending independent verification. A lift
requires evidence that the specific grounds have ended. It leaves other
holds, access limits and retention requirements in force.

For M20, Governance must verify independently authenticated principals
and current, action-specific authority over the target. An authorized
investigator may impose a hold immediately. A different reviewer with
explicit lift authority must approve its removal after checking the
investigation record. Approval of a disposition, lift or removal must be
independent of the requester, the affected experiment team and anyone
responsible for the spend or under investigation. Check callers,
represented actors and delegation chains for overlap. A second role,
shared account or agent acting for the same principal cannot supply
independence. If independence cannot be established, deny the request.
Today's single-account installation cannot provide this separation.

### Hold references during recovery

In `resumption/1`, each `holds` entry is the lowercase SHA-256 hex digest
of the exact bytes of a protected, immutable UTF-8 JSON hold record.
Keep the record and its authorization independently of the restored home.
Each record must bind all of the following.

- Schema version, case and hold IDs, revision, predecessor digest for
  amendments, action, effective time and review trigger.
- Installation, generation and checkpoint, affected experiment, run
  and operation where applicable, exact artifact IDs and manifest digests,
  affected copies, restrictions and scope of dependent evidence.
- Authenticated issuer, represented actor, delegation, applicable grant
  and policy revisions, decision receipt, reason and supporting evidence
  digests. A lift must also identify the exact held revision, independent
  approver and evidence of resolution.

Before [restoring access](recovery.md#rehearse-and-repair), the operator
must verify these bytes, authority and revision history against the
independent inventory. Include every `retained_holds` digest and all
subsequent holds. Never drop a prior reference to signal a lift. For
holds, the controller checks digest syntax and inclusion only. It cannot
authenticate an external hold record or apply a lift. If a reference is
missing, ambiguous, stale or unverifiable, keep the installation offline.

## Retain the evidence

Apply the same controls to every outcome, including failures, cancellations
and inconclusive runs. Inventory originals, journals, witnesses, partial
captures, decision records, exports, backups and their dependencies. Record
custody, access restrictions, investigation holds and dependent findings.
Before collection, set a purpose, retention class, minimum period and review
date for each item and copy. Apply the strictest applicable rule. Protect
exported copies independently. Limit optional detail and duplication first.
Decline work or copies requiring disposal guarantees the installation
cannot enforce.

These are minimum retention rules for future retirement decisions.
The current installation retains all material under restriction.

| Class | Minimum retention and eligibility for review |
| --- | --- |
| Accounting and governance | Preserve the authoritative history of commitments, charges, grants, decisions, holds and removals, including units and interpretation. No unique record in this class may retire under this policy. |
| Essential evidence | Keep originals, manifests, provenance, partial captures and verification dependencies while needed for an obligation, investigation, reproduction or finding. Consider retirement only after these needs and the required retention period end. A derivative cannot replace an original. |
| Optional telemetry | Collect only the detail justified for a stated diagnostic purpose. At the end of that purpose and its minimum period, consider retirement if no decision, finding or open case depends on it. Reclassify any supporting trace as essential. |
| Superseded backups and recovery ranges | Retain the preceding verified set until an independently checked replacement restores the required points and covers outstanding obligations and recovery objectives. Exclude any base, journal, log, witness or evidence still required by a retained set or historical review. |

A [processed acknowledgement](implementation.md#journal-acknowledgements)
confirms ingestion. Require a separate recovery acknowledgement covering
each journal segment needed after database loss before considering it for
retirement. Neither acknowledgement permits pruning. Recheck permissions,
holds, removals, provenance and gaps against independent records before
restoring access. Keep removed material inaccessible and identify affected
findings. Any outstanding removal blocks restoration of access.

## Requirements before enabling new actions

Before M20 or any earlier operational need, require separate approval,
implementation and independent qualification of disposition, hold and
retirement controls. This policy enables no new commands or grants.
Require explicit authority for each action and independent supporting
evidence. At commit, recheck current policy, revocation, separation of
duties, all holds and the exact target revision.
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

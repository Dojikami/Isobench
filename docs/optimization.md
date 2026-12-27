# Optimize a configuration and manage its baseline

The controller compares one finite set of complete configurations under
one installed method. A family shares an immutable policy, funding ceilings,
and a baseline head. Each branch keeps its own selection history. An operator
can run a parameter sweep, request a researcher nomination or substitute a
different program between iterations. The controller never executes code
from a proposal.

## Start a private search

Use a [fresh installation](experiments.md) with independent checkpoints.
Initialize it with `governance init`. The local custodian needs current
administration, analysis, read and evaluation permission. Trial creation
also needs start permission and an approved method profile. Each experiment
uses the ordinary grants, execution admission, accounting and release gates.
Keep the controller channel, profiles, inputs, store and keys out of the
strategy environment. The operating envelope assumes a trusted operator
and protected storage. A program with the owner's OS access can bypass
a file exchange boundary.

Use a separate home for delegated work. Once this home contains a search,
represented actors cannot use its catalog or start experiments, including
after the search stops. Trial arms remain private after cancellation or
release. The local custodian can use ordinary commands to inspect them.
To execute a protected Wasm agent arm, the custodian grants a designated
agent `resume` and `execute` directly on that experiment and grants the
required service routes. Invoke `experiment resume EXP --steps 1` on its
behalf and complete assessment as the custodian. The agent can replay its
own resume receipt under its current scoped grant. Keep this executor and
its service bindings separate from the proposal participant.

Independent confirmation requires a home initialized with
`material.view/2`. Earlier homes, including `material.view/1`, lack complete
disclosure coverage. A schema upgrade cannot recover what a selector saw.
Preserve those homes and use their original controller for historical work.
Keep one controller build per home. The current reader preserves the original
decision, baseline and command receipt. For an earlier confirmation whose
independence cannot be verified, `experiment search` shows
`"historical_independence":"unknown"` beside the original event record.

Use `experiment optimize FILE --command-id ID` for the following JSON
changes. Choose a fresh 32-character lowercase hexadecimal ID per request.
On lost delivery retry that exact request and ID, or use `command get ID`.
Retain the receipt's `references`. The framed command uses
`{"schema":"optimization.apply/1","change":DOCUMENT}` as its request.
Use `experiment search SEARCH` for the private history. With `--connect`,
the resident controller checks current authority and builds the view in
one read transaction. While a run or observation is active, a family over
64 events or 4 MiB of event bodies returns `controller_busy`. Retry when
idle. The existing transport frame limit still applies. Stop the writer
and inspect offline for larger results.

### Reading search audit records

In `governance audit`, a local `access/1` record with action `search.checks`
stores an ordered `context.checks` list under `search.checks/1`. Each
item gives the action, target, time, decision and reason. Its zero-based
`authority` selects the full grant and policy path in `context.paths`.
Actor, principal, installation, generation and head apply to every item.
The first refusal ends the list and denies the group. A read has no
transaction link. A committed decision links the digest of the entire
record, including the paths and order. Older individual records retain
their original meaning.

Each permission is resolved afresh. The controller publishes and verifies
the evidence before using the group. Preparation and transaction checks
remain separate. A feedback group covers up to 16 trials, a family
inspection group up to 32 arms. This reduces synchronous publications.
It does not bound the time needed to verify all family records. Receipts,
represented actions, dispatch, disclosures and possible delivery retain
their existing evidence.

### Search policy

This example works with the [classification method](../methods/classification/src/lib.rs).
Use matching example lists for the two alternatives.

```json
{
  "schema": "search.open/1",
  "policy": {
    "name": "routing",
    "method": "classification.1",
    "funding": "routing-study",
    "resources": {"admissions": 36},
    "baseline": "common",
    "provenance": "Existing majority policy",
    "space": {
      "common": {
        "policy": "majority", "instructions": [],
        "examples": [{"text":"reset a password","label":"access"},{"text":"check an invoice","label":"billing"}]
      },
      "nearest": {
        "policy": "nearest", "instructions": [],
        "examples": [{"text":"reset a password","label":"access"},{"text":"check an invoice","label":"billing"}]
      }
    },
    "objectives": [{"metric":"passes","direction":"max","tolerance":0}],
    "iterations": 8, "trials": 12, "validations": 4, "reuse": 1,
    "feedback": "none", "independent": true
  }
}
```

Save `search`, `baseline` (revision ID) and `rule` (policy digest). The
controller includes `"semantics":"strict-pareto/1"` and
`"allocation":"arm-ceilings/1"` in the frozen policy before hashing it. Each phase uses the same objective, method and evaluation
criteria. By default the winning exploration's task count is the minimum
for each protected pair. To declare other sizes before opening, add e.g.
`"samples":{"validate":8,"confirm":4}` to the policy. Each specified count
is exact (1–64) and can be smaller or larger than exploration. The writer
freezes these bounds at selection, then pins each actual population and
key before either arm starts. Raw pass counts and targets apply separately
to each phase. Choose meaningful bounds for those counts.

The allowlist contains 2–128 distinct configurations. It expresses permitted
parameter combinations directly. Installation validation still checks each
setting. Use one coordinate and one repetition per arm. Registered inference
and agent plans use complete resolved settings, for example
`{"limit":{"value":512,"unit":"tokens"}}`. Pin a separate family for a
different installation. Do not pool a promotion across installations.

## Exchange proposals

1. Apply `search.offer/1` with `search` and a `strategy` object. Give it a
   `name`, a `revision` containing the SHA-256 of the reviewed implementation
   or procedure, and an object of public `settings`. The operator is
   responsible for checking the revision against the actual implementation.
   Use only public identifiers and strategy settings. The controller commits
   the view and charges the offer before returning it.
2. Send **only** `references.input` to the participant. This is
   `proposal.input/1`. It contains the offer and search IDs, strategy,
   objectives, candidate names, current baseline name and revision,
   remaining budget at offer creation, and permitted feedback. A strategy
   can use a public parameter map supplied in its settings. Lost replies
   count as possibly delivered. The current baseline and subsequent
   scheduling may reveal earlier decisions.
3. Import the response using **`experiment propose FILE --command-id ID`**.
   This command accepts only the proposal schema. Never give untrusted output
   to the general command interface. The response below uses placeholders
   for the search and offer IDs. Unknown fields fail. A well-formed nomination
   outside the space or against an old head records a rejection. Each offer
   accepts one reply. Use the returned `proposal` ID for exploration.

```json
{"schema":"search.propose/1","search":"SEARCH","offer":"OFFER","candidate":"nearest","reason":"Try lexical matching first"}
```

The [example strategies](../tools/propose.py) read one view on standard
input and write one response. Set the name to `sweep` for untried settings
in `settings.order`, or `hits` for the historical most-hits selector with
first-wins ties after initial coverage. A researcher can implement this
exchange in any language without changing the writer. Keep executable
extensions isolated. The example has no service or controller dependency.

Exploration metrics are visible. The writer withholds validation under
`none`. For validation only, `verdict` shares a decision bit and `aggregate`
shares challenger metrics. Confirmation never enters the feedback window.
The writer selects the last 64 **permitted** scores on the branch. Each item
names the outcome that links to its trial and cases. The private receipt
pins the recipient, view digest, baseline decision, latest family comparison
and the history revision through which scheduling may reveal prior work.
Keep these records private. A participant may still infer earlier decisions
from the current baseline, remaining budget or another invitation. Treat
selection as adaptive even when the next confirmation uses fresh material.

## Run and assess trials

Apply `search.trial/1` with `search`, `phase`, `selection`, a logical
`source`, the workload or resolution document in `input`, and its private
`key`. An optional `expect` binds the challenger preview digest. The controller
fills the selected configuration or resolution overrides. Creation reserves
funding and case membership and creates pending experiments atomically.

| Phase | Selection | Work |
|---|---|---|
| `explore` | Accepted proposal ID | One challenger |
| `validate` | Frozen comparison ID | Challenger and compared baseline on matching material |
| `confirm` | Same comparison after accepted validation | Another matched pair on fresh material |

Resume each returned `experiment` through the usual workflow, including
`reference.experiment` for pairs. Reconcile effects and verify retirement
where applicable. Apply `search.score/1` with `search` and `trial`. The
controller reads the sealed records, reports and checked result revisions.
A strategy cannot supply a score. The full example in
[test_optimization.py](../tests/test_optimization.py) exercises the workflow.

After exploration, use `search.freeze/1` with `search`, `expected` baseline
revision, `candidate` and `reason`. The writer verifies the winner and
records the comparison, rule and configuration before validation. Feasible
explorations must have matching populations. For each objective specify
`direction` as `min` or `max`, integer `tolerance` and optional `minimum`,
`maximum` or `target`. Available metrics are checked `passes`, charged
`requests` and `calls`, reported inference `tokens` and `service_us`, and the
configured `token_limit`. A limit describes configuration. It cannot measure
actual savings. Missing objectives cannot establish an improvement.

Only complete feasible vectors enter selection. Strict Pareto dominance
requires no loss on any objective and a gain on at least one. On that
frontier compare exact values in declared priority order and direction,
then ascending candidate name and trial ID. The frozen selection includes
every branch nomination, with references and reasons for exclusions,
including stale, untried, released and abandoned trials. An empty frontier
fails closed. A baseline winner needs no promotion.

Apply tolerances only to matched pairs. Both vectors must be complete.
A feasible challenger beats a demonstrably infeasible reference. When
both are feasible, the challenger needs a gain strictly beyond one
tolerance and no loss beyond any tolerance. An infeasible challenger
always fails. Exploration targets are advisory. A promotion stops family
exploration at that head only if the challenger also meets all targets
in validation and any confirmation. Retention leaves exploration open
within the remaining budget. Reversal creates a different head.

Only one comparison of a candidate against a given revision may be
pending across the family. After retention or abandonment, a new freeze
requires a reason and a new frontier observation of that challenger from
an offer issued after the decision. The continuation links both records.
Forking, reusing an earlier offer or exploring only a different candidate
cannot authorize the retry. Prior costs and exposures still count.

## Decide and recover

Apply `search.decide/1` with `search`, `comparison`, `expected`, `rule`,
`validation` trial ID, optional `confirmation` trial ID, Boolean `promote`
and `reason`. Promotion requires fresh verification of selection and strict
improvement on each required pair. A false decision retains the current
head and records its evidence. Independent confirmation means case
separation within this controller's recorded history. It establishes neither
independent evaluators nor statistical generalization. Matching uses exact
canonical task input, ignoring renamed tasks and changed keys. Maintain
upstream custody for semantically related cases, altered encodings, material
known outside this installation and earlier disclosures across homes.

### Check prior disclosure

The controller checks the history inside the transaction that reserves a
confirmation. It binds the case set to that reservation with `members_sha`.
At promotion it verifies the set and checks the history again, excluding
the confirmation's own two arms. Both decisions require **Clear**.

| Finding | Meaning and effect |
| --- | --- |
| Clear | The history is complete and contains no relevant prior match. A successful reservation records `"confirmation_exposure":"clear"`. Promotion also requires the frozen acceptance criteria. |
| Exposed | At least one exact match exists, even if another source is incomplete. The command fails with `previously_exposed_material`. Separate prior-use and reuse limits still apply. |
| Unknown | Coverage is incomplete, for example after a summary import, a missing import or an unclassified represented view. The command fails with `independence_unknown`. A broken integrity checkpoint can stop the command earlier with `outcome_unknown`. |

After a blocked promotion, `promote:false` can retain the baseline and record
`exposed` or `unknown` in `confirmation_exposure` without accepting the claim.
Explicitly non-independent validation remains subject to the declared reuse limits.

The case fingerprint is the SHA-256 of the canonical JSON task input.
The controller compares it with whole values at every depth, including
objects, arrays, scalars and object keys. A copy inside a list in a model's
settings counts even when the fields appear in a different order. A
substring, a paraphrase or a different encoding does not establish a match.

* Private catalog preparation and inspection by the local custodian stay
  inside the trusted boundary. A represented author knows what they submit,
  even if a later revision conflict rolls back the batch. A denied read
  releases no view. A catalog listing discloses its metadata only.
* Represented catalog reads, plan previews and evidence views use the writer
  to record the authorized projection before delivery. The protected access
  record binds the actor, time, revision and fingerprints (`members`) with
  `possibly_delivered`. It contains no copy of the case. A lost reply or
  later grant revocation does not undo exposure.
* The check includes ordinary plans, standalone and experimental runs,
  other unreleased trials, participant proposals (including rejections),
  the feedback actually offered, represented receipts and authenticated
  imports. It checks structured inputs, sealed outputs, reassessments and
  selected evidence. Output bytes and tool results are also checked as
  whole UTF-8 text, JSON or JSON Lines.
  Import receipts, local namespaces and retained recovery records must agree.

Ordinary exports of the confirmation arms remain blocked while confirmation
is pending. The local custodian can create a [protected retirement
copy](preservation.md#verify-retirement-of-a-workspace-session) to verify
a completed workspace guest before disposal.

### Advance or retain the baseline

The writer conditionally advances the expected head once. On
`baseline_changed`, inspect the new head, finish any outstanding work and
use `search.supersede/1` with the old comparison and reason before starting
a new comparison. To reverse a decision use `search.reverse/1` with
`search`, current `expected`, earlier `restore` revision and `reason`. This
adds a successor pointing to the earlier configuration. No evidence or
charge is removed. Use `search.stop/1` or `search.fork/1` with `search` and
`reason` to close a branch or create a continuation.

The policy counts offers in `iterations`, funded arms in `trials` and
protected pairs in `validations`. A pair reserves one use per case.
Overlapping sets share the strictest recorded limit. Confirmation rejects
any prior use. Set `proposal_budget` and `proposal_tariffs` to charge integer
units per named strategy. Defaults are the iteration count and one unit
per offer. Tariffs describe an operator allocation. External participant
compute is outside controller telemetry.

## Fund a family

`funding` is an attribution label on offers, trial receipts, plans and both
activities. Reusing it across families confers no spending authority. The
required `resources` map sets independent ceilings for one family across all
branches, in integers from 0 through 9,007,199,254,740,991. Zero bars a
positive reservation. The installation, activity, assignment and actor
limits and all ordinary authorization and capacity checks still apply.

* Include `admissions` even for local work. Each frozen arm has one run and
  no retries or reassessments. The writer limits it to three issues, one
  each for execution, assessment and checking. A profile must allow all
  three, including two for the evaluation activity. A pair needs six.
* Include `requests` for inference and `calls` for tool use. Include every
  other [metered profile unit](admission.md#set-a-budget) and only those
  units. `tokens` counts completion tokens. `service_ms` and `usd_micros`
  require the applicable reviewed control and observation sources. A
  configuration limit alone cannot substantiate provider billing or a hard
  service limit. The writer rejects missing family limits, unsupported units
  and insufficient arm budgets separately from family exhaustion.
* The writer reserves each arm's full experiment limits in the same
  transaction as its trial and case membership. For instance, with three
  approved requests per arm, a validation pair needs six available requests
  even if both arms typically use just one. A score requires settled charges,
  resolved obligations, released positions and completed activities. Only
  then does the unused service allocation return to the family. An abandoned
  trial keeps the reservation. A proven non-start release frees both arms,
  the case use and the trial allowance. It never refunds an offer.

Private search history identifies the branch, trial, arm, experiment, actor,
activity and funding label for each operation charge. It reports `resources`
by unit. `available` is the
ceiling less `allocated`. The latter consists of `consumed` (verified),
`committed` (still held by the underlying ledger) and `retained` (other
reserved headroom). `settled` is the final portion of consumption.
`unresolved` is the remaining maximum on unfinished charges, already
included in commitments. Even when that amount is zero, inspect unfinished
charges, reservations and custody separately. Child effects flow through
the experiment balance once. Never add those charges to the balance again.

Use the original pinned controller for older policies without the allocation
marker. The current reader preserves their histories and receipts and
allows restriction, release, abandonment and reversal. It cannot issue new
trials or reinterpret earlier allocations under this policy.

After interruption inspect receipts, trial states and experiments before
acting. Cancel all arms of an unstarted trial and apply `search.release/1`
with `search`, `trial` and `reason` only when no run or operation began.
Use `search.abandon/1` with the same fields after terminal failure. It
records a negative outcome and preserves all uses, charges and holds.
Trial work cannot be retried or reassessed in place. Follow the
[recovery procedure](recovery.md) for offline restoration and keep dispatch
disabled pending reconciliation.

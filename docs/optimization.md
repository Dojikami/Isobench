# Optimize a configuration and manage its baseline

The controller compares one finite set of complete configurations under
one installed method. A family shares an immutable policy, funding ceilings,
and a baseline head. Each branch keeps its own selection history. An operator
can run a parameter sweep, request a researcher nomination or substitute a
different program between iterations. The controller never executes code
from a proposal.

## Can I run the same Task again?

In a search, a **Workload** contains one or more **Tasks**. A Task defines
the work and its expected outcome. For example, a classifier must route a question
about a bill. The **Task input** contains the question. The private
answer key gives the expected label, `billing`.

A **Task Attempt** is one effort to do that work during a Run. The
Workload defines when the attempt begins and ends. Suppose the
classifier outputs `access`. The **Evaluation** compares that actual
output with the expected label and marks the answer incorrect. A
**Result** records the outcome of a Run or Experiment, including failures.
Running the same Task again produces a new observation, even if the
answer stays the same.

| Decision | What to check |
| --- | --- |
| May I run the Task again? | Check current execution permissions, the agreed rules and available resources. Prior use alone leaves the Task available for an ordinary Evaluation. |
| May I read or import a Result? | Check access to that Result, its permitted audience and the applicable feedback or import rules. Reading an earlier score produces no new observation. |
| Can this Task support independent confirmation? | Check both selection and advancement. Require **Clear** when reserving the Tasks and again when promoting the winner. |

Independent confirmation compares a frozen candidate with the current
baseline. Exclude a Task if either condition applies.

1. A previous Result for the Task was available to influence candidate
   selection, even if the selector ignored it. This includes Results
   from other Experiments and unrelated searches.
2. A previous Result for the Task determined whether **any** candidate
   in this search family could advance to confirmation. This includes
   automatic validation decisions, both passes and failures, even with
   feedback disabled.

A selector may know the Task, its exact input and its expected outcome
without knowing how a configuration performed. Access permissions still
apply. Claims about independent evaluators or statistical generalization
need separate evidence.

### Example with 100 questions

Two unrelated searches, A and B, use the same database. A used 100
questions for confirmation, one per Task. B wants to confirm its own
candidate on the same questions. Each row describes a separate situation.
Assume all other checks pass and the history is complete except where
indicated.

| Information available to B | Reservation | Promotion |
| --- | --- | --- |
| B's selector knows all 100 questions, including exact Task inputs in catalog settings. A's Results stayed private. | **Clear** | **Clear** |
| B submitted a Task, but the controller rejected it before execution. A's Results stayed private. | **Clear** | **Clear** |
| Only a separate reporting team can see A's Results. | **Clear** | **Clear** |
| A used these questions to decide which candidates advanced. B cannot see those Results and validated on different Tasks. | **Clear** | **Clear** |
| B's own candidate passed validation on these questions. No participant received the scores. | **Exposed** | Blocked |
| An earlier candidate in B's family failed validation on these questions. The new candidate passed on other Tasks. | **Exposed** | Blocked |
| B's selector can see a previous verdict on one Task but ignores it. | **Exposed** for any group containing that Task | Blocked |
| A's aggregate score of 87 out of 100 was available to B's selector before B opened. The score includes no question text. | **Exposed** for all 100 Tasks | Blocked |
| B received a score for selection but cannot trace it to the underlying Tasks. | **Unknown** | Blocked |
| After reservation, A's score becomes available to B's selector. | **Clear** | **Exposed**. Promotion is blocked. |
| After reservation, B receives a Result for selection that cannot be traced to its Tasks. | **Clear** | **Unknown**. Promotion is blocked. |

The 100 questions illustrate the rule across a collection. A
[plan](methods.md#data-contract) supports up to 64 Tasks. For example,
use two disjoint groups of 50 in separate comparisons and trace the
aggregate to both source trials. Each comparison runs the candidate and
baseline on the same group. That counts as one use per Task.

Even A may reuse a Task from an earlier confirmation. Suppose the
custodian kept the Result private and voluntarily retained the old
baseline. That unchanged baseline leaves the outcome hidden. If the
questions never determined advancement in A's family and no other
Result was available to influence selection, the check is **Clear**. A's
[family limits](#advance-or-retain-the-baseline) must also permit
another use. A branch, retry or restart preserves the family limits,
Result disclosures and advancement decisions.

With **Exposed** or **Unknown**, B can separately request an ordinary
Evaluation in a [new Experiment](experiments.md) on the same Tasks and
report its own Result under the applicable permissions and limits. The
controller never converts a refused confirmation into an ordinary
Evaluation. Neither a rerun nor a confirmation decision grants access
to A's Results.

## Start a private search

For a [new installation](experiments.md), set up independent checkpoints
and run `governance init`. The local custodian needs current
administration, analysis, read and evaluation permission. Trial creation
also needs start permission and an approved method profile. Each experiment
uses the ordinary grants, execution admission, accounting and release gates.
Keep the controller channel, profiles, inputs, store and keys out of the
strategy environment. The operating envelope assumes a trusted operator
and protected storage. A program with the owner's OS access can bypass
a file exchange boundary.

Unrelated searches and ordinary experiments can share a home. Represented
actors with the required [grants](governance.md) can use the catalog and
start ordinary experiments while a search is active. Trial arms remain
private even after cancellation or release. The local custodian can use
ordinary commands to inspect them.

To execute a protected Wasm agent arm, the custodian grants a designated
agent `resume` and `execute` directly on that experiment and grants the
required service routes. Invoke `experiment resume EXP --steps 1` on its
behalf and complete assessment as the custodian. The agent can replay its
own resume receipt under its current scoped grant. Keep this executor and
its service bindings separate from the proposal participant.

Independent confirmation requires a home initialized with
`material.view/6`. Earlier homes lack complete Result disclosure history.
For example, version 5 could show observation coverage to a selector
without recording the disclosure.
A schema upgrade cannot recover what a selector saw. Preserve those
homes and use their original controller for historical work.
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
    "feedback": "none", "independent": true, "selectors": []
  }
}
```

Save `search`, `baseline` (revision ID) and `rule` (policy digest). The
controller includes `"semantics":"strict-pareto/1"`,
`"allocation":"arm-ceilings/1"` and the selector list in the frozen
policy before hashing it. Each phase uses the same objective, method
and Evaluation criteria. By default the number of Tasks in the winning
exploration is the minimum for each protected pair. To declare other
sizes before opening, add for example
`"samples":{"validate":8,"confirm":4}` to the policy. Each specified count
is exact (1–64) and can be smaller or larger than exploration. The writer
freezes these bounds at selection, then pins each actual population and
key before either arm starts. Raw pass counts and targets apply separately
to each phase. Choose meaningful bounds for those counts.

List every represented actor who can influence the choice in
`policy.selectors`, for example `["reader"]`. Use each existing actor ID
once and leave out the local custodian. The default is `[]`, meaning
there are no represented selectors. The controller tracks feedback
in strategy offers automatically. The list is fixed for the family,
including forks. Listing an actor grants no permissions. The check
includes Results available to each selector before the search opened.
Before the first proposal, [record earlier Results](#record-earlier-results)
available to guide the choice.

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
   remaining iterations and proposal units, and permitted feedback. A strategy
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

The controller uses scored exploration to rank candidates. Those Results
are available for selection even before the next strategy offer.
The writer also includes exploration metrics in feedback. For validation,
`none` withholds feedback, `verdict` shares the acceptance decision and
`aggregate` shares challenger metrics. Confirmation scores stay out of
the feedback window. The writer selects the last 64 **permitted** scores
on the branch and links each item to the trial and its Tasks.

The validation score's `accepted` field records the automatic decision
that allows or prevents confirmation. The trial ID links the score to
the comparison, candidate, search family and Tasks. Withholding feedback
keeps the score private. It cannot undo that decision.

The controller tracks the Results behind the feedback it offers. An
offer showing a promoted baseline also reveals that the candidate
passed validation and any required confirmation. That makes the
underlying Results available to influence later selection. Reversing a
promotion before the next offer restores the old name but exposes a new
baseline revision. The controller follows that revision back to the
promotion and includes the Results behind it. A retained
baseline alone leaves the outcome uncertain because the custodian can
decline a promotion even when the candidate passes. Keep the private
receipt and its supporting references away from the strategy. In
particular, only the custodian receives the full trial and validation
balances in `references.remaining`. Changes to those counts could reveal
that confirmation started and therefore that validation passed.

## Record earlier Results

The controller tracks represented Result views, scored exploration,
strategy feedback and validation decisions. Result views include
analysis summaries and their peers, measurements, Evaluation reports
and diagnostics. An unresolved operation, a call outcome without timing
or a frozen balance can reveal a Result. A pending request or a reserved
budget alone provides no such evidence.

The [measurement inventory](measurement.md) lists registrations and IDs.
Inspecting it leaves eligibility unchanged. Adding `--detail` can disclose
observations or collection failures even before a measurement exists.
The controller checks these disclosures at reservation and again at
promotion. A [portable export](recovery.md#exchange-a-result) records
the selected measurement identities before writing any package files.

The local custodian uses
`experiment optimize FILE --command-id ID` to record any other Results
available to influence selection, even if a selector never reads them.
Link external scores, verdicts, diagnostics and decisions to their source
Results before they can guide a choice. Include Results from other
searches or installations. If Results were already available, record them
as soon as the search opens.
In the example below, replace the placeholders with B's search ID and
A's scored trial ID.

```json
{
  "schema": "search.result/1",
  "search": "SEARCH_B",
  "purpose": "selection",
  "source": {"trial": "TRIAL_A"}
}
```

Use one source per request. For a combined score, record each contributing
source. A number alone cannot identify the Tasks that produced it.

| Source | Reference |
| --- | --- |
| `{"trial":"ID"}` | Scored or abandoned trial. Access checks cover both arms of a comparison. |
| `{"run":"ID"}` | Ordinary local Run with a sealed submission or a failure. A partial Run can already have a Result. Use `trial` for a trial arm. |
| `{"import":"SHA"}` | Receipt digest of an authorized import |
| `{"view":"SHA"}` | Access record digest for a Result view (`material.view/6` or a version 4 or 5 receipt) |
| `{"untraced":"SHA"}` | SHA-256 of a Result whose underlying Tasks cannot be established |

Use `selection` whenever a Result is available to guide a choice. Use
`reporting` only while the report stays separate from selection and
advancement. If the report later becomes available to a selector, record `selection`
at that point. A reporting entry cannot undo an earlier disclosure or
advancement decision.
Importing a package into private custody alone leaves independence intact.

The private receipt records the source revision, Task input fingerprints
(`members`), their digest (`members_sha`), the purpose, recipient, time and
whether the underlying Tasks can be traced. If source evidence is lost,
these fingerprints still establish known exposure. Without a match the
missing evidence leaves independence unknown. A selection entry treats
the Result as possibly delivered to the family. An untraced Result
available for selection leaves
independence unknown unless another record establishes exposure.
This command grants no access, releases no protected Results and adds no
fields to the strategy input. Keep [import authorization](recovery.md#exchange-a-result),
read permissions and the frozen feedback policy in force.

When a Run resumes, the controller checks the original linked revision.
An expired evaluator approval or a later method correction can prevent
current use of a score for ranking or promotion. The original Result
can still be traced to its Tasks when the evidence and access checks pass.

## Run and assess trials

Apply `search.trial/1` with `search`, `phase`, `selection`, a logical
`source`, the Workload or resolution document in `input`, and its private
`key`. An optional `expect` binds the challenger preview digest. The controller
fills the selected configuration or resolution overrides. The same
transaction reserves funding and Tasks and creates the pending experiments.

| Phase | Selection | Work |
|---|---|---|
| `explore` | Accepted proposal ID | One challenger |
| `validate` | Frozen comparison ID | Challenger and baseline on the same Tasks |
| `confirm` | Same comparison after accepted validation | Another matched pair on Tasks eligible for independent confirmation |

Resume each returned `experiment` through the usual workflow, including
`reference.experiment` for pairs. Reconcile effects and verify retirement
where applicable. Apply `search.score/1` with `search` and `trial`. The
controller reads the sealed records, reports and checked Result revisions.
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
cannot authorize the retry. Prior costs, disclosures and advancement
decisions still count.

## Decide and recover

Apply `search.decide/1` with `search`, `comparison`, `expected`, `rule`,
`validation` trial ID, optional `confirmation` trial ID, Boolean `promote`
and `reason`. Promotion requires fresh verification of selection and strict
improvement on each required pair. A false decision retains the current
head and records its evidence. With `"independent":true`, the winner must
pass independent confirmation before promotion. An independent confirmation
requested under either policy requires the same checks.

### Check prior disclosure

The controller checks Result disclosures and advancement decisions in the
transaction that reserves a confirmation. The receipt records the number
of Tasks in `cases` and binds their Task input fingerprints to the
reservation with `members_sha`.
At promotion the controller verifies that set and checks the history
again. Both decisions require **Clear**.

| Finding | Meaning and effect |
| --- | --- |
| Clear | Relevant history is complete and neither exclusion applies. Successful reservation and promotion record `"confirmation_exposure":"clear"`. Promotion also requires the frozen acceptance criteria. |
| Exposed | A previous Result for at least one Task was available to influence selection or determined advancement in the family. Known exposure takes precedence over gaps, including an incomplete reservation. The command fails with `previously_exposed_material`. |
| Unknown | Relevant disclosure or advancement history is incomplete and no exposure is known. For example, an imported score available for selection cannot be traced to the underlying Tasks. The command fails with `independence_unknown`. A broken integrity checkpoint can stop the command earlier with `outcome_unknown`. |

After a blocked promotion, `promote:false` can retain the baseline and record
`exposed` or `unknown` in `confirmation_exposure` without accepting the claim.
Later disclosures leave completed decisions and their original receipts intact.

The controller links Results to Tasks using SHA-256 fingerprints of
canonical JSON **Task inputs**. Renaming a Task, changing its source
label or replacing the answer key leaves the fingerprint unchanged.
An exact match identifies the Task. It cannot establish Result exposure
by itself. The controller performs no fuzzy matching.

* Knowing the Task through a catalog entry, registration, preview,
  setting or proposal leaves independence intact. A submission rejected
  before execution produces no Result.
* Previous execution or confirmation alone leaves the Task eligible.
  Private preparation and reporting isolated from selection and
  advancement preserve eligibility. Validation in another family
  matters only if its Results were available to influence this choice.
* The check follows [earlier Results](#record-earlier-results) and
  selector disclosures across branches, retries and resumed work. It
  includes Results available before the search opened and any new
  disclosures through promotion. A score, verdict, diagnostic or
  observable decision can reveal a Result without naming a Task.

For a Result disclosure, the protected records identify the Result
revision, associated Task input fingerprints, recipient, time and
permitted view. A possible delivery counts even after a lost reply or
later revocation. The access log omits Task inputs, answer keys and
Result content. Keep external exchanges traceable. The controller
cannot discover an unrecorded transfer.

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

The family counts offers in `iterations`, funded arms in `trials` and
protected pairs in `validations`. Both validation and confirmation
reserve one use per Task in the pair. Copies and overlapping sets across
branches share the family's `reuse` limit. With `"reuse":1`, a second
protected pair on the same Task exceeds the limit even when its earlier
Result stayed private. With a higher limit, another use still requires
available funding and any required independence checks.

An unused allowance cannot make a Task eligible for independent
confirmation after it screened a candidate in the family. Use different
Tasks for validation and confirmation. Pending reservations block
competing trials in the family.
Abandoning a protected trial preserves the use and the hold. Only a proven
non-start releases a reservation. A hold returns `reserved_material`,
and an exhausted Task allowance returns `material_limit`. Ordinary
Evaluations remain subject to their own permissions and limits.

Set `proposal_budget` and `proposal_tariffs` to charge integer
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
  transaction as its trial and Task reservations. For instance, with three
  approved requests per arm, a validation pair needs six available requests
  even if both arms typically use just one. A score requires settled charges,
  resolved obligations, released positions and completed activities. Only
  then does the unused service allocation return to the family. An abandoned
  trial keeps the reservation. A proven non-start release frees both arms,
  the Task reservations and the trial allowance. It never refunds an offer.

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

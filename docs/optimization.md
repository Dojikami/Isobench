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
| Does the new Result independently confirm the choice? | Check whether the Tasks were kept separate from the decisions that led to this choice. Require **Clear** when reserving the Tasks and again when promoting the winner. |

Independent confirmation compares a frozen candidate with the current
baseline on Tasks kept separate from selection and validation in this
search family. Claims about independent evaluators or statistical
generalization need separate evidence.

### Example with 100 questions

Searches A and B use the same database. They are unrelated and each has
its own selectors. A used 100 questions for confirmation, one per Task.
B explored and validated its candidate on other questions. Consider
these alternatives for B, assuming its other checks pass.

| Information available to B | Reservation | Promotion |
| --- | --- | --- |
| The custodian prepared the Tasks privately. A's Results stayed private or went to a separate reporting team. | **Clear**. B may use the same Tasks for confirmation. | **Clear** if nothing relevant changes. |
| B chose a configuration using A's aggregate score of 87 out of 100. The selector saw no question text. | **Exposed**. The score links to all 100 questions. | Blocked. B needs different questions. |
| Before B opened, its selector saw an exact copy of a Task input nested in a catalog setting. | **Exposed**. B cannot reserve a group containing that Task. | Blocked. |
| B received a score for selection but cannot trace it to the underlying Tasks. | **Unknown**. The history is incomplete. | Blocked. |
| After reservation, B's selector sees an exact copy of a Task input nested in a catalog setting. | **Clear** at the time of reservation. | **Exposed**. Even one match blocks the pair. |
| After reservation, B receives a Result for selection that cannot be traced to its Tasks. | **Clear** at the time of reservation. | **Unknown**. The baseline stays in place. |

The 100 questions illustrate the rule across a collection. A
[plan](methods.md#data-contract) supports up to 64 Tasks. For example,
use two disjoint groups of 50 in separate comparisons and trace the
aggregate to both source trials. Each comparison runs the candidate and
baseline on the same group. That counts as one use per Task. A fork,
retry or restart of A remains in A's family and cannot use those
questions again for independent confirmation.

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
`material.view/3`. Earlier homes, including `material.view/1` and
`material.view/2`, lack complete disclosure coverage. A schema upgrade
cannot recover what a selector saw. Preserve those homes and use their
original controller for historical work.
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
there are no represented selectors. The controller tracks strategy offers
and proposals automatically. The list is fixed for the family, including
forks. Listing an actor grants no permissions. The check includes what
each selector could already have seen before the search opened. Before
the first proposal, [record earlier Results](#record-earlier-results)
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
names the outcome that links to its trial and Tasks. The private receipt
pins the recipient, view digest, baseline decision, latest family comparison
and the history revision through which scheduling may reveal prior work.
Keep these records private. A participant may still infer earlier decisions
from the current baseline, remaining budget or another invitation. Treat
selection as adaptive even when the next confirmation uses fresh material.

## Record earlier Results

The local custodian uses `experiment optimize FILE --command-id ID` to
record each Result before it can guide a choice. Record any Results
already in use as soon as the search opens. In the example below,
replace the placeholders with B's search ID and A's scored trial ID.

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
| `{"trial":"ID"}` | Scored trial behind an earlier aggregate |
| `{"run":"ID"}` | Completed ordinary local run. Use `trial` for a scored comparison. |
| `{"import":"SHA"}` | Receipt digest of an authorized import |
| `{"view":"SHA"}` | Access record digest for a disclosed `material.view/3` view |
| `{"untraced":"SHA"}` | SHA-256 of a Result whose underlying Tasks cannot be established |

Use `selection` for information available to guide a choice, even if no
one can prove it changed the choice. Use `reporting` for a report kept
separate from selection. If the report later informs a choice, record
`selection` for that use. A reporting entry cannot undo an earlier
disclosure to a selector. Importing a package into private custody alone
has no effect on an unrelated search.

The private receipt records the source revision, the digest of its
fingerprints, the purpose, recipient, time and whether the underlying Tasks
can be traced. A selection entry treats the Result as possibly delivered
to the family. An untraced Result used for selection leaves independence
unknown unless a known match establishes exposure.
This command grants no access, releases no protected Results and adds no
fields to the strategy input. Keep [import authorization](recovery.md#exchange-a-result),
read permissions and the frozen feedback policy in force.

## Run and assess trials

Apply `search.trial/1` with `search`, `phase`, `selection`, a logical
`source`, the Workload or resolution document in `input`, and its private
`key`. An optional `expect` binds the challenger preview digest. The controller
fills the selected configuration or resolution overrides. The same
transaction reserves funding and Tasks and creates the pending experiments.

| Phase | Selection | Work |
|---|---|---|
| `explore` | Accepted proposal ID | One challenger |
| `validate` | Frozen comparison ID | Challenger and compared baseline on matching material |
| `confirm` | Same comparison after accepted validation | Another matched pair on fresh material |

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
cannot authorize the retry. Prior costs and exposures still count.

## Decide and recover

Apply `search.decide/1` with `search`, `comparison`, `expected`, `rule`,
`validation` trial ID, optional `confirmation` trial ID, Boolean `promote`
and `reason`. Promotion requires fresh verification of selection and strict
improvement on each required pair. A false decision retains the current
head and records its evidence. With `"independent":true`, the winner must
pass independent confirmation before promotion. An independent confirmation
requested under either policy requires the same checks.

### Check prior disclosure

The controller checks prior use and disclosure inside the transaction
that reserves a confirmation. The receipt records the number of Tasks
in `cases` and binds the set of Task input fingerprints to the reservation
with `members_sha`. At promotion it verifies that set and checks the
history again, excluding the confirmation's own two arms. Both decisions
require **Clear**.

| Finding | Meaning and effect |
| --- | --- |
| Clear | Relevant history is complete and shows no previous use of these Tasks or disclosure of their inputs. Successful reservation and promotion record `"confirmation_exposure":"clear"`. Promotion also requires the frozen acceptance criteria. |
| Exposed | A Task was used earlier in the family, its Result was available for selection or its exact Task input was disclosed to a selector. A known match takes precedence over any gaps. The command fails with `previously_exposed_material`. |
| Unknown | No known match exists, but relevant evidence is incomplete. For example, a summary used for selection cannot be traced to the underlying Tasks. The command fails with `independence_unknown`. A broken integrity checkpoint can stop the command earlier with `outcome_unknown`. |

After a blocked promotion, `promote:false` can retain the baseline and record
`exposed` or `unknown` in `confirmation_exposure` without accepting the claim.
Later disclosures leave completed decisions and their original receipts intact.

The controller fingerprints the **Task input** with SHA-256 over its
canonical JSON. Renaming the Task, changing its source label or replacing
the answer key leaves this fingerprint unchanged. The controller checks
whole values at every depth, including objects, arrays, scalars and
object keys. A copy inside a list in a model's
settings counts even when the fields appear in a different order. A
substring, a paraphrase or a different encoding does not establish a match.

* Exploration, validation and confirmation in any branch of this family
  rule out the same Tasks for future independent confirmation. The
  controller checks prior trial inputs and outputs.
  Only a proven non-start releases a reservation.
* The check covers proposals, including rejected nominations,
  the actual offers and their feedback, and [earlier Results](#record-earlier-results)
  available for selection. It traces scores to the underlying Tasks. An
  ordinary run or another family's trial in the same database has no
  effect by itself.
* The check includes a selector's catalog registrations and reads, plan
  previews, submitted inputs, command receipts, evidence views and exports.
  A selector knows what they submitted even if a revision conflict rolls
  back the registration. The custodian can prepare Tasks privately.
  A denied read releases no view. A listing discloses only the returned
  metadata.
* The controller checks relevant structured inputs, sealed outputs and
  selected evidence, including authenticated imports. It checks output
  bytes and tool results as whole UTF-8 text, JSON or JSON Lines. Keep
  the import receipt, local package and recovery evidence.

The protected access record binds the recipient, time, revision and
Task input fingerprints (`members`) to `possibly_delivered` without
recording the Task input itself. A lost reply or later revocation cannot
undo a disclosure.
Maintain custody records for external exchanges. The controller cannot
discover unrecorded exchanges, paraphrases or altered encodings.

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
protected pairs in `validations`. Each pair reserves one use per Task.
Copies and overlapping sets within the family share the applicable
`reuse` limit. Abandoning a validation preserves its use and blocks a
repeat. The limit cannot authorize independent confirmation on a Task
already used in the family.

A pending validation or confirmation keeps those Tasks out of competing
trials in the family. Strategy offers continue to withhold protected
Task inputs even after the comparison closes. Ordinary Evaluations remain
subject to their own permissions and limits.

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

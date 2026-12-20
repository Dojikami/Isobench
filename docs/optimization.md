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

Use `experiment optimize FILE --command-id ID` for the following JSON
changes. Choose a fresh 32-character lowercase hexadecimal ID per request.
On lost delivery retry that exact request and ID, or use `command get ID`.
Retain the receipt's `references`. The framed command uses
`{"schema":"optimization.apply/1","change":DOCUMENT}` as its request.
Use `experiment search SEARCH` for the private history. Large histories
can be read offline after stopping the writer.

This example works with the [classification method](../methods/classification/src/lib.rs).
Use matching example lists for the two alternatives.

```json
{
  "schema": "search.open/1",
  "policy": {
    "name": "routing",
    "method": "classification.1",
    "funding": "routing-study",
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
allowlist contains 2–128 distinct configurations. It expresses permitted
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

Exploration metrics are visible. Validation and confirmation feedback is
withheld under `none`. The `verdict` option shares a decision bit and
`aggregate` shares challenger metrics. The window covers the latest 64
scored trials on the branch. Each item names its outcome event. The
custodian's history and receipts include more detail and must stay private.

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
| `confirm` | Same comparison after scored validation | Another matched pair on fresh material |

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

A candidate dominates another when it improves at least one objective
beyond tolerance and loses none beyond tolerance. The controller removes
dominated choices and uses objective priority order on the frontier,
keeping the earlier trial on ties. An empty frontier fails closed. A
baseline winner needs no promotion. Record the reason to stop or continue
with another proposal. Targets stop new exploration across the family.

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
compute is outside controller telemetry. The optional `resources` map caps
the sum of full experiment allocations per unit across all branches.
Individual profiles still enforce their own limits. Count each verified
operation charge once. Review unresolved charges and obligations separately.

After interruption inspect receipts, trial states and experiments before
acting. Cancel all arms of an unstarted trial and apply `search.release/1`
with `search`, `trial` and `reason` only when no run or operation began.
Use `search.abandon/1` with the same fields after terminal failure. It
records a negative outcome and preserves all uses, charges and holds.
Trial work cannot be retried or reassessed in place. Follow the
[recovery procedure](recovery.md) for offline restoration and keep dispatch
disabled pending reconciliation.

# Experiment lifecycle

Use an experiment to track all planned repetitions, actual executions,
required deliverables and findings. The direct `run` command still handles
one isolated method invocation outside an experiment.

## Start and inspect

Build the [controller and reference modules](../README.md#build). Use a fresh,
private directory for schema 2100. The example uses a POSIX shell. On Windows
use the release executable with the `.exe` suffix, set the environment
variables for the current session and save the installation as UTF-8 without
a byte order mark. Protect the entire directory, including recovery files.

```sh
private=$(mktemp -d)
app=target/release/isobench
export ISOBENCH_HOME="$private/state"
export ISOBENCH_CHECKPOINTS="$private/checkpoints"
roles="$private/roles.json"
"$app" bind classification.1 target/wasm32-unknown-unknown/release/method_classification.wasm --checker-key > "$roles"
"$app" catalog register examples/catalog/definitions.json
"$app" --profile "$roles" plan examples/catalog/preview.json --key examples/labels/key.json
```

Check the [configuration layers and exclusions](catalog.md). Replace
`PREVIEW` with the returned `fingerprint`. Use the same installation for
the remainder of the experiment. A complete `workload/2` file also works
with no catalog and creates one planned repetition.

```sh
"$app" --profile "$roles" experiment start examples/catalog/preview.json --key examples/labels/key.json --expect PREVIEW
"$app" experiment list
```

The receipt contains `command_id`, a command fingerprint and `references`.
Use `references.experiment` for `EXP` below. The example creates six pending
runs. Start records the plan, repetitions, required workload and evaluation
activities, tasks, dependencies and receipt in a single decision. The
controller dispatches work only on resume.

```sh
"$app" experiment show EXP
"$app" --profile "$roles" experiment resume EXP --steps 1
"$app" experiment obligations EXP
"$app" --profile "$roles" experiment resume EXP
"$app" experiment show EXP
```

The first step normally leaves one run completed and its workload activity
finalizing. Resume processes eligible runs in creation order, skipping
coordinates already owned by a live invocation. See [concurrent execution](implementation.md#concurrent-execution)
for overlapping resumes and capacity refusals. An ordinary
successful run takes four steps for execution, publication, assessment and
checker agreement. The default is 32 steps per command, with a maximum of
256. Repeat with a **new command ID** while required deliverables remain.
There is no background scheduler. A resume receipt acknowledges acceptance.
Use `experiment show` for current outcomes and outstanding work.

Inspect a particular `run` from the summary using `show RUN` or
`--profile "$roles" report RUN` once the method record exists.
[Export and verify](../README.md#run-an-example) a published handoff as
before. Keep the complete [object and manifest set](preservation.md).
A single-run export omits the surrounding investigation, its
findings, obligations, later evaluations and recovery history.
Use [evaluation reports](evaluation.md) for the private supporting evidence
behind each judgment. The run projection keeps its original evaluation.
The experiment projection includes later assessments and result revisions.

### Workspace team runs

For [team execution](organization.md), use the workspace installation and
leave the selected runs pending until the administrator has applied the
team definition. Each member retains a separate execution, budget path,
workspace and evaluation. Members can span experiments on one resident
controller. One single-run experiment per member makes the cancellation
boundary explicit. Start independent clients with the matching profile,
represented principal and `--steps 1` for each execution.

Inspect `governance team ORG` alongside each `experiment show EXP`.
A member waiting on a peer still occupies positions. Admission of two
members alone cannot demonstrate concurrent progress. Check the separate
service calls, exchange records, deadlines and retirement evidence.
Preserve the team history alongside any single-run exports.

## Interpret the records

| Record | Meaning |
| --- | --- |
| Planned run | One experiment, plan revision, combination and repetition. Excluded rows have no runs. |
| Run | One actual execution. A retry has a new ID, the same planned run and a predecessor. Execution completion is independent of task verdicts. |
| Task Attempt | One effort within a Run to achieve a Task's expected outcome. The Workload defines its boundaries. The frozen [policy](preservation.md) identifies submissions and optional supervised tool intents. A skip or blocked item cannot establish another attempt. Selection follows verified publication. |
| Activity | A required deliverable, funding reference and lifecycle. A workload must publish its submission. Its dependent evaluation must record a checked assessment or a documented evidence gap. |
| Assignment | The local supervisor's scope for one activity and ownership sequence. Each concurrent assignment has one local supervisor. Ownership transfers are unavailable. |
| Operation | One role invocation with an initiator, request digest, assignment, execution and reconciliation state, and zero or more task references. A batch call still has one ID. |

A run can be `completed` while its workload activity is `finalizing`.
If publication then fails, that activity becomes `failed`. Evaluation records
an inconclusive result with a gap. The controller never supplies invented
task verdicts. A failed evaluator or checker leaves the method unverified.
`agreed` means semantic agreement only. The Python reference auditor
independently checks the reference calculations outside the controller.

## Retry, cancel or conclude

Run these commands only when they match the intended decision.

- `experiment retry EXP RUN` creates a pending successor once the predecessor's
  required activities and operations have closed. Each run has at most one
  direct successor. A new run does not inherit a team seat. Apply a fresh
  team revision before resuming a successor as a member.
- `experiment cancel EXP` closes outstanding activities and pending runs
  across the whole experiment. For a narrower intervention use an authorized
  [membership or grant change](organization.md#change-or-stop-work).
  It preserves terminal states, published evidence, attempts and charges.
  Offline methods hold the writer during each invocation. Use short batches.
  During [service discovery](inference.md) and response waits the resident
  writer processes controls. The one-shot writer releases its lock. Cancelling a dispatched call can leave an unknown effect.
- `experiment conclude EXP --findings "Your findings and limitations"`
  requires nonblank findings and terminal required activities. It records
  findings and the concluded state together. Include evidence gaps and
  limitations of any incomplete accounting. Cancelled or concluded
  experiments cannot be resumed or retried. A concluded experiment can fund
  [a new evaluation](evaluation.md) without changing the original findings.
  Both still accept authorized
  [late evidence](inference.md#reconcile-a-terminal-run) on the original operation.

Use `--work-funding` and `--evaluation-funding` at start to select separate
reference labels. Defaults are `local-work` and `local-evaluation`.
These labels identify the source on each charge. [Budget limits](admission.md)
apply per experiment, actor, activity and assignment. Use the same
reservation and settlement rules for local admissions, requests, tool calls
and reviewed additional units. External provider billing still requires
independent verification. See [local governance](governance.md) for permissions.

A trusted local operator can record a reported outstanding charge using
`experiment charge EXP OPERATION --report-id ID --unit UNIT --amount COUNT`.
Use a report ID unique across the installation and a positive decimal integer
in the stated unit. The older `--source` spelling remains an alias.
`experiment obligations EXP` lists open charges, unresolved operations and
required deliverables. Record an external reconciliation with
`experiment settle EXP OBLIGATION --evidence SHA256`. This records the
operator's reference without moving money or verifying the external
settlement. Manual charges leave service reservations and slots unchanged.
Use [inference reconciliation](inference.md#reconcile-a-terminal-run) or
[tool reconciliation](agents.md#reconcile-a-tool-operation) with the original
service operation ID. Late changes update the revision and accounting view and leave
recorded findings intact.

## Recover command outcomes

The controller binds the installation to the effective local OS account
and the protected installation lock. Keep paths and the checkpoint location
stable. Each mutation under `experiment` accepts `--command-id` with 32
lowercase hexadecimal characters. Otherwise the CLI generates a random
128-bit ID, prints it to stderr and saves a private hint in `requests/`.
A hint alone cannot prove acceptance. Use `command get ID` to retrieve
the receipt after a lost response.

The controller looks up the authenticated caller and command ID before
loading the installed method or resolving the catalog. An identical
redelivery checks the represented actor and current read access before
returning the original references without repeating execution.
Changed inputs under the same ID produce `command_conflict`. Use the same
input contents, protected key, options and ID for redelivery. A new resume
after a known interruption uses a fresh command ID. An issued local
operation with no surviving reply is recorded as interrupted. The
import-free runner alone has no external service effects to reconcile.
For live calls, follow [inference recovery](inference.md#recovery).

For a local client, `command submit` accepts one four-byte big-endian length
and one UTF-8 JSON object on stdin. It returns one framed JSON response.
For example, a client can encode the following request after replacing both
illustrative IDs with its own command ID and an actual experiment ID.

```json
{
  "command_id": "1234567890abcdef1234567890abcdef",
  "request": {
    "schema": "experiment.resume/1",
    "experiment": "abcdef1234567890abcdef1234567890",
    "steps": 1
  }
}
```

See the [wire types](../wire/src/commands.rs) for all requests.
The maximum frame is 1 MiB. Canonical SHA-256 fingerprints use UTF-16
object key order and a restricted JSON number domain of exact integers
from −9007199254740991 through 9007199254740991. Encode exact decimal values
and wider counters as strings where accepted. Depth is limited to 48.
Unknown versions, unknown fields and duplicate keys are rejected.
Use the optional top-level `on_behalf_of` field for a represented actor.
The controller checks representation and grants for that action and scope.
The client cannot supply a caller identity, executable path or credential
binding through the protocol.

## Verify the installation

Run `integrity` to verify the current database against its recovery entries
and checkpoints. Use `integrity --snapshot NEW_FILE` to create and verify
a consistent SQLite backup beside the private home. The
[copy restrictions](governance.md#delegation-and-policy) apply. Keep the
returned checkpoint, original controller, role files and evidence separately.
A database snapshot alone cannot restore the installation.
Use [installation recovery](recovery.md#protect-an-installation) for
a consistent set, verification and reviewed repair of missing data.

Each decision includes the caller, sequence, preceding digest, decision and
ordered row changes, including before and after digests and recovery values.
Before SQLite commits, the controller saves a create-only digest in the
checkpoint directory and a temporary marker in `recovery/publishing`.
After commit it archives the entry in `recovery/`, writes the final
checkpoint, verifies both and removes the marker. Only then can it report
success or dispatch dependent work.
Recovery entries can include **protected evaluation inputs**. Restrict
access to them just as for the database.

The default checkpoint directory is `checkpoints/` under the private home.
For independent administration, set `ISOBENCH_CHECKPOINTS` before the first
write to a dedicated empty local directory outside the database restore
path. Allow staging and no-replace publication on the same filesystem
(including a rename of an unpublished file on Windows or hard linking
on Unix). A create-only directory that denies these operations is incompatible.
Use OS controls that allow creation and reading and prevent alteration
or deletion of existing intents, checkpoints and access decisions. The
example separates the paths under
one account. Read-only files alone cannot defend against an administrator
who can replace both stores.

## Finish an interrupted publication

After an unexpected process exit or `outcome_unknown`, keep the original
installation, checkpoint path and account. Preserve the stores. Ordinary
commands refuse unfinished publication. To check the installation and
finish one independently pinned, committed entry, use the following commands.
Replace `COMMAND_ID` with the ID of the interrupted command if it has a receipt.

```sh
"$app" integrity --finish-publication
"$app" command get COMMAND_ID
```

The first command takes the exclusive writer lock. It can open an existing
SQLite journal and verify the latest committed state. It never initializes
a home, changes a decision, restores a database, takes ownership, invokes a
role or retries a command. On a complete installation it returns the existing
checkpoint. Use the original command ID to check the receipt and inspect
the experiment before deciding whether to resume.

| Interruption point | Result on restart |
| --- | --- |
| Before the independent intent | SQLite rolls back uncommitted work. A previously complete installation can verify its prior head. An incomplete first installation has no trusted history. |
| Intent or local marker written, commit absent | Automatic completion refuses this case. An operator may close the verified gap as described below. |
| During commit | SQLite determines whether a committed row exists. An intent alone never authorizes replay. |
| Committed, neither file published | With a matching marker, intent, full chain and database, create the missing archive and checkpoint. |
| Archive present, final checkpoint absent | Verify the exact archive bytes, then create only the checkpoint. |
| Both present, marker remains | Verify both files and clear the marker. An interruption during completion follows the same rules. |
| Marker cleared, reply lost | Verify the complete installation and retrieve the original receipt. A missing confirmed file blocks use. |


### Close an uncommitted intent

If SQLite rolled back, first establish independently that no decision
was confirmed or acted upon. Check the protected sequence against the
original stores, failed command and prior receipt history. A rollback
of local storage can look like an interrupted commit. If the cause is
uncertain, preserve the stores and stop.

For the single next intent, use its protected `digest` value as
`integrity --abandon-intent DIGEST` under the local administrator.
This requires an intact committed prefix, exactly one matching next pin,
no successor archive or checkpoint, and a matching marker if one exists. This path cannot recover an interrupted
first initialization without a confirmed prefix.
It commits an audited empty entry at that sequence. It retains the
original intent and binds the administrator's decision to its digest.
It creates no business effect, receipt or dispatch. Verify the resulting
head and check the original command ID before deciding whether to retry.
If closure itself is interrupted after commit, use `--finish-publication`.

Staging files with the reserved `.stage-` prefix and 16 alphanumeric
characters are inert and may remain after an exit. Keep them for review.
The table assumes complete, readable files at each published name. A partial file,
unexpected directory entry, earlier gap, out-of-order checkpoint, changed
row, unrecognized binding or mismatched digest blocks completion. No file
is replaced. Keep all files for independent review on failure. Never delete
an intent, marker, journal or checkpoint to force a restart. A surviving
operation still requires normal reconciliation. No automatic restoration,
controller replacement or remote recovery is available.

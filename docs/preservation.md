# Preserve attempts and verify a handoff

Use `experiment start` for governed publication. The standalone `run` path
remains a bounded method exercise with a single portable record. It cannot
issue a retirement decision. Never place credentials in inputs, outputs,
observations or logical names. Use a private volume and a protected sibling
directory for each copy. Only the controller and its trusted operator may
write these directories or their parents.

## Choose the boundaries before admission

The default policy selects the produced submission for each task. A method
can report intermediate events, but those reports cannot establish another
attempt. A skip or blocked task retains its disposition. Where an execution
ends without a handoff, inspect `capture_gaps` alongside the run state.

For a single-task workload whose tool invocations constitute attempts,
configure the operator profile before previewing the plan. For example,
to preserve the second tool result as well as the final submission, add

```json
{
  "preservation": {
    "boundary": "tool_then_submission",
    "selection": "milestones",
    "milestones": [2],
    "max_artifact_bytes": 32768
  }
}
```

- `boundary` accepts `submission` or `tool_then_submission`. The latter
  requires the installed supervised tool protocol and one task. Choose it
  only if **every** tool activation, including inspection, is a workload
  attempt. Arbitrary workspace histories and patch reconstruction are
  unsupported. Supply complete bounded files or reject that workload.
- `selection` accepts `final`, `all` or `milestones`. For milestones supply
  strictly increasing, one-based tool ordinals. The final item always has
  its own boundary. Other selections omit the list. The optional per-file
  ceiling may only narrow the existing 384 KiB serialized submission limit.
  A task has at most 16 outputs and a plan has at most 64 tasks.
- Inspect the effective rule in `plan` and pin the preview fingerprint.
  The controller checks tool availability and the assignment allocation
  against explicit milestones. A supervisor can still stop early. A missing
  requested milestone produces a gap and withholds evaluation, even if the
  final output is otherwise valid. Selection records evidence eligible for
  the existing evaluation. It does not award a verdict per tool call.

The supervisor records the intent before service dispatch. Its verified
observation secures the result before the next turn. Import consumes the
ordered journal once, including on interruption. A torn intent alone leaves
uncertainty and a possible charge. It cannot establish a confirmed attempt.
A final item is identified by its sealed position under the executor
operation. Task, run and attempt number identify each attempt. No directory
is rescanned to guess prior contents. Retries have distinct run IDs.

A selection controls the additional artifacts. The original protected
submission still contains the complete observations required for replay
and accounting. A plan that forbids this retention is unsuitable for
this implementation. Source sequences for supervised turns are checked
against the accepted journal. A method's own event references give their
index, sequence, digest and preceding missing count. Their terminal extent
remains unknown. Do not infer independent coverage from them.

## Publish and recover

1. A verified executor reply seals the exact submission. The same event
   records the collector's publication intent and expected manifest digest.
   A fresh publication ID determines the manifest and ordered object IDs
   before the first write. Inspect `experiment show EXP` for the publication
   state. The controller can be stopped here with `experiment resume EXP --steps 1`
   from an unstarted run.
2. Resume the experiment. In `published/RUN`, the controller stages a
   protected submission mirror and each object on the destination volume.
   It checks sizes and names, rejects links and path conflicts, flushes the
   data and installs without replacement. It writes the canonical manifest
   last. Verification checks the complete inventory and exact bytes before
   one transaction attaches the receipt and marks the selected attempts.
3. After interruption, preserve the home, independent checkpoints, original
   journals and source. Resolve any uncertain [controller transaction](experiments.md#finish-an-interrupted-publication)
   first. Resume with the same installation and a fresh resume command ID.
   Matching files are reused. A missing pre-manifest object can only come
   from the original seal. A conflicting file or an incomplete set behind
   an existing manifest requires investigation. Retain unreferenced files
   and temporary staging files. Never overwrite or import a replacement.
4. Before each evaluator or checker call the controller verifies the entire
   set again. The role receives an isolated copy from the matching sealed
   bytes, without a writable path. Damaged evidence blocks exposure. The
   run keeps its execution outcome even when evaluation is inconclusive.

## Protect and verify a copy

```sh
isobench --home "$home" show "$run"
isobench --home "$home" export "$run" "$copy" --include-protected
isobench check "$copy" --expect "$record_sha"
```

Take `record_sha` independently from the trusted controller at the same
revision. The digest covers the frozen definition, executor request,
instance binding, submission, collector attribution and expected manifest
digest. A digest supplied only by the copy cannot authenticate its origin.
Keep the digest separately. Use a fresh destination after an interrupted
export. Preserve the earlier partial copy for investigation.

The new export contains `record.json`, `objects/ARTIFACT_ID` and
`manifests/MANIFEST_ID.json`. Preserve read-only flags. A logical name
never becomes a filesystem path. The manifest uses compact UTF-8 JSON
with sorted keys, ordered entries and SHA-256 over the original bytes.
The Rust checker and [Python reference auditor](../tools/audit_method.py)
derive the expected inventory from the externally authenticated record.
For a supported reference method, run the latter with `--expect` and the
required independent service journals. It never executes exported code.

A summary requires read access. A protected copy requires read and export
authority under current policy. Raw file and manifest access belongs only
to the trusted storage operator and authorized recipients. Keep copies,
references, failed captures and backups under operator-managed retention.
No automatic deletion, redaction, encryption service or retention timer
is provided. Policies requiring unavailable managed keys or expiry block
the copy. Explicit credential fields and common credential patterns are
rejected. Screening cannot certify arbitrary opaque data. The operator
must approve the data domain and protect service-side journals separately.
A withheld service response can still establish verified consumption.

## Authorize attended retirement

Keep a disposable source isolated. Verify the controlled export, the
separate service journals, the actual instance identity and required
administrative evidence. Then request the operator decision.

```sh
isobench --home "$home" authorize-retirement "$run" --instance-sha "$instance_sha" --export "$copy"
```

This checks administration and current copy permissions and verifies
both the local publication and the protected copy against the current
record. Keep the returned authorization with the external retirement
record. If the copy or record changes, stop and investigate before acting.
For a failed or cancelled workload, preserve the diagnostic and accounting
evidence, document the rejection and use `--reject` in place of `--export`
with the matching reason, one of `execution_failed`, `restricted`,
`publication_conflict` or `cancelled`. A pending handoff cannot be bypassed
with this option. No verified receipt is issued for rejected material.

The command records one decision. It performs no teardown, deletion,
credential revocation, capacity release or settlement. Verify physical
disposal and credential cleanup separately. Use the original pinned
observer to [reconcile cessation](agents.md#disposable-instances).
An observation of actual cessation remains independently admissible.
A closed assignment cannot authorize disposal of the source.

On disposable executions the original controller also checks the bound
authorization at reconciliation. It verifies the authorized record prefix,
including its execution identity, and checks the current local publication
and receipt for a verified export. A later assessment can append to that
record. Keep the private export and recheck it before disposal. The
controller cannot attest its continued availability on another system.

A valid cessation report without a prior decision records
`cessation_without_authorization` with availability withheld. The operation
stays unresolved, its positions remain held and later authorization cannot
convert the disappearance into an approved retirement. Preserve the evidence
for review. A missing or invalid cessation report also leaves the holds in
place. Service effects, charges and credential retirement require their own
evidence. An `original_controller_required` error means the binary differs
from the one bound at dispatch. Resume with the original installation.

### Verify retirement of a workspace session

While an optimization confirmation is pending, the controller blocks
ordinary exports of its two trial arms. Scoring still requires verified
retirement of each workspace guest. For a completed, published session,
the local custodian runs
`authorize-retirement RUN --instance-sha SHA --export DIR` with the
protected sibling directory named `retirement-RUN` (replace RUN with the
run ID). The controller creates and verifies that copy under the existing
read, administration and export permissions. Keep it in private custody.
Reissuing the authorization verifies the same copy. Missing or changed
evidence after authorization blocks verification. Independently check the
copy and the guest evidence before disposal. Keep all confirmation data
away from proposal participants.

For a disposable execution with a pinned agent session, bind the independent
observer before planning. Use `execution.status/2` with the same identity
fields as [execution status](agents.md#check-delegated-authority-and-parent-cessation).
The controller withholds its authorization digest and deployment pins.
The observer must obtain them from protected records. The reply uses
`execution.ceased/2`, the usual cessation fields including `instance_sha`,
and a `retirement` object.

| Field | What the independent observer must establish |
| --- | --- |
| `authorization` | The original authorization digest presented before teardown, matching this run, operation, instance and preserved record or rejection |
| `environment_sha`, `session_sha` | The environment and runtime bindings verified at deployment |
| `inventory_sha` | The SHA-256 of the independently verified retained inventory |
| `disposed`, `credentials_retired` | Positive boolean confirmations of disposal of this instance and retirement of its credentials |

The controller checks these fields and the authorization against its own
record. The reconciliation receipt includes the accepted proof. The ledger
binds the single-use source digest and full report digest to the execution.
If cessation is established without prior authorization, omit `retirement`
and report the disappearance. For uncertain status return
`execution.unknown/2`. A version 1 report cannot release a workspace guest.
Existing method execution and independent assessment keep version 1.

#### Use the offline observer

Pin [retirement.py](../adapters/retirement.py), [chat.py](../adapters/chat.py)
beside it and the Python interpreter. Pass `-I -B`, the absolute observer
script path, then two absolute, disjoint directories for lifecycle records
and retained evidence. Restrict both to independent trusted control.
The workload must have no access. Keep the lifecycle records independently
protected from the archive writer and the operator disposing of the guest.

1. Obtain the retirement decision against the protected sibling export
   as above. Retain an independent copy of that export under
   `<retained>/<instance_sha>/export/`. For rejected work omit
   `export/`. Save the complete returned JSON as `authorization.json`
   alongside `export/`. Under `evidence/` retain the supervisor and service
   journals, deployment checks and required diagnostic evidence. Verify
   origin, coverage and the decision independently **before disposal**.
2. Freeze the retained directory. Inventory all regular files there by
   relative name using forward slashes and lowercase SHA-256 of the exact
   bytes. Hash the UTF-8 JSON object sorted by key with no whitespace.
   Keep this digest independently. The reader allows three directory
   levels below the instance, 4,096 files, 4 MiB each and 128 MiB total.
   Use simple ASCII names and no links or empty directories.
3. After independent cessation and cleanup checks, the lifecycle authority
   records the complete `execution.ceased/2` response except `source_sha`
   as `<control>/<instance_sha>.json`. The observer hashes that file for
   `source_sha`. It rechecks the inventory, the original authorization
   and, for successful exports, the record, manifest receipt and objects.
4. Reconcile the execution operation. A mismatch leaves capacity held.
   Verify the released positions and any independent service obligations.

This reader checks the supplied protected records. Deployment qualification
must establish source independence, physical cessation, credential retirement
and completeness of the retained evidence. The example returns unknown for
service effects and other execution types. If the deployment requires those
reports, pin a qualified status router covering them before planning.

# Registry, configuration and provision

The catalog stores logical definitions. A configuration profile selects a
method revision and supplies settings. Separately, the operator's
`--profile` file binds approved code to that method's roles. A catalog entry
cannot install an executable, grant a credential or select a runner.

## Preview and run a registered workload

Build the [release controller and modules](../README.md#build) first. These
commands use a POSIX shell and a fresh private directory. On Windows, use
the release executable with the `.exe` suffix and save bindings as UTF-8
without a byte order mark.

```sh
private=$(mktemp -d)
app=target/release/isobench
roles="$private/installation.json"
home="$private/state"
"$app" bind classification.1 target/wasm32-unknown-unknown/release/method_classification.wasm --checker-key > "$roles"
"$app" --home "$home" catalog register examples/catalog/definitions.json
"$app" --home "$home" catalog list
"$app" --home "$home" catalog inspect example@1
"$app" --profile "$roles" describe
"$app" --profile "$roles" probe
"$app" --home "$home" --profile "$roles" plan examples/catalog/preview.json --key examples/labels/key.json
```

Inspect the rows, exclusions, revisions and qualification coverage. Replace
`PREVIEW` with the returned `fingerprint`. The example has four combinations.
The fourth is excluded. The first three each have two planned repetitions.
This command runs just the third combination's second repetition.

```sh
"$app" --home "$home" --profile "$roles" run examples/catalog/preview.json --key examples/labels/key.json --combination 3 --repetition 2 --expect PREVIEW
```

Use [report, export and check](../README.md#run-an-example) as for a direct
run. The run's `selection.preview_sha` identifies the whole preview. Its
`fingerprint` identifies the selected execution definition. Specify each
coordinate with more than one possible value. Repeating the same coordinate
with a new command ID creates another standalone run. To manage all planned
repetitions together, use the [experiment lifecycle](experiments.md).
Preview reserves nothing and cannot activate a service.

## Define a revision

See the [dependency-first example](../examples/catalog/definitions.json).
Register a single `definition/1` object or an array of up to 64 objects.
Use an exact `name@positive_integer` ID in one case-sensitive namespace.
Bare names, implicit latest versions, leading zeroes and forward references
are rejected. Record `provenance.source` and `provenance.revision`. These
are author statements. The registry records content identity separately.

| Body kind | Required data and interpretation |
| --- | --- |
| `method` | `operation` with a name, versioned logical contract and input schema, plus configuration `fields`. The current method contract accepts a workload and uses its method ID as the operation name. |
| `workload` | Exact `method` reference, objective, visible tasks, metric and criterion maps, preservation policy and collection settings. Use `sealed` for the current handoff. |
| `benchmark` | Exact `workload` reference and defaults. Optional constraints limit final choices. |
| `profile` | Exact `method` reference and settings. Optional constraints and an array of active component revisions. |
| `model` | Lowercase SHA-256 `artifact_sha` and settings. No model download or loading occurs. |
| `engine`, `tool` | Nonempty operation declarations and settings. Operations declare names, contract versions and input schema versions. |

Explicit `dependencies` add provenance links. The controller also derives
links from typed references. Every link pins the dependency's content,
including its own links. Registration is atomic. Registering the same content
again is safe. Changed content needs a new revision. Keep a definition under
192 KiB, its dependency closure under 512 KiB and 64 entries, and each entry
within 32 references. Keep the dependency depth within 32.

Use the registry to inventory service definitions. Selecting an active
model, engine or tool requires an installed provision path. Select a single
[bound chat engine](inference.md), optionally followed by one
[bound text tool](agents.md). The engine identifies a served model by name.
No weight identity is inferred.
Workload metrics, criteria and
collection metadata are frozen for provenance. The installed method still
implements the actual assessment. Arbitrary metadata cannot add collectors,
implement metrics or trigger service calls.

Keep sensitive material outside definitions. Settings, examples and task
inputs are visible to authorized readers. Opaque method data may be included
in a preview, snapshot or export. Never put credentials in these files.
Keep protected answers in the separate `--key` input. The controller rejects
common credential field names in logical definitions and accepts a
`credential_ref` only as a logical identifier. It cannot detect arbitrary
secrets in opaque payloads. Review data before submission.

[Catalog access](governance.md#roles-and-scopes) requires `catalog_write`
for registration and `catalog_read` for listing, inspection and resolution.
A preview leaves the registry and experiment records unchanged. The
controller writes a separate protected access decision for each check.

## Resolve configuration

The [request](../examples/catalog/preview.json) uses `resolve/1`. Set
`source` to a benchmark or directly to a workload revision. The latter
skips benchmark defaults and constraints. For a standalone, fully specified
`workload/2` file, use the [direct path](../README.md#run-an-example)
without a registry. It has no configuration layers or matrix.

1. Apply field defaults, benchmark defaults, profile settings and explicit
   overrides in order. Later values replace the entire field, including lists
   and objects. Each effective field records its origin. The frozen graph
   preserves the earlier values even when overridden.
2. Declare each field's `type` as `text`, `integer`, `decimal`, `boolean`, `list` or
   `object`. Exact decimals use strings such as `"0.7"`, `"-0.01"` and
   `"2"`. Write a leading zero below one. Omit positive signs, leading
   zeros, fractional trailing zeros, negative zero and exponents. Both
   numeric field types can declare units. Registration, preview and
   execution reject fractional JSON numbers and integers of magnitude
   2^53 or greater, including in nested values. Optional `options` restrict allowed values. For an integer
   with unit `ms`, supply a value such as `{"value":20,"unit":"ms"}`.
   Each field needs an effective value. Unknown fields, duplicate keys,
   incompatible units and missing choices fail preparation. The method
   validator checks the internal structure of its own payloads.
3. Use `axes` for varying overrides. An axis cannot repeat a field or
   overlap a fixed override. The last axis varies fastest. Apply both
   benchmark and profile constraints, then the explicit `exclude` rules
   matching all named coordinates. Keep every excluded row with its
   reasons and no repetitions. At least one valid combination must remain.
4. Inspect the resolved plan. The controller validates every included row
   with the installed validator. It creates no runs, dispatches no work,
   reserves nothing and persists no preview. Use up to eight axes, 64
   combinations, 64 exclusion rules and 64 repetitions. The request and
   expanded settings are bounded to 128 KiB and 512 KiB respectively.

The preview digest covers the normalized request, exact dependency closure,
effective rows, exclusions, planned repetitions, protected input digest,
installation target and matching reviews. It excludes file paths of installed
code, generated IDs, probe times and scheduling observations. A changed
input can invalidate a preview even when the effective settings look
identical. `run --expect` resolves again and refuses a different digest with
`plan_changed`. Incompatible inputs may instead fail an earlier validation.
Inspect a new preview before accepting a change.

## Interpret capability evidence

| Interface | What it establishes |
| --- | --- |
| `describe/1` | The installation's declared operations, input schemas, runner and specific capability claims. The target digest binds controller bytes, role hashes, contract, mechanism, method and checker grant. |
| `probe/1` | Whether local module preflight succeeded. The observation names the inventory revision and expires after 30 seconds. Capacity remains unknown. `probe --check FILE` checks identity and freshness only. It cannot authenticate a reading or grant authority. |
| `qualification/1` | An operator-reviewed evidence link for one target, resolved configuration and exact capability, including operation, scope and conditions. A matching link establishes only the stated coverage. |
| `qualification/2` | A reviewed [control](admission.md#review-additional-controls) for one configuration. Enforcement and observation are matched separately. |

A workload, benchmark or profile may carry `requires.operations` and
`requires.capabilities` arrays. Copy the corresponding shapes from
`describe`. All requirements apply together. A successful probe alone
leaves qualification `unverified`. Unsupported operations, versions and
mandatory claims without exact evidence fail before dispatch. For example,
a request for an inference cancellation guarantee while disconnected or
for confirmed session termination cannot be satisfied by a local reply
size bound.

For a reviewed local capability, the operator may add `reviews` to
`installation/2`. Each entry contains `file`, relative to the installation
or absolute, and a `review` object with the following fields.

- Set `schema` to `qualification/1`. Copy `target` and the full
  `capability` from the applicable description.
- Bind `configuration` to the exact row digest. A `capability_unverified`
  diagnostic includes this digest for a blocked configuration.
- Supply the issuer ID, a nonempty account of limitations and the SHA-256
  of the reviewed evidence as `issuer`, `limitations` and `evidence_sha`.

Only reference evidence that actually covers the claim. The controller checks
the file digest and scope and relies on the operator to assess evidence
quality and issuer identity. Changing the selected reviews prevents resumption.
Exports preserve matching review metadata without the local file paths or
underlying evidence. Offline integrity checks reconstruct the resolution
from frozen inputs. They cannot requalify a deployment or authenticate an
external issuer. All current runs report `deployment: unqualified`.

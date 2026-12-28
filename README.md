# Isobench

Isobench is an experimental platform for AI systems. Its Rust controller runs
bounded workloads, seals the submitted evidence, obtains an assessment in a
separate invocation and records whether a semantic checker agrees. An operator
can install a different workload without rebuilding the controller.

**M21.1 completes the M6–M21 foundation.** The accepted source is tagged
`milestone-21.1` and `milestone-21`. Its controller reports
`0.21.1-c6.1` and uses schema 2100. Review the
[qualified operating limits](docs/implementation.md#m21-release-scope)
and [migration steps](docs/history.md#upgrade-to-schema-2100) before
changing an installation.

**Use a [resident controller](docs/implementation.md#resident-controller) for repeated work.**
Start `isobench --home DIR serve` in the owner session. In a separate shell,
pass `--home DIR --connect` to stateful commands or set `ISOBENCH_HOME` and
`ISOBENCH_CONNECT=true`. The client can exit after command delivery. Use
the command ID to check acceptance. Stop an idle controller with
`isobench --home DIR shutdown`.

**[Attempt capture and protected publication](docs/preservation.md)** Governed
runs preserve a sealed submission and publish immutable objects followed by
a manifest. Inspect missing attempts before evaluation. Verify the full
protected export before authorizing attended retirement of a disposable guest.

**[Optimization and baselines](docs/optimization.md)** Compare candidates
from a bounded search space. Unrelated searches can use the same Tasks in
one database. Check permission to run a Task, permission to read or import
a Result and eligibility for independent confirmation separately. A Task
can support independent confirmation only when its previous Results
were unavailable to influence selection and did not determine whether
any candidate in the same search family advanced to confirmation.
A selector can know the Task itself.
See the [100-question example](docs/optimization.md#example-with-100-questions).

**[Analysis and comparison](docs/analysis.md)** Select an exact measurement
from each experiment. Review the full planned population, match effective
conditions and inspect paired effects or the fields that prevent comparison.
Trace a correction back to its affected results and findings.
[Replicate a local plan](docs/replication.md) with fresh execution identities.

**[Observations and metrics](docs/measurement.md)** Register a collector,
ingest a numbered stream and inspect its coverage. Compute and replay a
metric from the retained evidence. Qualify checked judgments separately
before using them as independently verified work.

**[Inference and hardware qualification](docs/load.md)** Schedule bounded
direct requests against a revisioned profile. Check first visible text,
full response time, available engine phase rates, shared memory samples,
reliability and quality for each exact configuration. Replay the evidence
and refuse unmeasured points.

**[Independent evaluation](docs/evaluation.md)** Inspect checked findings,
coverage gaps and result revisions. Commission a separately funded evaluation
of the same verified evidence without running the workload again.

**[Admission and accounting](docs/admission.md)** Set experiment, activity,
assignment and actor limits in the operator profile. Inspect capacity holds,
charges and unused allocations separately. Additional service units and
shared positions require reviewed evidence for the exact configuration.
For [concurrent work](docs/implementation.md#concurrent-execution), send
separate resume commands to the same resident controller. Each admitted
run has its own supervisor while it executes. A trajectory still makes
one service call at a time.
Use the [integrated qualification procedure](docs/qualification.md) to check
the deployment and investigate positions that remain held after completion.

**[Workspace teams](docs/organization.md)** Bind pending runs to members
and roles. Choose Cooperative, Authenticated or Isolated controls, configure
[guest and service capacity](docs/admission.md#configure-disposable-guest-capacity)
and route bounded messages and artifact handoffs through the controller.
Inspect `governance team ORG` for membership history, authority, waits and
guest holds. Verify the applied controls on the actual deployment.

**[Workspace sessions](docs/workspace.md)** Run Prime Agent inside the workload
environment under an assigned principal. Select a runtime image
independently of the workload. The supervisor governs inference and tool
calls. A separate broker collects the file after exit. Verify the sealed
bytes and retirement evidence outside the runtime.

**[Governed agent execution](docs/agents.md)** A registered
workload can alternate model and tool calls under one represented agent.
The controller activates a bounded assignment before the first turn.
The [supervisor](src/inference/supervisor/allocation.rs) reserves and
authorizes each call locally. The [portable harness](docs/agents.md#run-the-harness-in-a-guest)
can run inside an isolated guest. After an interruption,
[check a tool operation](docs/agents.md#reconcile-a-tool-operation) without
repeating it. The [SQL repair example](methods/repair/src/lib.rs) tests a candidate, uses
feedback and submits the last tested query for assessment. For [successive disposable guests](docs/agents.md#disposable-instances),
bind a fresh instance to each run under the same approved environment definition.
The existing [single-request workflow](docs/inference.md) remains available.
For direct sweeps and agent work, configure [adapter reuse and tracing](docs/inference.md#configure-the-path),
check [service mediation](docs/adapters.md) and select [action-specific readings](docs/measurement.md#use-a-sealed-supervisor-reading).

Inspect a running experiment through a confirmed SQLite snapshot. Use `show RUN` to see
the workload, evaluation and method evidence together. See the
[recovery instructions](docs/experiments.md#finish-an-interrupted-publication)
before resolving any interrupted write.

With [local governance](docs/governance.md), register actors,
assign roles, delegate scoped permissions and trace decisions to the
grants and policies behind them. The controller checks access again when
you retrieve a receipt. Revoking a grant can fence an active assignment.
The controller refuses policies that require a guaranteed live stop delay.
A prospective inference or tool decision cannot start a service call.

For a new deployment use a **fresh private home and checkpoint directory**.
For a previous installation, read the [schema 2100 upgrade procedure](docs/history.md#upgrade-to-schema-2100).
Keep the original binaries, stores, seals and decision records for earlier
installations.

**Offline methods remain available.** The classification and table methods
perform deterministic classification and replay supplied responses, including
Table/1 transformations. They make no model calls. Use the
[M8.1 checkpoint](https://github.com/Dojikami/Isobench/tree/milestone-8.1)
for 0.8.1 stores. For the earlier service adapters, studies,
ablations and original CLI, see the [M5 checkpoint](https://github.com/Dojikami/Isobench/tree/milestone-5).
Keep earlier evidence and its original interpretation using the
[historical readback guide](docs/history.md).

## Build

Use a recent stable Rust toolchain with Cargo and rustup. The controller is
native. Build the example modules separately for the import-free WebAssembly
target. The adapters, independent audits and integration tests use Python.
Use Python 3.11+ for the SQLite worker and agent tests.

```sh
rustup target add wasm32-unknown-unknown
cargo build --release --locked -p isobench
cargo build --release --locked --target wasm32-unknown-unknown -p method-classification -p method-table -p method-chat -p method-repair -p method-workspace
```

## Choose a workflow

- [Define a two-member team](docs/organization.md#define-the-team)
  and supervise two concurrent workspace assignments.
- [Grant access to one experiment](docs/governance.md#grant-access-to-one-experiment)
  and inspect the effects of revocation.
- [Start and inspect an experiment](docs/experiments.md#start-and-inspect)
  to track every included repetition, retries, evidence gaps and charges.
- [Preview a registered configuration](docs/catalog.md#preview-and-run-a-registered-workload)
  to inspect field origins, excluded combinations, capabilities and repetitions.
- Use the direct example below for a complete workload with no catalog.

## Run an example

From the checkout, use a private scratch directory outside the repository.
These commands use a POSIX shell. Replace `RUN` and `SEAL` with the reported
`run` and `record_sha` values. On Windows, use the release executable with
the `.exe` suffix and write the binding as UTF-8 without a byte order mark.

```sh
private=$(mktemp -d)
app=target/release/isobench
profile="$private/labels.json"
home="$private/state"
"$app" bind classification.1 target/wasm32-unknown-unknown/release/method_classification.wasm --checker-key > "$profile"
"$app" --profile "$profile" plan examples/labels/plan.json --key examples/labels/key.json
"$app" --home "$home" --profile "$profile" run examples/labels/plan.json --key examples/labels/key.json
"$app" --home "$home" --profile "$profile" report RUN
"$app" --home "$home" export RUN "$private/export" --include-protected
"$app" check "$private/export" --expect SEAL
"$app" --profile "$profile" check "$private/export" --expect SEAL
python -I -B tools/audit_method.py "$private/export" --expect SEAL
```

The [label definition](examples/labels/plan.json) uses nearest-example
prediction. To replay the [table example](examples/tables/plan.json), bind
`table.1` to `method_table.wasm` and use both files under `examples/tables`.
Give each export a fresh destination beside the controller home. For governed
experiments keep the entire export directory and its read-only permissions.

**Protect the profile, home and export.** Bind only independently reviewed
modules. The generated profile grants all roles to the same module in separate
instances. Edit bindings to select a different implementation for a role.
The example checkers need the protected answer input, hence the explicit
`--checker-key` grant. Any data placed in the plan is visible to execution.
Keep answers in the separate key file. Never put credentials in either file.
An export includes protected inputs. Keep its expected digest separately.

## Inspect and recover

| Operation | Behavior |
| --- | --- |
| `plan FILE --key KEY` | Inspect the definition and role bindings. Pass the fingerprint to `run --expect` to detect drift. |
| `run FILE --key KEY` | Supply a unique 32-character lowercase hex `--command-id` for safe replay. Reusing it with changed arguments, including steps, fails. Use `--steps 0`, `1` or `2` to pause before work, after sealing or after assessment. |
| `list` and `show RUN` | Locate runs and outstanding operations, then verify the recorded history. |
| `resume RUN` and `cancel RUN` | Resume with the original build and bindings or cancel pending work. Only one writer operates at a time. A missing result after dispatch becomes an interrupted operation. |
| `report RUN` | Obtain an optional method view. A reader failure leaves authoritative results intact. |
| `check DIRECTORY --expect SEAL` | Check integrity without loading code. Add a locally trusted `--profile` to recheck an assessment. Code from the export is never executed. |
| [`portable`](docs/recovery.md#exchange-a-result) | Export an authorized revision or stage summary. Check a release offline and admit it under a fresh, data-only namespace. |
| [`recovery`](docs/recovery.md#protect-an-installation) | Back up and rehearse a quiescent installation. Repair missing data under the surviving original owner after an explicit review. |

Pass `--home` or set `ISOBENCH_HOME` for stateful commands. Execution, planning,
resumption and method reports need `--profile`. Inspect the returned JSON even
when the command succeeds. A persisted failure is a valid record.
`stage: agreed` records semantic agreement. Neither a separate process nor a
different binary establishes implementation independence. The Python audit
produces a separate receipt for independent replay of the reference
calculations. A task can still fail or be inconclusive. The recorded conclusion, current
`semantic_recheck`, byte integrity and deployment qualification are separate.

For an experiment, use `experiment resume EXP` and `experiment cancel EXP`.
The standalone commands cannot advance experiment work. Inspect
`experiment obligations EXP` before recording findings. Use `integrity`
to check the installation and see the [recovery limits](docs/experiments.md#verify-the-installation).

## Development

Read the [method contract](docs/methods.md), [architecture and limits](docs/implementation.md)
and [contribution guide](CONTRIBUTING.md). After building the release artifacts above, run

```sh
cargo fmt --all --check
cargo fmt --manifest-path tests/fixture/Cargo.toml --check
cargo fmt --manifest-path tests/reducer/Cargo.toml --check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo fetch --locked --manifest-path tests/fixture/Cargo.toml --target wasm32-unknown-unknown
cargo fetch --locked --manifest-path tests/reducer/Cargo.toml --target wasm32-unknown-unknown
python -I -B -m unittest discover -s tests -v
```

The suite compiles a standalone fixture against the shared messages and checks
the frozen release binary, storage, permission boundaries, malformed replies,
interruption and offline verification. Catalog tests cover atomic registration,
read-only resolution, drift, scoped reviews and incompatible operations.
Governance tests cover delegation, replay, access restrictions, revocation
and the distinction between call review and dispatch. Team tests cover
overlapping synthetic guests, independent restrictions, resource holds,
handoffs, unavailable peers and circular waits. The method suite
opens a test listener on loopback
to detect unexpected access. The inference tests use a counting loopback
fixture. No provider or VM is needed. To include the synthetic upgrade,
ownership and recovery rehearsals, set each variable below to the matching
trusted offline executable. See [historical versions](docs/history.md).

| Environment variables | Controller versions in the same order |
| --- | --- |
| `ISOBENCH_RC21`, `ISOBENCH_M10` | runtime-consolidation-2.1, milestone-10 |
| `ISOBENCH_VT3`, `ISOBENCH_VT31`, `ISOBENCH_M12`, `ISOBENCH_M131` | 0.11.1, 0.11.2, 0.12.0, 0.13.1 |
| `ISOBENCH_M14`, `ISOBENCH_VT4`, `ISOBENCH_M15` | 0.14.0, 0.14.1, 0.15.0 |
| `ISOBENCH_M16`, `ISOBENCH_M161`, `ISOBENCH_M162`, `ISOBENCH_M163`, `ISOBENCH_M164` | 0.16.0, 0.16.1, 0.16.2, 0.16.3, 0.16.4 |
| `ISOBENCH_M17` | 0.17.0 for partial indexes, original analysis replay and mixed-version recovery |
| `ISOBENCH_M171` | 0.17.1 for the accepted evaluation scope, impact and measurement replay |
| `ISOBENCH_M18` | 0.18.0 for historical inference ranges and dispatch accounting |
| `ISOBENCH_M192`, `ISOBENCH_M20RC1`, `ISOBENCH_M201` | 0.19.3, 0.20.0, 0.20.1 for preserved authority, charges, exchanges and retirement gates |
| `ISOBENCH_M21`, `ISOBENCH_C12` | `milestone-21-rc.1` and `milestone-21.1-c1-c2-rc.1` for search history before disclosure tracking and per-arm allocation respectively |
| `ISOBENCH_PRE_EI01` | Controller from `ca882c7c989b87389b315666bc39d1589cf0c544dc2e091e80c606fabc920598` for a historical confirmation under `material.view/1` |

Build `isobench-supervision` for the same Wasm target and install Node to include the portable harness checks.

Licensed under [Apache 2.0](LICENSE).

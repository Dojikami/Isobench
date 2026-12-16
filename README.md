# Isobench

Isobench is an experimental platform for AI systems. Its Rust controller runs
bounded workloads, seals the submitted evidence, obtains an assessment in a
separate invocation and records whether a semantic checker agrees. An operator
can install a different workload without rebuilding the controller.

**0.7 adds the [definition registry and configuration planner](docs/catalog.md).**
Register versioned definitions, inspect dependencies, preview a matrix and
run a selected combination. The registry stores logical contracts. The
installation binds code to a supported execution mechanism.

**Execution remains offline.** The reference methods
perform deterministic classification and replay supplied responses, including
Table/1 transformations. They make no model calls. Use a **new private
controller directory**. Use the [M6 checkpoint](https://github.com/Dojikami/Isobench/tree/milestone-6)
for the previous store and agreement records. For live adapters, automated
matrix execution, studies, ablations and the original CLI, see the [M5 checkpoint](https://github.com/Dojikami/Isobench/tree/milestone-5).
Keep earlier evidence and its original interpretation using the
[historical readback guide](docs/history.md).

## Build

Use a recent stable Rust toolchain with Cargo and rustup. The controller is
native. Build the example modules separately for the import-free WebAssembly
target. Python 3.10+ is optional for independent audits and integration tests.

```sh
rustup target add wasm32-unknown-unknown
cargo build --release --locked -p isobench
cargo build --release --locked --target wasm32-unknown-unknown -p method-classification -p method-table
```

## Choose a workflow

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
Give each export a fresh destination.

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
| `run FILE --key KEY` | Supply a unique 32-character lowercase hex `--command-id` for safe replay. Reusing it with different inputs fails. Use `--steps 0`, `1` or `2` to pause before work, after sealing or after assessment. |
| `list` and `show RUN` | Locate runs and outstanding operations, then verify the recorded history. |
| `resume RUN` and `cancel RUN` | Resume with the original build and bindings or cancel pending work. Only one writer operates at a time. A missing result after dispatch becomes an interrupted operation. |
| `report RUN` | Obtain an optional method view. A reader failure leaves authoritative results intact. |
| `check DIRECTORY --expect SEAL` | Check integrity without loading code. Add a locally trusted `--profile` to recheck an assessment. Code from the export is never executed. |

Pass `--home` or set `ISOBENCH_HOME` for stateful commands. Execution, planning,
resumption and method reports need `--profile`. Inspect the returned JSON even
when the command succeeds. A persisted failure is a valid record.
`stage: agreed` records semantic agreement. Neither a separate process nor a
different binary establishes implementation independence. The Python audit
produces a separate receipt for independent replay of the reference
calculations. A task can still fail or be inconclusive. The recorded conclusion, current
`semantic_recheck`, byte integrity and deployment qualification are separate.

## Development

Read the [method contract](docs/methods.md), [architecture and limits](docs/implementation.md)
and [contribution guide](CONTRIBUTING.md). After building the release artifacts above, run

```sh
cargo fmt --all --check
cargo fmt --manifest-path tests/fixture/Cargo.toml --check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo fetch --locked --manifest-path tests/fixture/Cargo.toml --target wasm32-unknown-unknown
python -I -B -m unittest discover -s tests -v
```

The suite compiles a standalone fixture against the shared messages and checks
the frozen release binary, storage, permission boundaries, malformed replies,
interruption and offline verification. Catalog tests cover atomic registration,
read-only resolution, drift, scoped reviews and incompatible operations. It opens a test listener on loopback
to detect unexpected access. No provider or VM is needed.

Licensed under [Apache 2.0](LICENSE).

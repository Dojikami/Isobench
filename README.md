# Isobench

Isobench runs bounded AI experiments from a terminal. A researcher can freeze a classification problem, try several configurations, score each submission independently and reproduce the experiment from its saved inputs. The first release targets one trusted operator on one machine.

## Try a complete experiment

Install stable Rust with Cargo and a C toolchain for the bundled SQLite build. From the checkout, run the following commands. The reference workload needs no model service, Python installation or network connection once the build dependencies are present.

```sh
cargo build --release --locked
cargo run --release --locked -- plan examples/routing.json
cargo run --release --locked -- run examples/routing.json
```

The CLI writes JSON to stdout and progress to stderr. Copy the returned `experiment_id` into the commands below in place of `ID`. Use the executable in `target/release` or the same Cargo prefix as above.

```sh
isobench show ID
isobench verify ID
isobench qualify ID
isobench select ID
isobench reproduce ID
isobench compare ID NEW_ID
```

The [routing example](examples/routing.json) tests whether choosing the closest training message improves on always returning the most frequent label. It runs both methods twice. Each repetition contains three search tickets and three separate validation tickets. The nearest-example method should score six out of six validation decisions across both repetitions. The majority baseline should score two. Repeating a deterministic classifier checks the workflow and does not create additional independent test cases.

The workload sees examples and unlabeled tickets. A second process receives the predictions and expected labels after the controller seals the submission. The controller checks the target digest, case coverage and every verdict. **Successful execution, correct predictions and verified evidence are separate results.** A verified record can document a failed attempt. Check `complete_coverage` and the activity states before using a result.

## Keep and repeat a record

By default, the controller writes to `~/.isobench`. Use `--home PATH` or `ISOBENCH_HOME` for another private directory on local storage. Keep this directory outside the source tree and restrict it to the operator. Save the exact executable and any adapter dependencies used for an experiment. A rebuilt binary can have a different fingerprint.

* `plan FILE` validates the matrix without creating state. Supply `--expect PLAN_SHA --expect-backend BACKEND` to `run FILE` to pin the preview.
* `run FILE --steps 1` pauses after one assignment. `resume ID` continues it. `cancel ID` cancels remaining work between assignments.
* `list` finds an experiment after a lost terminal session. A client can provide a unique 32-character lowercase hexadecimal `--command-id`. Repeating that command returns the existing experiment. Changed inputs under the same ID are rejected.
* `reproduce ID` creates a linked experiment with fresh identifiers. It reads the frozen plan and checks the backend fingerprint. The original file can be gone.
* `export ID NEW_DIRECTORY` writes a private record and returns an `export_sha`. Keep this digest separately. `check DIRECTORY --expect EXPORT_SHA` verifies the files and recomputes assessments without the database or model.

For a second implementation of the scoring check, run `python -I -B tools/audit_export.py DIRECTORY --expect EXPORT_SHA`. This optional standard-library auditor requires a complete run matrix. It reconstructs the final prediction for each task, checks that the scoring inputs match, and computes the totals independently of the Rust executable.

**Exports include prompts, answer keys and model output.** No command uploads results. Review every file before sharing it. A digest checks integrity against a trusted reference. It cannot establish who created a record.

## Run a model

The optional [loopback adapter](adapters/loopback.py) supports single-turn classification and a two-turn review over a local chat-completion service. See the [adapter guide](docs/adapters.md) for configuration, protocol and limits. The built-in reference workers run trusted code only. They share the operator's OS account. Use a separately qualified isolation adapter for any untrusted workload.

## Development

```sh
cargo fmt --all --check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --locked
python -I -B tests/test_loopback.py -v
```

The optional Python suite starts a scripted HTTP service on loopback and tests interruption and timeout behavior. See [implementation and qualification](docs/implementation.md) for the design decisions and remaining work.

Licensed under [Apache 2.0](LICENSE).

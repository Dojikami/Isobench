# Isobench

Isobench runs bounded AI experiments from a terminal. Compare one-shot and interactive programming agents, measure how a team of readers handles a classification task or test an improvement on fresh cases. Each submission has a separate evaluation and a portable evidence record. One trusted operator controls a local installation.

**Upgrading?** Finish outstanding work with its original executable and back up the controller directory. The first write [upgrades older databases](docs/studies.md#reuse-migration-and-trust) to schema 3. Milestones 4 and 5 use the same SQLite schema. A milestone 4 binary cannot interpret program records. Keep separate installations and the original executable and profile for each frozen backend.

## Compare programming agents

The [program example](examples/program.json) asks a model to rank stores by revenue and find inventory shortages. One configuration must submit a transformation immediately. The other can preview a table, test a draft, read the result and revise its work. An independent evaluator runs every draft on the sample and hidden inputs. Only the final submission can earn credit.

Follow the [program guide](docs/programs.md) to run a model, inspect repairs and failures, generate a private comparison report and apply a sealed submission to new rows offline. The small table language accepts integer data and fixed operations. It has no general code execution. To try the full workflow with a scripted service, run `cargo build --locked` and `python -I -B tests/test_programs.py -v` with Python 3.10 or newer.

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

## Test an improvement on fresh cases

The [study example](examples/study.json) uses the same training and search tickets as the routing example and reserves three new tickets for confirmation. Run it once in the same controller directory. The first command previews the design. The second schedules the search and pauses after saving a choice.

```sh
isobench study plan examples/study.json
isobench study run examples/study.json --search-only
isobench study show STUDY_ID
isobench study resume STUDY_ID
isobench study verify STUDY_ID
```

Replace `STUDY_ID` with the returned `study_id`. The example should select `candidate`, then confirm it with two task wins and one tie. Each ticket contributes one paired result across both repetitions. If no challenger improves on the baseline in search, the study finishes without sending any validation tickets.

See the [study guide](docs/studies.md) for accuracy, call and token objectives, case reuse rules and independent verification.

## Keep and repeat a record

By default, the controller writes to `~/.isobench`. Use `--home PATH` or `ISOBENCH_HOME` for another private directory on local storage. Keep this directory outside the source tree and restrict it to the operator. Save the exact executable and any adapter dependencies used for an experiment. A rebuilt binary can have a different fingerprint.

* `plan FILE` validates the matrix without creating state. Supply `--expect PLAN_SHA --expect-backend BACKEND` to `run FILE` to pin the preview.
* `run FILE --steps 1` pauses after one assignment. `resume ID` continues it. `cancel ID` cancels remaining work between assignments.
* `list` finds an experiment after a lost terminal session. A client can provide a unique 32-character lowercase hexadecimal `--command-id`. Repeating that command returns the existing experiment. Changed inputs under the same ID are rejected.
* `reproduce ID` creates a linked experiment with fresh identifiers. It reads the frozen plan and checks the backend fingerprint. The original file can be gone.
* `export ID NEW_DIRECTORY` writes a private record and returns an `export_sha`. Keep this digest separately. `check DIRECTORY --expect EXPORT_SHA` verifies the files and recomputes assessments without the database or model.

For a second implementation of the scoring check, run `python -I -B tools/audit_export.py DIRECTORY --expect EXPORT_SHA`. This optional standard-library auditor requires a complete run matrix. It reconstructs the task outputs, checks the scoring inputs and computes totals independently of the Rust executable. For programs it also rebuilds tool feedback and executes every draft with a separate interpreter.

**Exports include prompts, answer keys and model output.** No command uploads results. Review every file before sharing it. A digest checks integrity against a trusted reference. It cannot establish who created a record.

## Run a model

The optional [loopback adapter](adapters/loopback.py) supports direct classification, self-review and cooperative panels over a local chat-completion service. See the [adapter guide](docs/adapters.md) for configuration, protocol and limits. The built-in reference workers run trusted code only. They share the operator's OS account. Use a separately qualified isolation adapter for any untrusted workload.

## Measure the value of a third opinion

The [panel example](examples/panel.json) gives two readers the same ticket in separate conversations. One policy always asks a third role to decide. The other consults it only when the readers lack a valid agreement. The study checks whether skipping those calls saves work without losing correct answers on fresh tickets.

Follow the [panel guide](docs/panels.md) to configure the roles and inspect disagreements, corrections, regressions and per-role usage. All roles share one model and one workload identity. The independent evaluator scores the final answers separately.

## Compare the panel with its readers

The [ablation example](examples/ablation.json) runs each reader independently using the same prompt it received inside the panel. Three repetitions rotate the order of all three configurations. Isobench reports both paired comparisons and identifies which eligible configurations offer a trade-off between accuracy and call count.

Use the [ablation guide](docs/ablations.md) to run the experiment and generate a private Markdown report from a verified export. The report separates corrections made by the panel from differences between independent calls with identical prompts.

## Development

```sh
cargo fmt --all --check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --locked
python -I -B -m unittest discover -s tests -v
```

The optional Python suite requires Python 3.10 or newer. It starts a scripted HTTP service on loopback and tests interruption, timeout behavior and independent verification. See [implementation and qualification](docs/implementation.md) for design decisions and remaining work.

## Reproducible checkpoints

* [Milestone 1](https://github.com/Dojikami/Isobench/tree/milestone-1) preserves the experiment lifecycle, independent evaluation, comparison, export and reproduction.
* [Milestone 2](https://github.com/Dojikami/Isobench/tree/milestone-2) adds prospective optimization studies, held-out confirmation and paired analysis.
* [Milestone 3](https://github.com/Dojikami/Isobench/tree/milestone-3) adds cooperative panels, conditional arbitration and verification of role contexts.
* [Milestone 4](https://github.com/Dojikami/Isobench/tree/milestone-4) adds matched standalone controls, rotating run order and offline ablation reports.
* [Milestone 5](https://github.com/Dojikami/Isobench/tree/milestone-5) adds interactive program synthesis, independent hidden tests, draft diagnostics and offline execution of submitted transformations.

Build a tagged checkout with `cargo build --release --locked`. Use a separate controller directory for each version. See [contributing](CONTRIBUTING.md) for release checks.

Licensed under [Apache 2.0](LICENSE).

# Contributing to Isobench

Keep each implementation checkpoint coherent. Commit the behavior, regression tests and example changes together where practical. Update the relevant guides when commands, evidence formats, migration behavior or limitations change.

## Verify a checkpoint

Run the [development checks](README.md#development) and build both reference modules and the release controller. Run the direct example, the registered matrix example and the [experiment lifecycle](docs/experiments.md) with a fresh private home. Export the selected results and check them with the CLI and independent reference auditor. Keep checker agreement, independent replay and deployment qualification separate. Verify historical seals with their original offline readers. Use copies for migration and recovery checks. Keep integration evidence private.

## Verify changes proportionately

Keep ordinary regression and integration assertions with the tests. A focused deployment check should record the affected boundary, configuration, result and limitation. Before a substantial live campaign, specify the engineering decision, controls, required evidence, cost and time limits, cleanup and stopping conditions. Only claim operational enforcement for the combination actually checked. No milestone requires an experiment for its own sake.

## Publish a milestone

1. Review every commit since the previous tag, including paths, author metadata, examples, documentation, generated files and dependency changes. Use a public author identity.
2. Keep credentials, local paths, private deployments, host details, workloads, experimental evidence and unpublished research out of the entire published history. Use synthetic examples and test fixtures. Inspect staged changes and run a secret scan before publishing.
3. Check that the documentation describes implemented behavior, current limits and migration requirements. Record significant decisions in the implementation guide.
4. Once verification passes, create an annotated milestone tag on the reviewed commit. Push the branch and that specific tag together, then check the remote commit and peeled tag. Preserve published tags and history. Publish corrections as new commits and checkpoints.

Keep the lockfile under version control. A tag preserves the source and dependency resolution. Reproducing a particular execution can also require the original binary, toolchain, adapter and environment, which the operator should archive separately.

# Contributing to Isobench

Keep each implementation checkpoint coherent. Commit the behavior, regression tests and example changes together where practical. Update the relevant guides when commands, evidence formats, migration behavior or limitations change.

## Verify a checkpoint

Run the [development checks](README.md#development) and build the release executable with `cargo build --release --locked`. Exercise the documented example in a private controller directory. Verify the export with the CLI and the appropriate independent auditor. Check earlier sealed exports after protocol changes. Test database upgrades against a consistent copy of inactive history. For changes to execution boundaries, qualify the affected deployment separately and keep its records outside the repository.

## Publish a milestone

1. Review every commit since the previous tag, including paths, author metadata, examples, documentation, generated files and dependency changes. Use a public author identity.
2. Keep credentials, local paths, private deployments, host details, workloads, experimental evidence and unpublished research out of the entire published history. Use synthetic examples and test fixtures. Inspect staged changes and run a secret scan before publishing.
3. Check that the documentation describes implemented behavior, current limits and migration requirements. Record significant decisions in the implementation guide.
4. Once verification passes, create an annotated milestone tag on the reviewed commit. Push the branch and that specific tag together, then check the remote commit and peeled tag. Preserve published tags and history. Publish corrections as new commits and checkpoints.

Keep the lockfile under version control. A tag preserves the source and dependency resolution. Reproducing a particular execution can also require the original binary, toolchain, adapter and environment, which the operator should archive separately.

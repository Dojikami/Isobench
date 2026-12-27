# Contributing to Isobench

Keep each implementation checkpoint coherent. Commit the behavior, regression tests and example changes together where practical. Update the relevant guides when commands, evidence formats, migration behavior or limitations change.

## Start an assignment

Agree on scope and acceptance criteria with the Project Owner before implementation. Start from `main` and use `develop/<issue-number>-<work-item>`, for example `develop/42-runtime-configuration`. See [AGENTS.md](AGENTS.md) for agent responsibilities and access limits.

An Issue is required unless the owner explicitly authorizes a trivial correction, such as a typo, broken link or formatting fix, with no functional, security or governance impact. For that exception, use `develop/<work-item>` and describe the approved correction in the draft PR.

## Verify a checkpoint

Run the [development checks](README.md#development) and build both reference modules and the release controller. Run the direct example, the registered matrix example and the [experiment lifecycle](docs/experiments.md) with a fresh private home. Export the selected results and check them with the CLI and independent reference auditor. Keep checker agreement, independent replay and deployment qualification separate. Verify historical seals with their original offline readers. Use copies for migration and recovery checks. Keep integration evidence private.

## Verify changes proportionately

Keep ordinary regression and integration assertions with the tests. A focused deployment check should record the affected boundary, configuration, result and limitation. Before a substantial live campaign, specify the engineering decision, controls, required evidence, cost and time limits, cleanup and stopping conditions. Only claim operational enforcement for the combination actually checked. No milestone requires an experiment for its own sake.

## Submit a draft pull request

1. Before the first public push and each update, review every outgoing commit and its metadata for unintended disclosure. Run a secret scan. Keep private evidence out of commits, PRs and logs.
2. Open a draft PR against `main`. Include `Resolves #<number>` in the PR description, even for PRs created by a script. Replace `<number>` with the Issue number. For an owner-approved trivial correction without an Issue, remove that line and describe the approved correction.
3. Record the full candidate SHA, checks, gaps and known limitations. For tracked work, the owner or an authorized operator verifies the link in the Project's **Linked pull requests** column.
4. Pause for review. Link the review findings and any required independent assessment to the exact candidate. Address findings with new commits on the same branch. Update the SHA and evidence after each change and renew affected reviews after material changes.

## Accept and merge

Resolve review conversations and document how material findings were addressed. The Project Owner records the decision and full candidate SHA once, in a PR comment or a GitHub approval review. Prefer an approval review for App-authored PRs and a comment for owner-authored PRs.

To approve, use `Approved <full-candidate-SHA>` and state any conditions explicitly. Keep the milestone open until they are resolved. Passing checks or editing the PR description cannot grant acceptance.

Only the owner merges an accepted candidate. If the PR head changes, obtain a decision on the new SHA before merging. Record the integrated SHA and compare its tree with the reviewed tree. Review any differences and repeat affected checks before treating the integrated result as accepted.

Merging a linked PR leaves the Issue open. After verifying the merge and resolving all required conditions, the Project Owner moves the Issue to `Done` in the Project. This closes the Issue automatically.

## Handle emergencies

Only the Project Owner may waive checks for an active security incident, a data integrity risk or a critical operational failure. Record the reason, affected SHA and skipped checks, keeping sensitive details private. Complete outstanding verification once the situation is stable. Published tags remain immutable.

If the implementation App signing key may be compromised, stop submissions and notify the owner privately. The owner suspends the installation, generates a replacement key, deletes the compromised key and reviews repository activity for unauthorized changes. Resume only after the owner confirms containment and validates the replacement credentials.

## Publish a milestone

1. Review every commit since the previous tag, including paths, author metadata, examples, documentation, generated files and dependency changes. Use a public author identity.
2. Keep credentials, local paths, private deployments, host details, workloads, experimental evidence and unpublished research out of the entire published history. Use synthetic examples and test fixtures. Inspect staged changes and run a secret scan before publishing.
3. Check that the documentation describes implemented behavior, current limits and migration requirements. Record significant decisions in the implementation guide.
4. The owner creates the annotated milestone tag on the exact accepted commit and verifies the remote tag and its peeled commit. Preserve published tags and history. Publish corrections as new commits and checkpoints.
5. The implementation agent prepares draft release notes for the owner to review. Include the verified tag and full accepted commit SHA, controller and schema versions, changes, qualified scope, known limitations, migration steps and a public-safe summary of the evidence. Pin documentation links to the relevant commits. Identify any later documentation revision separately from the source commit. For each proposed binary, list the platform, filename and SHA-256 computed from the exact file.
6. The project owner reviews and publishes the release under separate authorization. Engineering acceptance alone does not authorize publication. Repeat any required exact-commit qualification before release. Operational cutover remains a separate decision.

Keep the lockfile under version control. A tag preserves the source and dependency resolution. Reproducing a particular execution can also require the original binary, toolchain, adapter and environment, which the operator should archive separately.

# Replicate a local experiment

Use `experiment replicate` to start a **new experiment** under the exact
frozen plan of an experiment in this installation. A [retry](experiments.md)
adds another execution to an existing planned repetition. A
[reassessment](evaluation.md) evaluates the existing submission again.

## Check the source and destination

Choose the source experiment and verify its `preview_sha` against the
original plan or start receipt. Review the purpose and the grants that
will apply to the new experiment, including installation-wide grants.
Replication copies the plan **including protected reference inputs** to
a separate authorization scope. Require `start` on the installation and
both `read` and `export` on the source. Registered plans also require
`catalog_read`. See [grant scopes](governance.md).

Use the same executable and approved installation profile. Supply funding
references for the new workload and evaluation, and keep the command ID
for redelivery. Replace the identifiers below with the selected values.

```sh
isobench --home HOME experiment show SOURCE
isobench --home HOME --profile PROFILE experiment replicate SOURCE \
  --expect PREVIEW_SHA --work-funding repeat-work \
  --evaluation-funding repeat-check --command-id COMMAND_ID
isobench --home HOME experiment lineage CHILD
isobench --home HOME --profile PROFILE experiment resume CHILD
```

The first write resolves the original request again, validates the installed
bindings, checks current approvals and requires the same preview digest and
frozen definition. A change to controller, configuration, reviews, inputs or
method can prevent replication. Use an ordinary new plan for intentional
variation. Keep older plans and their original interpretations intact.

## Inspect the new experiment

Use `references.experiment` in the receipt as `CHILD`. The command has
framed schema `experiment.replicate/1` with `source`, `expect`,
`work_funding` and `evaluation_funding`. Resubmitting the same command ID
and body returns the original child references subject to current read
access to the child. A new command ID requests a new experiment.

Each included combination and repetition gets a new planned ID, execution,
workload activity and evaluation. The `lineage/1` view maps the original
run IDs and planned IDs by those coordinates. It requires current read
access to both experiments. Follow one source link at a time for a chain
of replications. Inspect either experiment separately for its retries.

Replication dispatches no workload. Resume uses the ordinary permission,
admission and accounting checks. Bind a [fresh disposable instance](agents.md)
if required. Existing grants scoped to the source, charges, reservations,
holds, observations, assessment results and qualifications do not transfer.
Set up [measurement](measurement.md) in the new scope before dispatch.
Matching plans alone establish neither equivalent observed conditions
nor identical outcomes. A [portable import](recovery.md) remains data only
and cannot act as a local source plan.

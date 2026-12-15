# Execution adapters

## Run a local chat experiment

Use a trusted local service exposing a non-streaming `POST /v1/chat/completions` endpoint on IPv4 loopback. The service must accept a model identifier, text messages, temperature zero and a maximum generated token count. Choose a model that reports the same identifier in the response. Ensure that the service itself keeps prompts local, enforces its own resource limits, and cannot execute tools.

Make a private copy of [review.json](../examples/review.json) and set both model values to your served model. Put a profile like this in a private file. Replace the executable, script and journal paths with absolute paths, change the port and model, and describe your actual runtime and hardware. Use escaped backslashes or forward slashes on Windows.

```json
{
  "schema": "adapter/1",
  "program": "/usr/bin/python3",
  "args": [
    "-I", "-B", "/path/to/Isobench/adapters/loopback.py",
    "8000", "example-model", "runtime-revision", "device-description",
    "/private/location/adapter-journal"
  ],
  "dependencies": ["/path/to/Isobench/adapters/loopback.py"]
}
```

```sh
isobench --adapter PROFILE plan PLAN
isobench --adapter PROFILE run PLAN --expect PLAN_SHA --expect-backend BACKEND
isobench show ID
isobench select ID
isobench --adapter PROFILE reproduce ID
```

Use the same profile for `resume`. The profile is an explicit grant to run trusted native software with the operator's privileges. Never accept a profile from a workload. List every behavior-changing script and configuration in `dependencies`. The fingerprint covers the controller binary, executable, serialized profile and declared file contents. It cannot independently verify server weights, hardware, environment variables or unlisted dependencies. Keep secrets out of arguments, plans, model identifiers and traces.

In the single-turn arm, each task starts a new conversation. In the review arm the same model sees its draft and a fixed request to check it. The final turn supplies the prediction. Both calls count toward usage and latency. The adapter trims surrounding whitespace before recording output. The scorer performs exact string equality with no normalization. The adapter declines tool calls, uses a fixed loopback destination, avoids redirects and timestamps each request through receipt of its response body. It retains request bodies, response digests and per-call observations in its private journal. Reported token counts come from the service. Runtime and device descriptions come from the operator.

For a three-role comparison, use the [cooperative panel guide](panels.md). A panel requires an adapter that implements the two arbitration policies and reports a digest for each role's message array. Older adapters may only support chat and review. Qualify support with a scripted service before sending a new method to a provider.

For [matched ablations](ablations.md), implement the generated `reader` method as one `predict` call per input. Build the two messages using the [panel protocol](panels.md#verify-the-message-protocol), including the same compact example encoding. Use the control's own `instruction` and the original task text. Return the required `messages_sha` on each call. The adapter must make a new call for each standalone input. Reusing the panel's recorded proposals would invalidate the comparison.

## Protocol for a new deployment

The [contracts crate](../contracts/src/lib.rs) defines the closed JSON shapes. No shell interprets a command from the plan. The supervisor launches the profile with its configured arguments followed by either `execute` or `recover`. One UTF-8 JSON request is provided on stdin, terminated by EOF. Return one JSON receipt on stdout with exit code zero. Documents are limited to 1 MiB. Unknown fields, unsupported schemas, missing or out-of-order cases and inconsistent verdicts prevent settlement.

| Record | Required meaning |
| --- | --- |
| `request/1` | Bind the operation and run IDs, timeout and one job to an authenticated local invocation. |
| `job.kind = work` | Supply only the variant, examples and ordered input records. Never give the candidate the plan, answers, evaluation scripts, controller paths or credentials. |
| `receipt/1` | Echo the exact operation and run. Return a submission, report, grades or confirmed failure. The stage determines which outcomes are allowed. |
| `submission` | Identify the instance, actual model, runtime and hardware. Group calls by task in input order. Record `predict`, followed by `review` for self-review or `peer` and any required `arbitrate` call for a panel. Each panel call must include `messages_sha` as defined in the [message protocol](panels.md#verify-the-message-protocol). |
| `job.kind = evaluate` | Run a fresh evaluator over the ordered checks. The target is the SHA-256 of the sealed workload receipt. Treat model text as data. |
| `report` | Echo the target, identify a separate instance, and provide a Boolean verdict for every task in order. |
| `job.kind = build` | Run the [program harness](programs.md) over the supplied variant, system message and ordered briefs. Return a submission with one group of `build` calls per problem. |
| `job.kind = grade` | Use a different instance. Execute every candidate on every fixture of its own challenge, starting with the sample. |
| `grades` | Bind the submission target and evaluator identity. Supply per-problem trial matrices and final verdicts. |
| `failed` | Confirm the operation is reconciled and supply a typed reason. Preserve any partial evidence in the adapter journal. |

## Program protocol

The [typed contracts](../contracts/src/program.rs) and [loopback implementation](../adapters/programs.py) define the wire format. Start with the supplied system message and a user message containing compact JSON in field order `id, text, columns, sample`. Within the sample use `rows, expected`. Use UTF-8, no optional whitespace and no ASCII escaping of non-ASCII text. Program message objects serialize in `content, role` order. Hash the compact message array with SHA-256 before each call and return its lowercase hex digest in `messages_sha`. Record the trimmed response and append it as the next assistant message.

When another call is allowed, append a user message with compact JSON such as `[["test",false,[[2,4]]],3]`. A preview returns `["preview",rows]`. A test returns `["test",matched,rows]`. Diagnostics use `["invalid"]` or `["overflow"]`. Always include turns remaining as the second element of the outer array. Reset history at each new problem. Do not use provider tool APIs.

The controller replays the handoff before issuing a grade assignment. Each challenge carries the input width, ordered fixtures, candidate texts and a submission flag. Non-normal finishes become empty candidate strings. A trial row covers one candidate in fixture order. Each cell records the lowercase SHA-256 of the compact JSON output table or the diagnostic string. Only a submitted final candidate matching all expected tables passes. The controller re-executes every cell and rejects any discrepancy, including on discarded drafts.

## Failure and recovery

Journal the operation ID and request identity before external effects. Acquire exclusive ownership, check capacity and enforce the deployment's policy before launch. For disposable environments, check ownership by durable identity, verify exported bytes against the source and confirm retirement before reporting completion. Preserve the original environment if its only copy of required evidence cannot be recovered.

A nonzero adapter exit, timeout or malformed receipt can leave the outcome unknown. The controller retains its reservation. Reconcile the adapter journal and the execution environment under the original identity. Use `resume ID` to collect a confirmed receipt. Recovery must never start a second workload. A confirmed infrastructure or protocol failure pauses further assignments in the matrix. Inspect the record and fix the service before resuming pending work.

The example adapter can replay a saved response after a disconnect. If a service request may have reached the backend and no response was retained, the example has no independent settlement API. The reservation remains outstanding. Inspect the server and its accounting records before resolving the ambiguity with a trusted deployment-specific collector. Do not edit SQLite, remove the reservation or start a new controller to bypass it.

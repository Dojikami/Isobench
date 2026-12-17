# Install a workload method

The logical contract consists of versioned JSON messages. Task definitions,
requests and replies are independent of the execution mechanism. The only
runner available here is `restricted-wasm/1`. Its byte interface is specific to
that runner. A future native or VM runner could carry the same logical messages
under its own approved isolation policy. Neither runner is implemented. The controller depends on [wire](../wire/src/lib.rs)
and [supervision](../supervision/src/lib.rs). Methods depend on the messages
and their own libraries. Start with the [standalone fixture](../tests/fixture/src/lib.rs)
or a [reference implementation](../methods/classification/src/lib.rs).

## Build and bind

1. Choose a revisioned method identifier, such as `example.1`. Declare the
   visible configuration, per-task inputs, outputs, assessment inputs and
   criterion. Change the revision when interpretation changes.
2. Implement the required roles. In Rust, build a `cdylib` for
   `wasm32-unknown-unknown`. The `wire::guest!("example.1", handle)` macro
   exports the byte interface for a function taking `&Request` and returning
   `anyhow::Result<Output>`. A handler error becomes a generic rejection.
3. Review code and dependencies. Use `bind METHOD MODULE` to emit an
   `installation/2` JSON file. Set each of the five role entries to an
   approved file and its SHA-256. Relative paths resolve beside this file.
   Keep the binding under operator control and outside experiment inputs.
   Each invocation rechecks the exact bytes before loading them. Moving an
   identical module preserves its identity.
4. Validate the role boundaries and checker behavior against known good and
   deliberately altered evidence. Record the supported scope. A module hash
   establishes identity only.

### Restricted WebAssembly interface

Use one exported 32-bit `memory` and three exported functions. No host import,
including WASI, is permitted. The host runs a fresh instance on every call.

| Export | Behavior |
| --- | --- |
| `method_v1() -> i64` | Return the revision identifier as UTF-8. The host checks this and the function signatures in an isolated preflight. |
| `reserve(i32) -> i32` | Return a writable offset for the given request length. |
| `invoke(i32, i32) -> i64` | Read the offset and length of the request. Return a UTF-8 JSON reply. |

Both 64-bit results pack the byte offset in the upper 32 bits and length in
the lower 32 bits. Keep returned bytes valid until instance destruction.
Module size is limited to 4 MiB. Each request and reply is limited to 1 MiB.
The interpreter limits linear memory to 32 MiB, one table to 16,384 elements
and execution to 200 million fuel units. A separate ten-second deadline
bounds the child process. Fuel measures interpreter work, not model cost.

## Data contract

A [definition](../examples/labels/plan.json) has schema `workload/2`,
`method`, `objective`, `config` and an ordered `tasks` array. Each task has a
unique `id`, method-defined `input`, `outputs` (logical names, never paths)
and `needs` (pairs of `task` and `name` referencing an earlier output).
Names use up to 96 ASCII letters, digits, dots, hyphens or underscores and
cannot start with a dot. The controller checks topological order. The method
executes dependencies inside a single work assignment.

Supply assessment data separately with `--key FILE`. Each of plan and
protected input is bounded to 128 KiB after encoding. No secret belongs in
the visible definition. Use up to 64 tasks, 32 dependencies and 16 named
artifacts per task. Use an empty task array for an observation-only target.

A request contains `binding` and `body`. Replies echo the entire binding
and contain `output`. The binding includes `schema` (`method/1`), method
revision, run, operation, role and the digest of the body. The host checks
all fields and the expected output kind. The data under `value` depends
on the output kind. Reject with `{"kind":"rejected"}` when unable to comply.

| Role | Permitted input | Permitted response and failure |
| --- | --- | --- |
| validator | Visible plan | `valid` only after method validation. Rejection blocks admission. |
| executor | Visible plan or [continuation](agents.md) | Offline `submission`, single chat `generate`, or agent `generate`, `tool` and final `submission`. The executor has no assessment authority. |
| assessor | Target with plan, submission, seal and protected input | `assessment` with the exact target seal and ordered findings. Failure leaves the handoff intact. |
| checker | Pair of target and assessment. The target key is null unless explicitly granted in the profile. | `checked` with a Boolean. False records a dispute. Missing verification remains unverified. |
| reader | States and verdicts only | `view` with a JSON projection. A failed reader leaves the authoritative record unchanged. |

All role writes are confined to fresh linear memory and the bounded reply.
There are no direct filesystem, environment, network, credential or process
capabilities. An executor can request generation only through its bounded
reply. A trusted adapter handles the service connection after admission.
The controller owns publication and storage. Treat views as untrusted data.

### Handoff and outcomes

Each item identifies the task, its state, the ordered list of input seals
and an ordered array of artifacts with `name` and `bytes` (unsigned octets).
Bind every consumed artifact using `source_seal` over its producer ID, name
and byte digest. For `produced` items require all declared inputs and outputs.
For a missing dependency use `blocked`. For a confirmed skip use
`unattempted`. Neither state permits partial outputs or a task verdict.
Events carry a strictly increasing positive `seq`, an optional task reference
and a method payload in `data`. At most 1,024 events fit a submission of
up to 384 KiB.

Findings cover every produced task exactly once in order. A run-level
assessment instead contains one finding with a null task. Each verdict is
`pass`, `fail` or `inconclusive` with method-specific `detail`. The method
must identify gaps in its required evidence. The controller checks references
and coverage, but cannot infer a source's completeness. Assessments are
limited to 192 KiB. A failed process is recorded separately from a verdict.

For the wire digests use compact UTF-8 JSON from the pinned wire implementation
and SHA-256 in lowercase hex. Typed record field order matters. JSON values
inside method payloads use sorted object keys. Use integers or strings for
exact amounts. The format is version-specific. An independent implementation
should test against the [offline reader](../tools/audit_method.py).

## Reference methods

* `classification.1` supports `majority` and `nearest` predictions and
  recorded `chat`, `review` and `panel` responses. Give one instruction for
  chat or review and three for a panel. The panel takes two responses and an
  arbitration response on disagreement, invalid agreement or `always: true`.
  The answer file maps each task to its exact expected label.
* `table.1` replays supplied [Table/1](../methods/table/src/manual.txt)
  responses. Direct mode consumes one response. Interactive mode permits
  four turns and requires a recognized sample probe before submission.
  Supply two to eight distinct hidden tests per task in the
  [answer file](../examples/tables/key.json). The assessor records every
  draft's trial digests and requires exact agreement on every case for a pass.
* [`repair.1`](agents.md) requests schema inspection, interprets model actions,
  tests queries and submits the last tested query. It judges development rows.
* [`chat.1`](inference.md) prepares one bounded message from the task input.
  The adapter supplies the text and usage evidence. The assessor compares
  trimmed text with the protected string. Audit the retained response offline
  to avoid issuing another request.

The reference modules can share code across their roles. Process isolation
does not establish algorithmic independence. Use the Python audit for a
separate implementation of the reference calculations. A third-party
method needs its own semantic checks.

# Install and qualify a governed service

Use the [direct generation guide](inference.md) for a registered model
sweep or the [agent guide](agents.md) to add a synchronous tool. A service
binding chooses trusted code. Install it separately from the workload.
Keep the supervisor, assignment channel and executor unchanged.

## Request a mediated executor

The local import-free executor has no network, filesystem, process launch or
credential interface. Its only service outputs are typed requests on the
private assignment channel. The trusted deployment still includes the
operator, interpreter, adapters, tools and their dependencies.

For a mandatory restriction, place this entry in a registered workload's
`requires.capabilities`. Use the exact logical destination from the
installed binding. Repeat for `invoke` with the tool destination when needed.

```json
{
  "name": "mediation",
  "scope": "executor",
  "operation": "generate",
  "conditions": {"access": "supervisor-only", "destination": "local-chat"}
}
```

1. Run `describe` with the installed profile. Check the controller, target,
   program and dependency identities. Confirm the actual service destination
   and who controls credentials. Check the worker's privileges, including
   any operation that could open another service connection.
2. Exercise an allowed call and attempts to use alternate routes under the
   workload's actual identity. Compare the service count, supervisor journal,
   decision and [balances](admission.md). Denial, invalid arguments and an
   exhausted allocation must prevent effects. Withhold the review if the
   workload can bypass the supervisor. Restrict any remote transport and
   verify identity, integrity and confidentiality before sending data.
3. Pin a [scoped review](catalog.md) using `qualification/1`, the exact
   declared capability, installation target, configuration, issuer,
   limitations and evidence digest. Use an expiry and recheck after
   changes. A declaration alone cannot satisfy a requirement. A custom
   workload launcher can expose additional routes. This version offers no
   executor mediation qualification for it, even with a supplied review.
   Such deployments can run only where this guarantee is optional.
   General agent isolation and remote stop guarantees remain unavailable.

## Implement a compatible command

Follow [chat.py](../adapters/chat.py) or [tool.py](../adapters/tool.py).
A new provider can translate `chat/1` to a different provider dialect. A
tool can implement a different bounded `text/1` operation. Keep argument
semantics and provider-specific parsing inside the installed command.
The [test installation](../tests/service_fixture.py) demonstrates both
extensions on a frozen release with synthetic services.

- Use a protected private pipe with one JSON object per line. Bound frames
  below 1 MiB. Negotiate `session.open/1` only when configured. Every
  invocation, including one on a reused connection, needs a new offer.
- Resolve the actor, assignment, activity, run and grant from the supervisor
  binding. Agent turn sequence is the call identity within the parent. The
  supervisor reserves the maximum for every applicable unit and journals
  the offer and sequence before forwarding. A direct generation uses the
  executor operation and its single allocation.
- Validate the exact pinned destination, request limit and operation.
  Claim the operation exclusively in durable storage. Return a fresh
  acceptance challenge bound to the exact offer digest. Refuse repeat
  offers, including a repeat with changed arguments. Keep status read-only.
- Validate activation against the challenge, offer, revision, expiry, both
  authorization decisions and request bytes. Charge confirmation latency
  to the remaining validity. Check argument bounds before effect, save
  intent durably, and honor stop, disconnect and the local deadline. Send
  at most once. Correlate the provider ID or worker result with the original
  operation. Preserve raw evidence before returning the bound receipt.
- A response must satisfy the operation, offer and parameter bindings.
  Reject mismatches and preserve unknown effects. Use the original pinned
  status route for [inference](inference.md#reconcile-a-terminal-run) or
  [tool reconciliation](agents.md#reconcile-a-tool-operation). Capacity,
  termination and accounting can resolve at different times. A late reply
  never changes the original outcome. Keep every outstanding amount committed.

## Why reuse is conditional

The supervisor retains at most one idle channel per service kind. Recheck
the pin and process state before each offer. A disposable binding also
includes its instance and parent. The supervisor discards those channels
at the end of the execution. An exited or disconnected idle command may be
replaced before the next offer. No write failure authorizes resending it.

A Windows launcher with a surviving helper has multiple job members. The
supervisor stops the tree after receipt and starts a fresh command for the
next call. Keep this behavior even if the launcher would prefer a persistent
transport.

On Unix every call starts a fresh adapter. A process group can confirm
that no members remain after termination, but cannot prove a live adapter
is its only member. Even with `persistent` enabled, the supervisor stops
the group after the reply and requires confirmed termination. Session
negotiation and HTTP reuse within a call remain available. Helpers that
leave the group require independent containment and cessation checks.
Physical service cessation always requires separate evidence.

Inspect `adapter_session` in direct `received` or child `call_intent`
frames. Values distinguish `fresh`, `single_use`, `reused`, `changed` and
`idle_lost`. Compare `setup_us` with `accept_us` in the corresponding
acceptance or intent. Child `discovery_us` retains its earlier, broader
reservation-to-activation meaning. `adapter_retained` on an observation
means the command passed the retention check at that instant. A later
reused session or socket needs its own evidence. None of these observations
can activate, settle or release work.

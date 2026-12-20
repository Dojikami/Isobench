# Admission and accounting

An experiment can spend only from its own budget. The controller checks the
current caller, actor, grants, policy, frozen plan, dependencies, activity state,
reviewed controls, free positions and funds before issuing work. The SQLite
decision includes the assignment, initial operation, pending delivery, access
references, reservations and every applicable unit. A failed check rolls back
the entire issue. A resume receipt acknowledges the command. Inspect
`experiment show EXP` to see what actually ran.

The [resident controller](implementation.md#concurrent-execution) owns the
only writer. Up to eight local method operations can hold positions across
runs. The offline path executes one at a time. Guest execution defaults to
one exclusive position. Guest and method reservations are independent of
inference and tool reservations.

## Configure disposable guest capacity

Use one stable physical inventory per installation. For example, a deployment
with two qualified guest positions and two compatible service positions
can use this member of its private `installation/2` profile.

```json
{
  "admission": {
    "location": "lab-a",
    "guest": {"physical": "vm-host-a", "positions": 2, "sharing": "disposable-v1"},
    "inference": {"positions": 2, "sharing": "pair-v1"},
    "tool": {"positions": 2, "sharing": "pair-v1"}
  }
}
```

1. Establish physical capacity in the trusted lifecycle manager. Use stable,
   one-based slot numbers. Check current inventory, ownership, resource
   availability and host reserves atomically at provisioning. Cap the guest
   pool at the smaller of this qualified capacity and eight local method
   positions. Set `positions` to 1 for a reviewed serial profile.
2. Follow [review additional controls](#review-additional-controls) for each
   exact deployment and configuration. Guest capacity requires a pinned
   disposable environment and observer. The declaration identifies the
   controller as enforcer of the reservation and the launcher as observer
   of the physical binding. The controller cannot discover physical inventory
   from a configured count.
3. Supply `instance.run`, a fresh `instance.instance_sha` and the corresponding
   integer `instance.position` after provisioning. A reviewed guest pool
   requires this position. Legacy profiles omit it and keep the old launcher
   interface. For a reviewed guest pool the controller appends the decimal
   position to the **workload launcher** arguments after the run, operation
   and instance digest. Service argument lists remain unchanged.
4. Before signaling ready, the trusted launcher must match that position and
   instance against the current owned deployment, including the expected host,
   run, isolation and credentials. Fail closed on disagreement. The controller
   records the position on the reservation and supervisor allocation. Join
   `reservations` and `admissions` on `operation` for the instance binding.

The controller checks every held guest position in the same transaction
as assignment issue. Concurrent occupants must agree on the physical ID,
capacity, sharing group, location, controller, launcher, observer and
environment pins. An incompatible change, a legacy hold or an occupied
requested position blocks admission even if a service has spare capacity.
Changing an actor's session requires its own reviews. For reviewed guest
pools, compatible services can be shared across those sessions if the
controller, location and both complete service bindings match. A blocked
actor retains all its reservations. Configure enough capacity in **each**
pool for actors that must run together.

### Reclaim execution capacity

A method position bounds one admitted role. Cancellation, interruption
and finished delivery alone cannot free it. For a supervised role, return
the position if launch was prevented or the supervisor verified cessation.
A delegated guest holds both its method and guest positions until the
controller can establish the same fact. For disposable instances the
[parent status report](agents.md#check-delegated-authority-and-parent-cessation)
must also prove retirement under the matching custody authorization.
Release affects only this operation's positions. A child's service
position and charge each require their own evidence.

The resident controller can export a completed run, authorize its retirement
and reconcile its disposable workspace while another run executes. It polls
one pinned retirement observer at a time outside the writer and rechecks the
command, actor and run before committing. A concurrent status request can
return `controller_busy`. Service reconciliation waits for idle execution.
Keep exports on qualified local storage. Writing and checking the protected
copy still consume controller time.

Direct chat prepares its prompt locally before service dispatch. At the
end of delivery a confirmed preparation stop frees the method position
even if the service request remains outstanding. If cancellation races
preparation, the position stays held until the controller verifies the
worker stopped. A lost wait without proof of a stop leaves a hold
visible in `reservations`. Check that view even when no charge is open.
A missing proof can exhaust local capacity. There is no manual override.

## Set a budget

Use the [inference](inference.md) or [agent](agents.md) installation procedure.
Existing profiles retain their per-experiment request and tool ceilings.
To narrow those ceilings, add an optional `admission` member to the private
`installation/2` profile before planning. For example, an agent installation
with at least six requests and six tool calls can use this member.

```json
{
  "admission": {
    "limits": {
      "requests": {"total": 6, "activity": 4, "assignment": 3},
      "calls": {"total": 6, "activity": 4, "assignment": 3},
      "admissions": {"total": 12, "activity": 2, "assignment": 1}
    },
    "actors": {"researcher": {"requests": 2}}
  }
}
```

Each amount is an integer. A zero total blocks spending. The activity and
assignment maxima are positive. The assignment maximum cannot exceed the
activity maximum. At first admission the controller commits up to the
activity maximum from the experiment. An assignment takes up to its own
maximum from that share, subject to the actor ceiling and protocol bounds.
The full worst case for one call of each required kind must fit individually.
The supervisor checks the remaining share before **every** call. A tool
charge can leave insufficient funds for the next model call.

| Unit | What consumes it |
| --- | --- |
| `admissions` | One issued execution, assessment or checker assignment, including a failed attempt. Default experiment ceiling is 4,294,967,295. An evaluation usually needs two assignments. |
| `requests` | One inference request with final usage evidence |
| `calls` | One settled tool invocation, including unsuccessful application results |
| `tokens` | Generated tokens, bounded by the selected request limit |
| `service_ms` | Sum of adapter service intervals, each rounded up from microseconds. Each call reserves its full configured timeout. |
| `usd_micros` | Millionths of one US dollar under a pinned price revision |

The last three units require [reviewed controls](#review-additional-controls).
The policy becomes part of the frozen definition. Treat exports containing
actor identifiers, destinations, locations or prices as private.
Actor limits apply within one experiment across assignments. They constrain
the same charges a second time without adding them to the experiment total.
The work and evaluation funding labels identify attribution. Reusing a label
does not pool money across experiments. Restrict permission to start new
experiments accordingly. Use `experiment start` for profiles with admission
policy. Standalone offline `run` has no experiment funding.

## Review additional controls

Example of an alternative `admission` member for an inference installation.
Amounts and rates here are synthetic. Use only evidence and an exhaustive
price schedule for the actual service and exact deployment.

```json
{
  "admission": {
    "location": "lab-a",
    "inference": {"positions": 2, "sharing": "compatible"},
    "limits": {
      "tokens": {"total": 2048, "activity": 512, "assignment": 256},
      "service_ms": {"total": 60000, "activity": 15000, "assignment": 10000},
      "usd_micros": {"total": 40000, "activity": 10000, "assignment": 5000}
    },
    "prices": {
      "revision": "fixed.1",
      "max_prompt_tokens": 1000,
      "input_per_thousand": 1050,
      "output_per_thousand": 2100,
      "request_fee": 5,
      "tool_fee": 2
    }
  }
}
```

A currency ceiling requires every price field, including explicit zeros for
free items. Input and output rates are microdollars per thousand tokens.
Multiply each rate by its token count, divide by 1,000 and round each item up
before adding the fixed request fee. A tool incurs its fixed fee. The price
schedule must cover all billable items. Do not bind services with other fees,
variable rates or an unbounded input bill. The stock adapter forwards the
output setting. It cannot independently establish provider limits or billing.

1. Run `describe` with the new installation. For each capability with a
   `control`, inspect the declared operation, target, data location, scope,
   conditions, unit, maximum, enforcement component and observation source.
   Declarations are proposals for qualification.
2. Run `plan` for the registered input. A missing review produces
   `capability_unverified` with the applicable configuration digest.
   An unsupported isolation requirement produces `isolation_unverified`.
   Hard stop deadlines, loss-of-contact controls and individual agent
   isolation remain unavailable.
3. Follow the [review file procedure](catalog.md#interpret-capability-evidence)
   with `schema` set to `qualification/2`. Copy the target, configuration
   and exact capability. Each review needs an issuer, evidence file, digest
   and limitations. Optional `expires` is exclusive UTC Unix time in seconds.
   For separate reviews of the two guarantees, omit `observed_by` from the
   enforcement review and `enforced_by` from the observation review. Both
   must cover the same conditions. Apply the procedure to every included
   configuration. Repeat planning and inspect the new fingerprint.
4. Use the same capability shape in `requires.capabilities` on workloads,
   benchmarks or registered profiles. A requirement can specify one or both
   guarantees. Additional limits and sharing selected by installation policy
   always require both. A missing delay guarantee cannot satisfy a
   `max_delay_ms` requirement. Installation changes invalidate the old match.
   Keep reviewed files and deployed components under trusted operator control.

Each service defaults to one exclusive logical position at its destination. Optional `inference` and `tool` pool settings each require
1–1,024 positions and a sharing identifier. Use stable destination names.
If different bindings describe the same physical capacity, give each a
common identity in `admission.resources`. For example, set
`"resources": {"chat-a": "device-1"}` in one profile and
`"resources": {"chat-b": "device-1"}` in the other. Each key must be an
installed service destination. Values cannot be keys in the same map.
An omitted destination uses its own name. Never rename an occupied
resource or change its aliases to evade a hold. The controller cannot
discover an undeclared physical overlap.

A match on destination or physical identity checks outstanding holds,
including across service kinds. Sharing requires the same kind, physical
identity, sharing group, capacity and installation target (or the
[reviewed guest service bindings](#configure-disposable-guest-capacity)). The controller
selects the lowest free position. A hold blocks only its position under
compatible sharing. Exclusive use requires an empty pool. A historical
service hold without an identity blocks new service reservations.

A capacity refusal leaves work pending. Resume with a fresh command ID after
verified release. The local probe covers module readiness only. Live
occupancy comes from controller reservations. Compatible positions allow
admission beside active work or unresolved holds. Physical inventory discovery, remote cleanup and
provider guarantees remain outside this qualification.

## Trace a decision

Use `experiment show EXP` or `experiment obligations EXP`.

| Projection | Interpretation |
| --- | --- |
| `admissions` | Operation, configuration, contract digest, review expiry, activity and plan revisions, delivery status. Issue starts pending. Verified activation records active delivery for local roles and service assignments. Finished delivery can still have unresolved effects. |
| `reservations` | One position per operation and resource kind. A null `released_by` means held. A delegated call borrows the parent position and inherits a hold on uncertain dispatch. |
| `balances` | One row per funding scope and unit. `original − returned = allocated = available + committed + consumed`. Only experiment rows are additive across distinct experiments in the same unit. |
| `inference_budget`, `tool_budget` | Summaries of the experiment's request and call balances. Allocation is net of returns at that scope. Never subtract a child return again at its parent. |
| `charges` | Unique operation, unit and billable part with maximum, verified amount, final evidence reference, actor, activity, assignment, run and funding label. |
| `inference_budget`, `tool_budget` | Compatibility views of the request and call balances. Reported token counts can exist without a token budget. |

A supervisor commits a complete share once. During execution its witnessed
journal supplies a live projection of verified use, in-flight maxima and
unused delegated amounts. The last two are subsets of commitments at the
funding level. At import, each child charge changes its assignment and
ancestors by the same verified amount. An unused assignment share returns
to the activity. A finalizing activity retains that funding until publication
or terminal failure. Terminal activities return free funds. Uncertain
amounts stay committed. Each dimension settles separately when its last
charge and child allocation settle.

Use the original operation for [late inference](inference.md#reconcile-a-terminal-run)
or [tool](agents.md#reconcile-a-tool-operation) evidence. A pinned
`chat.effect/1` source may supply `usage.provisional: true` for cumulative
counts. Only the increase posts, and missing amounts remain committed.
Final usage omits that flag or sets it false. A separate `elapsed_us`
can resolve the time dimension. Repeated reports cannot charge twice.
Contradictory cumulative counts or counts above the bound in a pinned late
report freeze the request, token and price balances for investigation.
Conflicting durations freeze the service time balance. Invalid or missing
receipts leave unresolved amounts committed. No administrative write-off or
unfreeze is available.
An independent positive availability report can still release capacity.
A timeout, a later successful call or a manual settlement proves no release.
Check outstanding execution, deliverables, capacity and accounting separately.

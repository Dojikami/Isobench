# Fund a cooperative team

Use a single controller home and the same organization ID for all members.
Each member can have a separate experiment and cancellation scope. In
[cooperative mode](organization.md), an administrator specifies the common
ceiling in the first `organization.define/1` document. For example, add these
fields to the team definition when both profiles meter only admissions,
requests and calls.

```json
{
  "mode": "cooperative",
  "budget": {"admissions": 2, "requests": 10, "calls": 4}
}
```

Give each experiment its own [admission limits](admission.md). To leave
room for two concurrent members in this example, set the assignment
maximum to five requests and two tool calls per member. An unrestricted
first member could otherwise reserve the entire available share.
Configure the necessary service and guest positions separately. The team
definition reserves no positions and grants no permission to act.

## Scope and enforcement

* Include all three base units and every additional metered unit from
  the profiles. The optional units are `tokens`, `service_ms` and
  `usd_micros`. Every profile must meter the same set of units. Use
  integers from 0 through 9,007,199,254,740,991. Zero prevents any
  allocation that requires a positive share of that unit.
* Every issue checks the installed service limits, experiment, activity,
  assignment, applicable actor ceiling and remaining collective allocation.
  Each restriction applies independently. The controller reserves the
  allowed share in the same transaction as the parent assignment. All
  dimensions must cover the required minimum. A refusal such as
  `budget_exhausted organization requests` leaves no partial assignment.
* The allocation covers cooperative workload assignments and their
  delegated service calls. Issuing a workload assignment consumes one
  admission even if it fails. Members without external tools reserve no
  tool calls. Coordination uses the existing session limits. Assessments
  and checks draw separately on the experiment. Authenticated and isolated
  teams retain individual funding. The ceiling applies to one organization
  in one home and does not pool funds across installations.
* Submit the entire original budget unchanged with every revision, even
  when removing the last member. Changing routes, members or grants cannot
  restore spent funds. A schema 2000 cooperative team with no budget keeps
  its recorded history after upgrade. It can lose members and routes but
  cannot gain assignments or spending authority.

## Verify settlement

Run `isobench --connect governance team ORG` as an administrator.
Compare `budget.units` with `budget.shares`. Each share records the run,
experiment, joining revision, parent operation, assignment and unit.
Use `experiment show EXP` for the underlying balances and charges.

For each unit, the controller sums **consumed** across those root assignments.
**Committed** includes their remaining reserved shares, including any
undispatched portion and unresolved charges. **Available** equals the
authorized total less consumed and committed. Child charges already
propagate to the root assignment. Adding them again would count them twice.
Membership removal preserves the original assignment and its charges.
Cancellation can return only unused funds. A missing reply leaves the
unresolved maximum committed until verified reconciliation resolves it.
Resource retirement remains a separate decision.

The [controller tests](../tests/test_organization_budget.py) exercise competing
reservations, exhaustion, independent organizations, late evidence and
restoration with dispatch disabled.

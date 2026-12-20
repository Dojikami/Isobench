# Organize a workspace team

Use a team when several workspace runs need directed communication under
one [resident controller](implementation.md#resident-controller). Each
member has one run, one assignment at execution time and one private
Prime session. Isobench controls admission, identity, routing and evidence.
Keep Prime's own messaging, autonomous recovery and retries disabled.

## Choose the authority boundary

| Mode | Principal for execution, services and team requests | Deployment requirement |
| --- | --- | --- |
| `cooperative` | The organization. Member names distinguish endpoints. A member's personal grants confer no authority on the team. | Grant representation and every required operation for the organization. Define its [shared budget](funding.md). |
| `authenticated` | The registered agent in each member record. The supervisor identifies the caller through a protected assignment channel. | Give each agent its own scoped grants. Protect every launcher and channel from use by another member. |
| `isolated` | The same individual binding as authenticated mode. | Also require reviewed private execution contexts with mediated sharing for every selected configuration. |

The local OS account remains the sole login. Authentication here depends
on the controller, supervisor, protected pipes and trusted deployment.
Keep credentials, host management, evaluation inputs, peer files and
other members' processes and channels outside each runtime's reach.
Member labels and system prompts cannot establish attribution.

Use `governance team ORG` to compare `requested` and `effective`. The
effective mode remains null until every member of the current nonempty
team has an activation checkpoint. It records which controls were applied.
It can remain populated after execution ends. The controller reports
`independently_verified: false`. Verify the actual deployment separately,
including negative peer access checks, credential invalidation and
independent guest retirement. A qualification file or a successful request
alone cannot establish these guarantees.

## Prepare two pending runs

1. Install the [workspace runtime](workspace.md#install-and-run) under
   schema 2100. Use the same resident controller and compatible workload,
   environment, observer, location, physical resources and service bindings.
   Choose a [guest pool](admission.md#configure-disposable-guest-capacity)
   and compatible inference and tool pools. Allow an inference position
   for each member and a tool position for each tool-enabled member.
   Review the exact controls and configurations.
2. For isolated mode, inspect each profile with `isobench --profile PROFILE describe`.
   Include the matching `qualification/1` review for the `isolation`
   capability with scope `member`, context `disposable-guest` and sharing
   `mediated-only`. Pin the actual evidence and its limitations before
   planning. An absent review fails with `isolation_unverified`.
3. [Start](experiments.md#start-and-inspect) two single-run workspace
   experiments. Leave both pending. Save each `references.experiment`
   and `references.runs[0]`. Give the agents complementary task instructions
   and the [team request format](workspace.md#cooperating-through-the-controller).
   Separate experiments give each member an independent cancellation scope.

Team validation checks configured capacity for all members, even for a
one-way route. The local ceiling is eight. Capacity one still supports a
single member. A missing pool, insufficient positions or incompatible
bindings can reject the definition before any assignment. Applying the
definition reserves no resources. Each resume checks actual availability,
budgets and grants again. An occupied position can still defer a member.
Provision and verify every required guest before starting dependent work.

## Define the team

This synthetic example uses a POSIX shell with `ISOBENCH_HOME` set and
the resident controller running. Set `private` to a protected scratch
directory. Replace `EXP_A`, `EXP_B`, `RUN_A` and `RUN_B` with the IDs above.
Use the logical service destinations in the selected profiles. The example
assumes three new actor names.

```sh
app=target/release/isobench
change="$private/change.json"
exp_a=EXP_A
exp_b=EXP_B
run_a=RUN_A
run_b=RUN_B
expires=$(( $(date +%s) + 3600 ))

create_actor() {
  echo "{\"schema\":\"actor.create/1\",\"kind\":\"$1\",\"actor\":\"$2\",\"roles\":[\"researcher\"]}" > "$change"
  "$app" --connect governance apply "$change"
}
create_actor organization duo
create_actor agent coder
create_actor agent reviewer

grant_scope() {
  cat > "$change" <<EOF
{"schema":"representation.issue/1","actor":"$1","action":"$2","target":"$3","expires":$expires}
EOF
  "$app" --connect governance apply "$change"
  cat > "$change" <<EOF
{"schema":"grant.issue/1","subject":"$1","action":"$2","target":"$3","expires":$expires}
EOF
  "$app" --connect governance apply "$change"
}
grant_member() {
  grant_scope "$1" read "$2"
  grant_scope "$1" resume "$2"
  grant_scope "$1" execute "$2"
  grant_scope "$1" inference local-chat
  grant_scope "$1" tool development-db
}
grant_member coder "$exp_a"
grant_member reviewer "$exp_b"

cat > "$private/team.json" <<EOF
{
  "schema": "organization.define/1",
  "organization": "duo",
  "previous": 0,
  "mode": "authenticated",
  "members": [
    {"name":"alpha","role":"lead","actor":"coder","run":"$run_a"},
    {"name":"beta","role":"worker","actor":"reviewer","run":"$run_b"}
  ],
  "routes": [["alpha","beta"],["beta","alpha"]]
}
EOF
"$app" --connect governance apply "$private/team.json"
"$app" --connect governance team duo
```

Save each grant ID and revision. Only the administrator can apply a team
definition or inspect the team view. Member names and registered agent IDs
must each be unique. The role describes the task. Actual permissions come
from [governance](governance.md#delegation-and-policy). To delegate a
specific permission, issue a delegable parent and have its subject issue a
child naming that parent. Keep the child within the parent's action, scope
and expiry. A route or a message cannot delegate a grant.

For a coordinator that only uses inference and team routes, set
`"tools":false` in that member's definition and omit its database grant.
The shared profile still describes the specialist's tool. The coordinator
receives no external tool authority, reservation or call allocation.
Omitting the field keeps the original tool requirement. A role change
requires a new run. In cooperative mode the principal is shared, so this
restriction applies to the seat even when the organization has a tool grant.

Evaluation uses the existing experiment rules. Give an authorized reviewer
`read`, `evaluate` and `qualify` on the experiment. Independent qualification
checks the exact report, method, issuer and operations. A policy issuer or
participating actor cannot qualify its own result. A represented reviewer
can demonstrate separate logical authority under the same local account.
Independent human approval requires evidence beyond this deployment.
The classification method's optional `panel` policy takes first, peer and
decision instructions from the definition. A workspace team need not
adopt those roles or reserve a third guest.

## Run and supervise

Bind a fresh `instance` to each member's profile with its run ID, distinct
instance digest and verified one-based guest position. Use the corresponding
profile for every resume. From **separate clients** start one step per member
with the same home. Supply a fresh command ID per command for replay.

```sh
isobench --connect --profile PROFILE_A --on-behalf-of coder experiment resume EXP_A --steps 1 --command-id ID_A
isobench --connect --profile PROFILE_B --on-behalf-of reviewer experiment resume EXP_B --steps 1 --command-id ID_B
```

Use a 32-character lowercase hexadecimal value for each command ID. The
receipt records acceptance. Check execution and publication independently.
Inspect both experiments and use a separate authorized resume for evaluation.

```sh
isobench --connect governance team duo
isobench --connect experiment show EXP_A
isobench --connect experiment obligations EXP_B
isobench --connect governance affected --grant GRANT_ID --revision GRANT_REVISION
```

Routes are ordered sender and recipient pairs. A request and reply require
both directions. A `send` queues one immutable UTF-8 artifact per sender,
recipient and key. `ready` checks for an unconsumed artifact. `wait` claims it
once and records the source ID and SHA-256. Treat text as untrusted input.
An acknowledged send proves acceptance. A receive record proves a controller
decision. Verify actual use in the receiver's output separately.
The same key cannot replace a queued artifact or reopen a consumed handoff.
An unconsumed send can outlive its sender. Delivery still requires both
members and the incoming route under the current definition.

| State or outcome | What to check |
| --- | --- |
| `pending` | A run still needs admission. Check the member's departure revision, grants and available positions. A message never launches a peer. |
| `runnable` | The run is active outside a recorded team wait. Confirm progress from independent observations. |
| `waiting` | The same blocking Prime invocation keeps its kernel, processes, guest, leases and reservations. A matching queued message can satisfy it on the next poll. |
| `cycle`, `timeout`, `peer_terminated` | The dependency failed. Inspect both parents and any pending service effects. The supervisor stops the affected trajectory. |
| `route_removed`, `peer_removed` | The team revision ended the pending wait. The removed permission cannot deliver an artifact. |
| `owner_cancelled`, `authority_lost` | Cancellation, removal of the waiting member or a lost grant stopped its wait. Check the authority history and its experiment. |
| `late_reply`, `key_consumed` | A reply arrived after its wait closed or a second wait requested a consumed artifact. Neither creates another delivery. |
| `interrupted` | The control channel was lost. Restarting the resident writer closes abandoned waits and preserves custody. |
| `terminal` | Check `execution`, `held` and `reconciliation` separately. A terminal run can retain a guest and unsettled costs. |

Waits last at most 30 seconds. The controller and supervisor use the same
host monotonic clock for the original wait and the shorter control pipe
deadlines. Polls and renewals cannot restart the wait. Absolute grant
expiry and earlier session limits still apply. There is no transparent restart, kernel transfer or
eviction. Losing the control channel can leave the outcome unknown. Preserve
the [journal and witness](workspace.md#interruption-evidence) and reconcile
each effect before any new attempt.

## Change or stop work

Use the exact current `revision` as `previous` on a complete replacement
definition. Preserve existing member records to keep their runs. Remove
unwanted routes or members and submit through `governance apply`. Removing
a member fences its issued or active assignment. A departed run cannot be
reassigned. Use fresh pending runs for replacements, changed roles, mode
changes or broader access to already assigned peers. To retire a definition
submit empty member and route lists after the initial revision.
Cooperative revisions keep the organization’s mode and exact budget even
when every member has departed.

An authorized operator can cancel an experiment, revoke an exact grant or
apply a restrictive policy. [Check the affected assignments](governance.md#trace-a-decision).
Cancellation covers every coordinate in that experiment. A peer waiting
on the stopped member can fail too. Check unrelated actors separately.
Independently verify remote exit, service settlement and
[retirement](preservation.md#verify-retirement-of-a-workspace-session).
Neither a local stop nor the removal of a route frees a guest.

## Inspect evidence

Join `assignments`, `authority` and `exchanges` by parent operation. Use
the team revision to find the original member and route definition in
`history`. Match the exchange's authority revision to the caller,
represented actor, grants, delegation links and policy revisions.
Use the experiment's agent calls and charges for service accounting.
Team requests count toward the session ceiling and have a separate ordinal.

Use `governance provenance RUN` with administrative authority and run
read access. For a new completed team run the controller recomputes the
projection from committed decisions and checks it against the capture.
Both full export commands require administrative authority as well as
ordinary copy permissions. A portable stage summary omits the record.
For a failed run preserve the response, its digest and the checkpoint
with the journals. An unsealed view can change as custody is resolved.

The `submission/3` seal includes `capture.collaboration`. The manifest
binds the same projection by digest. Pin the record digest separately
and run `python -I -B tools/audit_method.py DIR --expect SHA` on the
protected export. For each committed receipt match its source operation,
sender run, recipient, key and payload digest. The companion send row
omits peer content. It cannot establish that content or prove runtime
consumption after a controller decision. Inspect the installation for
complete policies, subsequent changes and transport evidence. Earlier
seals remain unchanged.

For new exchanges `revision` identifies the starting team definition and
`terminal_revision` the definition at receipt or termination. `authority`
identifies the original activation. `start_authority` and
`terminal_authority` identify the latest applicable assignment decisions
at each end. `start_decision` and `terminal_decision` identify the writer
transactions. A permitted change can leave a wait intact across revisions.

For completed waits subtract `start_us` from `end_us` for elapsed microseconds
from the supervisor's request through the recorded decision. Cleanup can
delay the terminal observation beyond `deadline_us`. Never compare these
readings across controller lifetimes. A missing end leaves duration unknown.
The millisecond fields are wall-clock observations or estimates that can
jump. Historical schema 2000 records retain only the original fields.
`decision_us`
includes controller checks for recorded exchange transitions. It excludes
commit time, repeated pending polls and transport. Measure inference,
active work, wall time and resource occupancy separately. Two held
positions alone cannot demonstrate overlapping computation.

The [organization](../tests/test_organization.py),
[collaboration](../tests/test_collaboration.py) and
[capacity](../tests/test_guest_capacity.py) tests use synthetic guests and
loopback services. Run them after the [release build](../README.md#build).
Retain protected evidence from the deployment for operational claims.

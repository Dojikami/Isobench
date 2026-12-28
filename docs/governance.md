# Local actors and authority

The private controller checks authority
on each governed operation. Start with a **new private installation**. Keep
the controller, profiles, inputs, checkpoint store and copy destinations
under trusted operating system controls. Use an encrypted local volume for
sensitive data. See [storage compatibility](history.md).

## Who can act

The effective OS identity runs the controller. The first writer binds that
account to the installation and bootstraps the actor `local` with three roles
and explicit grants. These initial grants belong to trusted installation
configuration. Only this actor can administer the installation or take a
complete backup. The controller derives the caller from the process token
on Windows or effective user ID on Unix. It checks the binding and
installation lock before serving requests.

This is a single-account deployment. Only trusted software may use its
CLI or write to its input channel. Someone who controls that account can
operate as the owner. Do not give a shared harness or an untrusted user
the owner account, controller files, command pipe or operator profile.

A represented actor has a separate identity, role assignments and grants.
The owner needs an explicit **representation grant** to request a governed
action as that actor. The represented actor must independently have the
appropriate role and an active grant for the action and target. Labels
such as `agent` or `organization` do not authenticate a sender. For
[workspace teams](organization.md), the controller checks membership and
binds the principal to an assignment channel. The deployment still has no
separate agent login or remote command sessions.

## Grant access to one experiment

Use the [experiment walkthrough](experiments.md#start-and-inspect) to create
an experiment. Keep the same environment and replace `EXP` with its ID.
This POSIX shell example creates a researcher, permits the local caller to
represent them for one read scope, then grants that read. The expiry is in
UTC Unix seconds. Use UTF-8 JSON without a byte order mark.

```sh
"$app" governance init
exp=EXP
until_time=$(( $(date +%s) + 3600 ))
change="$private/change.json"
echo '{"schema":"actor.create/1","actor":"reader","kind":"human","roles":["researcher"]}' > "$change"
"$app" governance apply "$change"
cat > "$change" <<EOF
{"schema":"representation.issue/1","actor":"reader","action":"read","target":"$exp","expires":$until_time}
EOF
"$app" governance apply "$change"
cat > "$change" <<EOF
{"schema":"grant.issue/1","subject":"reader","action":"read","target":"$exp","expires":$until_time}
EOF
"$app" governance apply "$change"
"$app" --on-behalf-of reader experiment show "$exp"
"$app" governance list
"$app" governance audit --actor reader
```

Save the returned grant ID and revision. The following request revokes
that exact grant revision. Replace both placeholders before use.

```sh
echo '{"schema":"grant.revoke/1","grant":"GRANT_ID","revision":REVISION}' > "$change"
"$app" governance apply "$change"
"$app" governance affected --grant GRANT_ID --revision REVISION
```

A read grant alone has no execution assignments. Repeating the earlier
read after revocation fails unless another valid path exists. An identical
`governance apply FILE --command-id ID` returns the recorded change after
a fresh permission check. Reusing an ID with a different request fails.
Use the original change file to recover an administrative response.

## Roles and scopes

A role establishes eligibility. Each action also requires a grant.
New actor IDs and role sets are fixed at creation. Revoke the relevant
grants to remove authority. Use a new identity for a different set of roles.

| Eligible role | Actions | Accepted target |
| --- | --- | --- |
| Researcher | `catalog_write`, `start` | `*` for this installation |
| Researcher | `execute`, `retry`, `cancel`, `conclude` | Experiment or standalone run ID where applicable |
| Evaluator | `evaluate` | Experiment or standalone run ID |
| Researcher | `collect` | Experiment ID. Requires read access and a registered source owned by this actor. |
| Evaluator | `qualify` | Experiment ID. [Independent result qualification](measurement.md#count-verified-work) also requires read and evaluation authority. |
| Researcher, Evaluator, Administrator | `read`, `resume`, `export` | Experiment or standalone run ID |
| Researcher, Evaluator, Administrator | `analyze` | Experiment ID. [Analysis](analysis.md) also checks read authority on every selected experiment and evaluation authority for work cuts. |
| Researcher, Evaluator, Administrator | `catalog_read` | `*` |
| Administrator | `account`, `integrity` | Experiment for accounting, `*` for integrity. Inference reconciliation requires both `account` and `read` on that experiment. |
| Local owner | `administer`, `backup` | `*` for installation actions. Administration also covers measurement setup and reductions on an experiment. |
| Researcher | `inference`, `tool` | Logical destination ID. See [single inference](inference.md) and [agent calls](agents.md). |

Use `*` for all targets of an action. Run queries within an experiment
inherit the experiment scope. Listing requires broad read access and checks
every returned target. A restricted row blocks the list. Use a scoped
`show` query instead. Catalog grants cover the whole installation.

An [optimization search](optimization.md#start-a-private-search) can
share the installation with ordinary work. Represented actors can use
their existing catalog and start grants. A start grant alone gives no
access to the resulting experiment. Broad read grants still exclude
protected trial arms. Listing a selector in the search policy records
whose access to previous Results matters for confirmation and grants no
authority. A selector's knowledge of a Task alone leaves independence
intact. The controller also checks validation decisions in the search
family, including those made without giving feedback to any selector.

To separate the two execution roles, grant the researcher `resume` and
`execute`, and the evaluator `resume` and `evaluate`. Grant `read` where
inspection or receipt retrieval is required. For a single pending run, the
researcher can resume with `--steps 2` to execute and publish. The evaluator
can then assess and check. The first step is authorized before acceptance.
A batch that reaches another permission boundary may return
`resume_accepted_action_denied`. Inspect the original receipt and current
state before continuing. No prohibited assignment is issued.

Use `on_behalf_of` inside a [framed command](experiments.md#recover-command-outcomes)
or `--on-behalf-of` on the CLI. The caller and command ID locate a receipt.
An identical replay or `command get` requires the same actor and current
read authority for its target. A previous decision never grants continuing
access. Offline checking of a file already released to the owner is outside
the controller's access boundary.

## Delegation and policy

Use the following versioned documents with `governance apply`. The controller
derives the issuer and rejects unknown fields. See the
[change decoder](../src/governance/management.rs).

| Schema | Fields and rules |
| --- | --- |
| `actor.create/1` | `actor`, `kind` of `human`, `agent` or `organization`, and a nonempty array of distinct `roles` |
| [`organization.define/1`](organization.md#define-the-team) | `organization`, `previous`, `mode`, `members` and directed `routes`. Only the administrator can replace the definition. |
| `representation.issue/1` | `actor`, `action`, `target`, `expires`. A wildcard action requires a wildcard target. |
| `grant.issue/1` | `subject`, `action`, `target`, `expires`, optional `delegable` (default false) and optional `parent` grant ID |
| `grant.revoke/1` | Exact `grant` and `revision` for a grant or representation |
| `restriction.reconcile/1` | Administrator only. Set `command` to the original pending restriction's command ID. |
| `policy.set/1` | `actor` or `*`, `action`, `target`, `rule` and any required integer `bound` |

To delegate, act as the subject of a delegable parent and name that parent.
The child must keep the action, narrow or retain the target, and expire no
later than the parent. Paths have at most 16 grants. Repeated actors,
revoked or expired links, a substituted issuer and inconsistent scopes
invalidate the path. The controller checks the local caller, represented
actor and issuing chain against applicable restrictions. Expiry uses the
trusted local system clock and is exclusive.

A policy revision supersedes only the previous revision for the same actor,
action and target. A restriction in any matching scope wins. `allow` removes
a restriction in that scope and cannot create a grant. `deny` blocks use.
The bootstrap administration path remains available for corrective changes.

| Additional rule | Meaning in this release |
| --- | --- |
| `live_revocation` | `bound` gives the maximum delay in milliseconds, including zero for immediate stop. The rule is recorded and affected actions are refused. |
| `retention_limit` | A positive `bound` in seconds requires enforced disposal. Copies requiring it are refused. |
| `managed_key` | A separately managed encryption key is required. Copies requiring it are refused. |

The last two rules apply to `export` and `backup`. Exports require current
read and export permission and explicit `--include-protected`. Backups also
check catalog access and all included read and export scopes. Create either
copy as a **new sibling of the controller home** under the same private
parent. The default assumes operator-managed retention and volume keys.
The controller does not establish volume encryption, manage keys, erase
external copies or revoke access to files already released. Use a restrictive
policy if those assumptions cannot be met.

## Trace a decision

`governance audit` reads protected, create-only decision files in the
checkpoint store's `access/` directory. Each decision names the authenticated
source, intended installation and generation, previous database head, actor,
action, outcome and time. Permission checks record grant and policy revisions.
For new writes, the ordered `checks` array binds the checks on the writing
connection since its previous transaction to its digest and preceding head, including separate
delegation, reassessment and dispatch decisions. Audit rows show the
linked transaction sequence and decision where available. A denial entry
records the rejection. A null link can mean an independent query, replay,
a transaction that never committed, or a historical check. A permitted
check alone proves no effect. Use the committed receipt and operation history to determine what happened. Read-only queries
also require writable audit storage. The controller verifies the decision
references attached to database history. Completeness of the separate
read audit depends on independently administered append-only storage.

`governance affected --grant ID --revision N` and
`governance affected --policy N` identify decisions, assignments and operations.
The controller reassesses issued and active assignments on authority changes and retains
earlier decisions. A surviving grant may support a fresh decision. A denied
decision leaves any unconfirmed operation unresolved. `stop_verified` remains
false for the provider. Authority loss can interrupt a live adapter wait.
During [concurrent execution](implementation.md#concurrent-execution)
the controller restores the represented actor before each decision.
Each active assignment keeps its original expiry. A shorter fallback
or a denial fences the assignment even if another grant later becomes
available. Policies requiring a guaranteed revocation delay continue to
block execution.

## Recover a missing restriction audit

If access file creation fails while the controller and control channel remain
healthy, verified cancellations, exact grant revocations and policy denials
still take effect. The command receipt's `restriction` identifies the initiator,
scope, controller revision and enforcement outcome. `recording` is `pending`
if any required access write failed, or `recorded` otherwise. The controller
retains the receipt in its existing transaction history. A fence closes
admission. Only separate termination evidence can establish cessation.

Of the policy rules, only a new `deny` can take effect with a pending
access record. Applying `live_revocation`, `retention_limit`, `managed_key`
or `allow` still requires a successful access write. Existing policies
continue to apply during the outage.

When the supervisor receives the restriction on its active control channel,
the direct stop record or sealed allocation teardown includes a `restriction`
with the same `command_id`, `initiator`, `scope` and `revision` as the receipt.
The supervisor records its own observed effect, `admission_closed`. Check the
separate local or transport observations for evidence of termination. Older
journals and stops without a matching control message can lack this field.
Journal acknowledgement and backup retain the original evidence.

If a direct supervisor receives a verified stop during initial confirmation,
the journal ends with `accepted` followed by `stop`. The stop carries the
activation's `authority_revision` and the newer restriction. No dispatch intent
was issued. Cessation remains unconfirmed.

Revocation reassesses the whole assignment. `enforcement.fenced` identifies
assignments that lost authority or could not record a changed permission path.
`enforcement.incomplete` identifies incomplete reassessment records. For these,
`last_decision_permitted` in `governance affected` describes the last indexed
decision. Check the assignment state and reason as well. Unchanged verified
paths keep their existing limits. Grants and new dispatch still require
successful access writes.

After restoring access storage, run `governance audit` as the administrator.
Inspect `pending_restrictions`, including any command whose reply was lost.
For each entry, check the affected operations and supervisor evidence, then
submit a fresh command using the original restriction ID.

```sh
echo '{"schema":"restriction.reconcile/1","command":"ORIGINAL_COMMAND_ID"}' > "$change"
"$app" governance apply "$change"
"$app" governance audit
```

The controller checks the retained effect and records reconciliation separately.
Replaying the original command returns its historical outcome subject to current
read permissions. Restart and replacement grants leave pending restrictions in
force. A pending revocation blocks fresh use of the affected permissions,
including non-execution actions and wildcard delegations that cover a suspended
target. Independent scopes and the custodian's recovery permissions remain
subject to their usual checks. Reconciliation never reopens cancelled work,
renews a fenced assignment or releases an uncertain reservation. New work
requires current authority.
Missing prior evidence, broken ownership and incomplete history publication
remain subject to the existing integrity and recovery checks.

## Review an inference or tool request

`governance check FILE` accepts a [call scope](../wire/src/authority.rs)
with `schema` set to `call.scope/1`, `action` set to `inference` or `tool`,
a logical `destination`, a pending or running `run`, its workload `activity`,
a fresh `operation` ID, `parameters_sha` for the exact proposed request
bytes and `expires` within the next 30 seconds. The scope must fit the
execution and service grants. The operation ID is pinned to the original
scope and identity. A repeat checks current permission again.

The response separates `controller_authorized`, `admitted`, `forwarded` and
`operational`. Only the first can be true. The review accepts a digest and
cannot verify the underlying parameters or forward a call. Admission must
revalidate the scope and reserve resources. A supervisor must independently
activate the assignment, enforce the authorized interval and verify any
stop. An adapter must recompute the digest, check the actual destination and
current per-call authority, and correlate effects and usage for settlement.
No review file or decision digest is a bearer credential.

# Governed single-agent execution

Vertical Test 2 runs a serial agent within one registered experiment. The
[executor module](../methods/repair/src/lib.rs) owns the prompt, action
grammar, context selection and stopping rule. The
[controller](../src/inference/agent.rs) accepts a generation request, a
bounded string for the installed tool or a final submission. The controller
has no SQL parser, model-specific action parser or VM credentials in its
method contract. This release supports one task with one output, one engine
and one tool. The example repairs a latest-reading query.

## Try it locally

Build the controller and modules per the [build instructions](../README.md#build).
Run the following from the repository root with Python 3.11 or newer.

```sh
python -I -B -m unittest discover -s tests -p test_agent.py -v
python -I -B tools/measure_agent.py --pairs 4 --generations 6
```

The test uses a counting loopback model fixture and synthetic SQL.
It exercises the release controller, isolated roles, actual service
adapters and a read-only, in-memory SQLite worker. **Run model-generated
SQL only in a disposable environment.** The worker's authorizer, statement
limits and progress handler are additional controls. They cannot isolate
the database engine from its host.

## Bind a private deployment

1. Create a private home and independent checkpoints. Bind the release
   module with `bind repair.1 /absolute/path/method_repair.wasm --checker-key`.
   Preserve this method-only binding for later offline checks.
2. Add the [chat binding](inference.md#configure-the-path) and a top-level
   `tool` to a private copy. Set the allowed request count for the whole
   experiment and `max_tokens` at least as high as the resolved per-call
   `limit`. Use a protected, pinned command channel to trusted adapters.
   Verify deployed code separately. The example below illustrates a local
   test binding for **synthetic data only**.

```json
{
  "tool": {
    "program": "/usr/bin/python3",
    "args": ["-I", "-B", "/opt/adapter/tool.py", "development-db",
             "/private/journal", "/usr/bin/python3", "-I", "-B",
             "/opt/worker/query.py"],
    "dependencies": ["/opt/adapter/tool.py", "/opt/adapter/chat.py",
                     "/opt/worker/query.py"],
    "destination": "development-db",
    "calls": 6,
    "timeout_ms": 5000
  }
}
```

3. Keep [tool.py](../adapters/tool.py) beside [chat.py](../adapters/chat.py).
   Give both a common private journal, inaccessible to the worker. Use
   a fixed worker command with independent lifetime, output, memory and
   descendant limits. Only the adapter receives the private activation.
   Only the UTF-8 body goes to worker stdin. The sample adapter buffers the
   trusted worker's output before checking its size. Never configure a
   shell or general command interpreter as the worker.
4. Copy the [definitions](../examples/repair/definitions.json) privately.
   Match the engine model and both logical destinations to the installation.
   Reference the engine first, then the tool. Give changed definitions new
   revisions. Register them, plan and start with the
   [preview](../examples/repair/preview.json) and [key](../examples/repair/key.json)
   as in the [chat walkthrough](inference.md). Keep the returned experiment
   ID, run ID, profile, preview digest and build identities.
5. Use [governance](governance.md#delegation-and-policy) to create a
   `kind: agent` actor with the researcher role. For each row below issue
   a representation and grant with suitable expiry. The single trusted
   account invokes the controller on behalf of the actor. The agent
   receives neither a login nor permission to choose its identity.

| Action | Target |
| --- | --- |
| `resume`, `execute`, `read` | Experiment ID |
| `inference` | Engine destination |
| `tool` | Tool destination |

Use the private installed profile, home and checkpoints. Substitute the actual
IDs. The following split leaves publication and evaluation to the trusted
owner. To use a separate evaluator, publish first with execution permission,
then give the evaluator only resume and evaluation authority.

```sh
"$app" --profile "$installed" --on-behalf-of coder experiment resume EXP --steps 1
"$app" experiment show EXP
"$app" --profile "$installed" experiment resume EXP --steps 3
"$app" show RUN
"$app" experiment obligations EXP
"$app" integrity
"$app" export RUN "$private/export" --include-protected
"$app" --profile "$method" check "$private/export" --expect SEAL
python -I -B tools/audit_method.py "$private/export" --expect SEAL --journal "$journal"
```

Read `SEAL` from the trusted run's `record_sha`. A CLI receipt alone
establishes acceptance of the command. Check outcomes and open operations
before advancing. On a failed run the agent ledger and protected journals
can be the only per-call evidence. Archive them before retiring a guest.

## What crosses each boundary

The first executor message contains the visible plan. Each subsequent
invocation starts a fresh supervised Wasm instance with the plan and an
ordered `turns` array of `{action, result}`, both strings. An executor reply
can request `generate` with the same bounded generation as chat, or
`tool` with a nonempty UTF-8 string up to 32,768 bytes. A submission
requires at least one inference and an empty event list. The controller
inserts its own events and applies the ordinary handoff limits. The example
asks to inspect a fixture, then accepts `TEST` followed by SQL or `SUBMIT`
for the last tested query. A malformed model action fails the harness.

The controller derives the actor from the authorized invocation. The parent
operation binds the original request and task. Each continuation has a fresh
dispatch decision and a checked message digest. Before launching an adapter,
the controller assigns a new child operation and assignment, links the
parent and sequence, checks execution and destination grants, and reserves
the call in one transaction. The adapter journals the offer and returns a
one-use challenge. Activation checks both permissions again, binds the
exact body digest and lease, and commits before sending the body. The
adapter recomputes the digest. The controller validates a response against
the child, offer, request, limits and text digest before settling it.
Workload events and prospective governance checks cannot authorize calls.

The sample tool protocol uses `tool.assign/1`, `tool.accept/1` and
`tool.activate/1` with the chat exchange fields except model and token
limit. The single `tool.result/1` returns operation, offer and parameter
digests, elapsed microseconds, text and its SHA-256. Use
`experiment show` to join `agent_calls` to operations, assignments,
inference usage and the two budgets. Each child has its own indexed
authority. A logical tool count covers a single invocation irrespective
of its application-level result.

## Evidence, limits and recovery

- The call budgets cover all repetitions and retries in the experiment.
  The loop checks a 64-call ceiling and a five-minute elapsed limit before
  starting another turn. This is a turn admission cutoff. A final turn or
  storage wait can extend past it. Individual adapter leases are at most
  30 seconds. Token usage is provider-reported. There is no hard total
  token or monetary cap.
- The controller yields its writer during offer and response waits. A
  separate operation lock excludes competing recovery. Cancellation or
  revocation can interrupt a wait. Wasm and publication still serialize
  writes. Mandatory live stop bounds remain unsupported.
- Cancel with `experiment cancel EXP`. After a crash inspect the original
  command and resume with a new command ID and the original installation.
  A staged result can finish publication. Otherwise recovery interrupts
  the harness and preserves settled calls. It never reruns a prior turn.
  Pre-activation failure returns the reservation. Unconfirmed activated
  effects keep their commitments. Use [late inference reconciliation](inference.md#reconcile-a-terminal-run)
  with the **child** ID. A late reply cannot change the submitted artifact.
- An uncertain tool effect holds the installation's tool capacity. No
  generic tool status, manual release or automatic replay exists. Preserve
  the journal and contain the environment externally. VM retirement and
  charge settlement are separate claims.
- The Wasm assessor and checker compare the observed development rows for
  the submitted query with the key. The independent Python audit checks
  journal responses, actions, submission and that calculation without
  executing SQL. Acceptance on unseen data requires a separate evaluator
  using the sealed bytes, protected cases and a fresh environment. Keep
  that report linked to the run, source hash and seal. The controller
  records neither deployment qualification nor implementation independence
  from a passing development test.

## Measuring cumulative cost

Each sealed `agent.observation/1` gives the service interval and five
controller offsets in microseconds from one monotonic clock. In order they
mark turn start, executor return, reservation commit, adapter return after
reopening, and settlement commit. `reacquire_us` contains the two writer
reacquisition durations inside the adapter interval, including lock waits,
full history verification and actor restoration. Never add nested times to
the total. The tool measures worker execution, while chat measures the POST
through response receipt. The remaining time includes launch, discovery,
transport, journal writes, durable decisions and harness work.

[The timing control](../tools/measure_agent.py) alternates direct and
governed order, replays identical requests and checks results and charges.
Direct uses a fresh Python HTTP client with discovery or the same SQL worker.
It omits the harness, adapter journal and controller. The governed arm times
a one-step resume through sealing. Planning, collection of the export and
subsequent publication and assessment are outside it. Retain signed
differences and compare like positions in the trajectory across history
sizes. Use a single longer pair to study growth within a run. Repeated test
actions here are synthetic load, independent of live agent quality.

Each completed call adds three transactions and normally five decisions.
Two full writer reopens per call make repeated prefix verification grow
with prior history. Summing a linear per-call verification cost over a
growing trajectory can give quadratic cumulative work. This is a consequence
of the current writer protocol. A proposed optimization must preserve checks
for changed historical evidence, ownership, grants, revocation and unfinished
publication. An unchanged database head alone cannot establish those facts.
Keep measurements, private configuration and operational reports outside
the public checkout.

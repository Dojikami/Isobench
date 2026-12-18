# Qualify concurrent work and recovery

Use the same release, modules and reviewed bindings throughout a trial.
Keep deployment records and results private. Record the configuration digest,
binary and source identities, observations, command receipts and evidence
hashes with the trial. An installation can enforce its own position count.
It cannot infer that a service has spare physical capacity from this count.

## Establish the boundary

1. Check the deployed identity, service limits, other users, unresolved holds
   and approved workload ceiling. Count occupied capacity across installation
   boundaries before assigning the test share. Stop if ownership or spare
   capacity is uncertain. Use one disposable guest at a time.
2. Require [scope-matched reviews](admission.md) for enforcement and
   observation. Test missing and partial reviews and an unsupported control
   bound before supplying complete evidence. A rejected plan must prevent
   dispatch. Keep local fixtures separate from deployment evidence.
3. Pin an independent cessation observer before planning. Establish how to
   verify its source after the workload and temporary credentials are gone.
   Keep each operation, assignment, ownership generation, request digest and
   run linked to the environment receipt. A stop request or a closed pipe
   does not establish cessation.

## Separate capacity from funding

The regression in [test_concurrent.py](../tests/test_concurrent.py) uses a
counting loopback service. Run it after the [release build](../README.md#build).

```sh
python -I -B -m unittest discover -s tests -p test_concurrent.py -v
```

For two reviewed positions and three funded requests, hold two replies
while a third admission competes. Verify capacity refusal with one free
request. Finish one operation and take its position while the other stays
active. Finish the replacement. The fourth admission now has a position
but no uncommitted request. Repeat after the peer finishes and the writer
restarts. Check exactly three service requests. Compare runs, reservations,
charges and all funding levels across each refusal.

On a deployment, identify where a delay was injected. Holding acceptance
tests reserved capacity before dispatch. Holding a completed response
tests uncertainty at the controller. Check overlap with independent
observations from the service. A connection count alone cannot establish
parallel execution of a particular pair of requests.

## Challenge recovery and measure the cost

- Revoke permission before activation. Inspect the remote journal for any
  dispatch intent. Check the refunded balance and original terminal reason.
- Withhold delivery after durable output. Cancel one trial and interrupt
  the resident writer in another. Look up the original command ID, recover
  from the same installation and reconcile from the pinned status path.
  Count dispatches independently. Check that replay preserves each terminal
  outcome, seal, assessment and child obligation.
- For a completed guest run, inspect held positions before and after a
  restart and try another admission. Verify refusal without credible
  cessation evidence. Export and independently check records and journals
  and record the [operator authorization](preservation.md#authorize-attended-retirement)
  before retiring the owned guest. Verify retirement and credential cleanup.
  Reconcile and compare the release references with the observer report.
  A retired binding cannot authorize work on a replacement guest.
- Measure refusal latency separately from the time a position remains
  unavailable. Record time spent waiting for evidence and operator actions.
  A single unconfirmed owner can block the only guest position indefinitely.
  Never clear a hold on elapsed time alone.
- Use [matched controls](agents.md) for identical requests. Report signed
  within-pair differences, observed reuse and service timings separately.
  Wall time outside a service exchange includes process startup, transport,
  supervision and storage. It cannot be attributed entirely to controller
  CPU time. Keep optional instrumentation and deliberate delays visible.

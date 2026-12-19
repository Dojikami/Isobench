# Check a held-out assessment

After the [development build and fixture fetch](../README.md#development),
run the [synthetic qualification](../tests/test_independent.py) in a private
scratch environment.

```sh
python -I -B -m unittest discover -s tests -p test_independent.py -v
```

The test builds three import-free Wasm roles against the shared messages.
The [executor](../tests/fixture/src/lib.rs) publishes two supplied arithmetic
rules. Both fit the public example. The experiment's separate answer file
holds two unseen cases per task. The test independently calculates the
request digest from the visible plan alone and the approval scope from the
plan and protected key. Removing one held-out case invalidates the approval.

The [assessor](../tests/fixture/examples/affine_assessor.rs) evaluates the
submitted coefficients directly. The [checker](../tests/fixture/examples/affine_checker.rs)
solves for the slope from each expected answer and verifies the findings.
The negative control truncates the assessor's predictions to eight bits.
On the wider cases the checker disputes that assessment, leaving both
judgments inconclusive. Correcting the assessor reuses the original handoff
and generates new [evaluation records](evaluation.md).

The owner exports the protected submission. A Python audit checks the
record, report, manifest and object digests and recomputes the predictions
by repeated addition on the preserved bytes. A represented reviewer can
bind that evidence to one report and method. The same reviewer is refused
an export without a separate grant. Check the
[work measurement](measurement.md#count-verified-work) before and after this
review. The corrected report initially lacks independent eligibility. Once
qualified, one task passes and one fails. Replay keeps the original cut.

The second test uses two experiments where the narrow predictions fit.
It traces the initial comparison to the affected method, challenges a
comparison mixing corrected and original selections, then reassesses and
qualifies both sides. The revised comparison and the original finding
remain separately inspectable. Revoking the reviewer's evaluation access
on one side blocks both the detail and impact queries.

The demonstration covers separate algorithms on bounded synthetic cases.
The two Wasm evaluators share the wire types, toolchain and host. The
operator controls the synthetic data, file access and represented reviewer.
The test establishes neither personnel independence nor secrecy from that
operator. It makes no statistical, live deployment or model quality claim.

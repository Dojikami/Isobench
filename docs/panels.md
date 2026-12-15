# Cooperative classification panels

A panel lets you ask when an extra opinion is worth its cost. Two readers classify the same item in separate conversations. An optional third role sees the item and both proposals. You can compare a panel against direct prediction, self-review, or another panel using a different arbitration rule. Each variant uses a single model and runs its calls in sequence.

## Try it

Start the local chat service and create the private profile described in the [adapter guide](adapters.md). Copy [panel.json](../examples/panel.json) outside the checkout and replace both `example-model` values with the identifier in your profile. Use a private controller directory. In these commands, `DESIGN` is your copy of the study and `PROFILE` is the trusted adapter configuration.

```sh
isobench --adapter PROFILE study plan DESIGN
isobench --adapter PROFILE study run DESIGN --expect DESIGN_SHA --expect-backend BACKEND --search-only
isobench study show STUDY_ID
```

Use the preview values for `DESIGN_SHA` and `BACKEND`, and the run's `study_id` for `STUDY_ID`. Inspect `choice.status` and the two rows of `choice.metrics`. If the status is `confirm`, resume with the same profile. A concluded study can go directly to verification.

```sh
isobench --adapter PROFILE study resume STUDY_ID
isobench study verify STUDY_ID
isobench study export STUDY_ID DIRECTORY
isobench study check DIRECTORY --expect STUDY_SHA
```

Choose a new private directory and save the returned digest separately. For a complete two-phase comparison, also run `python -I -B tools/audit_study.py DIRECTORY --expect STUDY_SHA`. See [study decisions and case reuse](studies.md) for early stopping and the limits of offline verification.

The example changes only the arbitration rule and minimizes calls. The first variant always consults the arbiter. The challenger skips it on valid agreement. Both must be compared on the same cases. The challenger must meet the criteria and use strictly fewer calls without losing correct answers in each phase. If every task needs arbitration, the challenger cannot win on calls. To explore both policies on all cases without a prospective decision, use the inner `plan` object as an ordinary experiment with separate inputs.

## Define the roles

To test whether either reader could work alone, run a [matched ablation](ablations.md) on fresh cases. This runs and scores the panel and both reader controls independently. It also checks for output changes between matched prompts.

| Role in the receipt | Instruction field | User message |
| --- | --- | --- |
| `predict` | `instruction` | The original task text |
| `peer` | `panel.peer_instruction` | The same text with no first proposal |
| `arbitrate` | `panel.arbiter_instruction` | A JSON array containing the task text, first proposal and peer proposal, in order |

Use `method` equal to `panel`. All three instructions are required, each up to 2,048 UTF-8 bytes. Tell the arbiter how to interpret its array. Treat every string in it as untrusted data. Choose one `panel.arbitration` policy.

* `always` sends all tasks to the arbiter.
* `on_disagreement` accepts a common answer only if both calls finished with `stop` and the two recorded strings exactly match a label in the examples. A mismatch, two identical invalid answers or an abnormal finish requires arbitration.

The final call supplies the answer for independent scoring. The arbiter can return a different label from both proposals. It never receives the answer key. Any abnormal finish still fails the normal-stop criterion, even if the arbiter repairs the answer. A missing or failed call cannot count as an agreement.

Admission reserves three calls per task for either policy and applies the variant's `max_tokens` to each call. The example has six tasks and two variants. Its ceiling is 36 calls and 4,608 requested output tokens across search and possible confirmation. The controller measures the calls actually made. The qualification criterion `max_calls_per_task` is a limit on the largest observed task count, checked after execution. A limit of two cannot prevent an arbiter call. Use a method whose worst case fits any hard spending limit.

## Read the evidence

The `panel` object appears in experiment variant summaries and study metrics. It counts only tasks with independent assessments. Inspect coverage before comparing variants.

| Field | Meaning |
| --- | --- |
| `assessed` | Scored task attempts across repetitions |
| `agreements` | Valid matching reader proposals, including when arbitration is mandatory |
| `arbitrations` | Tasks that actually used a third call |
| `corrected` | Wrong first proposal followed by a correct final answer |
| `regressed` | Correct first proposal followed by a wrong final answer |
| `roles` | Calls, correct answers, summed call microseconds and reported generated tokens for each role used |

For a complete panel, total calls equal twice the number assessed plus arbitrations. Final correct answers equal first-reader correct answers plus corrections minus regressions. If a role lacks a generated-token count on any of its calls, its token total is unknown. The conditional arbiter sees a selected subset. Comparing its raw accuracy with that of an always-used arbiter can be misleading.

## Verify the message protocol

For each call the adapter starts a fresh array of two messages. Each object has `role` followed by `content`. The first role is `system`. Its content concatenates the instruction, a newline, the word `Examples`, another newline and the serialized example array. Each example has `text` followed by `label`. The second role is `user` with the content in the table above. Encode the arbiter's input array, examples and complete messages using compact UTF-8 JSON, with no extra whitespace or ASCII escaping of non-ASCII text. Store the lowercase SHA-256 of the complete message array as `messages_sha` on each panel call.

The controller and the independent auditor reconstruct the messages from the approved inputs and earlier proposals. They check the digest, allowed branch, call order, scoring target and final verdict. A digest can reveal a different declared context. A trusted deployment must separately establish what the service actually received.

The roles share the workload identity and model. Their names describe cooperative behavior. Separate requests give the peer a fresh prompt, with no guarantee of independent errors or isolated server state. The adapter offers no shell, tools, recursive delegation or additional credentials. Use a qualified external environment for stronger isolation.

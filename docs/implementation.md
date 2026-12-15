# Implementation and qualification

## Milestones

| Increment | Working scope | Remaining qualification |
| --- | --- | --- |
| Local lifecycle | A CLI invocation admits a bounded matrix, supervises each job, collects predictions, scores independently and seals a record. | Cross-platform and power-loss tests |
| External execution | A pinned process adapter receives one scoped assignment at a time. Scripted HTTP tests cover classification, review and lost controller recovery. | Qualify isolation, inference and retirement for each new deployment |
| Analysis | Predeclared validation limits, comparisons, a fixed search rule, fresh linked repetitions and portable verification | Larger benchmarks and independent resource telemetry |
| Prospective studies | A recorded design, case reservations, search-only selection, two-arm confirmation, paired accuracy analysis and an independently auditable decision | Broader task types, randomized scheduling and cross-installation provenance |

The first implementation keeps the entire workflow executable on a developer machine. Any integration with a particular virtualization provider, private inference service or administrative account belongs outside the project.

## Decisions

**Authority and runtime.** One local OS principal owns the controller directory and chooses the trusted adapter. An experiment can supply data, model settings and thresholds. It cannot supply shell commands, programs, output paths or network destinations. A Rust executable runs in separate controller, supervisor, reference worker and evaluator processes. The contracts library defines the protocol. The controller alone opens SQLite. Supervision and evaluation are separate invocations with different inputs. The built-in path has logical separation under one OS identity and supports only trusted fixed workers. A model never receives the answer key. For hostile code, use a deployment that enforces separate identities and environments.

**Storage.** A writer holds the controller lock. Read-only clients see one SQLite snapshot. The database enables foreign keys, WAL, full synchronous writes and an explicit schema version. Short immediate transactions commit the experiment with its ordered runs, reserve a single operation, or settle a checked receipt with the corresponding activity state. A unique partial index limits outstanding operations across experiments. External calls occur outside transactions. The plan and operation files are written to temporary files, synced, published without replacement and read back. SHA-256 binds them to the database. A failed transaction can leave an unreferenced file. No automatic cleanup removes such files.

**Recovery.** Command IDs bind a plan, adapter fingerprint and reproduction parent. An identical replay returns the recorded experiment without advancing work. Use `resume` to continue. Only the controller invocation that issued a new assignment authorizes its first dispatch. The supervisor holds an operation lock, records a start marker and checks the expected runtime before launch. A saved receipt can settle a lost commit. A missing reference-worker receipt becomes an interrupted attempt. External recovery uses only the adapter's recovery entry point. An uncertain operation holds the global reservation. A timeout bounds the immediate adapter process and cannot prove cancellation on another machine.

**Protocol choices.** One bounded JSON document per process uses EOF framing. Structured hashes use the compact, fixed field order of typed Rust serialization, with bounded integer values and ordered arrays. These are version-specific fingerprints. Interoperable canonicalization, long-lived remote channels, authenticated control leases and replicated recovery logs are deferred until a deployment needs them. The controller has no network listener. A local file lock and one writer cannot fence multiple hosts or recover from a stale database restore.

**Harness.** A label task needs a model call and, optionally, one review turn. The fixed dialogue records who supplied each prediction, how many calls were made and which answer was evaluated. Roles describe the dialogue. They do not authenticate separate agents. There is no tool execution or recursive delegation. Before adopting a general agent harness, qualify its ownership, stop behavior, resource enforcement, trace completeness and recovery under lost connections with independent supervision.

## Measurement contract

Each repetition executes all variants in declaration order. The planner accepts up to eight variants, 16 repetitions, 32 tasks and 64 training examples. The combined ceilings are 32 runs, 128 calls and 65,536 requested output tokens. These caps bound requested work for one experiment. Providers and infrastructure must independently enforce spending and capacity. Unknown usage stays absent. The controller rejects reported completion counts above the per-call cap.

The majority classifier counts training labels. The nearest classifier picks the example with the most overlapping distinct lowercase alphanumeric words. Ties favor the earliest example. Each prediction is scored by exact equality of the final recorded output with the expected label. A failed workload blocks scoring. Missing, failed or cancelled results are visible in the matrix and prevent ranking.

An optional `criteria` object pins minimum validation accuracy in basis points, maximum p95 task latency in microseconds and the allowed calls per task. The task duration is the sum of the recorded serial call intervals for that task. The nearest-rank p95 is taken over all validation tasks and repetitions of a variant. It excludes provisioning, scoring and between-call time. Local intervals measure classification using a monotonic clock. External durations and usage depend on the adapter. Very short local measurements are resolution-sensitive. Incomplete coverage or varying runtime descriptions yield an inconclusive qualification. Abnormal finish reasons fail the validation gate.

`select` chooses the largest number of search hits, breaking ties by declared order. It checks that configuration against the first variant on validation cases, requiring a strict gain and any frozen qualification limits. Without a validated gain, an eligible baseline is retained. If the baseline also fails the limits, no recommendation is returned. Inputs and receipt digests accompany the decision. No configuration is promoted automatically. Search and validation use disjoint inputs in the same scheduled runs. These illustrative results do not establish statistical significance or independent prospective validation.

`compare` requires complete coverage, matching plan fields outside the variants, a matching backend fingerprint and consistent runtime and hardware descriptions. A matching label does not attest to a server's physical hardware or model revision. `reproduce` creates fresh IDs and preserves the parent. Nondeterministic services may produce different predictions.

**Prospective optimization.** The [study workflow](studies.md) gives the optimizer a search record and fixed policy. The original matrix workflow remains available for exploratory work. A study uses the same supervisor, adapter protocol and scoring checks twice. One transaction records the search choice and creates the corresponding confirmation experiment. Only the chosen challenger and the original baseline can run in that experiment. Another transaction records the decision after settlement. The CLI can reconstruct both decisions from the evidence. An explicit study ID links the design and both experiments across interruptions.

## Evidence and checks

A database references one plan under `experiments/ID` and a request and receipt for each settled operation under `operations/ID`. A portable record contains a manifest, a structured experiment record and digest-addressed objects. It includes all planned attempts and controller-visible scoring inputs. Private adapter journals, environment images, executables, administrative logs and credentials stay outside the export. Keep those separately for deployment audits and future reruns. The export can recheck scoring without executing code from the bundle. It is not a disaster-recovery backup.

Verified locally with the locked Rust build and a Python standard-library loopback test service. Tests cover complete runs, withheld labels, fresh reproduction, score reconciliation, budget and schema rejection, command conflicts, cancellation, evidence loss, export corruption, mismatched evaluations and recovery before settlement. The HTTP suite interrupts a live controller during inference, checks that the original supervisor finishes once, simulates service refusal and confirms that an uncertain timeout blocks additional dispatch. Real provider behavior and VM isolation require separate deployment qualification.

Study tests cover schema migration, normalized case reuse, a frozen choice before confirmation, rejected direct access to active child experiments, early stopping, cancellation, a search win reversed by confirmation, missing token counts, interruption during confirmation and altered recommendations with recomputed digests.

Next steps are to retain trusted resource telemetry, add explicit re-evaluation revisions, and qualify a broader tool-using agent harness before accepting untrusted code. Multi-user authorization, live revocation, independent token accounting, distributed scheduling and automatic promotion remain out of scope for this release.

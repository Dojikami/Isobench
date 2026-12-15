# Test programs on unseen tables

A `program/1` experiment measures whether a model can turn a written requirement into a working data transformation. The same controller that stores classification experiments schedules the work, seals each handoff and starts a separate evaluator. A model can request sample calculations. It cannot send code to a shell or open files, contact services or choose tests through this protocol.

## Run the example

Build with `cargo build --release --locked` and use the resulting `isobench` executable. Install Python 3.10 or newer for the example adapter and independent checks. Follow the [local service requirements](adapters.md#run-a-local-chat-experiment). Keep all data, journals and profiles outside the checkout. Adapt this profile using absolute paths and the actual port, model, runtime and device.

```json
{
  "schema": "adapter/1",
  "program": "/usr/bin/python3",
  "args": [
    "-I", "-B", "/path/to/Isobench/adapters/programs.py",
    "8000", "example-model", "runtime-revision", "device-description",
    "/private/location/program-journal"
  ],
  "dependencies": [
    "/path/to/Isobench/adapters/programs.py",
    "/path/to/Isobench/adapters/loopback.py"
  ]
}
```

The first script runs the program harness. It imports the second for transport and recovery. Pin both files. This adapter accepts one model identity and needs a separate profile from the classification example. It trusts the operator, both scripts and the service. Running a fresh process on the same OS account does not provide VM isolation.

Copy [program.json](../examples/program.json) to a private location and set both model names. Use the profile and copy in place of `PROFILE` and `PLAN`. Read the two fingerprints from the preview and use the returned experiment ID in later commands.

```sh
isobench --adapter PROFILE plan PLAN
isobench --adapter PROFILE run PLAN --expect PLAN_SHA --expect-backend BACKEND --steps 1
isobench --adapter PROFILE resume ID
isobench verify ID
isobench qualify ID
isobench export ID BUNDLE
isobench check BUNDLE --expect EXPORT_SHA
python -I -B tools/audit_export.py BUNDLE --expect EXPORT_SHA
python -I -B tools/program_report.py BUNDLE --expect EXPORT_SHA --output REPORT.md
```

Choose new paths for the bundle and Markdown report. Keep the export digest separately. The Python tools require complete coverage and the matching checkout, including the fixed [language instructions](../contracts/src/program/manual.txt). The report includes task and configuration IDs and excludes prompts and generated text. Treat it as private. The full export includes answers and model output.

The example compares two problems under two policies over two repetitions. The order reverses on the second repetition. The ceiling is four runs, twenty calls and 10,240 requested generated tokens. The first step pauses after a build, before grading. To exercise the same plan without a model server, use the [scripted integration tests](../tests/test_programs.py) after `cargo build --locked`.

## Define a problem

* The brief contains an ID, a requirement, ordered column names and a sample with input `rows` and `expected` output. The sample shows at least one output row. Input tables have one to eight columns and at most eight sample rows.
* Supply two to eight distinct hidden fixtures per problem. A hidden input can be empty or contain up to 64 rows. No input table can repeat within the problem. Expected tables share the sample output width and cannot have more rows than the input. Row order matters. Admission checks shapes and ranges. Independently check the answers and confirm that a legal pipeline can solve the problem.
* A plan contains one to eight problems, one to eight configurations, one to sixteen repetitions and mandatory qualification criteria. Each configuration specifies `direct` or `interactive`, a model, an instruction and a cap of 1–2,048 generated tokens per call. Shared limits are 32 runs, 128 calls, 65,536 requested generated tokens, 128 KiB per normalized plan and 1–1,200 seconds per assignment. A deployment can enforce lower limits.
* The first configuration is the comparison baseline. Keep model, instruction and decoding settings fixed to compare policies. The policy instructions and available budgets differ. Rotation distributes schedule positions evenly when the number of repetitions is a multiple of the configuration count. This is a deterministic schedule.

Hidden means withheld from the builder in this run. The controller and trusted evaluator can read the fixtures. Public examples and reused tables cannot establish novelty. The controller registers problem text in its existing material history. It does not track semantic overlap or enforce fresh tables across experiments. Program experiments do not support classification search or `study` optimization.

## How an agent interacts

Each problem starts a new conversation. The system message combines the configuration instruction, the fixed Table/1 manual and a policy. The user sends the brief as compact JSON. For example, this action calculates extension amounts and sums them by the first column.

```json
["test", ["derive", "mul", 1, 2], ["group", 0, "sum", 3]]
```

Each action contains a verb followed directly by 1–12 instruction arrays. Every action starts from the original table. Use zero-based indices into the current columns. The [manual](../contracts/src/program/manual.txt) defines filtering, integer arithmetic, grouping, stable sorting, projection and row limits. Rows never multiply. Each table has at most 12 columns and integer magnitudes up to one billion. Group sums are bounded after the complete group is reduced. A bad operation or out-of-range result gives `invalid` or `overflow`, even if a later step could discard it.

* **Direct** has one chance to use `submit`.
* **Interactive** has up to four calls. It must issue a recognized `test` or `preview` action before submitting. A preview returns sample output. A test also returns an exact-match Boolean. An invalid instruction inside a recognized probe still yields feedback. The next user message contains a JSON pair of the result and turns remaining. It never includes hidden results.
* A recognized `submit` after the required probe ends work, including when its instructions are invalid. A premature submission consumes a turn. A malformed action or a finish reason other than `stop` also consumes a turn and receives invalid feedback. There is no automatic repair of Markdown, extra nesting or truncated text. Exhausting the budget leaves the task unsubmitted.

Use plain JSON arrays with unescaped lowercase operation names and decimal integers. The parser limits output to 4,096 UTF-8 bytes, at most 13 opening brackets, and the ASCII characters in the grammar. Negative zero, exponent notation and digit runs longer than ten are rejected. The transport declines provider-native tool calls. The model can only request operations using the text protocol.

## Read a trajectory

```sh
isobench trace BUNDLE --expect EXPORT_SHA --variant interactive --repetition 1 --task stock
isobench trace BUNDLE --expect EXPORT_SHA --variant interactive --repetition 1 --task stock --rows rows.json
```

The second command accepts an input file such as `[[1,5,9],[2,1,1],[3,0,5]]`. A correct shortage program returns `[[3,5],[1,4]]`. The command verifies the sealed record first. It can apply a submitted transformation locally to up to 64 new rows with the original column count. This optional `ungraded` result never changes the original assessment. No adapter, model or controller database is used.

The trace includes calls, reconstructed messages, fixtures, observed tables or diagnostics and matches by turn. Test zero is the visible sample. A final feedback message with zero turns remaining describes exhaustion and was never sent for another inference. Only a submission matching the sample and **all** hidden outputs earns one acceptance. First-draft accuracy asks how often the first candidate transformation produced every correct table, regardless of its verb. A repair converts a first miss into an acceptance. A loss includes an initially successful preview left unsubmitted. A sample-only submission passed the demonstration and missed at least one hidden case. Missing submissions earn zero hidden matches. Intermediate diagnostics never select a winner.

`qualify` applies the declared acceptance threshold, worst call count and nearest-rank p95 of the summed model-call durations per problem. Timing excludes provisioning, grading and tool computation. Provider token totals are unknown if any contributing count is missing. Abnormal stops fail the affected qualification. Incomplete matrices have no aggregate program report rows. With inconsistent runtime or hardware or any abnormal stop, the report withholds paired comparisons. Each measured contrast compares accepted counts by distinct problem against the baseline, with a two-sided exact sign test excluding ties. Small examples provide limited evidence. Different configurations can vary in more than one respect.

Use `reproduce` and `compare` as in the [lifecycle guide](../README.md#keep-and-repeat-a-record). A reproduction repeats the sealed cases. A separate experiment is needed for new tasks.

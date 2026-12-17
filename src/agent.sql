-- Keep the existing single active method operation. It can supervise one
-- outstanding child. Each child gets its own assignment and authorization.
DROP INDEX single_operation;
CREATE UNIQUE INDEX single_operation ON operations(state)
 WHERE state='running' AND action NOT IN ('inference','tool');
CREATE UNIQUE INDEX single_call ON operations(state)
 WHERE state='running' AND action IN ('inference','tool');
CREATE TABLE tool_budgets(
 experiment TEXT PRIMARY KEY REFERENCES experiments,
 destination TEXT NOT NULL, calls INTEGER NOT NULL CHECK(calls>=0)
) STRICT;
CREATE TABLE agent_calls(
 operation TEXT PRIMARY KEY REFERENCES operations,
 parent TEXT NOT NULL REFERENCES operations, seq INTEGER NOT NULL CHECK(seq>0),
 experiment TEXT NOT NULL REFERENCES tool_budgets,
 parameters_sha TEXT NOT NULL,
 -- Only tools use this allocation. Inference retains its original ledger.
 tool_allocation TEXT CHECK(tool_allocation IN ('reserved','consumed','returned','unresolved')),
 offer_sha TEXT, result_sha TEXT, elapsed_us INTEGER CHECK(elapsed_us>=0),
 UNIQUE(parent,seq)
) STRICT;
CREATE INDEX funded_tools ON agent_calls(experiment,tool_allocation);
CREATE UNIQUE INDEX unresolved_tool ON agent_calls((1)) WHERE tool_allocation IN ('reserved','unresolved');

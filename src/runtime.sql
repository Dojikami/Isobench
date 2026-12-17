-- A destination is one operator-defined exclusive resource. Retain
-- installation-wide exclusion for unresolved pre-upgrade reservations.
DROP INDEX single_inference_slot;
DROP INDEX single_tool_slot;
ALTER TABLE inference_calls ADD COLUMN resource TEXT;
ALTER TABLE agent_calls ADD COLUMN tool_resource TEXT;
CREATE UNIQUE INDEX held_inference_resource ON inference_calls(resource) WHERE slot='held';
CREATE UNIQUE INDEX held_tool_resource ON agent_calls(tool_resource) WHERE tool_slot='held';
CREATE INDEX active_assignments ON assignments(id) WHERE state IN ('issued','active');

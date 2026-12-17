-- A slot can be released while accounting remains open, or vice versa.
DROP INDEX unresolved_tool;
ALTER TABLE agent_calls ADD COLUMN tool_slot TEXT CHECK(tool_slot IN ('held','released'));
UPDATE agent_calls SET tool_slot=CASE WHEN tool_allocation IN ('returned','consumed')
 THEN 'released' ELSE 'held' END WHERE tool_allocation IS NOT NULL;
CREATE UNIQUE INDEX single_tool_slot ON agent_calls((1)) WHERE tool_slot='held';

-- No synthetic observations for historical calls or interrupted intervals.
ALTER TABLE agent_calls ADD COLUMN reserved_revision INTEGER;
ALTER TABLE agent_calls ADD COLUMN activated_revision INTEGER;
ALTER TABLE agent_calls ADD COLUMN observed_revision INTEGER;
ALTER TABLE agent_calls ADD COLUMN controller_us TEXT;
ALTER TABLE agent_calls ADD COLUMN reacquire_us TEXT;

CREATE TABLE tool_evidence(
 operation TEXT NOT NULL REFERENCES agent_calls,
 revision INTEGER NOT NULL, command TEXT NOT NULL UNIQUE,
 terminal TEXT NOT NULL CHECK(terminal IN ('completed','cancelled','failed','prevented')),
 source_sha TEXT NOT NULL, report_sha TEXT NOT NULL,
 slot_available INTEGER NOT NULL CHECK(slot_available IN (0,1)),
 settlement TEXT CHECK(settlement IN ('consumed','returned')),
 observed INTEGER NOT NULL,
 PRIMARY KEY(operation,revision), UNIQUE(operation,report_sha)
) STRICT;

-- Interim schema 906 duplicated the existing activity indexes.
DROP INDEX IF EXISTS activity_operations;
DROP INDEX IF EXISTS experiment_activities;
CREATE TABLE supervisor_checkpoints(
 operation TEXT PRIMARY KEY REFERENCES operations,
 seq INTEGER NOT NULL CHECK(seq IN (2,4)), head TEXT NOT NULL
) STRICT;

-- One append-only fact ledger. A positive availability report can
-- establish capacity without establishing any terminal outcome or usage.
CREATE TABLE effect_evidence(
 operation TEXT NOT NULL REFERENCES operations,
 revision INTEGER NOT NULL, command TEXT NOT NULL UNIQUE,
 terminal TEXT CHECK(terminal IN ('completed','cancelled','failed','prevented')),
 source_sha TEXT NOT NULL, report_sha TEXT NOT NULL,
 slot_available INTEGER NOT NULL CHECK(slot_available IN (0,1)),
 settlement TEXT CHECK(settlement IN ('consumed','returned')),
 observed INTEGER NOT NULL,
 PRIMARY KEY(operation,revision), UNIQUE(operation,report_sha),
 CHECK(terminal IS NOT NULL OR (slot_available AND settlement IS NULL))
) STRICT;
INSERT INTO effect_evidence SELECT * FROM inference_evidence ORDER BY rowid;
INSERT INTO effect_evidence SELECT * FROM tool_evidence ORDER BY rowid;
DROP TABLE inference_evidence;
DROP TABLE tool_evidence;
CREATE INDEX effect_sources ON effect_evidence(source_sha);

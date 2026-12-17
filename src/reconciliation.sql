-- A request commitment can survive release of the local inference slot.
DROP INDEX single_inference_slot;
ALTER TABLE inference_calls ADD COLUMN slot TEXT NOT NULL DEFAULT 'held'
 CHECK(slot IN ('held','released'));
UPDATE inference_calls SET slot='released' WHERE allocation IN ('consumed','returned');
CREATE UNIQUE INDEX single_inference_slot ON inference_calls((1)) WHERE slot='held';

-- Append only. Keep original disposition, operation and attribution intact.
CREATE TABLE inference_evidence(
 operation TEXT NOT NULL REFERENCES inference_calls,
 revision INTEGER NOT NULL, command TEXT NOT NULL UNIQUE,
 terminal TEXT NOT NULL CHECK(terminal IN ('completed','cancelled','failed','prevented')),
 source_sha TEXT NOT NULL, report_sha TEXT NOT NULL,
 slot_available INTEGER NOT NULL CHECK(slot_available IN (0,1)),
 settlement TEXT CHECK(settlement IN ('consumed','returned')),
 observed INTEGER NOT NULL,
 PRIMARY KEY(operation,revision), UNIQUE(operation,report_sha)
) STRICT;

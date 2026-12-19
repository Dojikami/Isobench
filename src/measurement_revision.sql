-- M14 recorded conflicts and breaks even when it missed the admission hold.
-- Repair only the affected experiment. Retain the original sources and receipts.
UPDATE collection_profiles SET blocked='essential_loss'
 WHERE blocked IS NULL AND EXISTS (
    SELECT 1 FROM observation_sources s
    WHERE s.experiment=collection_profiles.experiment
      AND json_extract(CAST(s.definition AS TEXT),'$.priority')='essential'
      AND (s.broken=1 OR EXISTS (
          SELECT 1 FROM observations o WHERE o.experiment=s.experiment
          AND o.source=s.id AND o.disposition='conflict'))
 );

-- Revision one keeps the original proof bytes. Its review time was not recorded.
ALTER TABLE evaluation_qualifications RENAME TO original_qualifications;
CREATE TABLE evaluation_qualifications(
 evaluation TEXT NOT NULL REFERENCES evaluations, reviewer TEXT NOT NULL REFERENCES actors,
 report_sha TEXT NOT NULL, proof BLOB NOT NULL, revision INTEGER NOT NULL CHECK(revision>0),
 reviewed_at INTEGER, PRIMARY KEY(evaluation,revision)
) STRICT;
INSERT INTO evaluation_qualifications(rowid,evaluation,reviewer,report_sha,proof,revision)
 SELECT rowid,evaluation,reviewer,report_sha,proof,1 FROM original_qualifications;
DROP TABLE original_qualifications;

-- Decisions and lineage share the controller transaction and recovery journal.
CREATE TABLE analysis_revisions(
 id TEXT PRIMARY KEY, experiment TEXT NOT NULL REFERENCES experiments,
 name TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>0),
 previous TEXT UNIQUE REFERENCES analysis_revisions,
 actor TEXT NOT NULL REFERENCES actors, sha TEXT NOT NULL, body BLOB NOT NULL,
 UNIQUE(experiment,name,revision),
 CHECK((revision=1)=(previous IS NULL))
) STRICT;
CREATE TABLE analysis_inputs(
 analysis TEXT NOT NULL REFERENCES analysis_revisions,
 experiment TEXT NOT NULL REFERENCES experiments, measurement TEXT NOT NULL REFERENCES measurements,
 PRIMARY KEY(analysis,experiment), UNIQUE(analysis,measurement)
) STRICT;
CREATE INDEX dependent_analyses ON analysis_inputs(measurement,analysis);
CREATE TABLE measurement_dependencies(
 measurement TEXT NOT NULL REFERENCES measurements, kind TEXT NOT NULL, reference TEXT NOT NULL,
 PRIMARY KEY(measurement,kind,reference)
) STRICT;
CREATE INDEX dependent_cuts ON measurement_dependencies(kind,reference,measurement);

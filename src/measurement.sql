-- No observations, qualifications or clocks are inferred by migration.
CREATE TABLE collection_profiles(
 experiment TEXT PRIMARY KEY REFERENCES experiments,
 maximum INTEGER NOT NULL, reserve INTEGER NOT NULL CHECK(reserve BETWEEN 1 AND maximum),
 used INTEGER NOT NULL DEFAULT 0 CHECK(used BETWEEN 0 AND maximum), blocked TEXT
) STRICT;
CREATE TABLE observation_sources(
 experiment TEXT NOT NULL REFERENCES collection_profiles, id TEXT NOT NULL,
 collector TEXT NOT NULL REFERENCES actors, previous TEXT, definition BLOB NOT NULL,
 through INTEGER NOT NULL DEFAULT 0, high INTEGER NOT NULL DEFAULT 0,
 tail INTEGER, broken INTEGER NOT NULL DEFAULT 0,
 PRIMARY KEY(experiment,id), UNIQUE(experiment,previous),
 FOREIGN KEY(experiment,previous) REFERENCES observation_sources(experiment,id),
 CHECK(through BETWEEN 0 AND high AND (tail IS NULL OR high<=tail))
) STRICT;
-- Only the first payload is accepted. Contradictions remain independently indexed.
CREATE TABLE observation_batches(
 experiment TEXT NOT NULL, source TEXT NOT NULL, artifact TEXT NOT NULL,
 size INTEGER NOT NULL, clock TEXT NOT NULL, received_ns TEXT NOT NULL,
 received_at INTEGER NOT NULL, prepare_us TEXT NOT NULL,
 PRIMARY KEY(experiment,source,artifact),
 FOREIGN KEY(experiment,source) REFERENCES observation_sources
) STRICT;
CREATE TABLE observations(
 experiment TEXT NOT NULL, source TEXT NOT NULL, seq INTEGER NOT NULL,
 sha TEXT NOT NULL, artifact TEXT NOT NULL, offset INTEGER NOT NULL, length INTEGER NOT NULL,
 disposition TEXT NOT NULL CHECK(disposition IN ('accepted','delayed','conflict')),
 operation TEXT REFERENCES operations, PRIMARY KEY(experiment,source,seq,sha),
 FOREIGN KEY(experiment,source,artifact) REFERENCES observation_batches
) STRICT;
CREATE UNIQUE INDEX first_observation ON observations(experiment,source,seq) WHERE disposition<>'conflict';
CREATE INDEX observation_operation ON observations(operation);
CREATE TABLE observation_gaps(
 experiment TEXT NOT NULL, source TEXT NOT NULL, first INTEGER NOT NULL, last INTEGER NOT NULL,
 reason TEXT NOT NULL, priority TEXT NOT NULL, CHECK(last>=first),
 PRIMARY KEY(experiment,source,first), FOREIGN KEY(experiment,source) REFERENCES observation_sources
) STRICT;
-- Automatic controller receipt boundaries. A new process has a new clock.
CREATE TABLE controller_times(
 activity TEXT NOT NULL REFERENCES activities, event TEXT NOT NULL,
 clock TEXT NOT NULL, t_ns TEXT NOT NULL, PRIMARY KEY(activity,event)
) STRICT;
CREATE TABLE evaluation_qualifications(
 evaluation TEXT PRIMARY KEY REFERENCES evaluations, reviewer TEXT NOT NULL REFERENCES actors,
 report_sha TEXT NOT NULL, proof BLOB NOT NULL
) STRICT;
CREATE TABLE metrics(
 experiment TEXT NOT NULL REFERENCES experiments, name TEXT NOT NULL, revision INTEGER NOT NULL,
 sha TEXT NOT NULL, definition BLOB NOT NULL, PRIMARY KEY(experiment,name,revision)
) STRICT;
CREATE TABLE measurements(
 id TEXT PRIMARY KEY, experiment TEXT NOT NULL, name TEXT NOT NULL, revision INTEGER NOT NULL,
 inputs TEXT NOT NULL, artifact TEXT NOT NULL, FOREIGN KEY(experiment,name,revision) REFERENCES metrics
) STRICT;
CREATE INDEX metric_history ON measurements(experiment,name,revision);
CREATE TABLE measurement_sources(
 measurement TEXT NOT NULL REFERENCES measurements, experiment TEXT NOT NULL, source TEXT NOT NULL,
 PRIMARY KEY(measurement,source), FOREIGN KEY(experiment,source) REFERENCES observation_sources
) STRICT;
CREATE INDEX affected_measurements ON measurement_sources(experiment,source);

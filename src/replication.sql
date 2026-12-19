-- Replication references a frozen local plan. Executions and retries belong
-- to the new experiment, never to the original retry chain.
CREATE TABLE replications(
 experiment TEXT PRIMARY KEY REFERENCES experiments,
 source TEXT NOT NULL, revision INTEGER NOT NULL, preview TEXT NOT NULL,
 CHECK(experiment<>source),
 FOREIGN KEY(source,revision) REFERENCES plans
) STRICT;
CREATE INDEX replications_by_source ON replications(source,revision);

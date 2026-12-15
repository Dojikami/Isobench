CREATE TABLE experiments(
    id TEXT PRIMARY KEY,
    command_id TEXT NOT NULL UNIQUE,
    fingerprint TEXT NOT NULL,
    parent TEXT REFERENCES experiments(id),
    plan_sha TEXT NOT NULL,
    backend TEXT NOT NULL,
    external INTEGER NOT NULL,
    created INTEGER NOT NULL DEFAULT(unixepoch()),
    state TEXT NOT NULL DEFAULT 'active' CHECK(state IN ('active','concluded','cancelled'))
) STRICT;
CREATE TABLE runs(
    id TEXT PRIMARY KEY,
    experiment TEXT NOT NULL REFERENCES experiments(id),
    variant INTEGER NOT NULL,
    repetition INTEGER NOT NULL,
    workload TEXT NOT NULL DEFAULT 'pending',
    evaluation TEXT NOT NULL DEFAULT 'pending',
    accepted INTEGER,
    UNIQUE(experiment,repetition,variant)
) STRICT;
CREATE TABLE operations(
    id TEXT PRIMARY KEY,
    run TEXT NOT NULL REFERENCES runs(id),
    stage TEXT NOT NULL CHECK(stage IN ('work','evaluate')),
    started INTEGER NOT NULL DEFAULT(unixepoch()),
    request_sha TEXT NOT NULL,
    receipt_sha TEXT,
    finished INTEGER,
    UNIQUE(run,stage),
    CHECK((receipt_sha IS NULL)=(finished IS NULL))
) STRICT;
CREATE UNIQUE INDEX one_outstanding ON operations((1)) WHERE finished IS NULL;
CREATE TABLE audit(
    seq INTEGER PRIMARY KEY,
    at INTEGER NOT NULL DEFAULT(unixepoch()),
    subject TEXT NOT NULL,
    event TEXT NOT NULL
) STRICT;
PRAGMA user_version=1;

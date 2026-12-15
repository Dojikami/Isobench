CREATE TABLE studies(
 id TEXT PRIMARY KEY,
 design_sha TEXT NOT NULL,
 search TEXT NOT NULL UNIQUE REFERENCES experiments(id),
 confirmation TEXT UNIQUE REFERENCES experiments(id),
 choice TEXT,
 decision TEXT,
 created INTEGER NOT NULL DEFAULT(unixepoch()),
 frozen INTEGER,
 concluded INTEGER,
 CHECK((choice IS NULL)=(frozen IS NULL)),
 CHECK((decision IS NULL)=(concluded IS NULL)),
 CHECK(confirmation IS NULL OR choice IS NOT NULL),
 CHECK(decision IS NULL OR choice IS NOT NULL)
) STRICT;

-- Text membership is installation-wide, independent of benchmark and task names.
CREATE TABLE material(
 digest TEXT PRIMARY KEY,
 reserved_by TEXT REFERENCES studies(id)
) STRICT;
CREATE INDEX material_owner ON material(reserved_by);
PRAGMA user_version=2;

BEGIN IMMEDIATE;
CREATE TABLE runs(
  id TEXT PRIMARY KEY,
  command TEXT NOT NULL UNIQUE,
  n INTEGER NOT NULL CHECK(n BETWEEN 0 AND 6),
  sha TEXT NOT NULL,
  busy INTEGER NOT NULL CHECK(busy IN (0,1))
) STRICT;
CREATE UNIQUE INDEX one_outstanding ON runs(busy) WHERE busy=1;
CREATE TABLE revisions(
  run TEXT NOT NULL REFERENCES runs(id),
  n INTEGER NOT NULL,
  sha TEXT NOT NULL,
  PRIMARY KEY(run,n)
) STRICT;
CREATE TABLE definitions(
  id TEXT PRIMARY KEY,
  sha TEXT NOT NULL CHECK(length(sha)=64),
  data BLOB NOT NULL CHECK(length(data) BETWEEN 1 AND 524288)
) STRICT;
CREATE TRIGGER immutable_definition BEFORE UPDATE ON definitions
BEGIN SELECT RAISE(ABORT,'immutable definition'); END;
CREATE TRIGGER preserve_definition BEFORE DELETE ON definitions
BEGIN SELECT RAISE(ABORT,'immutable definition'); END;
PRAGMA user_version=7;
COMMIT;

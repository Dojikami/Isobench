-- A team revision binds one immutable execution per role. An operation
-- remains attached to its original revision after removal or replacement.
CREATE TABLE teams(
 revision INTEGER PRIMARY KEY, organization TEXT NOT NULL REFERENCES actors,
 previous INTEGER NOT NULL, definition BLOB NOT NULL, issuer TEXT NOT NULL,
 UNIQUE(organization,previous)
) STRICT;
CREATE TABLE seats(
 run TEXT PRIMARY KEY REFERENCES executions, organization TEXT NOT NULL REFERENCES actors,
 name TEXT NOT NULL, principal TEXT NOT NULL REFERENCES actors,
 joined INTEGER NOT NULL REFERENCES teams, departed INTEGER REFERENCES teams,
 parent TEXT UNIQUE REFERENCES operations
) STRICT;
CREATE UNIQUE INDEX occupied_seat ON seats(organization,name) WHERE departed IS NULL;
CREATE TABLE exchanges(
 id TEXT PRIMARY KEY, parent TEXT NOT NULL REFERENCES operations, seq INTEGER NOT NULL,
 revision INTEGER NOT NULL REFERENCES teams, authority INTEGER NOT NULL,
 sender TEXT NOT NULL REFERENCES executions, recipient TEXT NOT NULL REFERENCES executions,
 action TEXT NOT NULL, label TEXT NOT NULL, fingerprint TEXT NOT NULL,
 started INTEGER NOT NULL, deadline INTEGER, ended INTEGER,
 outcome TEXT NOT NULL, payload TEXT, sha256 TEXT, source TEXT REFERENCES exchanges,
 decision_us INTEGER NOT NULL CHECK(decision_us>=0),
 UNIQUE(parent,seq)
) STRICT;
CREATE UNIQUE INDEX sent_once ON exchanges(sender,recipient,label) WHERE action='send' AND outcome='sent';
CREATE UNIQUE INDEX received_once ON exchanges(source) WHERE source IS NOT NULL;
CREATE UNIQUE INDEX blocking_turn ON exchanges(parent) WHERE outcome='waiting';

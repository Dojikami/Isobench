-- One baseline line per funding family. Branches share the root's ceilings.
CREATE TABLE search_families(
 id TEXT PRIMARY KEY, policy BLOB NOT NULL, rule TEXT NOT NULL,
 installation TEXT
) STRICT;
CREATE TABLE searches(
 id TEXT PRIMARY KEY, family TEXT NOT NULL REFERENCES search_families,
 parent TEXT REFERENCES searches, initial TEXT NOT NULL,
 stopped TEXT, FOREIGN KEY(family,initial) REFERENCES baseline_revision(family,id)
) STRICT;
CREATE TABLE search_events(
 id TEXT PRIMARY KEY, search TEXT NOT NULL REFERENCES searches,
 revision INTEGER NOT NULL UNIQUE, previous TEXT UNIQUE REFERENCES search_events,
 actor TEXT NOT NULL REFERENCES actors, kind TEXT NOT NULL, body BLOB NOT NULL,
 command TEXT NOT NULL, caller TEXT NOT NULL,
 FOREIGN KEY(caller,command) REFERENCES receipts DEFERRABLE INITIALLY DEFERRED
) STRICT;
CREATE INDEX search_history ON search_events(search,revision);
CREATE TABLE baseline_revision(
 family TEXT NOT NULL REFERENCES search_families, id TEXT PRIMARY KEY,
 previous TEXT UNIQUE, candidate TEXT NOT NULL,
 decision TEXT NOT NULL UNIQUE REFERENCES search_events DEFERRABLE INITIALLY DEFERRED,
 restored TEXT, UNIQUE(family,id),
 FOREIGN KEY(family,previous) REFERENCES baseline_revision(family,id),
 FOREIGN KEY(family,restored) REFERENCES baseline_revision(family,id)
) STRICT;
CREATE TABLE baseline_head(
 family TEXT PRIMARY KEY, revision TEXT NOT NULL,
 FOREIGN KEY(family,revision) REFERENCES baseline_revision(family,id)
) STRICT;
CREATE TABLE proposals(
 id TEXT PRIMARY KEY REFERENCES search_events DEFERRABLE INITIALLY DEFERRED,
 search TEXT NOT NULL REFERENCES searches, baseline TEXT NOT NULL REFERENCES baseline_revision,
 reply TEXT UNIQUE REFERENCES search_events DEFERRABLE INITIALLY DEFERRED,
 candidate TEXT, accepted INTEGER CHECK(accepted IN (0,1)), units INTEGER NOT NULL CHECK(units>0)
) STRICT;
CREATE UNIQUE INDEX awaiting_proposal ON proposals(search) WHERE reply IS NULL;
CREATE INDEX family_iterations ON proposals(search,id);
CREATE TABLE comparisons(
 id TEXT PRIMARY KEY REFERENCES search_events DEFERRABLE INITIALLY DEFERRED,
 search TEXT NOT NULL REFERENCES searches, baseline TEXT NOT NULL REFERENCES baseline_revision,
 candidate TEXT NOT NULL, decision TEXT UNIQUE REFERENCES search_events DEFERRABLE INITIALLY DEFERRED
) STRICT;
CREATE UNIQUE INDEX pending_comparison ON comparisons(search) WHERE decision IS NULL;
CREATE TABLE search_trials(
 id TEXT PRIMARY KEY REFERENCES search_events DEFERRABLE INITIALLY DEFERRED,
 search TEXT NOT NULL REFERENCES searches, phase TEXT NOT NULL CHECK(phase IN ('explore','validate','confirm')),
 proposal TEXT UNIQUE REFERENCES proposals, comparison TEXT REFERENCES comparisons,
 candidate TEXT NOT NULL, challenger TEXT NOT NULL UNIQUE REFERENCES experiments,
 reference TEXT UNIQUE REFERENCES experiments,
 outcome TEXT UNIQUE REFERENCES search_events DEFERRABLE INITIALLY DEFERRED,
 released TEXT UNIQUE REFERENCES search_events DEFERRABLE INITIALLY DEFERRED,
 CHECK((phase='explore')=(comparison IS NULL) AND (comparison IS NULL)=(proposal IS NOT NULL)),
 CHECK((phase='explore')=(reference IS NULL)), CHECK(released IS NULL OR outcome IS NULL)
) STRICT;
CREATE UNIQUE INDEX comparison_phase ON search_trials(comparison,phase) WHERE released IS NULL;
CREATE INDEX family_trials ON search_trials(search,phase);
CREATE TABLE trial_members(
 trial TEXT NOT NULL REFERENCES search_trials, member TEXT NOT NULL,
 source TEXT NOT NULL, ceiling INTEGER NOT NULL, PRIMARY KEY(trial,member)
) STRICT;
CREATE INDEX material_history ON trial_members(member,trial);

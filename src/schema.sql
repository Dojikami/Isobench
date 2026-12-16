BEGIN IMMEDIATE;
CREATE TABLE runs(
  id TEXT PRIMARY KEY,
  command TEXT NOT NULL,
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
CREATE TABLE experiments(
 id TEXT PRIMARY KEY, state TEXT NOT NULL CHECK(state IN ('active','cancelled','concluded')),
 revision INTEGER NOT NULL, objective TEXT NOT NULL, findings TEXT,
 CHECK((state='concluded')=(findings IS NOT NULL))
) STRICT;
CREATE TABLE plans(
 experiment TEXT NOT NULL REFERENCES experiments, revision INTEGER NOT NULL,
 preview TEXT NOT NULL, frozen BLOB NOT NULL,
 work_funding TEXT NOT NULL, evaluation_funding TEXT NOT NULL,
 PRIMARY KEY(experiment, revision)
) STRICT;
CREATE TABLE planned_runs(
 id TEXT PRIMARY KEY, experiment TEXT NOT NULL, revision INTEGER NOT NULL,
 combination INTEGER NOT NULL, repetition INTEGER NOT NULL,
 FOREIGN KEY(experiment,revision) REFERENCES plans,
 UNIQUE(experiment,revision,combination,repetition), UNIQUE(id,experiment)
) STRICT;
CREATE TABLE activities(
 id TEXT PRIMARY KEY, experiment TEXT NOT NULL REFERENCES experiments,
 kind TEXT NOT NULL CHECK(length(CAST(kind AS BLOB)) BETWEEN 1 AND 96
   AND instr(kind,char(0))=0 AND kind NOT GLOB '*[^A-Za-z0-9_.-]*' AND kind NOT LIKE '.%'),
 funding TEXT NOT NULL, required INTEGER NOT NULL CHECK(required IN (0,1)),
 deliverable TEXT NOT NULL, revision INTEGER NOT NULL DEFAULT 1,
 state TEXT NOT NULL DEFAULT 'pending' CHECK(state IN ('pending','running','finalizing','completed','cancelled','failed','timed_out')),
 reason TEXT, evidence TEXT, UNIQUE(id,experiment)
) STRICT;
CREATE TABLE dependencies(
 experiment TEXT NOT NULL, activity TEXT NOT NULL, predecessor TEXT NOT NULL,
 PRIMARY KEY(activity,predecessor), CHECK(activity<>predecessor),
 FOREIGN KEY(activity,experiment) REFERENCES activities(id,experiment),
 FOREIGN KEY(predecessor,experiment) REFERENCES activities(id,experiment)
) STRICT;
-- The graph belongs to the experiment. Execution templates constrain their
-- own supported subgraphs. Edges are inserted whole, never retargeted.
CREATE TRIGGER acyclic_dependency BEFORE INSERT ON dependencies
WHEN EXISTS (
  WITH RECURSIVE ancestors(id) AS (
    SELECT NEW.predecessor
    UNION
    SELECT d.predecessor FROM dependencies d JOIN ancestors a ON d.activity=a.id
  )
  SELECT 1 FROM ancestors WHERE id=NEW.activity
)
BEGIN SELECT RAISE(ABORT,'dependency cycle'); END;
CREATE TRIGGER immutable_dependency BEFORE UPDATE ON dependencies
BEGIN SELECT RAISE(ABORT,'immutable dependency'); END;
CREATE TABLE executions(
 id TEXT PRIMARY KEY, experiment TEXT NOT NULL, planned TEXT NOT NULL,
 predecessor TEXT UNIQUE, activity TEXT NOT NULL UNIQUE,
 owner TEXT NOT NULL, origin TEXT NOT NULL,
 state TEXT NOT NULL DEFAULT 'pending' CHECK(state IN ('pending','running','completed','failed','cancelled','timed_out')),
 UNIQUE(id,planned), CHECK(id<>predecessor), UNIQUE(id,experiment),
 FOREIGN KEY(owner,origin) REFERENCES receipts(caller,command) DEFERRABLE INITIALLY DEFERRED,
 FOREIGN KEY(planned,experiment) REFERENCES planned_runs(id,experiment),
 FOREIGN KEY(predecessor,planned) REFERENCES executions(id,planned),
 FOREIGN KEY(activity,experiment) REFERENCES activities(id,experiment)
) STRICT;
CREATE UNIQUE INDEX original_run ON executions(planned) WHERE predecessor IS NULL;
CREATE TABLE evaluations(
 id TEXT PRIMARY KEY, experiment TEXT NOT NULL, source_run TEXT NOT NULL UNIQUE,
 activity TEXT NOT NULL UNIQUE, target TEXT, outcome TEXT, gap TEXT,
 FOREIGN KEY(source_run,experiment) REFERENCES executions(id,experiment),
 FOREIGN KEY(activity,experiment) REFERENCES activities(id,experiment)
) STRICT;
CREATE TABLE planned_tasks(
 run TEXT NOT NULL REFERENCES executions, task TEXT NOT NULL,
 disposition TEXT NOT NULL DEFAULT 'pending', PRIMARY KEY(run,task)
) STRICT;
CREATE TABLE assignments(
 id TEXT PRIMARY KEY, activity TEXT NOT NULL REFERENCES activities, supervisor TEXT NOT NULL,
 scope TEXT NOT NULL, ownership INTEGER NOT NULL, state TEXT NOT NULL, revision INTEGER NOT NULL,
 reason TEXT, UNIQUE(id,activity)
) STRICT;
CREATE TABLE operations(
 id TEXT PRIMARY KEY, activity TEXT NOT NULL, assignment TEXT NOT NULL UNIQUE,
 actor TEXT NOT NULL, action TEXT NOT NULL, run TEXT NOT NULL REFERENCES executions,
 request_sha TEXT NOT NULL, state TEXT NOT NULL, reconciliation TEXT NOT NULL,
 FOREIGN KEY(assignment,activity) REFERENCES assignments(id,activity), UNIQUE(id,run)
) STRICT;
CREATE UNIQUE INDEX single_operation ON operations(state) WHERE state='running';
CREATE TABLE operation_tasks(
 operation TEXT NOT NULL, run TEXT NOT NULL, task TEXT NOT NULL, PRIMARY KEY(operation,run,task),
 FOREIGN KEY(operation,run) REFERENCES operations(id,run),
 FOREIGN KEY(run,task) REFERENCES planned_tasks
) STRICT;
CREATE TABLE attempts(
 run TEXT NOT NULL, task TEXT NOT NULL, number INTEGER NOT NULL, source TEXT NOT NULL,
 selected INTEGER NOT NULL CHECK(selected IN (0,1)), PRIMARY KEY(run,task,number),
 UNIQUE(run,task,source), FOREIGN KEY(source,run,task) REFERENCES operation_tasks
) STRICT;
CREATE TABLE obligations(
 id TEXT PRIMARY KEY, operation TEXT NOT NULL REFERENCES operations, source TEXT NOT NULL UNIQUE,
 amount TEXT NOT NULL, unit TEXT NOT NULL, revision INTEGER NOT NULL, updated TEXT NOT NULL,
 evidence TEXT
) STRICT;
CREATE TABLE receipts(
 caller TEXT NOT NULL, command TEXT NOT NULL, fingerprint TEXT NOT NULL,
 response BLOB NOT NULL, PRIMARY KEY(caller,command)
) STRICT;
CREATE INDEX execution_order ON executions(experiment);
CREATE INDEX activity_owner ON activities(experiment,state);
CREATE INDEX operation_owner ON operations(activity);
CREATE TABLE history(
  seq INTEGER PRIMARY KEY,
  entry BLOB NOT NULL,
  sha TEXT NOT NULL UNIQUE
) STRICT;
PRAGMA user_version=801;
COMMIT;

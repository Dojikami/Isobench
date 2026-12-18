-- Preserve the original row and allow an ordered series of independent reviews.
ALTER TABLE evaluations RENAME TO original_evaluations;
CREATE TABLE evaluations(
 id TEXT PRIMARY KEY, experiment TEXT NOT NULL, source_run TEXT NOT NULL,
 activity TEXT NOT NULL UNIQUE, target TEXT, outcome TEXT, gap TEXT,
 predecessor TEXT UNIQUE, kind TEXT NOT NULL DEFAULT 'original', reason TEXT,
 policy BLOB, input_sha TEXT, pending TEXT, report_sha TEXT UNIQUE,
 CHECK(outcome IN ('assessed','inconclusive','disputed','unverified')),
 CHECK(kind IN ('original','repeat','correction','exploratory')),
 CHECK((kind='original')=(predecessor IS NULL)),
 CHECK(predecessor IS NULL OR (predecessor<>id AND reason IS NOT NULL AND policy IS NOT NULL)),
 UNIQUE(id,source_run), UNIQUE(id,source_run,input_sha),
 FOREIGN KEY(predecessor,source_run) REFERENCES evaluations(id,source_run),
 FOREIGN KEY(source_run,experiment) REFERENCES executions(id,experiment),
 FOREIGN KEY(activity,experiment) REFERENCES activities(id,experiment)
) STRICT;
INSERT INTO evaluations(id,experiment,source_run,activity,target,outcome,gap)
 SELECT * FROM original_evaluations;
DROP TABLE original_evaluations;
CREATE UNIQUE INDEX original_evaluation ON evaluations(source_run) WHERE predecessor IS NULL;
-- Reassessment reuses the two authenticated execution events. No new run.
CREATE TABLE evaluation_events(
 evaluation TEXT NOT NULL REFERENCES evaluations, n INTEGER NOT NULL CHECK(n BETWEEN 3 AND 6),
 sha TEXT NOT NULL, PRIMARY KEY(evaluation,n)
) STRICT;
CREATE TABLE assessment_targets(
 run TEXT NOT NULL, task TEXT NOT NULL, number INTEGER NOT NULL, input_sha TEXT NOT NULL,
 target TEXT PRIMARY KEY, UNIQUE(run,task,number,input_sha,target),
 FOREIGN KEY(run,task,number) REFERENCES attempts
) STRICT;
CREATE TRIGGER selected_target BEFORE INSERT ON assessment_targets
 WHEN NOT EXISTS(SELECT 1 FROM attempts WHERE run=NEW.run AND task=NEW.task
 AND number=NEW.number AND selected=1)
 BEGIN SELECT RAISE(ABORT,'unselected attempt'); END;
CREATE TABLE assessments(
 id TEXT PRIMARY KEY, evaluation TEXT NOT NULL, run TEXT NOT NULL, input_sha TEXT NOT NULL,
 task TEXT, number INTEGER, target TEXT NOT NULL, criterion TEXT NOT NULL,
 verdict TEXT NOT NULL CHECK(verdict IN ('pass','fail','inconclusive')), limitation TEXT,
 UNIQUE(evaluation,target,criterion), UNIQUE(id,target,criterion),
 CHECK((task IS NULL)=(number IS NULL)), CHECK(task IS NOT NULL OR target=input_sha),
 FOREIGN KEY(evaluation,run,input_sha) REFERENCES evaluations(id,source_run,input_sha),
 FOREIGN KEY(run,task,number,input_sha,target) REFERENCES assessment_targets(run,task,number,input_sha,target)
) STRICT;
CREATE TABLE result_revisions(
 id TEXT PRIMARY KEY, predecessor TEXT, target TEXT NOT NULL, criterion TEXT NOT NULL,
 selected TEXT NOT NULL UNIQUE, rule TEXT NOT NULL CHECK(rule='latest_checked'),
 perspective TEXT NOT NULL CHECK(perspective IN ('original','retrospective','exploratory')),
 UNIQUE(id,target,criterion), CHECK(predecessor<>id),
 FOREIGN KEY(selected,target,criterion) REFERENCES assessments(id,target,criterion),
 FOREIGN KEY(predecessor,target,criterion) REFERENCES result_revisions(id,target,criterion)
) STRICT;

-- The controller still has one writer. Each role owns one run at a time.
DROP INDEX one_outstanding;
DROP INDEX single_operation;
DROP INDEX single_call;
CREATE UNIQUE INDEX running_role ON operations(run)
 WHERE state='running' AND action NOT IN ('inference','tool');
CREATE UNIQUE INDEX running_child ON operations(run)
 WHERE state='running' AND action IN ('inference','tool');
ALTER TABLE reservations ADD COLUMN physical TEXT;
UPDATE reservations SET physical=resource WHERE kind IN ('inference','tool');
CREATE INDEX physical_holds ON reservations(physical,position) WHERE released_by IS NULL;
-- Report the exact committed prefix separately from independent recovery coverage.
ALTER TABLE supervisor_checkpoints ADD COLUMN processed TEXT;
ALTER TABLE supervisor_checkpoints ADD COLUMN recoverable TEXT;

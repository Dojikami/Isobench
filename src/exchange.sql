-- Prior exchanges retain their original wall times and attribution.
-- Host elapsed readings apply only within a single controller lifetime.
ALTER TABLE exchanges ADD COLUMN start_us INTEGER;
ALTER TABLE exchanges ADD COLUMN deadline_us INTEGER;
ALTER TABLE exchanges ADD COLUMN end_us INTEGER;
ALTER TABLE exchanges ADD COLUMN start_authority INTEGER;
ALTER TABLE exchanges ADD COLUMN start_decision INTEGER;
ALTER TABLE exchanges ADD COLUMN terminal_revision INTEGER REFERENCES teams;
ALTER TABLE exchanges ADD COLUMN terminal_authority INTEGER;
ALTER TABLE exchanges ADD COLUMN terminal_decision INTEGER;

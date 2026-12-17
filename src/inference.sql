-- Execute and inference must be independently traceable at the SAME revision.
CREATE TABLE authority_v2(
 decision TEXT PRIMARY KEY, assignment TEXT NOT NULL REFERENCES assignments, actor TEXT NOT NULL REFERENCES actors,
 action TEXT NOT NULL, target TEXT NOT NULL, revision INTEGER NOT NULL, permitted INTEGER NOT NULL,
 expires INTEGER, UNIQUE(assignment,revision,action)
) STRICT;
INSERT INTO authority_v2 SELECT * FROM assignment_authority;
CREATE TABLE grants_v2(
 decision TEXT NOT NULL REFERENCES authority_v2, grant_id TEXT NOT NULL,
 revision INTEGER NOT NULL, PRIMARY KEY(decision,grant_id),
 FOREIGN KEY(grant_id,revision) REFERENCES grants(id,revision)
) STRICT;
INSERT INTO grants_v2 SELECT * FROM assignment_grants;
CREATE TABLE policies_v2(
 decision TEXT NOT NULL REFERENCES authority_v2,
 revision INTEGER NOT NULL REFERENCES policies, PRIMARY KEY(decision,revision)
) STRICT;
INSERT INTO policies_v2 SELECT * FROM assignment_policies;
DROP TABLE assignment_grants;
DROP TABLE assignment_policies;
DROP TABLE assignment_authority;
ALTER TABLE authority_v2 RENAME TO assignment_authority;
ALTER TABLE grants_v2 RENAME TO assignment_grants;
ALTER TABLE policies_v2 RENAME TO assignment_policies;
CREATE INDEX affected_grant ON assignment_grants(grant_id,revision);
CREATE INDEX affected_policy ON assignment_policies(revision);

-- The single call owns the entire activity allocation (one request).
-- The ledger itself is the balance. No second counter to reconcile.
CREATE TABLE inference_budgets(
 experiment TEXT PRIMARY KEY REFERENCES experiments,
 destination TEXT NOT NULL,
 requests INTEGER NOT NULL CHECK(requests>=0)
) STRICT;
CREATE TABLE inference_calls(
 operation TEXT PRIMARY KEY REFERENCES operations,
 experiment TEXT NOT NULL REFERENCES inference_budgets,
 destination TEXT NOT NULL, model TEXT NOT NULL, adapter_sha TEXT NOT NULL,
 allocation TEXT NOT NULL CHECK(allocation IN ('reserved','consumed','returned','unresolved')),
 offer_sha TEXT, parameters_sha TEXT, max_tokens INTEGER, expires INTEGER,
 response_sha TEXT, provider_id TEXT, finish TEXT, elapsed_us INTEGER,
 prompt_tokens INTEGER, completion_tokens INTEGER, outcome TEXT,
 CHECK((allocation='consumed')=(response_sha IS NOT NULL)),
 CHECK(allocation<>'consumed' OR (parameters_sha IS NOT NULL AND elapsed_us>=0
    AND prompt_tokens>=0 AND completion_tokens BETWEEN 0 AND max_tokens))
) STRICT;
CREATE INDEX funded_calls ON inference_calls(experiment,allocation);
CREATE UNIQUE INDEX single_inference_slot ON inference_calls((1))
 WHERE allocation IN ('reserved','unresolved');

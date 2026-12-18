-- Controller-owned allocations. A child commits against its immediate
-- parent. Actor ceilings constrain the same spend and are never added to it.
CREATE TABLE balances(
 scope TEXT NOT NULL, unit TEXT NOT NULL, experiment TEXT NOT NULL REFERENCES experiments,
 level TEXT NOT NULL CHECK(level IN ('experiment','actor','activity','assignment')),
 parent TEXT, actor_limit TEXT, destination TEXT,
 allocated INTEGER NOT NULL CHECK(allocated>=0),
 committed INTEGER NOT NULL DEFAULT 0 CHECK(committed>=0),
 consumed INTEGER NOT NULL DEFAULT 0 CHECK(consumed>=0),
 returned INTEGER NOT NULL DEFAULT 0 CHECK(returned>=0),
 settled INTEGER NOT NULL DEFAULT 0 CHECK(settled IN (0,1)),
 frozen TEXT,
 PRIMARY KEY(scope,unit),
 FOREIGN KEY(parent,unit) REFERENCES balances,
 FOREIGN KEY(actor_limit,unit) REFERENCES balances,
 CHECK(committed<=allocated-consumed-returned),
 CHECK(NOT settled OR (committed=0 AND allocated=consumed+returned))
) STRICT;
CREATE INDEX budget_owner ON balances(experiment,level);
CREATE INDEX funded_shares ON balances(parent,unit);
CREATE TABLE charges(
 operation TEXT NOT NULL REFERENCES operations, unit TEXT NOT NULL, part TEXT NOT NULL,
 maximum INTEGER NOT NULL CHECK(maximum>0),
 verified INTEGER NOT NULL DEFAULT 0 CHECK(verified BETWEEN 0 AND maximum),
 final TEXT, PRIMARY KEY(operation,unit,part)
) STRICT;
CREATE TABLE reservations(
 operation TEXT NOT NULL REFERENCES operations, kind TEXT NOT NULL, resource TEXT,
 position INTEGER NOT NULL, capacity INTEGER NOT NULL CHECK(position BETWEEN 1 AND capacity),
 sharing TEXT, released_by TEXT,
 PRIMARY KEY(operation,kind)
) STRICT;
CREATE UNIQUE INDEX held_position ON reservations(kind,resource,position) WHERE released_by IS NULL;
CREATE TABLE admissions(
 operation TEXT PRIMARY KEY REFERENCES operations, configuration TEXT NOT NULL,
 contract_sha TEXT NOT NULL, expires INTEGER, activity_revision INTEGER NOT NULL,
 plan_revision INTEGER NOT NULL, delivery TEXT NOT NULL CHECK(delivery IN ('pending','active','finished'))
) STRICT;

-- Project historical facts into the joint rule without adding units that
-- were never authorized, or inferring a release from a terminal outcome.
CREATE TEMP TABLE old_calls AS
 SELECT operation,experiment,'inference' kind,resource,slot,'requests' unit,allocation FROM inference_calls
 UNION ALL SELECT operation,experiment,'tool',tool_resource,tool_slot,'calls',tool_allocation
 FROM agent_calls WHERE tool_allocation IS NOT NULL;
INSERT INTO reservations
 SELECT operation,kind,resource,1,1,NULL,CASE WHEN slot='released' THEN 'legacy' END FROM old_calls;
CREATE INDEX old_usage ON old_calls(experiment,unit,allocation);
INSERT INTO charges
 SELECT operation,unit,'invocation',1,allocation='consumed',
 CASE WHEN allocation IN ('consumed','returned') THEN 'legacy' END FROM old_calls;
INSERT INTO balances(scope,unit,experiment,level,allocated,destination)
 SELECT experiment,'requests',experiment,'experiment',requests,destination FROM inference_budgets
 UNION ALL SELECT experiment,'calls',experiment,'experiment',calls,destination FROM tool_budgets;
UPDATE balances SET
 committed=(SELECT count(*) FROM old_calls c WHERE c.experiment=balances.experiment AND c.unit=balances.unit AND c.allocation IN ('reserved','unresolved')),
 consumed=(SELECT count(*) FROM old_calls c WHERE c.experiment=balances.experiment AND c.unit=balances.unit AND c.allocation='consumed');
INSERT INTO balances(scope,unit,experiment,level,parent,allocated,committed,consumed,returned,settled)
 SELECT o.activity,c.unit,c.experiment,'activity',c.experiment,count(*),sum(final IS NULL),sum(verified),
 sum(final IS NOT NULL AND verified=0),sum(final IS NULL)=0
 FROM charges c0 JOIN operations o ON c0.operation=o.id JOIN old_calls c ON c.operation=o.id GROUP BY o.activity,c.unit;
INSERT INTO balances(scope,unit,experiment,level,parent,allocated,committed,consumed,returned,settled)
 SELECT o.assignment,c.unit,c.experiment,'assignment',o.activity,1,final IS NULL,verified,
 final IS NOT NULL AND verified=0,final IS NOT NULL
 FROM charges c0 JOIN operations o ON c0.operation=o.id JOIN old_calls c ON c.operation=o.id;
DROP TABLE old_calls;
-- Older guests can still occupy the installation's active-execution
-- allowance. A null identity conservatively excludes the entire pool.
INSERT INTO reservations
 SELECT o.id,'guest',NULL,1,1,NULL,NULL FROM operations o JOIN activities a ON a.id=o.activity
 JOIN plans p ON p.experiment=a.experiment
 WHERE o.action='execute' AND o.reconciliation='unresolved'
 AND json_extract(CAST(p.frozen AS TEXT),'$.pins.workload_sha') IS NOT NULL;

-- Keep protocol-specific evidence. All occupancy and financial state now
-- comes from the same keys for both protocols.
CREATE TABLE inference_details(
 operation TEXT PRIMARY KEY REFERENCES operations, experiment TEXT NOT NULL REFERENCES experiments,
 destination TEXT NOT NULL, model TEXT NOT NULL, adapter_sha TEXT NOT NULL,
 offer_sha TEXT, parameters_sha TEXT, max_tokens INTEGER, expires INTEGER,
 response_sha TEXT, provider_id TEXT, finish TEXT, elapsed_us INTEGER CHECK(elapsed_us>=0),
 prompt_tokens INTEGER CHECK(prompt_tokens>=0), completion_tokens INTEGER CHECK(completion_tokens BETWEEN 0 AND max_tokens),
 outcome TEXT
) STRICT;
INSERT INTO inference_details SELECT operation,experiment,destination,model,adapter_sha,offer_sha,
 parameters_sha,max_tokens,expires,response_sha,provider_id,finish,elapsed_us,prompt_tokens,completion_tokens,outcome
 FROM inference_calls ORDER BY rowid;
CREATE TABLE agent_details(
 operation TEXT PRIMARY KEY REFERENCES operations, parent TEXT NOT NULL REFERENCES operations,
 seq INTEGER NOT NULL CHECK(seq>0), experiment TEXT NOT NULL REFERENCES experiments,
 parameters_sha TEXT NOT NULL,offer_sha TEXT,result_sha TEXT,elapsed_us INTEGER CHECK(elapsed_us>=0),
 reserved_revision INTEGER,activated_revision INTEGER,observed_revision INTEGER,controller_us TEXT,reacquire_us TEXT,
 UNIQUE(parent,seq)
) STRICT;
INSERT INTO agent_details SELECT operation,parent,seq,experiment,parameters_sha,offer_sha,result_sha,elapsed_us,
 reserved_revision,activated_revision,observed_revision,controller_us,reacquire_us FROM agent_calls ORDER BY rowid;
DROP TABLE agent_calls;
DROP TABLE inference_calls;
DROP TABLE inference_budgets;
DROP TABLE tool_budgets;
CREATE INDEX inference_owner ON inference_details(experiment);
CREATE INDEX agent_owner ON agent_details(experiment);

-- Read compatibility only. Earlier formats retain their own readers.
CREATE VIEW call_status AS
 SELECT r.operation,r.kind,r.resource,CASE WHEN r.released_by IS NULL THEN 'held' ELSE 'released' END slot,
 CASE WHEN c.final IS NOT NULL THEN CASE WHEN c.verified=1 THEN 'consumed' ELSE 'returned' END
 WHEN o.state='running' THEN 'reserved' ELSE 'unresolved' END allocation
 FROM reservations r JOIN operations o ON r.operation=o.id
 JOIN charges c ON c.operation=r.operation AND c.part='invocation'
 WHERE r.kind IN ('inference','tool');
CREATE VIEW inference_calls AS SELECT d.rowid AS ordinal,d.*,s.slot,s.allocation,s.resource
 FROM inference_details d JOIN call_status s ON s.operation=d.operation AND s.kind='inference';
CREATE VIEW agent_calls AS SELECT d.rowid AS ordinal,d.*,s.slot tool_slot,s.allocation tool_allocation,s.resource tool_resource
 FROM agent_details d LEFT JOIN call_status s ON s.operation=d.operation AND s.kind='tool';

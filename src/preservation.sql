-- The sealed event is the publication intent. Only a verified readback
-- can supply a receipt. A disposal decision is never a cessation report.
CREATE TABLE publications(
 run TEXT PRIMARY KEY REFERENCES executions,
 operation TEXT NOT NULL UNIQUE,
 manifest TEXT NOT NULL UNIQUE,
 state TEXT NOT NULL CHECK(state IN ('pending','verified','conflict','cancelled')),
 manifest_sha TEXT, receipt TEXT UNIQUE,
 access TEXT NOT NULL CHECK(access='restricted'),
 retention TEXT NOT NULL CHECK(retention='operator_managed'),
 store TEXT NOT NULL CHECK(store='private_local_volume'),
 CHECK((state='verified')=(manifest_sha IS NOT NULL)),
 CHECK((state='verified')=(receipt IS NOT NULL))
) STRICT;
CREATE TABLE capture_gaps(
 run TEXT NOT NULL, task TEXT NOT NULL, boundary TEXT NOT NULL,
 number INTEGER NOT NULL CHECK(number>0), reason TEXT NOT NULL,
 PRIMARY KEY(run,task,boundary,number),
 FOREIGN KEY(run,task) REFERENCES planned_tasks
) STRICT;
CREATE TABLE retirement_authorizations(
 run TEXT PRIMARY KEY REFERENCES executions, operation TEXT NOT NULL UNIQUE,
 instance_sha TEXT NOT NULL UNIQUE, actor TEXT NOT NULL REFERENCES actors,
 decision TEXT NOT NULL CHECK(decision IN ('verified_export','rejected_disposal')),
 reason TEXT, record_sha TEXT NOT NULL, receipt TEXT REFERENCES publications(receipt),
 destination_sha TEXT, authorization TEXT NOT NULL UNIQUE,
 FOREIGN KEY(operation,run) REFERENCES operations(id,run),
 CHECK((decision='verified_export')=(receipt IS NOT NULL)),
 CHECK((decision='verified_export')=(destination_sha IS NOT NULL)),
 CHECK((decision='rejected_disposal')=(reason IS NOT NULL))
) STRICT;

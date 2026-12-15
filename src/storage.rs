use crate::evidence;
use anyhow::{Context, Result, bail, ensure};
use contracts::*;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    time::Duration,
};
mod studies;
pub use studies::StudyRow;

pub fn id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS random");
    format!("{:032x}", u128::from_be_bytes(bytes))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Experiment {
    pub id: String,
    pub command_id: String,
    pub parent: Option<String>,
    pub plan_sha: String,
    pub backend: String,
    pub external: bool,
    pub state: String,
    pub created: i64,
    pub runs: Vec<Run>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Run {
    pub id: String,
    pub variant: usize,
    pub repetition: u32,
    pub workload: String,
    pub evaluation: String,
    pub accepted: Option<u32>,
    pub operations: Vec<Operation>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Operation {
    pub id: String,
    pub stage: String,
    pub request_sha: String,
    pub receipt_sha: Option<String>,
    pub started: i64,
    pub finished: Option<i64>,
}
pub struct Store {
    dir: PathBuf,
    conn: Connection,
    _writer: Option<File>,
}
impl Store {
    pub fn open(dir: &Path, write: bool) -> Result<Self> {
        let db = dir.join("controller.sqlite");
        let (conn, lock) = if write {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(dir)?;
            let lock = File::options()
                .write(true)
                .create(true)
                .truncate(false)
                .open(dir.join("writer.lock"))?;
            lock.try_lock().context("another controller is active")?;
            (Connection::open(db)?, Some(lock))
        } else {
            (
                Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?,
                None,
            )
        };
        conn.busy_timeout(Duration::from_secs(3))?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        ensure!(
            (1..=3).contains(&version) || (write && version == 0),
            "unsupported database schema {version}"
        );
        conn.pragma_update(None, "foreign_keys", true)?;
        if write {
            conn.pragma_update(None, "journal_mode", "WAL")?;
            conn.pragma_update(None, "synchronous", "FULL")?;
            let settings: (String, i64, bool) = conn.query_row(
                "SELECT journal_mode,synchronous,foreign_keys
                 FROM pragma_journal_mode,pragma_synchronous,pragma_foreign_keys",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            ensure!(
                settings == ("wal".into(), 2, true),
                "SQLite safety settings unavailable"
            );
            if version == 0 {
                conn.execute_batch(concat!(
                    "BEGIN IMMEDIATE;",
                    include_str!("schema.sql"),
                    "COMMIT;"
                ))?;
            }
        } else {
            // Use one snapshot for all queries in a read-only CLI invocation.
            conn.execute_batch("BEGIN DEFERRED")?;
        }
        let mut db = Self {
            conn,
            dir: dir.canonicalize()?,
            _writer: lock,
        };
        if write && version < 2 {
            db.migrate_studies()?;
        }
        if write && version < 3 {
            db.conn.execute_batch(
                "BEGIN IMMEDIATE;
                 CREATE TABLE ablation_cases(
                   digest TEXT NOT NULL REFERENCES material(digest),
                   experiment TEXT NOT NULL REFERENCES experiments(id),
                   PRIMARY KEY(digest,experiment)
                 ) STRICT;
                 CREATE INDEX ablation_owner ON ablation_cases(experiment);
                 PRAGMA user_version=3;
                 COMMIT;",
            )?;
        }
        Ok(db)
    }
    pub fn folder(&self, op: &str) -> PathBuf {
        self.dir.join("operations").join(op)
    }
    fn plan_path(&self, id: &str) -> PathBuf {
        self.dir.join("experiments").join(id).join("plan.json")
    }
    pub fn plan(&self, e: &Experiment) -> Result<Plan> {
        let plan: Plan = evidence::checked(&self.plan_path(&e.id), &e.plan_sha)?;
        plan.validate(e.external)?;
        if plan.is_ablation() {
            let mut q = self.conn.prepare("SELECT a.digest FROM ablation_cases a
                JOIN material m ON a.digest=m.digest WHERE a.experiment=? AND m.reserved_by IS NULL")?;
            let actual = q
                .query_map([&e.id], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<std::collections::HashSet<_>>>()?;
            ensure!(
                actual == plan.tasks.iter().map(|t| material_key(&t.text)).collect(),
                "ablation reservation drift"
            );
        }
        Ok(plan)
    }
    pub fn start(
        &mut self,
        plan: &Plan,
        backend: &str,
        external: bool,
        command: &str,
        parent: Option<&str>,
    ) -> Result<(String, bool)> {
        ensure!(
            valid_id(command),
            "expected 32 lowercase hex digits for command ID"
        );
        let fingerprint = digest(&("start/1", plan, backend, parent))?;
        let prior: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT id,fingerprint FROM experiments WHERE command_id=?",
                [command],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((key, previous)) = prior {
            if previous != fingerprint {
                self.conn.execute(
                    "INSERT INTO audit(subject,event) VALUES(?,'command_conflict')",
                    [command],
                )?;
                bail!("command_conflict");
            }
            return Ok((key, false));
        }
        plan.validate(external)?;
        ensure!(
            plan.schema == "experiment/1" || plan.is_ablation() || plan.is_program(),
            "confirmation plans require a frozen study"
        );
        // The writer lock covers this pre-flight and the transaction below.
        if plan.is_ablation() && parent.is_none() {
            for task in &plan.tasks {
                let prior: bool = self.conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM material WHERE digest=?)",
                    [material_key(&task.text)],
                    |r| r.get(0),
                )?;
                ensure!(!prior, "ablation task already used or reserved");
            }
        }
        let prepared = self.prepare(plan, backend, external, command, parent, &fingerprint)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        studies::register_inputs(&tx, plan)?;
        prepared.insert(&tx)?;
        if plan.is_ablation() {
            for task in &plan.tasks {
                tx.execute(
                    "INSERT INTO ablation_cases(digest,experiment) VALUES(?,?)",
                    params![material_key(&task.text), prepared.key],
                )?;
            }
        }
        tx.commit()?;
        Ok((prepared.key, true))
    }
    fn prepare<'a>(
        &self,
        plan: &'a Plan,
        backend: &'a str,
        external: bool,
        command: &'a str,
        parent: Option<&'a str>,
        fingerprint: &'a str,
    ) -> Result<Prepared<'a>> {
        plan.validate(external)?;
        let key = id();
        let sha = evidence::save(&self.plan_path(&key), plan)?;
        Ok(Prepared {
            plan,
            backend,
            external,
            command,
            parent,
            fingerprint,
            key,
            sha,
        })
    }
    pub fn get(&self, key: &str) -> Result<Experiment> {
        ensure!(valid_id(key), "invalid experiment ID");
        let mut exp = self
            .conn
            .query_row(
                "SELECT id,command_id,parent,plan_sha,backend,external,state,created
             FROM experiments WHERE id=?",
                [key],
                |r| {
                    Ok(Experiment {
                        id: r.get(0)?,
                        command_id: r.get(1)?,
                        parent: r.get(2)?,
                        plan_sha: r.get(3)?,
                        backend: r.get(4)?,
                        external: r.get(5)?,
                        state: r.get(6)?,
                        created: r.get(7)?,
                        runs: vec![],
                    })
                },
            )
            .context("experiment not found")?;
        let mut q = self.conn.prepare(
            "SELECT id,variant,repetition,workload,evaluation,accepted
             FROM runs WHERE experiment=? ORDER BY repetition,rowid",
        )?;
        let mut ops = self.conn.prepare(
            "SELECT id,stage,request_sha,receipt_sha,started,finished
             FROM operations WHERE run=? ORDER BY rowid",
        )?;
        for run in q.query_map([key], |r| {
            Ok(Run {
                id: r.get(0)?,
                variant: r.get::<_, u32>(1)? as usize,
                repetition: r.get(2)?,
                workload: r.get(3)?,
                evaluation: r.get(4)?,
                accepted: r.get(5)?,
                operations: vec![],
            })
        })? {
            let mut run = run?;
            for op in ops.query_map([&run.id], |r| {
                Ok(Operation {
                    id: r.get(0)?,
                    stage: r.get(1)?,
                    request_sha: r.get(2)?,
                    receipt_sha: r.get(3)?,
                    started: r.get(4)?,
                    finished: r.get(5)?,
                })
            })? {
                let op = op?;
                ensure!(valid_id(&op.id), "invalid operation ID");
                run.operations.push(op);
            }
            exp.runs.push(run);
        }
        Ok(exp)
    }
    pub fn list(&self) -> Result<Vec<serde_json::Value>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id,command_id,state,created FROM experiments ORDER BY rowid DESC")?;
        let items = stmt.query_map([], |r| {
            Ok(serde_json::json!({
                "id":r.get::<_,String>(0)?, "command_id":r.get::<_,String>(1)?,
                "state":r.get::<_,String>(2)?, "created":r.get::<_,i64>(3)?
            }))
        })?;
        Ok(items.collect::<rusqlite::Result<Vec<_>>>()?)
    }
    pub fn outstanding(&self) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT r.experiment FROM operations o JOIN runs r ON r.id=o.run
             WHERE o.finished IS NULL",
                [],
                |r| r.get(0),
            )
            .optional()?)
    }
    pub fn admit(&mut self, experiment: &str, request: &Request) -> Result<()> {
        let sha = evidence::save(
            &self.folder(&request.operation).join("request.json"),
            request,
        )?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (stage, update) = match request.job {
            Job::Work(_) | Job::Build(_) => (
                "work",
                "UPDATE runs SET workload='running' WHERE id=? AND experiment=? AND workload='pending'",
            ),
            Job::Evaluate(_) | Job::Grade(_) => (
                "evaluate",
                "UPDATE runs SET evaluation='running' WHERE id=? AND experiment=? AND evaluation='pending' AND workload='completed'",
            ),
        };
        let active: bool = tx.query_row(
            "SELECT state='active' FROM experiments WHERE id=?",
            [experiment],
            |r| r.get(0),
        )?;
        ensure!(
            active && tx.execute(update, params![request.run, experiment])? == 1,
            "activity ineligible"
        );
        tx.execute(
            "INSERT INTO operations(id,run,stage,request_sha) VALUES(?,?,?,?)",
            params![request.operation, request.run, stage, sha],
        )?;
        tx.execute(
            "INSERT INTO audit(subject,event) VALUES(?,'reserved')",
            [&request.operation],
        )?;
        tx.commit()?;
        Ok(())
    }
    pub fn settle(&mut self, receipt: &Receipt, sha: &str) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let stage: String = tx.query_row(
            "UPDATE operations SET receipt_sha=?,finished=unixepoch()
             WHERE id=? AND run=? AND finished IS NULL RETURNING stage",
            params![sha, receipt.operation, receipt.run],
            |r| r.get(0),
        )?;
        let (state, count) = outcome_state(&receipt.outcome);
        let n = if stage == "work" {
            tx.execute(
                "UPDATE runs SET workload=?1,
                 evaluation=CASE WHEN ?1='completed' THEN 'pending' ELSE 'blocked' END
                 WHERE id=?2 AND workload='running'",
                params![state, receipt.run],
            )?
        } else {
            tx.execute(
                "UPDATE runs SET evaluation=?,accepted=? WHERE id=? AND evaluation='running'",
                params![state, count, receipt.run],
            )?
        };
        ensure!(n == 1, "stale settlement");
        tx.execute(
            "INSERT INTO audit(subject,event) VALUES(?,?)",
            params![receipt.operation, state],
        )?;
        tx.commit()?;
        Ok(())
    }
    pub fn close(&mut self, key: &str, cancel: bool) -> Result<()> {
        ensure!(
            self.outstanding()?.as_deref() != Some(key),
            "unsettled operation, resume first"
        );
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if cancel {
            tx.execute(
                "UPDATE runs SET workload=CASE WHEN workload='pending' THEN 'cancelled' ELSE workload END,
                 evaluation='cancelled' WHERE experiment=? AND evaluation='pending'",[key]
            )?;
        }
        let state = if cancel { "cancelled" } else { "concluded" };
        let changed=tx.execute(
            "UPDATE experiments SET state=? WHERE id=? AND state='active'
             AND NOT EXISTS (SELECT 1 FROM runs WHERE experiment=? AND evaluation IN ('pending','running'))",
             params![state,key,key]
        )?;
        ensure!(changed == 1, "cannot close experiment");
        tx.execute(
            "INSERT INTO audit(subject,event) VALUES(?,?)",
            params![key, state],
        )?;
        tx.commit()?;
        Ok(())
    }
}

struct Prepared<'a> {
    key: String,
    sha: String,
    plan: &'a Plan,
    backend: &'a str,
    external: bool,
    command: &'a str,
    parent: Option<&'a str>,
    fingerprint: &'a str,
}
impl Prepared<'_> {
    fn insert(&self, tx: &rusqlite::Transaction<'_>) -> Result<()> {
        tx.execute(
            "INSERT INTO experiments(id,command_id,fingerprint,parent,plan_sha,backend,external)
             VALUES(?,?,?,?,?,?,?)",
            params![
                self.key,
                self.command,
                self.fingerprint,
                self.parent,
                self.sha,
                self.backend,
                self.external
            ],
        )?;
        for rep in 1..=self.plan.repetitions {
            for slot in 0..self.plan.variants.len() {
                let i = self.plan.scheduled(rep, slot);
                tx.execute(
                    "INSERT INTO runs(id,experiment,variant,repetition) VALUES(?,?,?,?)",
                    params![id(), self.key, i as u32, rep],
                )?;
            }
        }
        tx.execute(
            "INSERT INTO audit(subject,event) VALUES(?,'plan_admitted')",
            [&self.key],
        )?;
        Ok(())
    }
}

pub fn outcome_state(outcome: &Outcome) -> (&'static str, Option<u32>) {
    match outcome {
        Outcome::Submission(_) => ("completed", None),
        Outcome::Grades(r) => (
            "completed",
            Some(r.scores.iter().filter(|v| v.pass).count() as u32),
        ),
        Outcome::Report(r) => (
            "completed",
            Some(r.verdicts.iter().filter(|v| v.pass).count() as u32),
        ),
        Outcome::Failed { reason } => (
            match reason {
                Failure::TimedOut => "timed_out",
                Failure::Interrupted => "interrupted",
                Failure::Workload => "workload_failed",
                Failure::Evaluator => "evaluator_failed",
                Failure::Protocol => "protocol_failed",
                Failure::Infrastructure => "infrastructure_failed",
            },
            None,
        ),
    }
}

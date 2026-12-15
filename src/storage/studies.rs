use super::*;
use crate::study::Design;
use rusqlite::Transaction;
use serde_json::{Value, json};

pub struct StudyRow {
    pub id: String,
    pub design: Design,
    pub search: String,
    pub confirmation: Option<String>,
    pub choice: Option<Value>,
    pub decision: Option<Value>,
}

fn inputs(plan: &Plan) -> impl Iterator<Item = String> + '_ {
    plan.examples
        .iter()
        .map(|e| material_key(&e.text))
        .chain(plan.tasks.iter().map(|t| material_key(&t.text)))
        .chain(plan.problems.iter().map(|p| material_key(&p.brief.text)))
}

pub(super) fn register_inputs(tx: &Transaction<'_>, plan: &Plan) -> Result<()> {
    for key in inputs(plan) {
        let reserved: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM material m JOIN studies s ON m.reserved_by=s.id
             WHERE m.digest=?1 AND s.decision IS NULL)
             OR EXISTS(SELECT 1 FROM ablation_cases a JOIN experiments e ON a.experiment=e.id
             WHERE a.digest=?1 AND e.state='active')",
            [&key],
            |r| r.get(0),
        )?;
        ensure!(!reserved, "material reserved for a study or ablation");
        tx.execute("INSERT OR IGNORE INTO material(digest) VALUES(?)", [key])?;
    }
    Ok(())
}

impl Store {
    pub(super) fn migrate_studies(&mut self) -> Result<()> {
        // Read and hash old files before opening a write transaction. A damaged
        // historical record must not turn into a clean validation allowance.
        let mut keys = std::collections::HashSet::new();
        {
            let mut stmt = self.conn.prepare("SELECT id,plan_sha FROM experiments")?;
            let entries =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for entry in entries {
                let (key, sha) = entry?;
                ensure!(valid_id(&key), "invalid legacy experiment");
                let plan: Plan = evidence::checked(&self.plan_path(&key), &sha)?;
                keys.extend(inputs(&plan));
            }
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(include_str!("studies.sql"))?;
        for key in keys {
            tx.execute("INSERT INTO material(digest) VALUES(?)", [key])?;
        }
        tx.commit()?;
        Ok(())
    }
    fn design_path(&self, key: &str) -> PathBuf {
        self.dir.join("studies").join(key).join("design.json")
    }
    pub fn start_study(
        &mut self,
        design: &Design,
        backend: &str,
        external: bool,
        command: &str,
        search_only: bool,
    ) -> Result<(String, bool)> {
        ensure!(valid_id(command), "invalid command ID");
        let fingerprint = digest(&("study.start/1", design, backend, search_only))?;
        let prior: Option<(Option<String>, String)> = self
            .conn
            .query_row(
                "SELECT s.id,e.fingerprint FROM experiments e LEFT JOIN studies s ON e.id=s.search
             WHERE e.command_id=?",
                [command],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((key, previous)) = prior {
            ensure!(previous == fingerprint, "command_conflict");
            return Ok((key.context("command_conflict")?, false));
        }
        design.validate(external)?;
        // Check before staging any private plan files, then reserve atomically below.
        for task in design
            .plan
            .tasks
            .iter()
            .filter(|t| t.split == Split::Validation)
        {
            let seen: bool = self.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM material WHERE digest=?)",
                [material_key(&task.text)],
                |r| r.get(0),
            )?;
            ensure!(!seen, "validation material already used or reserved");
        }
        let key = id();
        let sha = evidence::save(&self.design_path(&key), design)?;
        let search = design.search();
        let prep = self.prepare(&search, backend, external, command, None, &fingerprint)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        register_inputs(&tx, &search)?;
        prep.insert(&tx)?;
        tx.execute(
            "INSERT INTO studies(id,design_sha,search) VALUES(?,?,?)",
            params![key, sha, prep.key],
        )?;
        for t in design
            .plan
            .tasks
            .iter()
            .filter(|t| t.split == Split::Validation)
        {
            let inserted = tx.execute(
                "INSERT OR IGNORE INTO material(digest,reserved_by) VALUES(?,?)",
                params![material_key(&t.text), key],
            )?;
            ensure!(
                inserted == 1,
                "validation material already used or reserved"
            );
        }
        tx.execute(
            "INSERT INTO audit(subject,event) VALUES(?,'validation_reserved')",
            [&key],
        )?;
        tx.commit()?;
        Ok((key, true))
    }
    pub fn study(&self, key: &str) -> Result<StudyRow> {
        ensure!(valid_id(key), "invalid study ID");
        let (sha, search, confirmation, choice, decision) = self
            .conn
            .query_row(
                "SELECT design_sha,search,confirmation,choice,decision FROM studies WHERE id=?",
                [key],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .context("study not found")?;
        let design: Design = evidence::checked(&self.design_path(key), &sha)?;
        let mut stmt = self
            .conn
            .prepare("SELECT digest FROM material WHERE reserved_by=?")?;
        let actual = stmt
            .query_map([key], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<std::collections::HashSet<_>>>()?;
        let expected = design
            .plan
            .tasks
            .iter()
            .filter(|t| t.split == Split::Validation)
            .map(|t| material_key(&t.text))
            .collect();
        ensure!(actual == expected, "validation reservation changed");
        Ok(StudyRow {
            id: key.into(),
            design,
            search,
            confirmation,
            choice: choice.map(|s| serde_json::from_str(&s)).transpose()?,
            decision: decision.map(|s| serde_json::from_str(&s)).transpose()?,
        })
    }
    pub fn managed(&self, key: &str) -> Result<bool> {
        let version: i64 = self
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version < 2 {
            return Ok(false);
        }
        Ok(self.conn.query_row("SELECT EXISTS(SELECT 1 FROM studies WHERE (search=?1 OR confirmation=?1) AND decision IS NULL)",[key],|r|r.get(0))?)
    }
    pub fn studies(&self) -> Result<Value> {
        let version: i64 = self
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version == 1 {
            return Ok(json!([]));
        }
        let mut q = self.conn.prepare(
            "SELECT s.id,e.command_id,s.created,s.frozen,s.concluded FROM studies s
             JOIN experiments e ON e.id=s.search ORDER BY s.rowid DESC",
        )?;
        let items = q.query_map([], |r| {
            Ok(json!({
                "id":r.get::<_,String>(0)?,"command_id":r.get::<_,String>(1)?,
                "created":r.get::<_,i64>(2)?,"frozen":r.get::<_,Option<i64>>(3)?,
                "concluded":r.get::<_,Option<i64>>(4)?
            }))
        })?;
        Ok(Value::Array(items.collect::<rusqlite::Result<_>>()?))
    }
    pub fn freeze(&mut self, row: &StudyRow, choice: &Value, plan: Option<&Plan>) -> Result<()> {
        let search = self.get(&row.search)?;
        ensure!(search.state != "active", "search not settled");
        let cmd = id();
        let fingerprint = digest(&("confirm/1", &row.id, choice, plan, &search.backend))?;
        let prepared = plan
            .map(|p| {
                self.prepare(
                    p,
                    &search.backend,
                    search.external,
                    &cmd,
                    Some(&row.search),
                    &fingerprint,
                )
            })
            .transpose()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(p) = &prepared {
            p.insert(&tx)?;
        }
        let updated=tx.execute(
            "UPDATE studies SET choice=?,confirmation=?,frozen=unixepoch() WHERE id=? AND choice IS NULL",
            params![choice.to_string(),prepared.as_ref().map(|p|&p.key),row.id])?;
        ensure!(updated == 1, "selection already committed");
        tx.execute(
            "INSERT INTO audit(subject,event) VALUES(?,'selection_frozen')",
            [&row.id],
        )?;
        tx.commit()?;
        Ok(())
    }
    pub fn finish_study(&mut self, key: &str, decision: &Value) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed=tx.execute(
            "UPDATE studies SET decision=?,concluded=unixepoch()
             WHERE id=? AND choice IS NOT NULL AND decision IS NULL
             AND NOT EXISTS(SELECT 1 FROM experiments WHERE id IN (studies.search,studies.confirmation) AND state='active')",
            params![decision.to_string(),key])?;
        ensure!(changed == 1, "study cannot conclude");
        tx.execute(
            "INSERT INTO audit(subject,event) VALUES(?,'decision_recorded')",
            [key],
        )?;
        tx.commit()?;
        Ok(())
    }
}

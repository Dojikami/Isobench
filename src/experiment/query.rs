//! Read only public lifecycle fields. Plans, answers and recovery bytes stay private.
use super::*;
use rusqlite::types::ValueRef;

fn rows(db: &Connection, sql: &str, key: &str) -> Result<Vec<Value>> {
    let mut stmt = db.prepare(sql)?;
    let fields = stmt
        .column_names()
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>();
    let mut rows = stmt.query([key])?;
    let mut out = vec![];
    while let Some(row) = rows.next()? {
        let mut v = serde_json::Map::new();
        for (i, f) in fields.iter().enumerate() {
            v.insert(
                f.clone(),
                match row.get_ref(i)? {
                    ValueRef::Text(s) => json!(std::str::from_utf8(s)?),
                    ValueRef::Integer(n) => json!(n),
                    ValueRef::Null => Value::Null,
                    _ => bail!("invalid projection"),
                },
            );
        }
        out.push(Value::Object(v));
    }
    Ok(out)
}

pub fn list(db: &Connection) -> Result<Value> {
    Ok(
        json!({"experiments":rows(db,"SELECT id, state, CAST(revision AS TEXT) AS revision, objective FROM experiments WHERE id<>? ORDER BY rowid DESC","")?}),
    )
}
pub fn inspect(store: &Store, id: &ExperimentId, only_open: bool) -> Result<Value> {
    let db = &store.db;
    let key = id.as_str();
    let mut v=rows(db,"SELECT e.id AS experiment,e.state, CAST(e.revision AS TEXT) AS revision, e.objective,e.findings,p.preview AS preview_sha
        FROM experiments e JOIN plans p ON p.experiment=e.id WHERE e.id=?",key)?.pop().context("experiment_missing")?;
    v["checkpoint"] = store.history.status();
    v["obligations"]=json!(rows(db,"SELECT b.id,b.operation,o.assignment,a.id AS activity,a.funding,b.unit,b.amount,b.source,
        CAST(b.revision AS TEXT) AS revision,b.updated FROM obligations b JOIN operations o ON o.id=b.operation
        JOIN activities a ON a.id=o.activity WHERE a.experiment=? AND b.evidence IS NULL ORDER BY b.rowid",key)?);
    v["unresolved_operations"]=json!(rows(db,"SELECT o.id,o.activity,o.state,o.reconciliation FROM operations o JOIN activities a ON a.id=o.activity
        WHERE a.experiment=? AND o.reconciliation<>'resolved'",key)?);
    v["open_deliverables"] = json!(rows(
        db,
        "SELECT id,deliverable,state FROM activities WHERE experiment=? AND required AND state IN ('pending','running','finalizing') ORDER BY rowid",
        key
    )?);
    v["accounting"] = if v["obligations"].as_array().is_some_and(|o| !o.is_empty()) {
        json!("outstanding")
    } else {
        json!("no_recorded_open_charges")
    };
    if only_open {
        return Ok(v);
    }
    for (name,sql) in [
        ("runs","SELECT x.id AS run,x.origin AS command_id,x.planned,p.combination,p.repetition,x.predecessor,x.state,x.activity,v.id AS evaluation,v.activity AS evaluation_activity,v.target,v.outcome,v.gap
            FROM executions x JOIN planned_runs p ON x.planned=p.id JOIN evaluations v ON v.source_run=x.id WHERE x.experiment=? ORDER BY x.rowid"),
        ("activities","SELECT id,kind,required,funding,state,CAST(revision AS TEXT) AS revision,deliverable,evidence,reason FROM activities WHERE experiment=? ORDER BY rowid"),
        ("dependencies","SELECT activity,predecessor FROM dependencies WHERE experiment=? ORDER BY rowid"),
        ("tasks","SELECT t.* FROM planned_tasks t JOIN executions x ON x.id=t.run WHERE x.experiment=? ORDER BY t.rowid"),
        ("attempts","SELECT t.* FROM attempts t JOIN executions x ON x.id=t.run WHERE x.experiment=? ORDER BY t.rowid"),
        ("assignments","SELECT s.* FROM assignments s JOIN activities a ON a.id=s.activity WHERE a.experiment=? ORDER BY s.rowid"),
        ("operations","SELECT o.* FROM operations o JOIN activities a ON a.id=o.activity WHERE a.experiment=? ORDER BY o.rowid"),
        ("operation_tasks","SELECT t.* FROM operation_tasks t JOIN executions x ON x.id=t.run WHERE x.experiment=? ORDER BY t.rowid"),
        ("settlements","SELECT b.id,b.operation,b.evidence,b.updated FROM obligations b JOIN operations o ON o.id=b.operation JOIN activities a ON a.id=o.activity WHERE a.experiment=? AND b.evidence IS NOT NULL ORDER BY b.rowid"),
    ] { v[name]=json!(rows(db,sql,key)?); }
    v["deployment"] = json!("unqualified");
    v["implementation_independence"] = json!("not_established");
    Ok(v)
}

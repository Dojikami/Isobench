//! Read only public lifecycle fields. Plans, answers and recovery bytes stay private.
use super::*;
use rusqlite::types::ValueRef;

pub(crate) fn rows(db: &Connection, sql: &str, key: &str) -> Result<Vec<Value>> {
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
            if f == "ordinal" {
                continue;
            }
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

// The method log describes evidence, never an experiment's lifecycle.
// A planned execution may not have materialized its first method event yet.
pub fn summary(store: &Store, run: &str) -> Result<Value> {
    let mut value =
        if store
            .db
            .query_row("SELECT EXISTS(SELECT 1 FROM runs WHERE id=?)", [run], |r| {
                r.get::<_, bool>(0)
            })?
        {
            let record = store.load(run)?;
            record.summary(record.verify()?)?
        } else {
            json!({"run":run})
        };
    project(store, run, &mut value)?;
    ensure!(!value["stage"].is_null(), "run_missing");
    Ok(value)
}
pub fn project(store: &Store, run: &str, value: &mut Value) -> Result<()> {
    if let Some(view) = rows(
        &store.db,
        "SELECT x.experiment,x.origin AS command,x.state AS run_state,
                w.state AS workload_state,a.state AS evaluation_state,v.outcome,v.gap
         FROM executions x JOIN activities w ON x.activity=w.id
         JOIN evaluations v ON v.source_run=x.id AND v.rowid=(SELECT min(rowid) FROM evaluations WHERE source_run=x.id) JOIN activities a ON a.id=v.activity WHERE x.id=?",
        run,
    )?
    .pop()
    {
        value["method_stage"] = value["stage"].take();
        value["stage"] =
            if view["workload_state"] == "cancelled" || view["evaluation_state"] == "cancelled" {
                json!("cancelled")
            } else if !view["gap"].is_null() {
                json!("evidence_gap")
            } else if value["method_stage"].is_null() {
                view["run_state"].clone()
            } else {
                value["method_stage"].clone()
            };
        value["lifecycle"] = view;
    }
    Ok(())
}

pub fn list(db: &Connection) -> Result<Value> {
    Ok(
        json!({"experiments":rows(db,"SELECT id, state, CAST(revision AS TEXT) AS revision, objective FROM experiments WHERE id<>? ORDER BY rowid DESC","")?}),
    )
}
// Older schemas expose only their service-specific budgets. Once balances
// exist the summary must use exactly the same net allocation and availability.
fn budget_summary(state: &Value, key: &str, unit: &str, mut budget: Value) -> Result<Value> {
    if let Some(rows) = state["balances"].as_array() {
        let root = rows
            .iter()
            .find(|b| b["scope"] == key && b["unit"] == unit)
            .context("missing experiment balance")?;
        for field in ["allocated", "unit", "consumed", "committed", "available"] {
            budget[field] = root[field].clone();
        }
    }
    Ok(budget)
}

// A persisted pending reconciliation does not prove that this writer
// still owns an in-flight invocation. Never hide it from obligations.
pub(super) fn unresolved(store: &Store, key: &str) -> Result<Vec<Value>> {
    let mut open = rows(&store.db,
        "SELECT o.id,o.activity,o.state,o.reconciliation,o.run FROM operations o JOIN activities a ON a.id=o.activity
        WHERE a.experiment=? AND o.reconciliation<>'resolved'",key)?;
    for op in &mut open {
        let run = op
            .as_object_mut()
            .context("missing operation")?
            .remove("run")
            .context("missing run")?;
        // Only a resident can report liveness. Preserve the historical
        // offline view, including installations read before upgrade.
        if store.runtime.is_some() {
            op["live"] = json!(
                op["state"] == "running"
                    && op["reconciliation"] == "pending"
                    && run.as_str().is_some_and(|id| store.running(id))
            );
        }
    }
    Ok(open)
}

pub fn inspect(store: &Store, id: &ExperimentId, only_open: bool) -> Result<Value> {
    let db = &store.db;
    let key = id.as_str();
    let mut v=rows(db,"SELECT e.id AS experiment,e.state, CAST(e.revision AS TEXT) AS revision, e.objective,e.findings,p.preview AS preview_sha
        FROM experiments e JOIN plans p ON p.experiment=e.id WHERE e.id=?",key)?.pop().context("experiment_missing")?;
    v["checkpoint"] = store.history.status();
    let schema = crate::storage::version(db)?;
    let ordinal = if schema >= 1000 { "ordinal" } else { "rowid" };
    if schema >= 1200 {
        // Both views describe the same parent, even if independent cessation
        // arrived without a permit. Never infer retirement from a publication.
        let disposition = "CASE WHEN d.instance_sha IS NULL THEN NULL
            WHEN EXISTS(SELECT 1 FROM effect_evidence e WHERE e.operation=o.id
                AND e.slot_available=0 AND e.terminal IS NOT NULL)
            THEN 'cessation_without_authorization' ELSE coalesce(t.decision,'retain_source') END";
        v["publications"]=json!(rows(db,&format!("SELECT p.run,p.state,p.access,p.retention,
            {disposition} AS retirement
            FROM publications p JOIN executions x ON x.id=p.run JOIN operations o ON o.run=x.id AND o.action='execute'
            JOIN admissions d ON d.operation=o.id LEFT JOIN retirement_authorizations t ON t.operation=o.id
            WHERE x.experiment=? ORDER BY p.rowid"),key)?);
        v["capture_gaps"] = json!(rows(
            db,
            "SELECT g.* FROM capture_gaps g JOIN executions x ON x.id=g.run WHERE x.experiment=? ORDER BY g.rowid",
            key
        )?);
        v["disposable_sources"] = json!(rows(
            db,
            &format!(
                "SELECT o.run,{disposition} AS disposition
            FROM operations o JOIN admissions d ON d.operation=o.id JOIN executions x ON x.id=o.run
            LEFT JOIN retirement_authorizations t ON t.operation=o.id
            WHERE x.experiment=? AND d.instance_sha IS NOT NULL ORDER BY o.rowid"
            ),
            key
        )?);
    }
    if schema >= 1100 {
        let mut heads=rows(db,"SELECT s.operation,s.seq,s.head,s.processed,s.recoverable FROM supervisor_checkpoints s
            JOIN operations o ON o.id=s.operation JOIN activities a ON o.activity=a.id WHERE a.experiment=? ORDER BY s.rowid",key)?;
        for row in &mut heads {
            for name in ["processed", "recoverable"] {
                if let Some(data) = row[name].as_str() {
                    row[name] = wire::decode(data.as_bytes())?
                }
            }
        }
        v["supervisor_checkpoints"] = json!(heads);
    }
    if schema >= 1000 {
        for (name, sql) in [
            (
                "balances",
                "SELECT scope,unit,experiment,level,parent,actor_limit,destination,allocated AS original,allocated-returned AS allocated,committed,consumed,returned,settled,frozen,allocated-consumed-committed-returned AS available FROM balances WHERE experiment=? ORDER BY rowid",
            ),
            (
                "charges",
                "SELECT c.*,o.activity,o.assignment,o.run,o.actor,a.funding FROM charges c JOIN operations o ON c.operation=o.id JOIN activities a ON a.id=o.activity WHERE a.experiment=? ORDER BY c.rowid",
            ),
            (
                "reservations",
                "SELECT r.*,o.activity,o.assignment,o.actor FROM reservations r JOIN operations o ON r.operation=o.id JOIN activities a ON a.id=o.activity WHERE a.experiment=? ORDER BY r.rowid",
            ),
            (
                "admissions",
                "SELECT d.* FROM admissions d JOIN operations o ON d.operation=o.id JOIN activities a ON a.id=o.activity WHERE a.experiment=? ORDER BY d.rowid",
            ),
        ] {
            v[name] = json!(rows(db, sql, key)?);
        }
    }
    if schema >= 902 && let Some(budget)=rows(db,if schema>=1000 {
        "SELECT
        (SELECT sum(prompt_tokens) FROM inference_details WHERE experiment=?1) AS reported_prompt_tokens,
        (SELECT sum(completion_tokens) FROM inference_details WHERE experiment=?1) AS reported_completion_tokens
        FROM balances WHERE scope=?1 AND unit='requests'"
    }else{
        "SELECT b.requests AS allocated,'requests' AS unit,COUNT(c.operation) FILTER(WHERE c.allocation='consumed') AS consumed,
          COUNT(c.operation) FILTER(WHERE c.allocation IN ('reserved','unresolved')) AS committed,
          b.requests-COUNT(c.operation) FILTER(WHERE c.allocation<>'returned') AS available,
          SUM(c.prompt_tokens) AS reported_prompt_tokens,SUM(c.completion_tokens) AS reported_completion_tokens
         FROM inference_budgets b LEFT JOIN inference_calls c ON b.experiment=c.experiment
         WHERE b.experiment=? GROUP BY b.experiment"},key)?.pop() {
        v["inference_budget"]=budget_summary(&v, key, "requests", budget)?;
        v["inference_calls"]=json!(rows(db,&format!("SELECT * FROM inference_calls WHERE experiment=? ORDER BY {ordinal}"),key)?);
        if schema >= 903 {
            let table=if schema>=907 {"effect_evidence"}else{"inference_evidence"};
            let service = if schema >= 1101 { " AND c.offer_sha IS NOT NULL" } else { "" };
            v["inference_evidence"]=json!(rows(db,&format!("SELECT e.* FROM {table} e JOIN inference_calls c ON c.operation=e.operation WHERE c.experiment=?{service} ORDER BY e.rowid"),key)?);
        }
    }
    if schema >= 904
        && let Some(budget) = rows(
            db,
            if schema >= 1000 {
                "SELECT destination FROM balances WHERE scope=? AND unit='calls'"
            } else {
                "SELECT b.calls AS allocated,b.destination, 'calls' AS unit,
          COUNT(*) FILTER(WHERE c.tool_allocation='consumed') AS consumed,
          COUNT(*) FILTER(WHERE c.tool_allocation IN ('reserved','unresolved')) AS committed,
          b.calls-COUNT(*) FILTER(WHERE c.tool_allocation<>'returned') AS available
         FROM tool_budgets b LEFT JOIN agent_calls c ON b.experiment=c.experiment
         WHERE b.experiment=? GROUP BY b.experiment"
            },
            key,
        )?
        .pop()
    {
        v["tool_budget"] = budget_summary(&v, key, "calls", budget)?;
        v["agent_calls"] = json!(rows(
            db,
            &format!(
                "SELECT c.*,o.actor,o.action,o.assignment,o.run FROM agent_calls c JOIN operations o ON c.operation=o.id WHERE c.experiment=? ORDER BY c.{ordinal}"
            ),
            key
        )?);
        if schema >= 905 {
            let table = if schema >= 907 {
                "effect_evidence"
            } else {
                "tool_evidence"
            };
            v["tool_evidence"] = json!(rows(
                db,
                &format!(
                    "SELECT e.* FROM {table} e JOIN agent_calls c ON c.operation=e.operation WHERE c.experiment=? AND c.tool_allocation IS NOT NULL ORDER BY e.rowid"
                ),
                key
            )?);
            for call in v["agent_calls"].as_array_mut().context("missing calls")? {
                for field in ["controller_us", "reacquire_us"] {
                    if let Some(data) = call[field].as_str() {
                        call[field] = serde_json::from_str(data)?;
                    }
                }
            }
        }
    }
    if schema >= 908 && v.get("tool_budget").is_some() {
        crate::inference::agent::show_allocation(store, key, &mut v)?;
    }
    if schema >= 1101 || (schema >= 908 && v.get("tool_budget").is_some()) {
        v["execution_evidence"] = json!(rows(
            db,
            "SELECT e.* FROM effect_evidence e
            JOIN operations o ON o.id=e.operation JOIN activities t ON o.activity=t.id
            WHERE o.action IN ('execute','assess','check') AND t.experiment=?
            AND NOT EXISTS(SELECT 1 FROM inference_calls c WHERE c.operation=o.id AND c.offer_sha IS NOT NULL)
            ORDER BY e.rowid",
            key
        )?);
    }
    v["obligations"]=json!(rows(db,"SELECT b.id,b.operation,o.assignment,a.id AS activity,a.funding,b.unit,b.amount,b.source,
        CAST(b.revision AS TEXT) AS revision,b.updated FROM obligations b JOIN operations o ON o.id=b.operation
        JOIN activities a ON a.id=o.activity WHERE a.experiment=? AND b.evidence IS NULL ORDER BY b.rowid",key)?);
    v["unresolved_operations"] = json!(unresolved(store, key)?);
    v["open_deliverables"] = json!(rows(
        db,
        "SELECT id,deliverable,state FROM activities WHERE experiment=? AND required AND state IN ('pending','running','finalizing') ORDER BY rowid",
        key
    )?);
    v["accounting"] = if v.get("supervisor_allocation").is_some()
        || v["balances"].as_array().is_some_and(|rows| {
            rows.iter().any(|b| {
                b["level"] == "experiment" && (b["committed"] != 0 || !b["frozen"].is_null())
            })
        })
        || v["charges"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|c| c["final"].is_null()))
        || v["obligations"].as_array().is_some_and(|o| !o.is_empty())
        || v.get("tool_budget").is_some_and(|b| b["committed"] != 0)
        || v.get("inference_budget")
            .is_some_and(|b| b["committed"] != 0)
    {
        json!("outstanding")
    } else {
        json!("no_recorded_open_charges")
    };
    if only_open {
        return Ok(v);
    }
    if schema >= 1300 {
        v["evaluations"] = json!(rows(
            db,
            "SELECT id,activity,source_run,predecessor,kind,reason,target,input_sha,outcome,gap,report_sha, CAST(policy AS TEXT) AS pins FROM evaluations WHERE experiment=? ORDER BY rowid",
            key
        )?);
        for row in v["evaluations"].as_array_mut().unwrap() {
            let pins = row.as_object_mut().unwrap().remove("pins").unwrap();
            if let Some(data) = pins.as_str() {
                let p = wire::decode::<crate::evaluation::Review>(data.as_bytes())?.policy;
                row["method_sha"] = json!(p.method()?);
                row["criterion"] = json!(p.criterion);
                row["scope"] = json!(p.scope);
            }
        }
        for (name,sql) in [
            ("assessments","SELECT a.* FROM assessments a JOIN evaluations v ON a.evaluation=v.id WHERE v.experiment=? ORDER BY a.rowid"),
            ("result_revisions","SELECT r.* FROM result_revisions r JOIN assessments a ON r.selected=a.id JOIN evaluations v ON v.id=a.evaluation WHERE v.experiment=? ORDER BY r.rowid"),
            ("assessment_targets","SELECT t.* FROM assessment_targets t JOIN executions x ON x.id=t.run WHERE x.experiment=? ORDER BY t.rowid"),
            ("diagnostic_passing_tasks","SELECT DISTINCT x.planned,a.task FROM result_revisions r JOIN assessments a ON r.selected=a.id JOIN executions x ON x.id=a.run
                WHERE x.experiment=? AND a.task IS NOT NULL AND a.verdict='pass' AND r.perspective<>'exploratory'
                AND NOT EXISTS(SELECT 1 FROM result_revisions n WHERE n.predecessor=r.id AND n.perspective<>'exploratory') ORDER BY x.planned,a.task")
        ] { v[name]=json!(rows(db,sql,key)?); }
        v["credited_tasks"] = v["diagnostic_passing_tasks"].clone();
        if schema >= 1401 {
            v["credited_tasks_semantics"] = json!("diagnostic_any_current_nonexploratory_pass");
        } else {
            v.as_object_mut()
                .unwrap()
                .remove("diagnostic_passing_tasks");
        }
    }
    for (name,sql) in [
        ("runs","SELECT x.id AS run,x.origin AS command_id,x.planned,p.combination,p.repetition,x.predecessor,x.state,x.activity,v.id AS evaluation,v.activity AS evaluation_activity,v.target,v.outcome,v.gap
            FROM executions x JOIN planned_runs p ON x.planned=p.id JOIN evaluations v ON v.source_run=x.id AND v.rowid=(SELECT min(rowid) FROM evaluations WHERE source_run=x.id) WHERE x.experiment=? ORDER BY x.rowid"),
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

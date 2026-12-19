//! Repeat a local plan, without inheriting any execution or result.
use super::*;
use crate::integrity::History;

pub(super) fn authorize(db: &Connection, h: &History, source: &ExperimentId) -> Result<()> {
    // A new experiment has its own scope, including for future protected exports.
    // Read alone cannot authorize moving the answer key into that scope.
    for action in ["read", "export"] {
        crate::governance::authorize(db, h, action, source.as_str())?;
    }
    Ok(())
}

pub(super) fn prepare(
    store: &Store,
    source: &ExperimentId,
    expect: &str,
    install: &Installation,
) -> Result<planning::Prepared> {
    authorize(&store.db, &store.history, source)?;
    let frozen: Vec<u8> = store
        .db
        .query_row(
            "SELECT frozen FROM plans WHERE experiment=? AND revision=1 AND preview=?",
            params![source.as_str(), expect],
            |r| r.get(0),
        )
        .optional()?
        .context("plan_changed")?;
    let d: Definition = wire::decode(&frozen)?;
    d.validate()?;
    // Do not send the frozen workload to a substitute validator.
    ensure!(
        d.controller == crate::build()? && d.pins == install.pins,
        "installation_changed"
    );
    let request = match d.selection {
        Some(s) => s.request()?,
        None => serde_json::to_value(d.plan)?,
    };
    // Re-run the same checks as start, including current reviews, catalog
    // access and validation of all included coordinates.
    let p = planning::prepare_input(request, d.key, None, Some(store), install, None)?;
    ensure!(p.fingerprint == expect, "plan_changed");
    Ok(p)
}

pub(super) fn link(
    db: &Connection,
    source: &ExperimentId,
    child: &ExperimentId,
    expect: &str,
) -> Result<()> {
    ensure!(
        db.execute(
            "INSERT INTO replications(experiment,source,revision,preview)
             SELECT c.experiment,s.experiment,s.revision,s.preview
             FROM plans s JOIN plans c ON c.preview=s.preview AND c.frozen=s.frozen
             WHERE s.experiment=? AND s.revision=1 AND c.experiment=? AND c.revision=1 AND s.preview=?",
            params![source.as_str(), child.as_str(), expect],
        )? == 1,
        "plan_changed"
    );
    Ok(())
}

pub(super) fn lineage(store: &Store, child: &ExperimentId) -> Result<Value> {
    store.permit("read", child.as_str())?;
    let mut link = query::rows(
        &store.db,
        "SELECT experiment,source,revision AS source_plan_revision,preview AS preview_sha
         FROM replications WHERE experiment=?",
        child.as_str(),
    )?
    .pop()
    .context("replication_missing")?;
    store.permit("read", link["source"].as_str().context("missing source")?)?;
    link["coordinates"] = json!(query::rows(
        &store.db,
        "SELECT p.combination,p.repetition,p.id AS source_planned,c.id AS planned,
                x.id AS source_run,y.id AS run
         FROM replications r JOIN planned_runs p ON p.experiment=r.source AND p.revision=r.revision
         JOIN planned_runs c ON c.experiment=r.experiment AND c.revision=1
             AND c.combination=p.combination AND c.repetition=p.repetition
         JOIN executions x ON x.planned=p.id AND x.predecessor IS NULL
         JOIN executions y ON y.planned=c.id AND y.predecessor IS NULL
         WHERE r.experiment=? ORDER BY c.combination,c.repetition",
        child.as_str(),
    )?);
    link["schema"] = json!("lineage/1");
    Ok(link)
}

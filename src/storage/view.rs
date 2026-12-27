//! Attach the population behind a represented result, even if its public
//! projection contains only aggregate scores. Never publish the source data.
use super::*;
use serde_json::Value;
use std::collections::BTreeSet;

// Both analysis projections have already verified each revision and
// authorized all its inputs. Include peers even in a summary with no IDs.
fn analysis_scopes(
    db: &Connection,
    revisions: &[Value],
    scopes: &mut BTreeSet<String>,
) -> Result<()> {
    let mut inputs = db.prepare("SELECT experiment FROM analysis_inputs WHERE analysis=?")?;
    for revision in revisions {
        let id = revision["analysis"].as_str().context("missing analysis")?;
        let rows = inputs
            .query_map([id], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ensure!(!rows.is_empty(), "missing analysis input");
        scopes.extend(rows);
    }
    Ok(())
}

impl Store {
    pub(crate) fn add_view_cases(
        &self,
        view: &str,
        target: &str,
        value: &Value,
        members: &mut BTreeSet<String>,
    ) -> Result<()> {
        let mut scopes = BTreeSet::from([target.to_owned()]);
        match view {
            // Inventories, lineage and schedules carry no result. The caller
            // still fingerprints every visible value in these projections.
            "catalog.inspect" | "catalog.list" | "list" | "experiment.list"
            | "experiment.lineage" | "experiment.load" => return Ok(()),
            "show" | "report" | "run" | "resume" | "cancel" => {
                let run = value["run"].as_str().context("missing run")?;
                ensure!(self.run_scope(run)? == target, "wrong run scope");
                if run == target {
                    let record = self.load(run)?;
                    members.extend(crate::governance::case_pins(&record.definition.plan.tasks)?);
                    return Ok(());
                }
            }
            "experiment.analysis" => {
                analysis_scopes(&self.db, std::slice::from_ref(value), &mut scopes)?
            }
            "experiment.impact" => analysis_scopes(
                &self.db,
                value["analyses"].as_array().context("missing analyses")?,
                &mut scopes,
            )?,
            "experiment.show"
            | "experiment.obligations"
            | "experiment.measurement"
            | "experiment.measurements"
            | "experiment.range"
            | "experiment.evaluation-report" => {}
            _ => anyhow::bail!("unknown evidence view"),
        }
        for scope in scopes {
            members.extend(crate::experiment::case_pins(&self.db, &scope)?);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn aggregate_includes_only_the_referenced_populations() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE analysis_inputs(analysis TEXT, experiment TEXT);
             INSERT INTO analysis_inputs VALUES('a','left'),('a','right'),
                 ('b','left'),('b','peer'),('c','unrelated');",
        )?;
        let mut scopes = BTreeSet::new();
        let summary = json!({"analysis":"a","finding":{"score":1}});
        analysis_scopes(&db, &[summary, json!({"analysis":"b"})], &mut scopes)?;
        assert_eq!(
            scopes,
            BTreeSet::from(["left".into(), "right".into(), "peer".into()])
        );
        assert!(analysis_scopes(&db, &[json!({"analysis":"absent"})], &mut scopes).is_err());
        Ok(())
    }
}

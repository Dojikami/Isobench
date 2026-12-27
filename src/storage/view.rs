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

// These projections also describe queued work. Link a Result only when
// the response gives an outcome, a finding, or a measured diagnostic.
fn reveals_outcome(v: &Value) -> bool {
    let rows = |field: &str| v[field].as_array().map(Vec::as_slice).unwrap_or_default();
    v["findings"].is_string()
        || rows("runs").iter().any(|r| {
            matches!(
                r["state"].as_str(),
                Some("completed" | "failed" | "timed_out")
            ) || r["outcome"].is_string()
        })
        || rows("operations").iter().any(|op| op["state"] != "running")
        // Admission is charged on issue, before any outcome exists.
        || rows("charges").iter().any(|row| {
            row["unit"] != "admissions"
                && (!row["final"].is_null() || row["verified"].as_u64().is_some_and(|n| n > 0))
        })
        || [
            "assessments",
            "publications",
            "capture_gaps",
            "inference_evidence",
            "tool_evidence",
            "execution_evidence",
        ]
        .iter()
        .any(|key| !rows(key).is_empty())
        || ["inference_calls", "agent_calls"].iter().any(|key| {
            rows(key).iter().any(|call| {
                call["elapsed_us"].is_number()
                    || call["completion_tokens"].is_number()
                    || call["result_sha"].is_string()
            })
        })
}

impl Store {
    pub(crate) fn result_view(
        &self,
        view: &str,
        target: &str,
        value: &Value,
    ) -> Result<Option<(String, BTreeSet<String>)>> {
        let mut scopes = BTreeSet::from([target.to_owned()]);
        let revision = match view {
            "experiment.receipt" => {
                if !value["terminal"].is_string()
                    && !matches!(value["state"].as_str(), Some("failed" | "timed_out"))
                {
                    return Ok(None);
                }
                crate::governance::pin(value)?
            }
            "show" | "report" | "run" | "resume" | "cancel" => {
                // A retry can be pending while a previous Run in this same
                // Experiment already has a Result. Only this Run was read.
                let run = value["run"].as_str().context("missing run")?;
                ensure!(self.run_scope(run)? == target, "wrong run scope");
                if value["record_sha"].is_null() {
                    ensure!(
                        matches!(
                            value["lifecycle"]["run_state"].as_str(),
                            Some("pending" | "cancelled")
                        ),
                        "missing result revision"
                    );
                    return Ok(None);
                }
                let record = self.load(run)?;
                let revision = digest(&record)?;
                ensure!(value["record_sha"] == revision, "result changed");
                let pins = crate::governance::result_pins(&record)?;
                return Ok((!pins.is_empty()).then_some((revision, pins)));
            }
            "experiment.analysis" => {
                analysis_scopes(&self.db, std::slice::from_ref(value), &mut scopes)?;
                value["sha"]
                    .as_str()
                    .context("missing analysis revision")?
                    .to_owned()
            }
            "experiment.impact" => {
                let revisions = value["analyses"].as_array().context("missing analyses")?;
                if revisions.is_empty() {
                    return Ok(None);
                }
                analysis_scopes(&self.db, revisions, &mut scopes)?;
                crate::governance::pin(value)?
            }
            "experiment.show" | "experiment.obligations" => {
                if !reveals_outcome(value) {
                    return Ok(None);
                }
                crate::governance::pin(value)?
            }
            "experiment.measurement" => value["artifact"]
                .as_str()
                .context("missing measurement revision")?
                .to_owned(),
            "experiment.range" => crate::governance::pin(value)?,
            "experiment.evaluation-report" => digest(value)?,
            _ => anyhow::bail!("unknown evidence view"),
        };
        let mut members = BTreeSet::new();
        for scope in scopes {
            members.extend(crate::experiment::case_pins(&self.db, &scope)?);
        }
        Ok((!members.is_empty()).then_some((revision, members)))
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

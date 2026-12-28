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
        // Both views list running operations under unresolved_operations.
        // Absence of a live owner alone cannot establish an outcome.
        || rows("operations").iter().any(|op| op["state"] != "running")
        || rows("unresolved_operations").iter().any(|op| op["reconciliation"] == "unresolved")
        // Admission is charged on issue, before any outcome exists.
        || rows("charges").iter().any(|row| {
            row["unit"] != "admissions"
                && (!row["final"].is_null() || row["verified"].as_u64().is_some_and(|n| n > 0))
        })
        // A billing conflict freezes a balance. Observed child calls can
        // already appear as consumption before the parent posts its charges.
        || rows("balances").iter().any(|b| {
            b["frozen"].is_string()
                || (b["unit"] != "admissions" && b["consumed"].as_u64().is_some_and(|n| n > 0))
        })
        || rows("supervisor_allocations").iter().any(|a| {
            a["interrupted"] == true
                || matches!(a["last_event"].as_str(), Some("call_observed" | "finished"))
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
                call["outcome"].is_string()
                    || call["elapsed_us"].is_number()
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
            "experiment.measurements" => {
                // A registered but untouched source reveals no Result. The
                // high sequence covers observations and explicit gaps. A
                // closure or break can disclose loss even with no batches.
                let sources = value["sources"].as_array().context("missing sources")?;
                if value["collection"]["blocked"].is_null()
                    && !value["collection"]["used"].as_u64().is_some_and(|n| n > 0)
                    && !sources.iter().any(|source| {
                        let coverage = &source["coverage"];
                        coverage["high"].as_str().is_some_and(|high| high != "0")
                            || !coverage["tail"].is_null()
                            || coverage["broken"] == true
                    })
                {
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
    fn obligations_distinguish_interruption_from_pending_work() {
        // The obligations projection omits the full operations and runs lists.
        let mut status = json!({"unresolved_operations":[
            {"state":"running","reconciliation":"pending","live":false}
        ]});
        assert!(!reveals_outcome(&status));
        status["unresolved_operations"][0] =
            json!({"state":"unconfirmed","reconciliation":"unresolved","live":false});
        assert!(reveals_outcome(&status));
    }

    #[test]
    fn call_failure_without_timing_or_usage_is_a_result() {
        let mut status = json!({"inference_calls":[
            {"offer_sha":"offer","allocation":"reserved","outcome":null,"elapsed_us":null}
        ]});
        assert!(!reveals_outcome(&status));
        status["inference_calls"][0]["outcome"] = json!("unconfirmed");
        assert!(reveals_outcome(&status));
    }

    #[test]
    fn witnessed_outcomes_can_precede_parent_settlement() {
        for (event, interrupted, outcome) in [
            ("reserved", false, false),
            ("call_intent", false, false),
            ("call_intent", true, true),
            ("call_observed", false, true),
            ("finished", false, true),
        ] {
            let view = json!({"supervisor_allocations":[
                {"last_event":event,"interrupted":interrupted}
            ]});
            assert_eq!(reveals_outcome(&view), outcome);
        }
    }

    #[test]
    fn balance_diagnostics_exclude_initial_admission_and_reservations() {
        let mut status = json!({"balances":[
            {"unit":"admissions","consumed":1,"frozen":null},
            {"unit":"requests","committed":2,"consumed":0,"frozen":null}
        ]});
        assert!(!reveals_outcome(&status));
        status["balances"][1]["frozen"] = json!("operation:conflicting-report");
        assert!(reveals_outcome(&status));
        status["balances"][1] = json!({"unit":"requests","committed":1,"consumed":1});
        assert!(reveals_outcome(&status));
    }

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

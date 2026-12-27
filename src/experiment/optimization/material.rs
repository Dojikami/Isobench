//! Check Result availability under the same writer lock as the decision.
//! Task input fingerprints identify the population behind a Result.
use super::*;
use crate::storage::disclosure;
use std::collections::BTreeSet;

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Exposure {
    Clear,
    Exposed,
    Unknown,
}

impl Exposure {
    pub fn require_clear(&self) -> Result<()> {
        match self {
            Self::Exposed => bail!("previously_exposed_material"),
            Self::Unknown => bail!("independence_unknown"),
            Self::Clear => Ok(()),
        }
    }
}

pub(super) fn tracked(db: &Connection) -> Result<()> {
    ensure!(disclosure::tracked(db)?, "independence_unknown");
    Ok(())
}

// Only a Result-bearing projection carries this schema. Preflight checks,
// catalog knowledge and denied requests cannot disclose a Result.
pub(super) fn view_members(decision: &Value) -> Result<BTreeSet<String>> {
    let c = &decision["context"];
    ensure!(
        decision["allowed"] == true
            && decision["actor"].as_str().is_some_and(wire::id)
            && decision["action"].is_string()
            && decision["time"].is_i64()
            && c["schema"] == "material.view/4"
            && c["view"].as_str().is_some_and(wire::id)
            && (c["view"] != "portable.export"
                || c["recipient"].as_str().is_some_and(crate::valid_id))
            && c["revision"].as_str().is_some_and(crate::catalog::sha)
            && c["disclosure"] == "possibly_delivered",
        "invalid_result_view"
    );
    let members: BTreeSet<String> = serde_json::from_value(c["members"].clone())?;
    ensure!(
        !members.is_empty() && members.iter().all(|m| crate::catalog::sha(m)),
        "missing_result_population"
    );
    Ok(members)
}

// Follow the Result IDs in the permitted view. Never search proposal text,
// settings, expected outcomes or raw outputs for coincidental Task matches.
fn offer(db: &Connection, result: &Value, trials: &mut BTreeSet<String>) -> Result<()> {
    let input = &result["input"];
    ensure!(
        input["schema"] == "proposal.input/1"
            && result["recipient"] == input["strategy"]
            && result["view_revision"] == pin(input)?
            && result["time"].is_i64()
            && result["disclosure"] == "possibly_delivered",
        "incomplete offer"
    );
    for feedback in input["feedback"].as_array().context("missing feedback")? {
        let score = event(db, field(feedback, "result")?)?;
        ensure!(
            score["request"]["schema"] == "search.score/1",
            "invalid feedback"
        );
        trials.insert(field(&score["result"], "trial")?.to_owned());
    }
    // A visible promotion implies acceptance of the required comparisons.
    // An unchanged baseline does not tell a strategy why it was retained.
    // The private latest_comparison audit link is not in the offer.
    let head = event(db, field(&result["indirect"], "head_decision")?)?;
    ensure!(
        head["result"]["baseline"] == input["revision"],
        "invalid offered head"
    );
    if head["result"]["promoted"] == true {
        let request = &head["request"];
        trials.insert(field(request, "validation")?.to_owned());
        if let Some(id) = request["confirmation"].as_str() {
            trials.insert(id.to_owned());
        }
    }
    Ok(())
}

// A score for the ranker is available on commit. A private score for a
// validation or confirmation pair enters selection only via a disclosure.
pub(super) fn ranker(result: &Value) -> Result<bool> {
    match result["scores"].as_array().map(Vec::len) {
        Some(1) => {
            ensure!(
                result["recipient"] == "ranker"
                    && result["disclosure"] == "possibly_delivered"
                    && result["time"].is_i64(),
                "incomplete exploration disclosure"
            );
            Ok(true)
        }
        Some(2) => Ok(false),
        _ => bail!("missing scores"),
    }
}

fn selection(
    store: &Store,
    family: &str,
    bytes: &[u8],
    trials: &mut BTreeSet<String>,
) -> Result<(BTreeSet<String>, bool)> {
    let body: Value = wire::decode(bytes)?;
    let result = &body["result"];
    match field(&body["request"], "schema")? {
        "search.result/1" => return reuse::selected(store, family, &body),
        "search.offer/1" => offer(&store.db, result, trials)?,
        "search.score/1" => {
            if ranker(result)? {
                trials.insert(field(result, "trial")?.to_owned());
            }
        }
        _ => bail!("missing Result history"),
    }
    Ok((BTreeSet::new(), true))
}

pub(super) fn exposure(store: &Store, s: &Search, set: &BTreeSet<String>) -> Result<Exposure> {
    let db = &store.db;
    let mut complete = disclosure::tracked(db)?;
    let mut exposed = false;
    let mut trials = BTreeSet::new();
    disclosure::visit_results(db, &s.family, |bytes| {
        match selection(store, &s.family, bytes, &mut trials) {
            Ok((members, known)) => {
                exposed |= !members.is_disjoint(set);
                complete &= known;
            }
            Err(_) => complete = false,
        }
    })?;
    if exposed {
        return Ok(Exposure::Exposed);
    }
    for trial in trials {
        let members = disclosure::members(db, &trial)?;
        if !set.is_disjoint(&members) {
            return Ok(Exposure::Exposed);
        }
        let reservation = event(db, &trial)?;
        complete &= !members.is_empty() && reservation["result"]["cases"] == members.len();
    }

    // Include possible deliveries before opening the family and before
    // revocation. A later reporting link cannot erase an earlier delivery.
    if !s.policy.selectors.is_empty() {
        let Ok(ids) = store.history.access_ids() else {
            return Ok(Exposure::Unknown);
        };
        for key in ids {
            let Ok(entry) = store.history.read_access(&key) else {
                complete = false;
                continue;
            };
            let d = &entry["decision"];
            if d["allowed"] == false
                || !d["context"]["schema"]
                    .as_str()
                    .is_some_and(|schema| schema.starts_with("material.view/"))
            {
                continue;
            }
            let Some(actor) = d["actor"].as_str() else {
                complete = false;
                continue;
            };
            if s.policy.selectors.iter().any(|id| id == actor) {
                match view_members(d) {
                    Ok(members) if !members.is_disjoint(set) => return Ok(Exposure::Exposed),
                    Ok(_) => (),
                    Err(_) => complete = false,
                }
            }
        }
    }
    Ok(if complete {
        Exposure::Clear
    } else {
        Exposure::Unknown
    })
}

pub(super) fn recheck(store: &Store, s: &Search, trial: &str) -> Result<Exposure> {
    let set = disclosure::members(&store.db, trial)?;
    let reservation = event(&store.db, trial)?;
    let result = &reservation["result"];
    if set.is_empty()
        || result["cases"] != set.len()
        || result["confirmation_exposure"] != "clear"
        || result["members_sha"] != wire::digest(&set)?
    {
        return Ok(Exposure::Unknown);
    }
    exposure(store, s, &set)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_view_requires_a_recipient_revision_and_population() -> Result<()> {
        let member = pin(&json!({"question":"where?"}))?;
        let members = BTreeSet::from([member]);
        let context = governance::material_context("report", &pin(&json!({"score":1}))?, &members);
        let view =
            json!({"actor":"reader","action":"read","allowed":true,"time":1,"context":context});
        assert_eq!(view_members(&view)?, members);
        for key in ["time", "actor", "allowed", "action"] {
            let mut incomplete = view.clone();
            incomplete[key] = Value::Null;
            assert!(view_members(&incomplete).is_err());
        }
        for key in ["revision", "members", "disclosure", "view"] {
            let mut incomplete = view.clone();
            incomplete["context"][key] = Value::Null;
            assert!(view_members(&incomplete).is_err());
        }
        let mut legacy = view;
        legacy["context"]["schema"] = json!("material.view/3");
        assert!(view_members(&legacy).is_err());
        Ok(())
    }
}

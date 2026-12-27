//! Exact input membership within a search family. The private operator may
//! prepare Tasks. Check actual selector views and strategy deliveries.
use super::*;
use crate::storage::disclosure::{self, Material};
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

// Only Task inputs belong to the trial. Disclosures cover a wider set.
pub(super) fn definition(d: &Definition) -> Result<BTreeSet<String>> {
    let mut set = governance::case_pins(&d.plan.tasks)?;
    if let Some(s) = &d.selection {
        set.extend(crate::catalog::graph_members(s.definitions())?);
    }
    Ok(set)
}

pub(super) fn access(decision: &Value, set: &BTreeSet<String>) -> Exposure {
    let c = &decision["context"];
    if decision["allowed"] == false {
        return Exposure::Clear;
    }
    if decision["allowed"] != true || !decision["action"].is_string() {
        return Exposure::Unknown;
    }
    match c["schema"].as_str() {
        Some("material.view/1" | "material.view/2" | "material.view/3") => {
            let Some(members) = c["members"].as_array() else {
                return Exposure::Unknown;
            };
            if members
                .iter()
                .any(|v| v.as_str().is_some_and(|s| set.contains(s)))
            {
                return Exposure::Exposed;
            }
            if c["schema"] != "material.view/3"
                || !decision["actor"].as_str().is_some_and(wire::id)
                || !decision["time"].is_i64()
                || !c["view"].as_str().is_some_and(wire::id)
                || (c["view"] == "portable.export"
                    && !c["recipient"].as_str().is_some_and(crate::valid_id))
                || !c["revision"].as_str().is_some_and(crate::catalog::sha)
                || c["disclosure"] != "possibly_delivered"
                || members.is_empty()
                || !members
                    .iter()
                    .all(|v| v.as_str().is_some_and(crate::catalog::sha))
            {
                return Exposure::Unknown;
            }
        }
        Some("catalog.check/1" | "evidence.check/1") => (),
        _ if decision["action"] == "read" && c["receipt"].is_string() => (),
        _ if matches!(
            decision["action"].as_str(),
            Some("catalog_read" | "catalog_write" | "read")
        ) || c["schema"]
            .as_str()
            .is_some_and(|s| s.starts_with("material.view/")) =>
        {
            return Exposure::Unknown;
        }
        _ => (),
    }
    Exposure::Clear
}

fn prior_pins(store: &Store, family: &str, item: Material) -> Result<(BTreeSet<String>, bool)> {
    let pins = match item {
        Material::Document(bytes) => governance::material_pins(&wire::decode(&bytes)?),
        Material::Run(id) => governance::record_pins(&store.load(&id)?),
        Material::ResultUse(bytes) => return reuse::selected(store, family, &bytes),
        Material::Offer(bytes) => {
            let event: Value = wire::decode(&bytes)?;
            let result = &event["result"];
            let input = &result["input"];
            ensure!(
                input["schema"] == "proposal.input/1"
                    && result["recipient"] == input["strategy"]
                    && result["view_revision"] == pin(input)?
                    && result["disclosure"] == "possibly_delivered",
                "incomplete offer"
            );
            // This is the actual delivery, including permitted feedback.
            governance::material_pins(input)
        }
        Material::Proposal(bytes) => {
            let event: Value = wire::decode(&bytes)?;
            let proposal = &event["request"];
            ensure!(
                proposal["schema"] == "search.propose/1",
                "incomplete proposal"
            );
            // A rejected nomination still came from a participant.
            governance::material_pins(proposal)
        }
    }?;
    Ok((pins, true))
}

// Check one immutable family and the actual participants in its selection.
// The writer lock spans this scan and the reservation or conditional head update.
pub(super) fn exposure(
    store: &Store,
    family: &str,
    selectors: &[String],
    set: &BTreeSet<String>,
    current: Option<&str>,
) -> Result<Exposure> {
    if disclosure::used(&store.db, family, set, current)? {
        return Ok(Exposure::Exposed);
    }
    let mut complete = disclosure::tracked(&store.db)?;
    let mut exposed = false;
    store.visit_material(family, selectors, current, |item| {
        if !exposed {
            match prior_pins(store, family, item) {
                Ok((pins, known)) => {
                    exposed = !pins.is_disjoint(set);
                    complete &= known;
                }
                Err(_) => complete = false,
            }
        }
        Ok(())
    })?;
    if exposed {
        return Ok(Exposure::Exposed);
    }

    // Include deliveries before opening the family and before revocation.
    // An isolated report cannot cancel an actual delivery to a selector.
    if !selectors.is_empty() {
        let Ok(ids) = store.history.access_ids() else {
            return Ok(Exposure::Unknown);
        };
        for key in ids {
            let Ok(entry) = store.history.read_access(&key) else {
                complete = false;
                continue;
            };
            let decision = &entry["decision"];
            let Some(actor) = decision["actor"].as_str() else {
                complete = false;
                continue;
            };
            if selectors.iter().any(|id| id == actor) {
                match access(decision, set) {
                    Exposure::Exposed => return Ok(Exposure::Exposed),
                    Exposure::Unknown => complete = false,
                    Exposure::Clear => (),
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
    exposure(store, &s.family, &s.policy.selectors, &set, Some(trial))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_view_matches_exact_nested_objects_values_and_keys() -> Result<()> {
        let view = json!({"settings":{"Respond with BLUE.":true,"items":[{"b":2,"a":1},"red"]}});
        let seen = governance::material_pins(&view)?;
        for v in [
            json!({"a":1,"b":2}),
            json!("red"),
            json!("Respond with BLUE."),
        ] {
            assert!(seen.contains(&pin(&v)?));
        }
        assert!(!seen.contains(&pin(&json!("BLUE"))?));
        Ok(())
    }

    #[test]
    fn incomplete_views_cannot_clear_a_case_or_hide_a_match() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path(), true)?;
        let case = json!({"a":1,"b":2});
        let set = BTreeSet::from([pin(&case)?]);
        let view = json!({"nested":[{"b":2,"a":1}]});
        let context = governance::material_context(
            "catalog.inspect",
            &pin(&view)?,
            &governance::material_pins(&view)?,
        );
        let mut decision = json!({"actor":"reader","action":"catalog_read","time":1,
            "allowed":true,"context":context});
        let other = BTreeSet::from([pin(&json!({"b":3,"a":1}))?]);
        assert_eq!(access(&decision, &other), Exposure::Clear);
        for key in ["members", "revision", "disclosure", "view"] {
            let mut incomplete = decision.clone();
            incomplete["context"][key] = Value::Null;
            assert_eq!(access(&incomplete, &other), Exposure::Unknown);
        }
        for key in ["actor", "time", "action", "allowed"] {
            let mut incomplete = decision.clone();
            incomplete[key] = Value::Null;
            assert_eq!(access(&incomplete, &other), Exposure::Unknown);
        }
        let mut legacy = decision.clone();
        legacy["context"]["schema"] = json!("material.view/1");
        legacy["context"]["members"] = json!([]);
        store.history.access(&legacy)?;
        assert_eq!(
            exposure(&store, "root", &["reader".into()], &set, None)?,
            Exposure::Unknown
        );
        decision["allowed"] = json!(false);
        store.history.access(&decision)?;
        assert_eq!(
            exposure(&store, "root", &["reader".into()], &set, None)?,
            Exposure::Unknown
        );
        decision["allowed"] = json!(true);
        store.history.access(&decision)?;
        assert_eq!(
            exposure(&store, "root", &["reader".into()], &set, None)?,
            Exposure::Exposed
        );
        Ok(())
    }

    #[test]
    fn feedback_and_rejected_proposal_are_visible() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path(), true)?;
        let feedback = json!({"passes":2});
        let input = json!({"schema":"proposal.input/1","strategy":{"name":"probe"},
            "feedback":[{"metrics":feedback}]});
        let offer = json!({"result":{"input":input,"view_revision":pin(&input)?,
            "recipient":input["strategy"],"disclosure":"possibly_delivered"}});
        let (seen, _) = prior_pins(&store, "root", Material::Offer(canonical(&offer)?))?;
        assert!(seen.contains(&pin(&feedback)?));
        let reply = json!({"request":{"schema":"search.propose/1","candidate":"outside",
            "reason":"exact phrase"},"result":{"accepted":false}});
        let (seen, _) = prior_pins(&store, "root", Material::Proposal(canonical(&reply)?))?;
        assert!(seen.contains(&pin(&json!("exact phrase"))?));
        assert!(!seen.contains(&pin(&json!("phrase"))?));
        Ok(())
    }

    #[test]
    fn structured_outputs_match_complete_values() -> Result<()> {
        let expected = pin(&json!({"x":2}))?;
        let text = br#"{"x":2}"#;
        assert!(governance::output_pins(text)?.contains(&expected));
        assert!(governance::output_pins(b"{}\n{\"item\":{\"x\":2}}\n")?.contains(&expected));
        assert!(!governance::output_pins(b"example: {\"x\":2}")?.contains(&expected));
        Ok(())
    }
}

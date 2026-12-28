//! Check Result availability and advancement under the decision's writer lock.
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
            && matches!(
                c["schema"].as_str(),
                Some("material.view/4" | "material.view/5" | "material.view/6")
            )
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
    // A reversal restores the name but exposes a new revision. Follow
    // predecessors (not the restored configuration) to the promotion.
    // Retention creates no revision and discloses no private verdict.
    let mut revision = field(input, "revision")?.to_owned();
    let mut decision = field(&result["indirect"], "head_decision")?.to_owned();
    let mut seen = BTreeSet::new();
    loop {
        ensure!(seen.insert(decision.clone()), "cyclic baseline history");
        let head = event(db, &decision)?;
        ensure!(
            head["result"]["baseline"] == revision,
            "invalid offered head"
        );
        let request = &head["request"];
        match field(request, "schema")? {
            "search.open/1" => break,
            "search.decide/1" if head["result"]["promoted"] == true => {
                trials.insert(field(request, "validation")?.to_owned());
                if let Some(id) = request["confirmation"].as_str() {
                    trials.insert(id.to_owned());
                }
                break;
            }
            "search.reverse/1" => {
                revision = field(request, "expected")?.to_owned();
                decision = disclosure::baseline_decision(db, &revision)?;
            }
            _ => bail!("incomplete baseline history"),
        }
    }
    Ok(())
}

// The same immutable validation verdict gates confirmation in trial::selection.
// Both passing and failing it screen candidates, without any feedback delivery.
pub(super) fn excludes(phase: &str, result: &Value) -> Result<bool> {
    match (phase, result["scores"].as_array().map(Vec::len)) {
        ("explore", Some(1)) => {
            ensure!(
                result["recipient"] == "ranker"
                    && result["disclosure"] == "possibly_delivered"
                    && result["time"].is_i64(),
                "incomplete exploration disclosure"
            );
            Ok(true)
        }
        ("validate" | "confirm", Some(2)) if result["accepted"].is_boolean() => {
            Ok(phase == "validate")
        }
        _ => bail!("incomplete score history"),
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
            let id = field(result, "trial")?;
            let reservation = event(&store.db, id)?;
            ensure!(
                body["request"]["trial"] == id && reservation["result"]["trial"] == id,
                "invalid score link"
            );
            if excludes(field(&reservation["request"], "phase")?, result)? {
                trials.insert(id.to_owned());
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
        complete &= !members.is_empty()
            && event(db, &trial).is_ok_and(|r| r["result"]["cases"] == members.len());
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
    // A surviving Task link can prove exposure even when the reservation
    // is incomplete. Only a Clear claim needs the entire original set.
    let status = exposure(store, s, &set)?;
    if status != Exposure::Clear {
        return Ok(status);
    }
    let Ok(reservation) = event(&store.db, trial) else {
        return Ok(Exposure::Unknown);
    };
    let result = &reservation["result"];
    if set.is_empty()
        || result["cases"] != set.len()
        || result["confirmation_exposure"] != "clear"
        || result["members_sha"] != wire::digest(&set)?
    {
        return Ok(Exposure::Unknown);
    }
    Ok(Exposure::Clear)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Synthetic rows below the outer integrity and reservation locks let us
    // vary history without weakening the writer's safeguards.
    fn reservation(store: &Store) -> Result<(Search, String, String)> {
        let s = Search {
            id: id(),
            family: id(),
            head: id(),
            baseline: "a".into(),
            stopped: false,
            rule: id(),
            policy: serde_json::from_value(json!({
                "name":"search","method":"example.1","funding":"study","provenance":"control",
                "baseline":"a","space":{"a":{},"b":{"n":2}},
                "objectives":[{"metric":"passes","direction":"max","tolerance":0}],
                "iterations":3,"trials":10,"validations":3,"reuse":2,"feedback":"none",
                "independent":true,"selectors":["reader"]
            }))?,
        };
        let db = &store.db;
        db.execute_batch("PRAGMA defer_foreign_keys=ON")?;
        db.execute(
            "INSERT INTO searches VALUES(?,?,NULL,?,NULL)",
            params![s.id, s.family, s.head],
        )?;
        let trial = id();
        let member = pin(&json!("known"))?;
        let both = BTreeSet::from([member.clone(), pin(&json!("second"))?]);
        let body = canonical(&json!({"result":{"cases":2,"confirmation_exposure":"clear",
            "members_sha":wire::digest(&both)?}}))?;
        db.execute("INSERT INTO search_events VALUES(?,?,1,NULL,'local','search.trial/1',?,'cmd','caller')",
            params![trial, s.id, body])?;
        for task in both {
            db.execute(
                "INSERT INTO trial_members VALUES(?,?,'source',2)",
                params![trial, task],
            )?;
        }
        assert_eq!(recheck(store, &s, &trial)?, Exposure::Clear);
        Ok((s, trial, member))
    }

    #[test]
    fn promotion_rechecks_the_automatic_validation_verdict() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path(), true)?;
        let tx = store.db.unchecked_transaction()?;
        let (s, trial, member) = reservation(&store)?;
        let validation = id();
        let pair = canonical(
            &json!({"request":{"schema":"search.trial/1","phase":"validate"},
            "result":{"trial":validation,"cases":1}}),
        )?;
        tx.execute("INSERT INTO search_events VALUES(?,?,2,NULL,'local','search.trial/1',?,'cmd','caller')",
            params![validation, s.id, pair])?;
        let score = canonical(
            &json!({"request":{"schema":"search.score/1","trial":validation},
            "result":{"trial":validation,"scores":[{},{}],"accepted":false}}),
        )?;
        tx.execute("INSERT INTO search_events VALUES(?,?,3,NULL,'local','search.score/1',?,'cmd','caller')",
            params![id(), s.id, score])?;
        // The verdict alone cannot identify the screened Tasks.
        assert_eq!(recheck(&store, &s, &trial)?, Exposure::Unknown);
        tx.execute(
            "INSERT INTO trial_members VALUES(?,?,'source',2)",
            params![validation, member],
        )?;
        assert_eq!(recheck(&store, &s, &trial)?, Exposure::Exposed);
        tx.rollback()?;
        Ok(())
    }

    #[test]
    fn known_exposure_survives_an_incomplete_reservation() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path(), true)?;
        let tx = store.db.unchecked_transaction()?;
        let (s, trial, member) = reservation(&store)?;
        tx.execute(
            "DELETE FROM trial_members WHERE trial=? AND member<>?",
            params![trial, member],
        )?;
        assert_eq!(recheck(&store, &s, &trial)?, Exposure::Unknown);
        let context =
            governance::material_context("report", &pin(&json!(1))?, &BTreeSet::from([member]));
        store
            .history
            .access(&json!({"actor":"reader","action":"read","allowed":true,
            "time":1,"context":context}))?;
        assert_eq!(recheck(&store, &s, &trial)?, Exposure::Exposed);
        tx.rollback()?;
        Ok(())
    }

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

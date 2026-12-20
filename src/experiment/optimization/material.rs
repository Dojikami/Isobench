//! Exact input membership across the installation. The private operator may
//! prepare cases, but represented views and strategy deliveries are exposure.
use super::*;
use std::collections::BTreeSet;

#[derive(PartialEq, Eq, serde::Serialize)]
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
    ensure!(db.query_row(
        "SELECT json_extract(CAST(entry AS TEXT),'$.decision')='initialize material.view/1' FROM history WHERE seq=1",
        [], |r| r.get::<_,bool>(0))?, "independence_unknown");
    Ok(())
}

pub(super) fn definition(d: &Definition) -> Result<BTreeSet<String>> {
    let mut set = governance::case_pins(&d.plan.tasks)?;
    if let Some(s) = &d.selection {
        set.extend(crate::catalog::graph_members(s.definitions())?);
    }
    Ok(set)
}

// Operator-supplied strategy settings may themselves contain a copy, even
// before the first trial. Match whole JSON values, never substrings.
pub(super) fn public_inputs(view: &Value) -> Result<BTreeSet<String>> {
    let mut pending = vec![view];
    let mut pins = BTreeSet::new();
    while let Some(v) = pending.pop() {
        pins.insert(pin(v)?);
        match v {
            Value::Array(a) => pending.extend(a),
            Value::Object(o) => {
                for k in o.keys() {
                    pins.insert(pin(&json!(k))?);
                }
                pending.extend(o.values());
            }
            _ => {}
        }
    }
    Ok(pins)
}

pub(super) fn guard_reserved(db: &Connection, set: &BTreeSet<String>) -> Result<()> {
    let mut stmt = db.prepare(
        "SELECT EXISTS(SELECT 1 FROM trial_members m JOIN search_trials t ON t.id=m.trial
        WHERE m.member=? AND t.phase<>'explore' AND t.released IS NULL)",
    )?;
    for member in set {
        ensure!(
            !stmt.query_row([member], |r| r.get::<_, bool>(0))?,
            "reserved_material"
        );
    }
    Ok(())
}

// The writer lock spans the scan and the reservation or head update. Import
// receipts and possible deliveries can outlive an earlier database cut.
pub(super) fn exposure(store: &Store, set: &BTreeSet<String>) -> Result<Exposure> {
    let db = &store.db;
    let mut plans = db.prepare(
        "SELECT frozen FROM plans p WHERE NOT EXISTS(
        SELECT 1 FROM search_trials WHERE p.experiment=challenger OR p.experiment=reference)",
    )?;
    for bytes in plans.query_map([], |r| r.get::<_, Vec<u8>>(0))? {
        if !definition(&wire::decode(&bytes?)?)?.is_disjoint(set) {
            return Ok(Exposure::Exposed);
        }
    }
    let mut standalone = db.prepare(
        "SELECT id FROM runs WHERE NOT EXISTS(SELECT 1 FROM executions WHERE id=runs.id)",
    )?;
    for run in standalone.query_map([], |r| r.get::<_, String>(0))? {
        if !definition(&store.load(&run?)?.definition)?.is_disjoint(set) {
            return Ok(Exposure::Exposed);
        }
    }
    let mut offers = db.prepare("SELECT body FROM search_events WHERE kind='search.offer/1'")?;
    for body in offers.query_map([], |r| r.get::<_, Vec<u8>>(0))? {
        let record: Value = wire::decode(&body?)?;
        if !public_inputs(&record["result"]["input"])?.is_disjoint(set) {
            return Ok(Exposure::Exposed);
        }
    }
    let (mut disclosed, mut ambiguous) = (false, false);
    let entries = store.history.access_ids()?.into_iter().map(|key| {
        let entry = store.history.read_access(&key)?;
        let d = &entry["decision"];
        let c = &d["context"];
        if d["allowed"] == true && c["schema"] == "material.view/1" {
            for member in c["members"].as_array().context("independence_unknown")? {
                disclosed |= set.contains(member.as_str().context("independence_unknown")?);
            }
        } else if d["allowed"] == true
            && d["actor"] != "local"
            && matches!(d["action"].as_str(), Some("catalog_read" | "catalog_write"))
            && c["schema"] != "catalog.check/1"
        {
            ambiguous = true;
        }
        Ok(entry)
    });
    let (mut imported, mut unknown) = (false, false);
    crate::portable::inspect_cases(store, entries, |record| {
        if let Some(record) = record {
            imported |= !definition(&record.definition)?.is_disjoint(set);
        } else {
            unknown = true;
        }
        Ok(())
    })?;
    Ok(if disclosed || imported {
        Exposure::Exposed
    } else if unknown || ambiguous {
        Exposure::Unknown
    } else {
        Exposure::Clear
    })
}

pub(super) fn recheck(store: &Store, trial: &str) -> Result<Exposure> {
    tracked(&store.db)?;
    let mut stmt = store
        .db
        .prepare("SELECT member FROM trial_members WHERE trial=?")?;
    let set = stmt
        .query_map([trial], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<BTreeSet<_>>>()?;
    ensure!(!set.is_empty(), "independence_unknown");
    let other: bool = store.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM trial_members a JOIN trial_members b USING(member)
         JOIN search_trials t ON t.id=b.trial WHERE a.trial=? AND a.trial<>b.trial AND t.released IS NULL)",
         [trial],|r|r.get(0))?;
    if other {
        return Ok(Exposure::Exposed);
    }
    exposure(store, &set)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_view_matches_exact_nested_objects_values_and_keys() -> Result<()> {
        let view = json!({"settings":{"Respond with BLUE.":true,"items":[{"b":2,"a":1},"red"]}});
        let seen = public_inputs(&view)?;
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
}

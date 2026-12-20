use super::*;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Strategy {
    name: String,
    revision: String,
    settings: Value,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Objective {
    metric: String,
    direction: String,
    tolerance: i64,
    minimum: Option<i64>,
    maximum: Option<i64>,
    target: Option<i64>,
}
impl Objective {
    fn value(&self, v: &Value) -> Result<i64> {
        v[&self.metric].as_i64().context("objective_unavailable")
    }
    fn delta(&self, a: &Value, b: &Value) -> Result<i64> {
        let d = self.value(a)? - self.value(b)?;
        Ok(if self.direction == "max" { d } else { -d })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Policy {
    name: String,
    pub method: String,
    pub funding: String,
    pub baseline: String,
    provenance: String,
    pub space: BTreeMap<String, Value>,
    objectives: Vec<Objective>,
    // A configured tariff is charged when the view becomes available.
    // Waiting for a reply would make a dropped delivery free.
    proposal_budget: Option<u32>,
    #[serde(default)]
    proposal_tariffs: BTreeMap<String, u32>,
    iterations: u32,
    trials: u32,
    validations: u32,
    pub reuse: u32,
    feedback: String,
    pub independent: bool,
    #[serde(default)]
    pub resources: BTreeMap<String, i64>,
}
impl Policy {
    pub fn validate(&self) -> Result<()> {
        reason(&self.provenance)?;
        ensure!(
            wire::id(&self.name)
                && wire::id(&self.method)
                && wire::id(&self.funding)
                && (2..=128).contains(&self.space.len())
                && self.space.contains_key(&self.baseline)
                && self.iterations > 0
                && self.proposal_tariffs.len() <= 128
                && self
                    .proposal_tariffs
                    .iter()
                    .all(|(k, v)| wire::id(k) && *v > 0)
                && self.validations > 0
                && self.trials > 0
                && self.reuse > 0
                && matches!(self.feedback.as_str(), "none" | "verdict" | "aggregate")
                && self.resources.iter().all(|(unit, n)| *n >= 0
                    && matches!(
                        unit.as_str(),
                        "admissions"
                            | "requests"
                            | "calls"
                            | "tokens"
                            | "service_ms"
                            | "usd_micros"
                    ))
                && (1..=6).contains(&self.objectives.len()),
            "invalid_search_policy"
        );
        let mut unique = BTreeSet::new();
        for (name, v) in &self.space {
            governance::validate_definition(v)?;
            ensure!(
                wire::id(name) && v.is_object() && unique.insert(pin(v)?),
                "invalid_candidate_space"
            );
        }
        let mut metrics = BTreeSet::new();
        for o in &self.objectives {
            ensure!(
                matches!(
                    o.metric.as_str(),
                    "passes" | "requests" | "calls" | "tokens" | "service_us" | "token_limit"
                ) && metrics.insert(&o.metric)
                    && matches!(o.direction.as_str(), "min" | "max")
                    && o.tolerance >= 0
                    && o.minimum.zip(o.maximum).is_none_or(|(lo, hi)| lo <= hi),
                "invalid_objective"
            );
        }
        Ok(())
    }
    fn feasible(&self, v: &Value) -> bool {
        self.objectives.iter().all(|o| {
            o.value(v)
                .is_ok_and(|n| o.minimum.is_none_or(|x| n >= x) && o.maximum.is_none_or(|x| n <= x))
        })
    }
    pub fn target(&self, v: &Value) -> bool {
        self.feasible(v)
            && self.objectives.iter().any(|o| o.target.is_some())
            && self.objectives.iter().all(|o| {
                o.target.is_none_or(|n| {
                    o.value(v)
                        .is_ok_and(|x| if o.direction == "max" { x >= n } else { x <= n })
                })
            })
    }
    // Dominance uses every declared tolerance. Strict priority breaks ties
    // between nondominated choices without folding unlike units together.
    pub fn improves(&self, a: &Value, b: &Value) -> Result<bool> {
        if !self.feasible(a) {
            return Ok(false);
        }
        let mut gain = false;
        for o in &self.objectives {
            let diff = o.delta(a, b)?;
            if diff < -o.tolerance {
                return Ok(false);
            }
            gain |= diff > o.tolerance;
        }
        Ok(gain)
    }
}

pub(super) fn remaining(db: &Connection, s: &Search) -> Result<Value> {
    let count = |sql: &str| -> Result<u32> { Ok(db.query_row(sql, [&s.family], |r| r.get(0))?) };
    let proposals = count(
        "SELECT COUNT(*) FROM proposals p JOIN searches s ON p.search=s.id WHERE s.family=?",
    )?;
    let spent = count(
        "SELECT COALESCE(SUM(p.units),0) FROM proposals p JOIN searches s ON s.id=p.search WHERE s.family=?",
    )?;
    let arms = count(
        "SELECT COUNT(*)+COUNT(reference) FROM search_trials t JOIN searches s ON s.id=t.search WHERE s.family=? AND released IS NULL",
    )?;
    let uses = count(
        "SELECT COUNT(*) FROM search_trials t JOIN searches s ON s.id=t.search WHERE s.family=? AND released IS NULL AND phase<>'explore'",
    )?;
    Ok(
        json!({"iterations":s.policy.iterations-proposals,"trials":s.policy.trials-arms,
            "proposal_units":s.policy.proposal_budget.unwrap_or(s.policy.iterations)-spent,
            "validations":s.policy.validations-uses}),
    )
}
pub(super) fn offer(store: &Store, s: &Search, key: &str, strategy: Strategy) -> Result<Value> {
    let db = &store.db;
    s.idle(db)?;
    ensure!(
        wire::id(&strategy.name)
            && crate::catalog::sha(&strategy.revision)
            && strategy.settings.is_object()
            && canonical(&strategy.settings)?.len() <= 4096,
        "invalid_strategy"
    );
    governance::validate_definition(&strategy.settings)?;
    let budget = remaining(db, s)?;
    ensure!(
        budget["iterations"] != 0 && budget["trials"] != 0,
        "search_budget_exhausted"
    );
    let units = if s.policy.proposal_tariffs.is_empty() {
        1
    } else {
        *s.policy
            .proposal_tariffs
            .get(&strategy.name)
            .context("unfunded_strategy")?
    };
    ensure!(
        budget["proposal_units"].as_u64().unwrap_or(0) >= u64::from(units),
        "proposal_budget_exhausted"
    );
    check_target(db, s)?;
    let mut visible = vec![];
    let inputs=query::rows(db,"SELECT t.id,t.outcome,t.phase,t.candidate FROM search_trials t JOIN search_events v ON t.outcome=v.id AND v.kind='search.score/1'
        WHERE t.search=? ORDER BY v.revision DESC LIMIT 64",&s.id)?;
    for row in inputs.iter().rev() {
        let outcome = field(row, "outcome")?;
        if row["phase"] != "explore" && s.policy.feedback == "none" {
            continue;
        }
        let score = trial::verify(store, field(row, "id")?)?;
        let mut view = json!({"result":outcome,"candidate":row["candidate"],"phase":row["phase"]});
        if row["phase"] == "explore" || s.policy.feedback == "aggregate" {
            view["metrics"] = score["scores"][0]["metrics"].clone();
        } else {
            view["accepted"] = score["accepted"].clone();
        }
        visible.push(view);
    }
    db.execute(
        "INSERT INTO proposals VALUES(?,?,?,NULL,NULL,NULL,?)",
        params![key, s.id, s.head, units],
    )?;
    // Treat the entire offer as visible at commit, including a lost reply.
    // The recipient gets opaque configuration names, never input or key bytes.
    Ok(
        json!({"input":{"schema":"proposal.input/1","id":key,"search":s.id,"strategy":strategy,
        "objectives":s.policy.objectives,"space":s.policy.space.keys().collect::<Vec<_>>(),
        "baseline":s.baseline,"revision":s.head,"remaining":budget,"feedback":visible},
        "disclosure":"possibly_delivered","proposal_units":units,"funding":s.policy.funding}),
    )
}

pub(super) fn check_target(db: &Connection, s: &Search) -> Result<()> {
    ensure!(
        !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM search_trials t JOIN searches s ON s.id=t.search
        JOIN search_events v ON t.outcome=v.id WHERE s.family=? AND t.phase='explore'
        AND json_extract(CAST(v.body AS TEXT),'$.result.target_met')=1)",
            [&s.family],
            |r| r.get::<_, bool>(0)
        )?,
        "target_reached"
    );
    Ok(())
}
pub(super) fn select(store: &Store, s: &Search) -> Result<Value> {
    let db = &store.db;
    let rows = query::rows(
        db,
        "SELECT t.id,t.outcome,t.candidate FROM search_trials t JOIN proposals p ON p.id=t.proposal
        JOIN baseline_head b ON b.revision=p.baseline JOIN search_events v ON v.id=t.outcome
        WHERE t.search=? AND v.kind='search.score/1' ORDER BY t.rowid",
        &s.id,
    )?;
    let mut feasible = vec![];
    let mut excluded = vec![];
    let mut members = None;
    for row in &rows {
        let data = trial::verify(store, field(row, "id")?)?;
        let metrics = &data["scores"][0]["metrics"];
        if !s.policy.feasible(metrics) {
            excluded.push(row);
            continue;
        }
        let key = &data["scores"][0]["population"];
        ensure!(
            members.as_ref().is_none_or(|old| old == key),
            "incomparable_exploration"
        );
        members = Some(key.clone());
        feasible.push((row, metrics.clone()));
    }
    let mut frontier = Vec::new();
    for (row, a) in &feasible {
        let mut dominated = false;
        for (_, b) in &feasible {
            if s.policy.improves(b, a)? {
                dominated = true;
                break;
            }
        }
        if !dominated {
            frontier.push((*row, a));
        }
    }
    let mut best = *frontier.first().context("no_feasible_candidate")?;
    for &(row, a) in frontier.iter().skip(1) {
        for o in &s.policy.objectives {
            let delta = o.delta(a, best.1)?;
            if delta.abs() > o.tolerance {
                if delta > 0 {
                    best = (row, a);
                }
                break;
            }
        }
    }
    Ok(
        json!({"winner":best.0["candidate"],"inputs":rows,"frontier":frontier.iter().map(|(r,_)|*r).collect::<Vec<_>>(),"excluded":excluded}),
    )
}

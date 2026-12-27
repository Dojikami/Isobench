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

struct Scores {
    // Smaller is better, in declaration order. Widen before negation and subtraction.
    priority: Vec<i128>,
    feasible: bool,
    target: bool,
}

pub(super) const ALLOCATION: &str = "arm-ceilings/1";
pub(super) const SEMANTICS: &str = "strict-pareto/1";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Policy {
    pub semantics: Option<String>,
    pub allocation: Option<String>,
    #[serde(default)]
    pub samples: BTreeMap<String, usize>,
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
    // The family records who can influence its choices. This grants no access.
    #[serde(default)]
    pub selectors: Vec<String>,
    #[serde(default)]
    pub resources: BTreeMap<String, i64>,
}
impl Policy {
    pub fn validate(&self) -> Result<()> {
        reason(&self.provenance)?;
        ensure!(
            self.resources.contains_key("admissions"),
            "unbounded_search_resource admissions"
        );
        ensure!(
            self.allocation.as_deref().is_none_or(|v| v == ALLOCATION),
            "invalid_search_policy"
        );
        ensure!(
            wire::id(&self.name)
                && self.semantics.as_deref().is_none_or(|v| v == SEMANTICS)
                && self
                    .samples
                    .iter()
                    .all(|(k, n)| matches!(k.as_str(), "validate" | "confirm")
                        && (1..=64).contains(n))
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
                && self
                    .resources
                    .iter()
                    .all(|(unit, n)| (0..=9_007_199_254_740_991).contains(n)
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
    fn scores(&self, metrics: &Value) -> Option<Scores> {
        let mut priority = Vec::with_capacity(self.objectives.len());
        let mut feasible = true;
        let mut target = self.objectives.iter().any(|o| o.target.is_some());
        // An early constraint violation cannot substitute for a missing measurement.
        for o in &self.objectives {
            let n = metrics[&o.metric].as_i64().filter(|n| *n >= 0)?;
            let maximize = o.direction == "max";
            feasible &= o.minimum.is_none_or(|x| n >= x) && o.maximum.is_none_or(|x| n <= x);
            target &= o
                .target
                .is_none_or(|x| if maximize { n >= x } else { n <= x });
            priority.push(if maximize {
                -i128::from(n)
            } else {
                i128::from(n)
            });
        }
        Some(Scores {
            priority,
            feasible,
            target,
        })
    }
    pub fn target(&self, v: &Value) -> bool {
        self.scores(v).is_some_and(|s| s.feasible && s.target)
    }
    // Tolerances govern one paired acceptance test. This relation can cycle,
    // so it must never be used to rank the exploration frontier.
    pub fn improves(&self, a: &Value, b: &Value) -> Result<bool> {
        let a = self.scores(a).context("objective_unavailable")?;
        let b = self.scores(b).context("objective_unavailable")?;
        if !a.feasible || !b.feasible {
            return Ok(a.feasible);
        }
        let mut gain = false;
        for (i, o) in self.objectives.iter().enumerate() {
            let diff = b.priority[i] - a.priority[i];
            let tolerance = i128::from(o.tolerance);
            if diff < -tolerance {
                return Ok(false);
            }
            gain |= diff > tolerance;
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
    let left = |total: u32, used| total.checked_sub(used).context("invalid search balance");
    Ok(
        json!({"iterations":left(s.policy.iterations,proposals)?,"trials":left(s.policy.trials,arms)?,
            "proposal_units":left(s.policy.proposal_budget.unwrap_or(s.policy.iterations),spent)?,
            "validations":left(s.policy.validations,uses)?}),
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
    // Filter before the window. Even eviction must not reveal a hidden outcome.
    let inputs=query::rows(db,"SELECT t.id,t.outcome,t.phase,t.candidate FROM search_trials t JOIN search_events v ON t.outcome=v.id AND v.kind='search.score/1'
        JOIN searches b ON b.id=t.search JOIN search_families f ON f.id=b.family
        WHERE t.search=? AND (t.phase='explore' OR
          (t.phase='validate' AND json_extract(CAST(f.policy AS TEXT),'$.feedback')<>'none'))
        ORDER BY v.revision DESC LIMIT 64",&s.id)?;
    for group in inputs.rchunks(16) {
        let ids = group
            .iter()
            .rev()
            .map(|row| field(row, "id"))
            .collect::<Result<Vec<_>>>()?;
        for (row, score) in group.iter().rev().zip(trial::verify_group(store, &ids)?) {
            let outcome = field(row, "outcome")?;
            let mut view =
                json!({"result":outcome,"candidate":row["candidate"],"phase":row["phase"]});
            if row["phase"] == "explore" || s.policy.feedback == "aggregate" {
                view["metrics"] = score["scores"][0]["metrics"].clone();
            } else {
                view["accepted"] = score["accepted"].clone();
            }
            visible.push(view);
        }
    }
    // Exact arm and validation balances can disclose that confirmation
    // started, and hence that validation passed, even under feedback=none.
    let allowance =
        json!({"iterations":budget["iterations"],"proposal_units":budget["proposal_units"]});
    let input = json!({"schema":"proposal.input/1","id":key,"search":s.id,"strategy":strategy,
        "objectives":s.policy.objectives,"space":s.policy.space.keys().collect::<Vec<_>>(),
        "baseline":s.baseline,"revision":s.head,"remaining":allowance,"feedback":visible});
    // The operator's private receipt links the visible head and scheduling
    // to the family history at this cut, including failed decisions on forks.
    let (head, previous): (String,Option<String>) = db.query_row(
        "SELECT b.decision,(SELECT c.decision FROM comparisons c JOIN searches x ON c.search=x.id
         JOIN search_events d ON d.id=c.decision WHERE x.family=b.family ORDER BY d.revision DESC LIMIT 1)
         FROM baseline_revision b WHERE b.id=?", [&s.head], |r|Ok((r.get(0)?,r.get(1)?)))?;
    db.execute(
        "INSERT INTO proposals VALUES(?,?,?,NULL,NULL,NULL,?)",
        params![key, s.id, s.head, units],
    )?;
    // Treat the entire offer as visible at commit, including a lost reply.
    // The recipient gets opaque configuration names, never input or key bytes.
    Ok(
        json!({"input":input,"recipient":strategy,"view_revision":pin(&input)?,"remaining":budget,
        "indirect":{"head_decision":head,"latest_comparison":previous,"through_revision":store.history.next_revision()-1},
        "time":governance::now()?,"disclosure":"possibly_delivered","proposal_units":units,"funding":s.policy.funding}),
    )
}

pub(super) fn check_target(db: &Connection, s: &Search) -> Result<()> {
    ensure!(
        !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM baseline_revision b JOIN search_events v ON v.id=b.decision
             WHERE b.id=? AND v.kind='search.decide/1'
             AND json_extract(CAST(v.body AS TEXT),'$.result.target_met')=1)",
            [&s.head],
            |r| r.get::<_, bool>(0)
        )?,
        "target_reached"
    );
    Ok(())
}

// An unchanged nomination, another candidate, or a pre-positioned fork is
// not new evidence. The freeze command supplies the operator's rationale.
pub(super) fn continuation(db: &Connection, s: &Search, selection: &Value) -> Result<Value> {
    let candidate = field(selection, "winner")?;
    let last: Option<(String, i64)> = db
        .query_row(
            "SELECT d.id,d.revision FROM comparisons c JOIN search_events d ON d.id=c.decision
         WHERE c.baseline=? AND c.candidate=? ORDER BY d.revision DESC LIMIT 1",
            params![s.head, candidate],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((decision, revision)) = last else {
        return Ok(Value::Null);
    };
    let mut issued = db.prepare("SELECT revision FROM search_events WHERE id=?")?;
    for row in selection["frontier"]
        .as_array()
        .context("missing frontier")?
    {
        if row["candidate"] == candidate
            && issued.query_row([field(row, "proposal")?], |r| r.get::<_, i64>(0))? > revision
        {
            return Ok(json!({"decision":decision,"trial":row["id"]}));
        }
    }
    bail!("new_exploration_required")
}

pub(super) fn select(store: &Store, s: &Search) -> Result<Value> {
    // Start from every proposal on this branch. Outcome and release event IDs
    // preserve the original evidence and operator rationale even without a score.
    let rows = query::rows(
        &store.db,
        "SELECT p.id AS proposal,p.reply,p.baseline,p.candidate,t.id,t.outcome,t.released,
            CASE WHEN p.accepted=0 THEN json_extract(CAST(r.body AS TEXT),'$.result.rejection')
                 WHEN t.id IS NULL THEN 'not_explored'
                 WHEN t.released IS NOT NULL THEN 'released'
                 WHEN v.kind='search.abandon/1' THEN 'abandoned'
                 WHEN p.baseline<>b.revision THEN 'stale_baseline'
            END AS reason
         FROM proposals p JOIN searches s ON s.id=p.search
         JOIN baseline_head b ON b.family=s.family
         LEFT JOIN search_events r ON r.id=p.reply
         LEFT JOIN search_trials t ON t.proposal=p.id
         LEFT JOIN search_events v ON v.id=t.outcome
         WHERE p.search=?",
        &s.id,
    )?;
    rank(&s.policy, rows, |id| trial::verify(store, id))
}

fn rank(
    policy: &Policy,
    mut rows: Vec<Value>,
    mut verify: impl FnMut(&str) -> Result<Value>,
) -> Result<Value> {
    // Row indices break exact ties by candidate name, then immutable trial ID.
    // The proposal ID also orders nominations without a trial.
    fn identity(row: &Value) -> [Option<&str>; 3] {
        ["candidate", "id", "proposal"].map(|k| row[k].as_str())
    }
    rows.sort_unstable_by(|a, b| identity(a).cmp(&identity(b)));
    let mut feasible = vec![];
    let mut members = None;
    for (i, row) in rows.iter_mut().enumerate() {
        if !row["reason"].is_null() {
            continue;
        }
        let data = verify(field(row, "id")?)?;
        let arm = &data["scores"][0];
        let Some(scores) = policy.scores(&arm["metrics"]) else {
            row["reason"] = json!("objective_unavailable");
            continue;
        };
        if !scores.feasible {
            row["reason"] = json!("infeasible");
            continue;
        }
        let key = field(arm, "population")?;
        ensure!(
            members.as_deref().is_none_or(|old| old == key),
            "incomparable_exploration"
        );
        members = Some(key.to_owned());
        feasible.push((scores.priority, i));
    }
    // Every strict Pareto dominator precedes its dominated point in exact
    // lexicographic order. Transitivity lets us compare only to the frontier.
    feasible.sort_unstable();
    let mut frontier: Vec<(Vec<i128>, usize)> = vec![];
    for (point, i) in feasible {
        if let Some((_, j)) = frontier
            .iter()
            .find(|(a, _)| a != &point && a.iter().zip(&point).all(|(x, y)| x <= y))
        {
            rows[i]["reason"] = json!("dominated");
            rows[i]["dominated_by"] = rows[*j]["id"].clone();
        } else {
            frontier.push((point, i));
        }
    }
    let (_, first) = frontier.first().context("no_feasible_candidate")?;
    let winner = &rows[*first];
    let excluded = rows
        .iter()
        .filter(|row| !row["reason"].is_null())
        .collect::<Vec<_>>();
    let frontier = frontier.iter().map(|(_, i)| &rows[*i]).collect::<Vec<_>>();
    Ok(
        json!({"winner":winner["candidate"],"winning_trial":winner["id"],"inputs":rows,
        "frontier":frontier,"excluded":excluded}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(objectives: Value) -> Policy {
        serde_json::from_value(json!({
            "name":"test", "method":"example.1", "funding":"local",
            "baseline":"b", "provenance":"comparison",
            "space":{"a":{"size":1},"b":{"size":2},"c":{"size":3}},
            "objectives":objectives, "iterations":10, "trials":20,
            "validations":4, "reuse":2, "feedback":"none", "independent":true
        }))
        .unwrap()
    }

    #[test]
    fn infeasible_baseline_requires_complete_evidence() -> Result<()> {
        let p = policy(json!([
            {"metric":"passes","direction":"max","minimum":1,"tolerance":0},
            {"metric":"token_limit","direction":"min","maximum":64,"tolerance":0}
        ]));
        let good = json!({"passes":1,"token_limit":64});
        let cheap = json!({"passes":0,"token_limit":32});
        let costly = json!({"passes":8,"token_limit":65});
        assert!(p.improves(&good, &cheap)?);
        assert!(p.improves(&good, &costly)?);
        assert!(!p.improves(&cheap, &good)?);
        assert!(!p.improves(&cheap, &costly)?);
        assert!(p.improves(&good, &json!({"passes":0})).is_err());
        assert!(
            p.improves(&good, &json!({"passes":0,"token_limit":null}))
                .is_err()
        );
        Ok(())
    }

    const ORDERS: [[usize; 3]; 6] = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 1, 0],
        [2, 0, 1],
    ];

    #[test]
    fn cycle_has_a_stable_frontier_in_every_order() -> Result<()> {
        let p = policy(json!([
            {"metric":"token_limit","direction":"min","tolerance":10},
            {"metric":"tokens","direction":"min","tolerance":10},
            {"metric":"service_us","direction":"min","tolerance":400000}
        ]));
        let a = json!({"token_limit":20,"tokens":30,"service_us":10715});
        let b = json!({"token_limit":30,"tokens":10,"service_us":265009});
        let c = json!({"token_limit":10,"tokens":20,"service_us":532676});
        assert!(p.improves(&b, &a)? && p.improves(&c, &b)? && p.improves(&a, &c)?);
        let points = [("a", "z", a), ("b", "y", b), ("c", "x", c)];
        for order in ORDERS {
            let result = choose(&p, order.map(|i| points[i].clone()))?;
            assert_eq!(result["winner"], "c");
            assert_eq!(result["frontier"].as_array().unwrap().len(), 3);
        }
        Ok(())
    }

    #[test]
    fn priority_is_exact_even_inside_the_tolerance_band() -> Result<()> {
        let p = policy(json!([
            {"metric":"token_limit","direction":"min","tolerance":10},
            {"metric":"tokens","direction":"min","tolerance":10}
        ]));
        let points = [
            ("x", "1", json!({"token_limit":30,"tokens":10})),
            ("y", "2", json!({"token_limit":22,"tokens":18})),
            ("z", "3", json!({"token_limit":14,"tokens":26})),
        ];
        let expected = choose(&p, points.clone())?;
        assert_eq!(expected["winner"], "z");
        for order in ORDERS {
            assert_eq!(choose(&p, order.map(|i| points[i].clone()))?, expected);
        }
        Ok(())
    }

    fn choose<const N: usize>(p: &Policy, points: [(&str, &str, Value); N]) -> Result<Value> {
        let rows = points
            .iter()
            .map(|(candidate, id, _)| json!({"candidate":candidate,"id":id}))
            .collect();
        rank(p, rows, |id| {
            let (_, _, metrics) = points.iter().find(|(_, trial, _)| *trial == id).unwrap();
            Ok(json!({"scores":[{"metrics":metrics,"population":"same"}]}))
        })
    }

    #[test]
    fn exact_ties_and_exclusions_are_auditable() -> Result<()> {
        let p = policy(json!([
            {"metric":"tokens","direction":"min","tolerance":10},
            {"metric":"passes","direction":"max","tolerance":0,"minimum":1}
        ]));
        let best = json!({"passes":2,"tokens":1});
        let points = [
            ("b", "2", best.clone()),
            ("a", "9", best.clone()),
            ("a", "8", best),
            ("c", "3", json!({"passes":1,"tokens":1})),
            ("d", "4", json!({"passes":0,"tokens":0})),
            ("e", "5", json!({"passes":3})),
        ];
        let result = choose(&p, points.clone())?;
        let mut reversed = points;
        reversed.reverse();
        assert_eq!(result, choose(&p, reversed)?);
        assert_eq!(result["winner"], "a");
        assert_eq!(result["winning_trial"], "8");
        assert_eq!(result["frontier"].as_array().unwrap().len(), 3);
        assert_eq!(result["inputs"].as_array().unwrap().len(), 6);
        assert_eq!(result["excluded"][0]["reason"], "dominated");
        assert_eq!(result["excluded"][0]["dominated_by"], "8");
        assert_eq!(result["excluded"][1]["reason"], "infeasible");
        assert_eq!(result["excluded"][2]["reason"], "objective_unavailable");
        Ok(())
    }

    #[test]
    fn acceptance_boundaries_and_targets() -> Result<()> {
        let p = policy(json!([
            {"metric":"passes","direction":"max","tolerance":2,"target":13},
            {"metric":"tokens","direction":"min","tolerance":1,"target":11,"minimum":1}
        ]));
        let b = json!({"passes":10,"tokens":10});
        for (passes, tokens, accepted) in [
            (12, 9, false),
            (13, 11, true),
            (13, 12, false),
            (8, 8, true),
            (7, 8, false),
        ] {
            let a = json!({"passes":passes,"tokens":tokens});
            assert_eq!(p.improves(&a, &b)?, accepted);
        }
        assert!(p.target(&json!({"passes":13,"tokens":11})));
        assert!(!p.target(&json!({"passes":13,"tokens":0})));
        assert!(!p.target(&json!({"passes":13})));
        assert!(!p.target(&json!({"passes":12,"tokens":11})));
        for invalid in [json!(-1), json!(1.5), json!("0"), json!(u64::MAX)] {
            assert!(
                p.improves(&b, &json!({"passes":1,"tokens":invalid}))
                    .is_err()
            );
        }
        let edge = policy(json!([{"metric":"tokens","direction":"min","tolerance":i64::MAX}]));
        assert!(!edge.improves(&json!({"tokens":0}), &json!({"tokens":i64::MAX}))?);
        Ok(())
    }

    #[test]
    fn mixed_feasible_populations_cannot_be_ranked() {
        let p = policy(json!([{"metric":"passes","direction":"max","tolerance":0}]));
        let rows = vec![
            json!({"id":"1","candidate":"a"}),
            json!({"id":"2","candidate":"b"}),
        ];
        let error = rank(&p, rows, |id| {
            Ok(json!({"scores":[{"population":id,"metrics":{"passes":1}}]}))
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "incomparable_exploration");
    }
}

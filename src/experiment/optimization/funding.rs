//! Family ceilings restrict the existing experiment balances. A funding
//! label never confers authority or creates a cross-family balance.
use super::*;
use crate::admission::Amounts;

// One run, no retries or reassessment: executor, assessor and checker.
// Delegated calls spend the executor's share, not another role admission.
pub(super) const ROLES: u32 = 3;

pub(super) fn arm(
    db: &Connection,
    st: &Search,
    experiment: &str,
    d: &Definition,
) -> Result<Amounts> {
    let mut stmt = db.prepare(
        "SELECT unit,allocated FROM balances
         WHERE scope=?1 AND experiment=?1 AND level='experiment'",
    )?;
    let amounts = stmt
        .query_map([experiment], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Amounts>>()?;
    let profile = d.pins.admission.as_ref();
    ensure!(
        amounts.get("admissions") == Some(&i64::from(ROLES))
            && profile
                .and_then(|p| p.limits.get("admissions"))
                .is_none_or(|limit| limit.activity >= 2),
        "insufficient_arm_budget admissions"
    );
    for unit in amounts.keys() {
        ensure!(
            st.policy.resources.contains_key(unit),
            "unbounded_search_resource {unit}"
        );
    }
    for unit in st.policy.resources.keys() {
        ensure!(
            amounts.contains_key(unit),
            "unsupported_search_resource {unit}"
        );
    }
    if d.pins.inference.is_some() {
        let tariff = crate::admission::tariff(d)?;
        let check = |minimums: Amounts| -> Result<()> {
            for (unit, minimum) in minimums {
                ensure!(
                    amounts.get(&unit).is_some_and(|n| *n >= minimum)
                        && profile
                            .and_then(|p| p.limits.get(&unit))
                            .is_none_or(|limit| limit.assignment >= minimum),
                    "insufficient_arm_budget {unit}"
                );
            }
            Ok(())
        };
        check(tariff.maximum(false)?)?;
        if d.pins.tool.is_some() {
            let tools = d
                .pins
                .preservation
                .as_ref()
                .map_or(0, |p| p.required_tools());
            check(if tools > 0 {
                tariff.submission_minimum(tools)?
            } else {
                tariff.maximum(true)?
            })?;
        }
    }
    Ok(amounts)
}

// Only sealed, fully scored work can return unused service headroom.
// Unscored and abandoned arms retain their entire original allocation.
// An explicit non-start release removes both arms from the reservation.
pub(super) fn positions(db: &Connection, st: &Search) -> Result<Value> {
    let mut view = json!({});
    let current = st.policy.allocation.as_deref() == Some(policy::ALLOCATION);
    let mut amounts=db.prepare(
        "WITH arms AS (
           SELECT t.challenger,t.reference,coalesce(e.kind='search.score/1',0) AND ?3 AS scored
           FROM search_trials t JOIN searches s ON s.id=t.search LEFT JOIN search_events e ON e.id=t.outcome
           WHERE s.family=?1 AND t.released IS NULL
         )
         SELECT coalesce(sum(CASE WHEN scored THEN b.consumed ELSE b.allocated END),0),
                coalesce(sum(b.consumed),0),coalesce(sum(b.committed),0),
                count(*) FILTER (WHERE scored AND (b.committed<>0 OR b.frozen IS NOT NULL))
         FROM arms JOIN balances b ON b.scope IN (challenger,reference)
         WHERE b.level='experiment' AND b.unit=?2")?;
    let mut charges = db.prepare(
        "SELECT coalesce(sum(c.verified) FILTER(WHERE c.final IS NOT NULL),0),
                coalesce(sum(c.maximum-c.verified) FILTER(WHERE c.final IS NULL),0),
                coalesce(sum(c.verified),0)
         FROM search_trials t JOIN searches s ON s.id=t.search
         JOIN activities a ON a.experiment IN (t.challenger,t.reference)
         JOIN operations o ON o.activity=a.id JOIN charges c ON c.operation=o.id
         WHERE s.family=? AND c.unit=?",
    )?;
    for (unit, ceiling) in &st.policy.resources {
        let (allocated, consumed, committed, invalid): (i64, i64, i64, i64) = amounts
            .query_row(params![st.family, unit, current], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
        ensure!(allocated <= *ceiling, "search_resource_exhausted {unit}");
        let (settled, unresolved, verified): (i64, i64, i64) = charges
            .query_row(params![st.family, unit], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
        ensure!(
            invalid == 0
                && verified == consumed
                && unresolved <= committed
                && committed <= allocated - consumed,
            "invalid_search_balance {unit}"
        );
        view[unit] = json!({"ceiling":ceiling,"allocated":allocated,"available":ceiling-allocated,
            "consumed":consumed,"committed":committed,"settled":settled,"unresolved":unresolved,
            "retained":allocated-consumed-committed});
    }
    Ok(view)
}

//! Cooperative funding is an additional ceiling on the same assignments.
//! Immutable seats retain the original operation even after membership ends.
use super::*;
use crate::admission::Amounts;
use std::collections::BTreeMap;

impl Team {
    pub(super) fn validate_budget(&self, old: Option<&Self>) -> Result<()> {
        if let Some(previous) = old.filter(|t| t.mode == Mode::Cooperative) {
            ensure!(
                self.mode == Mode::Cooperative && self.budget == previous.budget,
                "immutable_organization_budget"
            );
            // Historical teams without a common ceiling can be restricted.
            // Never let them acquire new work, routes or spending authority.
            if self.budget.is_none() {
                ensure!(
                    self.members.iter().all(|m| previous.members.contains(m))
                        && self.routes.iter().all(|r| previous.routes.contains(r)),
                    "organization_budget_required"
                );
            }
            return Ok(());
        }
        if self.mode == Mode::Cooperative {
            let budget = self
                .budget
                .as_ref()
                .context("organization_budget_required")?;
            ensure!(
                ["admissions", "requests", "calls"]
                    .iter()
                    .all(|u| budget.contains_key(*u))
                    && budget
                        .values()
                        .all(|n| (0..=9_007_199_254_740_991).contains(n)),
                "invalid_organization_budget"
            );
        } else {
            ensure!(self.budget.is_none(), "unexpected_organization_budget");
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct Balance {
    allocated: i64,
    committed: i64,
    consumed: i64,
    available: i64,
}

// The unreturned part of each root assignment is unavailable to peers.
// Delegated charges already propagate into that assignment. Counting child
// rows again would debit the same consumption twice.
fn balances(db: &Connection, org: &str, budget: &Amounts) -> Result<BTreeMap<String, Balance>> {
    let mut units: BTreeMap<_, _> = budget
        .iter()
        .map(|(u, &n)| {
            (
                u.clone(),
                Balance {
                    allocated: n,
                    committed: 0,
                    consumed: 0,
                    available: n,
                },
            )
        })
        .collect();
    let mut stmt = db.prepare(
        "SELECT b.unit,sum(b.allocated-b.returned-b.consumed),sum(b.consumed)
         FROM seats s JOIN operations o ON o.id=s.parent JOIN balances b ON b.scope=o.assignment
         WHERE s.organization=? AND s.principal=s.organization GROUP BY b.unit",
    )?;
    let mut rows = stmt.query([org])?;
    while let Some(row) = rows.next()? {
        let unit: String = row.get(0)?;
        let b = units.get_mut(&unit).context("unfunded organization unit")?;
        b.committed = row.get(1)?;
        b.consumed = row.get(2)?;
        b.available = b.allocated - b.consumed - b.committed;
        ensure!(b.available >= 0, "organization balance exceeded");
    }
    Ok(units)
}

pub fn available(db: &Connection, activity: &str, actor: &str) -> Result<Option<Amounts>> {
    let seat: Option<(Vec<u8>, bool)> = db
        .query_row(
            "SELECT t.definition,s.departed IS NULL FROM seats s JOIN executions x ON x.id=s.run
         JOIN teams t ON t.revision=s.joined WHERE x.activity=? AND s.organization=s.principal",
            [activity],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((definition, active)) = seat else {
        return Ok(None);
    };
    let team: Team = wire::decode(&definition)?;
    ensure!(active && team.organization == actor, "team_member_denied");
    let budget = team
        .budget
        .as_ref()
        .context("organization_budget_required")?;
    Ok(Some(
        balances(db, actor, budget)?
            .into_iter()
            .map(|(u, b)| (u, b.available))
            .collect(),
    ))
}

pub(super) fn report(db: &Connection, org: &str, budget: &Amounts) -> Result<Value> {
    let shares = crate::experiment::query::rows(db,
        "SELECT s.run,s.joined,s.departed,s.parent,o.assignment,b.experiment,b.unit,
          b.allocated AS original,b.consumed,b.returned,b.allocated-b.returned-b.consumed AS committed
         FROM seats s JOIN operations o ON o.id=s.parent JOIN balances b ON b.scope=o.assignment
         WHERE s.organization=? AND s.principal=s.organization ORDER BY s.rowid,b.unit", org)?;
    Ok(json!({"units":balances(db,org,budget)?, "shares":shares}))
}

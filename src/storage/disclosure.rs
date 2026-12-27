//! Read family membership and disclosures inside the decision transaction.
use super::*;
use std::collections::BTreeSet;

pub(super) const INITIALIZE: &str = "initialize material.view/3";

pub(crate) fn tracked(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM history WHERE seq=1
         AND json_extract(CAST(entry AS TEXT),'$.decision')=?)",
        [INITIALIZE],
        |r| r.get(0),
    )?)
}

pub(crate) fn check_selectors(db: &Connection, actors: &[String]) -> Result<()> {
    let mut seen = BTreeSet::new();
    let mut exists = db.prepare("SELECT EXISTS(SELECT 1 FROM actors WHERE id=?)")?;
    for actor in actors {
        ensure!(
            actor != "local"
                && seen.insert(actor)
                && exists.query_row([actor], |r| r.get::<_, bool>(0))?,
            "invalid_selector"
        );
    }
    Ok(())
}

pub(crate) fn members(db: &Connection, trial: &str) -> Result<BTreeSet<String>> {
    let mut stmt = db.prepare("SELECT member FROM trial_members WHERE trial=?")?;
    Ok(stmt
        .query_map([trial], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<_>>()?)
}

// One membership row represents both arms. A proven non-start is the only
// release. At promotion exclude exactly the trial whose receipt we check.
pub(crate) fn used(
    db: &Connection,
    family: &str,
    set: &BTreeSet<String>,
    current: Option<&str>,
) -> Result<bool> {
    let mut query = db.prepare(
        "SELECT EXISTS(SELECT 1 FROM trial_members m JOIN search_trials t ON t.id=m.trial
         JOIN searches s ON s.id=t.search WHERE s.family=?1 AND m.member=?2
         AND t.released IS NULL AND t.id IS NOT ?3)",
    )?;
    for member in set {
        if query.query_row(params![family, member, current], |r| r.get::<_, bool>(0))? {
            return Ok(true);
        }
    }
    Ok(false)
}

// Never hand a protected validation or confirmation to a strategy. A new
// experiment may reuse an input once the comparison is no longer pending.
pub(crate) fn guard_reserved(
    db: &Connection,
    family: &str,
    set: &BTreeSet<String>,
    delivery: bool,
) -> Result<()> {
    let mut query = db.prepare(
        "SELECT EXISTS(SELECT 1 FROM trial_members m JOIN search_trials t ON t.id=m.trial
         JOIN searches s ON s.id=t.search JOIN comparisons c ON c.id=t.comparison
         WHERE s.family=?1 AND m.member=?2 AND t.released IS NULL
         AND (?3 OR c.decision IS NULL OR t.outcome IS NULL))",
    )?;
    for member in set {
        ensure!(
            !query.query_row(params![family, member, delivery], |r| r.get::<_, bool>(0))?,
            "reserved_material"
        );
    }
    Ok(())
}

pub(crate) fn check_validation(
    db: &Connection,
    family: &str,
    set: &BTreeSet<String>,
    reuse: u32,
) -> Result<()> {
    let mut query = db.prepare(
        "SELECT count(*),min(m.ceiling),
         count(*) FILTER(WHERE t.outcome IS NULL OR c.decision IS NULL OR e.kind='search.abandon/1')>0
         FROM trial_members m JOIN search_trials t ON t.id=m.trial
         JOIN comparisons c ON c.id=t.comparison
         JOIN searches s ON s.id=t.search LEFT JOIN search_events e ON e.id=t.outcome
         WHERE s.family=? AND m.member=? AND t.released IS NULL AND t.phase<>'explore'",
    )?;
    for member in set {
        let (count, limit, held): (u32, Option<u32>, bool) = query
            .query_row(params![family, member], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
        ensure!(!held, "material_not_independent");
        ensure!(count < limit.unwrap_or(reuse).min(reuse), "material_limit");
    }
    Ok(())
}

pub(crate) enum Material {
    Document(Vec<u8>),
    Run(String),
    Offer(Vec<u8>),
    Proposal(Vec<u8>),
    ResultUse(Vec<u8>),
}

impl Store {
    pub(crate) fn visit_material(
        &self,
        family: &str,
        selectors: &[String],
        current: Option<&str>,
        mut visit: impl FnMut(Material) -> Result<()>,
    ) -> Result<()> {
        // Include both configurations of earlier trials. A separately
        // commissioned run enters only through a disclosure or result link.
        let mut trials = self.db.prepare(
            "SELECT p.frozen,r.id FROM searches s JOIN search_trials t ON t.search=s.id
             JOIN plans p ON p.experiment IN (t.challenger,t.reference)
             LEFT JOIN executions x ON x.experiment=p.experiment
             LEFT JOIN runs r ON r.id=x.id
             WHERE s.family=?1 AND t.released IS NULL AND t.id IS NOT ?2",
        )?;
        let mut rows = trials.query(params![family, current])?;
        while let Some(row) = rows.next()? {
            visit(Material::Document(row.get(0)?))?;
            if let Some(id) = row.get(1)? {
                visit(Material::Run(id))?;
            }
        }
        let mut receipts = self.db.prepare(
            "SELECT r.response FROM receipts r JOIN receipt_access a USING(caller,command)
             WHERE a.actor IN (SELECT value FROM json_each(?))",
        )?;
        for bytes in receipts.query_map([serde_json::to_string(selectors)?], |r| r.get(0))? {
            visit(Material::Document(bytes?))?;
        }
        let mut events = self.db.prepare(
            "SELECT e.kind,e.body FROM search_events e JOIN searches s ON e.search=s.id
             WHERE s.family=? AND e.kind IN ('search.offer/1','search.propose/1','search.result/1')",
        )?;
        let mut rows = events.query([family])?;
        while let Some(row) = rows.next()? {
            visit(match row.get::<_, String>(0)?.as_str() {
                "search.offer/1" => Material::Offer(row.get(1)?),
                "search.propose/1" => Material::Proposal(row.get(1)?),
                _ => Material::ResultUse(row.get(1)?),
            })?;
        }
        Ok(())
    }
}

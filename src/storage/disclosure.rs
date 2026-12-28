//! Read family membership and disclosures inside the decision transaction.
use super::*;
use std::collections::BTreeSet;

pub(super) const INITIALIZE: &str = "initialize material.view/6";

// Earlier homes may contain valid individual Result receipts but lack
// coverage for some diagnostics. Replay them under their original rules.
pub(crate) fn tracked(db: &Connection) -> Result<bool> {
    initialized_with(db, INITIALIZE)
}

// Version 5 recorded advancement but could return collection diagnostics
// without a receipt. Keep its recovery positions intact.
pub(crate) fn tracks_advancement(db: &Connection) -> Result<bool> {
    Ok(tracked(db)? || initialized_with(db, "initialize material.view/5")?)
}

pub(crate) fn previous_tracking(db: &Connection) -> Result<bool> {
    initialized_with(db, "initialize material.view/4")
}

fn initialized_with(db: &Connection, marker: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM history WHERE seq=1
         AND json_extract(CAST(entry AS TEXT),'$.decision')=?)",
        [marker],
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

// A pair occupies one use per Task. A completed validation in this same
// comparison consumes one use but no longer competes with its confirmation.
// Holds and ceilings apply independently of what the selector has learned.
pub(crate) fn check_reservation(
    db: &Connection,
    family: &str,
    set: &BTreeSet<String>,
    comparison: Option<&str>,
    reuse: u32,
) -> Result<()> {
    let mut query = db.prepare(
        "SELECT count(*),min(m.ceiling),
         count(*) FILTER(WHERE t.outcome IS NULL
             OR (c.decision IS NULL AND t.comparison IS NOT ?3)
             OR (?3 IS NOT NULL AND e.kind='search.abandon/1'))>0
         FROM trial_members m JOIN search_trials t ON t.id=m.trial
         JOIN comparisons c ON c.id=t.comparison
         JOIN searches s ON s.id=t.search LEFT JOIN search_events e ON e.id=t.outcome
         WHERE s.family=?1 AND m.member=?2 AND t.released IS NULL",
    )?;
    for member in set {
        let (count, limit, held): (u32, Option<u32>, bool) = query
            .query_row(params![family, member, comparison], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
        ensure!(!held, "reserved_material");
        if comparison.is_some() {
            ensure!(count < limit.unwrap_or(reuse).min(reuse), "material_limit");
        }
    }
    Ok(())
}

// The decision that preceded a reversal is bound to the previous revision,
// even if no strategy offer showed that intermediate baseline.
pub(crate) fn baseline_decision(db: &Connection, revision: &str) -> Result<String> {
    Ok(db
        .prepare_cached("SELECT decision FROM baseline_revision WHERE id=?")?
        .query_row([revision], |r| r.get(0))?)
}

// Follow both selection and automatic validation outcomes in this family.
pub(crate) fn visit_results(
    db: &Connection,
    family: &str,
    mut visit: impl FnMut(&[u8]),
) -> Result<()> {
    let mut events = db.prepare(
        "SELECT e.body FROM search_events e JOIN searches s ON e.search=s.id
         WHERE s.family=? AND e.kind IN ('search.offer/1','search.score/1','search.result/1')",
    )?;
    let mut rows = events.query([family])?;
    while let Some(row) = rows.next()? {
        visit(row.get_ref(0)?.as_blob()?);
    }
    Ok(())
}

pub(crate) fn trial_outcome(db: &Connection, id: &str) -> Result<String> {
    db.prepare_cached(
        "SELECT outcome FROM search_trials WHERE id=? AND outcome IS NOT NULL AND released IS NULL",
    )?
    .query_row([id], |r| r.get(0))
    .optional()?
    .context("result_unavailable")
}

pub(crate) fn run_revision(db: &Connection, run: &str, sha: &str) -> Result<usize> {
    Ok(db.query_row(
        "SELECT n FROM revisions WHERE run=? AND sha=?",
        params![run, sha],
        |r| Ok(r.get::<_, u32>(0)? as usize),
    )?)
}

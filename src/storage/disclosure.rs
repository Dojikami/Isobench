//! Read the disclosure inventory under the existing decision transaction.
use super::*;
use std::collections::BTreeSet;

pub(super) const INITIALIZE: &str = "initialize material.view/2";

pub(crate) fn tracked(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM history WHERE seq=1
         AND json_extract(CAST(entry AS TEXT),'$.decision')=?)",
        [INITIALIZE],
        |r| r.get(0),
    )?)
}

pub(crate) fn reserved(db: &Connection, set: &BTreeSet<String>) -> Result<bool> {
    let mut stmt = db.prepare(
        "SELECT EXISTS(SELECT 1 FROM trial_members m JOIN search_trials t ON t.id=m.trial
        WHERE m.member=? AND t.phase<>'explore' AND t.released IS NULL)",
    )?;
    for member in set {
        if stmt.query_row([member], |r| r.get::<_, bool>(0))? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn confirmation(db: &Connection, trial: &str) -> Result<(BTreeSet<String>, bool)> {
    let mut stmt = db.prepare("SELECT member FROM trial_members WHERE trial=?")?;
    let members = stmt
        .query_map([trial], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<_>>()?;
    let other = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM trial_members a JOIN trial_members b USING(member)
         JOIN search_trials t ON t.id=b.trial WHERE a.trial=? AND a.trial<>b.trial AND t.released IS NULL)",
         [trial], |r|r.get(0))?;
    Ok((members, other))
}

pub(crate) enum Material {
    Document(Vec<u8>),
    Run(String),
    Review(String),
    Offer(Vec<u8>),
    Proposal(Vec<u8>),
}

impl Store {
    // Include pending ordinary plans, standalone executions and all relevant
    // arms. A proven non-start and the pair under review are not prior uses.
    pub(crate) fn visit_material(
        &self,
        confirmation: bool,
        current: Option<&str>,
        mut visit: impl FnMut(Material) -> Result<()>,
    ) -> Result<()> {
        let mut plans = self.db.prepare(
            "SELECT p.frozen FROM plans p LEFT JOIN search_trials t
             ON p.experiment IN (t.challenger,t.reference)
             WHERE t.id IS NULL OR (t.released IS NULL AND t.id IS NOT ?1 AND (?2 OR t.phase='explore'))",
        )?;
        for bytes in plans.query_map(params![current, confirmation], |r| r.get(0))? {
            visit(Material::Document(bytes?))?;
        }
        // Receipt replay returns the very same projection. The custodian's
        // private command responses do not constitute selector feedback.
        let mut receipts = self.db.prepare(
            "SELECT r.response FROM receipts r JOIN receipt_access a USING(caller,command)
             WHERE a.actor<>'local'",
        )?;
        for bytes in receipts.query_map([], |r| r.get(0))? {
            visit(Material::Document(bytes?))?;
        }
        // The first assessment is part of the run. A reassessment has its
        // own input policy and event stream beyond the original sealed run.
        let mut runs = self.db.prepare(
            "WITH sources(id,experiment,review) AS (
               SELECT r.id,x.experiment,0 FROM runs r LEFT JOIN executions x ON x.id=r.id
               UNION ALL
               SELECT id,experiment,1 FROM evaluations WHERE predecessor IS NOT NULL
             )
             SELECT s.id,s.review FROM sources s LEFT JOIN search_trials t
             ON s.experiment IN (t.challenger,t.reference)
             WHERE t.id IS NULL OR (t.released IS NULL AND t.id IS NOT ?1 AND (?2 OR t.phase='explore'))",
        )?;
        let mut rows = runs.query(params![current, confirmation])?;
        while let Some(row) = rows.next()? {
            visit(if row.get(1)? {
                Material::Review(row.get(0)?)
            } else {
                Material::Run(row.get(0)?)
            })?;
        }
        let mut stmt = self.db.prepare(
            "SELECT kind='search.offer/1', body FROM search_events
             WHERE kind IN ('search.offer/1','search.propose/1')",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            visit(if row.get(0)? {
                Material::Offer(row.get(1)?)
            } else {
                Material::Proposal(row.get(1)?)
            })?;
        }
        Ok(())
    }
}

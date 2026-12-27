use super::*;
use std::collections::BTreeSet;

pub(super) struct Request<'a> {
    pub phase: String,
    pub selection: String,
    pub source: String,
    pub arms: Vec<planning::Prepared>,
    pub key: &'a str,
    pub origin: (&'a str, &'a CommandId),
}

pub(super) fn selection(
    db: &Connection,
    s: &Search,
    phase: &str,
    selection: &str,
) -> Result<String> {
    ensure!(!s.stopped, "search_stopped");
    if phase == "explore" {
        s.idle(db)?;
        policy::check_target(db, s)?;
        return db.query_row("SELECT candidate FROM proposals WHERE id=? AND search=? AND baseline=? AND accepted=1
            AND NOT EXISTS(SELECT 1 FROM search_trials WHERE proposal=proposals.id)",
            params![selection,s.id,s.head],|r|r.get(0)).optional()?.context("proposal_unavailable");
    }
    ensure!(matches!(phase, "validate" | "confirm"), "invalid_phase");
    let candidate=db.query_row("SELECT candidate FROM comparisons WHERE id=? AND search=? AND baseline=? AND decision IS NULL",
        params![selection,s.id,s.head],|r|r.get(0)).optional()?.context("comparison_unavailable")?;
    if phase == "confirm" {
        ensure!(
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM search_trials t JOIN search_events e ON t.outcome=e.id
            WHERE t.comparison=? AND t.phase='validate' AND e.kind='search.score/1'
            AND json_extract(CAST(e.body AS TEXT),'$.result.accepted')=1)",
                [selection],
                |r| r.get::<_, bool>(0)
            )?,
            "validation_required"
        );
    }
    Ok(candidate)
}
fn criteria(d: &Definition) -> Result<String> {
    let declared = d
        .selection
        .as_ref()
        .map(planning::Selection::criteria)
        .transpose()?;
    pin(&json!([
        d.plan.method,
        d.plan.objective,
        declared,
        d.pins.evaluation
    ]))
}
pub(super) fn population(d: &Definition) -> Result<String> {
    pin(&json!([d.plan.tasks, d.key, criteria(d)?]))
}

pub(super) fn acceptance(db: &Connection, s: &Search, winner: &str) -> Result<Value> {
    let bytes: Vec<u8> = db.query_row(
        "SELECT frozen FROM plans p JOIN search_trials t ON p.experiment=t.challenger
         WHERE t.id=? AND p.revision=1",
        [winner],
        |r| r.get(0),
    )?;
    let d: Definition = wire::decode(&bytes)?;
    Ok(
        json!({"criteria":criteria(&d)?,"default_minimum":d.plan.tasks.len(),"samples":s.policy.samples}),
    )
}

fn check_population(frozen: &Value, d: &Definition, phase: &str) -> Result<()> {
    let spec = &frozen["population"];
    ensure!(spec["criteria"] == criteria(d)?, "criteria_mismatch");
    let n = d.plan.tasks.len() as u64;
    ensure!(
        match spec["samples"][phase].as_u64() {
            Some(exact) => n == exact,
            None =>
                n >= spec["default_minimum"]
                    .as_u64()
                    .context("population_missing")?,
        },
        "sample_size_mismatch"
    );
    Ok(())
}

// Membership follows the case content, independently of task names, source
// aliases, copies, subsets and the search that reserved the first use.
fn material(store: &Store, s: &Search, d: &Definition, phase: &str) -> Result<BTreeSet<String>> {
    let db = &store.db;
    let set = governance::case_pins(&d.plan.tasks)?;
    ensure!(
        !set.is_empty() && set.len() == d.plan.tasks.len(),
        "duplicate_case"
    );
    // An unrelated workload carried in a dependency closure must not be
    // silently exposed as part of an otherwise disjoint trial.
    ensure!(material::definition(d)? == set, "additional_trial_material");
    if phase == "explore" {
        unreserved(db, d)?;
        return Ok(set);
    }
    for m in &set {
        let (count,limit,busy,exposed):(u32,Option<u32>,bool,bool)=db.query_row(
            "SELECT count(*),min(m.ceiling),count(*) FILTER(WHERE t.outcome IS NULL)>0,
             count(*) FILTER(WHERE t.phase<>'validate' OR EXISTS(
               SELECT 1 FROM search_events WHERE id=t.outcome AND kind='search.abandon/1'))>0
             FROM trial_members m JOIN search_trials t ON m.trial=t.id WHERE m.member=? AND t.released IS NULL",
             [m],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
        ensure!(
            !busy && !exposed && (phase != "confirm" || count == 0),
            "material_not_independent"
        );
        ensure!(
            count < limit.unwrap_or(s.policy.reuse).min(s.policy.reuse),
            "material_limit"
        );
    }
    let exposure = material::exposure(store, &set, phase == "confirm", None)?;
    if phase == "confirm" || exposure == material::Exposure::Exposed {
        exposure.require_clear()?;
    }
    Ok(set)
}

pub(super) fn reserve(
    store: &Store,
    tx: &Transaction<'_>,
    st: &Search,
    request: Request<'_>,
) -> Result<Value> {
    let Request {
        phase,
        selection: chosen,
        source,
        arms,
        key,
        origin,
    } = request;
    let name = selection(tx, st, &phase, &chosen)?;
    ensure!(wire::id(&source), "invalid_source");
    let remaining = policy::remaining(tx, st)?;
    let paired = phase != "explore";
    ensure!(
        remaining["trials"].as_u64().unwrap_or(0) >= arms.len() as u64
            && (!paired || remaining["validations"] != 0),
        "search_budget_exhausted"
    );
    let first = &arms[0].definition;
    if paired {
        let frozen = &event(tx, &chosen)?["result"];
        check_population(frozen, first, &phase)?;
        ensure!(
            policy::continuation(tx, st, &frozen["selection"])? == frozen["continuation"],
            "selection_changed"
        );
    }
    let cases = material(store, st, first, &phase)?;
    let installation = wire::digest(&(&first.pins, &first.controller))?;
    ensure!(tx.execute("UPDATE search_families SET installation=?1 WHERE id=?2 AND (installation IS NULL OR installation=?1)",
        params![installation,st.family])?==1,"installation_changed");
    let mut refs = vec![];
    let mut allocation = None;
    for prepared in &arms {
        ensure!(
            population(&prepared.definition)? == population(first)?
                && prepared.definition.pins == first.pins,
            "trial_population_mismatch"
        );
        let label = st.policy.funding.as_str();
        let arm = decision::start(
            tx,
            prepared,
            (label, label),
            origin,
            None,
            Some(funding::ROLES),
        )?;
        let amounts = funding::arm(tx, st, field(&arm, "experiment")?, &prepared.definition)?;
        ensure!(
            allocation.get_or_insert_with(|| amounts.clone()) == &amounts,
            "trial_allocation_mismatch"
        );
        refs.push(arm);
    }
    let challenger = field(&refs[0], "experiment")?;
    let reference = refs.get(1).map(|v| field(v, "experiment")).transpose()?;
    tx.execute(
        "INSERT INTO search_trials VALUES(?,?,?,?,?,?,?,?,NULL,NULL)",
        params![
            key,
            st.id,
            phase,
            (!paired).then_some(&chosen),
            paired.then_some(&chosen),
            name,
            challenger,
            reference
        ],
    )?;
    for member in &cases {
        tx.execute(
            "INSERT INTO trial_members VALUES(?,?,?,?)",
            params![key, member, source, st.policy.reuse],
        )?;
    }
    // Include both arms and every branch in this same writer transaction.
    funding::positions(tx, st)?;
    let mut result = refs[0].clone();
    result["allocation"] = json!(allocation);
    result["funding"] = json!(st.policy.funding);
    result["reference"] = json!(refs.get(1));
    result["trial"] = json!(key);
    result["candidate"] = json!(name);
    result["installation"] = json!(installation);
    result["population"] = json!(population(first)?);
    result["cases"] = json!(first.plan.tasks.len());
    if phase == "confirm" {
        // Bind the successful check to the exact set rechecked at promotion.
        result["confirmation_exposure"] = json!(material::Exposure::Clear);
        result["members_sha"] = json!(wire::digest(&cases)?);
    }
    Ok(result)
}

fn arm(store: &Store, e: &str) -> Result<Value> {
    let db = &store.db;
    let (run,eval,report):(String,String,String)=db.query_row("SELECT x.id,v.id,v.report_sha FROM executions x
        JOIN evaluations v ON v.source_run=x.id JOIN experiments e ON e.id=x.experiment
        WHERE e.id=?1 AND e.state<>'cancelled' AND v.outcome='assessed' AND v.report_sha IS NOT NULL
        AND NOT EXISTS(SELECT 1 FROM activities WHERE experiment=?1 AND state<>'completed')
        AND NOT EXISTS(SELECT 1 FROM balances WHERE experiment=?1 AND (committed<>0 OR frozen IS NOT NULL))
        AND NOT EXISTS(SELECT 1 FROM operations o WHERE o.run=x.id AND (o.reconciliation<>'resolved'
            OR EXISTS(SELECT 1 FROM obligations b WHERE b.operation=o.id AND b.evidence IS NULL)
            OR EXISTS(SELECT 1 FROM reservations r WHERE r.operation=o.id AND r.released_by IS NULL)
            OR EXISTS(SELECT 1 FROM charges c WHERE c.operation=o.id AND c.final IS NULL)))",
        [e],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?.context("unsettled_trial")?;
    let record = store.load(&run)?;
    ensure!(
        record.verify()? == crate::record::Stage::Agreed,
        "unchecked_result"
    );
    if let Some(p) = record.policy() {
        p.current()?;
    }
    crate::preservation::verify(store, &record)?;
    let checked = assessment::read(store, &e.parse().map_err(anyhow::Error::msg)?, &eval)?;
    ensure!(!db.query_row("SELECT EXISTS(SELECT 1 FROM collection_profiles WHERE experiment=? AND blocked IS NOT NULL)",[e],|r|r.get::<_,bool>(0))?,"essential_capture_unavailable");
    let mut corrections = db.prepare("SELECT policy FROM evaluations WHERE kind='correction'")?;
    for row in corrections.query_map([], |r| r.get::<_, Vec<u8>>(0))? {
        let review: crate::evaluation::Review = wire::decode(&row?)?;
        ensure!(
            review.policy.corrects.as_deref() != checked["method_sha"].as_str()
                && checked["method_sha"] != review.policy.method()?,
            "method_under_correction"
        );
    }
    let results = query::rows(
        db,
        "SELECT r.id,a.id AS assessment,a.criterion,a.verdict FROM assessments a
        JOIN result_revisions r ON r.selected=a.id WHERE a.evaluation=? ORDER BY a.rowid",
        &eval,
    )?;
    ensure!(
        !results.is_empty()
            && results
                .iter()
                .all(|r| matches!(r["verdict"].as_str(), Some("pass" | "fail"))),
        "incomplete_verdict"
    );
    let passes = results.iter().filter(|r| r["verdict"] == "pass").count();
    let charges = query::rows(
        db,
        "SELECT c.* FROM charges c JOIN operations o ON c.operation=o.id WHERE o.run=? ORDER BY c.rowid",
        &run,
    )?;
    let count = |unit: &str| -> i64 {
        charges
            .iter()
            .filter(|c| c["unit"] == unit)
            .filter_map(|c| c["verified"].as_i64())
            .sum()
    };
    let (tokens,elapsed):(Option<i64>,Option<i64>)=db.query_row(
        "SELECT CASE WHEN count(*)=count(prompt_tokens+completion_tokens) THEN sum(prompt_tokens+completion_tokens) END,
        CASE WHEN count(*)=count(elapsed_us) THEN sum(elapsed_us) END FROM inference_details WHERE experiment=?",[e],
        |r|Ok((r.get(0)?,r.get(1)?)))?;
    let metrics = json!({"passes":passes,"requests":count("requests"),"calls":count("calls"),"tokens":tokens,
        "service_us":elapsed,"token_limit":record.definition.plan.config["limit"]["value"]});
    Ok(
        json!({"experiment":e,"run":run,"record_sha":wire::digest(&record)?,"evaluation":eval,
        "report_sha":report,"results":results,"population":population(&record.definition)?,"charges":charges,"metrics":metrics}),
    )
}

fn arms(db: &Connection, id: &str) -> Result<Vec<String>> {
    let (a, b): (String, Option<String>) = db
        .query_row(
            "SELECT challenger,reference FROM search_trials WHERE id=? AND released IS NULL",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .context("trial_missing")?;
    Ok(std::iter::once(a).chain(b).collect())
}
// Resolve the exact arm list once under the enclosing transaction. No
// protected result is read until its entire group has durable evidence.
fn scores(store: &Store, trials: &[&str]) -> Result<Vec<Vec<Value>>> {
    ensure!(trials.len() <= 16, "oversized verification group");
    let groups = trials
        .iter()
        .map(|id| arms(&store.db, id))
        .collect::<Result<Vec<_>>>()?;
    check_arms(&store.db, &store.history, groups.iter().flatten())?;
    groups
        .iter()
        .map(|group| group.iter().map(|e| arm(store, e)).collect())
        .collect()
}
pub(super) fn score(store: &Store, s: &Search, id: &str, key: &str) -> Result<Value> {
    let db = &store.db;
    ensure!(db.execute("UPDATE search_trials SET outcome=? WHERE id=? AND search=? AND outcome IS NULL AND released IS NULL",
        params![key,id,s.id])?==1,"trial_unavailable");
    let values = scores(store, &[id])?.pop().context("trial_missing")?;
    let accepted = if values.len() == 2 {
        ensure!(
            values[0]["results"].as_array().map(Vec::len)
                == values[1]["results"].as_array().map(Vec::len),
            "different_populations"
        );
        Some(
            s.policy
                .improves(&values[0]["metrics"], &values[1]["metrics"])?,
        )
    } else {
        None
    };
    Ok(
        json!({"trial":id,"scores":values,"accepted":accepted,"target_met":s.policy.target(&values[0]["metrics"])}),
    )
}
pub(super) fn verify(store: &Store, id: &str) -> Result<Value> {
    verify_group(store, &[id])?.pop().context("trial_missing")
}

pub(super) fn verify_group(store: &Store, ids: &[&str]) -> Result<Vec<Value>> {
    let mut query = store
        .db
        .prepare_cached("SELECT outcome FROM search_trials WHERE id=? AND outcome IS NOT NULL")?;
    ids.iter()
        .zip(scores(store, ids)?)
        .map(|(id, values)| {
            let outcome: String = query.query_row([id], |r| r.get(0))?;
            let result = event(&store.db, &outcome)?["result"].clone();
            ensure!(result["scores"] == json!(values), "trial_evidence_changed");
            Ok(result)
        })
        .collect()
}
pub(super) fn eligible(
    store: &Store,
    s: &Search,
    comparison: &str,
    validation: &str,
    confirmation: Option<&str>,
) -> Result<(bool, bool)> {
    let db = &store.db;
    let mut accepted = true;
    let mut target = true;
    for (stage, expected) in [("validate", Some(validation)), ("confirm", confirmation)] {
        let found: Option<String> = db
            .query_row(
                "SELECT id FROM search_trials WHERE comparison=? AND phase=? AND released IS NULL",
                params![comparison, stage],
                |r| r.get(0),
            )
            .optional()?;
        ensure!(found.as_deref() == expected, "trial_reference_mismatch");
        if let Some(id) = found {
            let data = verify(store, &id)?;
            target &= s.policy.target(&data["scores"][0]["metrics"]);
            accepted &= s
                .policy
                .improves(&data["scores"][0]["metrics"], &data["scores"][1]["metrics"])?;
        }
    }
    Ok((
        accepted && (!s.policy.independent || confirmation.is_some()),
        target,
    ))
}
// Abandonment is a negative research outcome. It never reconciles
// operations, clears commitments, or refunds a material reservation.
pub(super) fn abandon(store: &Store, s: &Search, id: &str, key: &str) -> Result<Value> {
    let db = &store.db;
    for e in arms(db, id)? {
        store.permit("read", &e)?;
        ensure!(!db.query_row("SELECT EXISTS(SELECT 1 FROM activities WHERE experiment=? AND state IN ('pending','running','finalizing'))",
            [&e],|r|r.get::<_,bool>(0))?,"trial_active");
    }
    ensure!(db.execute("UPDATE search_trials SET outcome=? WHERE id=? AND search=? AND outcome IS NULL AND released IS NULL",
        params![key,id,s.id])?==1,"trial_unavailable");
    db.execute("UPDATE comparisons SET decision=?1 WHERE id=(SELECT comparison FROM search_trials WHERE id=?2) AND decision IS NULL",params![key,id])?;
    Ok(json!({"trial":id,"abandoned":true,"accepted":false}))
}
pub(super) fn nonstart(db: &Connection, e: &str) -> Result<()> {
    ensure!(db.query_row("SELECT EXISTS(SELECT 1 FROM experiments WHERE id=?1 AND state='cancelled')
        AND NOT EXISTS(SELECT 1 FROM executions x JOIN operations o ON x.id=o.run WHERE x.experiment=?1)
        AND NOT EXISTS(SELECT 1 FROM runs r JOIN executions x ON x.id=r.id WHERE x.experiment=?1)",
        [e],|r|r.get::<_,bool>(0))?,"nonstart_unproven");
    Ok(())
}
pub(super) fn release(store: &Store, s: &Search, id: &str, key: &str) -> Result<Value> {
    let db = &store.db;
    for e in arms(db, id)? {
        store.permit("cancel", &e)?;
        nonstart(db, &e)?;
    }
    ensure!(db.execute("UPDATE search_trials SET released=? WHERE id=? AND search=? AND outcome IS NULL AND released IS NULL",
        params![key,id,s.id])?==1,"trial_unavailable");
    Ok(json!({"trial":id,"released":true}))
}

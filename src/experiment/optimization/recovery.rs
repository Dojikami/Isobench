//! Check links in the authenticated cut without re-running selection, changing
//! authority, or returning protected inputs, feedback or assessment contents.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

// The guard can advance independently of the database. Include possible
// deliveries even if a caller never obtained its reply. Ignore unrelated
// administration such as the verification itself.
#[derive(Default)]
pub(crate) struct Disclosures {
    records: BTreeSet<String>,
    views: usize,
    imports: usize,
    unclassified: usize,
    offers: usize,
}

impl Disclosures {
    pub(crate) fn record(&mut self, key: String, decision: &Value) -> Result<()> {
        if decision["allowed"] != true {
            return Ok(());
        }
        let c = &decision["context"];
        match c["schema"].as_str() {
            Some("import/1") => self.imports += 1,
            Some(
                "material.view/1" | "material.view/2" | "material.view/3" | "material.view/4"
                | "material.view/5" | "material.view/6",
            ) => {
                if matches!(
                    c["schema"].as_str(),
                    Some("material.view/4" | "material.view/5" | "material.view/6")
                ) {
                    material::view_members(decision)?;
                }
                ensure!(
                    decision["actor"].is_string()
                        && c["view"].is_string()
                        && crate::catalog::sha(field(c, "revision")?)
                        && c["disclosure"] == "possibly_delivered"
                        && c["members"].as_array().is_some_and(|items| items
                            .iter()
                            .all(|v| v.as_str().is_some_and(crate::catalog::sha))),
                    "invalid material disclosure"
                );
                self.views += 1;
            }
            Some("catalog.check/1") => return Ok(()),
            _ if decision["actor"] != "local"
                && matches!(
                    decision["action"].as_str(),
                    Some("catalog_read" | "catalog_write")
                ) =>
            {
                self.unclassified += 1;
            }
            _ => return Ok(()),
        }
        self.records.insert(key);
        Ok(())
    }
}

// Compare both directions. In particular, dropping a pending application row
// would otherwise leave a perfectly well-formed set of foreign keys.
type Links = BTreeMap<String, Value>;

fn check_rows(db: &Connection, family: &str, sql: &str, links: &Links) -> Result<()> {
    let rows = query::rows(db, sql, family)?;
    ensure!(rows.iter().eq(links.values()), "optimization link mismatch");
    Ok(())
}

fn pending<'a>(items: &'a mut Links, key: &str, search: &str, end: &str) -> Result<&'a mut Value> {
    let item = items.get_mut(key).context("missing optimization link")?;
    ensure!(
        item["search"] == search && item[end].is_null(),
        "invalid optimization closure"
    );
    Ok(item)
}

// The phase, trial and outcome must all belong to this frozen comparison.
// Read its original decision, never apply today's acceptance rule.
fn check_pairs(db: &Connection, request: &Value, revision: i64) -> Result<()> {
    let comparison = field(request, "comparison")?;
    for (phase, expected) in [
        ("validate", Some(field(request, "validation")?)),
        ("confirm", request["confirmation"].as_str()),
    ] {
        let found: Option<String> = db
            .query_row(
                "SELECT t.id FROM search_trials t JOIN search_events v ON v.id=t.outcome
             WHERE t.comparison=? AND t.phase=? AND v.kind='search.score/1' AND v.revision<?",
                params![comparison, phase, revision],
                |r| r.get(0),
            )
            .optional()?;
        ensure!(found.as_deref() == expected, "invalid decision pair");
    }
    Ok(())
}

fn check_score(db: &Connection, trial: &Value, result: &Value) -> Result<()> {
    let scores = result["scores"].as_array().context("missing scores")?;
    let mut arms = vec![field(trial, "challenger")?];
    arms.extend(trial["reference"].as_str());
    ensure!(scores.len() == arms.len(), "score count mismatch");
    for (score, e) in scores.iter().zip(arms) {
        ensure!(score["experiment"] == e && db.query_row(
            "SELECT EXISTS(SELECT 1 FROM evaluations WHERE experiment=? AND id=? AND source_run=?
                 AND report_sha=? AND outcome='assessed')",
            params![e,field(score,"evaluation")?,field(score,"run")?,field(score,"report_sha")?],
            |r|r.get::<_,bool>(0))?, "invalid score link");
    }
    Ok(())
}

#[derive(Default)]
struct Positions {
    events: i64,
    revisions: usize,
    branches: Vec<Value>,
    material: Vec<Value>,
    disclosures: Disclosures,
}

impl Positions {
    fn family(&mut self, db: &Connection, state: &Search, installation: &Value) -> Result<()> {
        let family = &state.family;
        let advancement = crate::storage::disclosure::tracks_advancement(db)?;
        let tracked = advancement || crate::storage::disclosure::previous_tracking(db)?;
        let mut latest = BTreeMap::new();
        let mut branches = Links::new();
        let mut proposals = Links::new();
        let mut comparisons = Links::new();
        let mut trials = Links::new();
        let mut revisions = Links::new();
        let mut head = Value::Null;
        let mut latest_comparison = Value::Null;
        // A missing join is an error, detected by the final event count.
        let mut stmt = db.prepare(
            "SELECT e.id,e.search,e.previous,e.kind,e.body,e.command,r.fingerprint,r.response,e.revision
             FROM search_events e JOIN searches s ON s.id=e.search
             JOIN receipts r USING(caller,command) JOIN receipt_access a USING(caller,command)
             JOIN history h ON h.seq=e.revision
             WHERE s.family=? AND e.actor='local' AND a.actor=e.actor AND a.target='*'
             AND json_extract(CAST(h.entry AS TEXT),'$.caller')=e.caller
             AND json_extract(CAST(h.entry AS TEXT),'$.actor')=e.actor
             AND json_extract(CAST(h.entry AS TEXT),'$.decision')=
                 'optimization.apply/1 '||e.command||' '||r.fingerprint ORDER BY e.revision",
        )?;
        let mut rows = stmt.query([family])?;
        while let Some(row) = rows.next()? {
            self.events += 1;
            let id: String = row.get(0)?;
            let search: String = row.get(1)?;
            let previous: Option<String> = row.get(2)?;
            let kind: String = row.get(3)?;
            let body: Value = wire::decode(&row.get::<_, Vec<u8>>(4)?)?;
            let revision: i64 = row.get(8)?;
            let request = &body["request"];
            let result = &body["result"];
            let receipt = json!({"schema":"receipt/1","command_id":row.get::<_,String>(5)?,
                "fingerprint":row.get::<_,String>(6)?,"references":result});
            ensure!(
                row.get::<_, Vec<u8>>(7)? == canonical(&receipt)?
                    && body["policy"] == state.rule
                    && request["schema"] == kind
                    && result["event"] == id
                    && result["search"] == search
                    && latest.get(&search) == previous.as_ref(),
                "optimization event mismatch"
            );
            let open = kind == "search.open/1";
            let fork = kind == "search.fork/1";
            ensure!(
                (open || fork) == previous.is_none()
                    && (open || fork || request["search"] == search)
                    && (open || body["head_before"] == head),
                "optimization predecessor mismatch"
            );
            if open || fork {
                ensure!(
                    result["rule"] == state.rule && result["baseline"] == body["head_before"],
                    "invalid branch rule"
                );
                if open {
                    if state.policy.allocation.is_some() {
                        state.policy.validate()?;
                        ensure!(
                            result["allocation"] == policy::ALLOCATION
                                && result["resources"] == json!(state.policy.resources)
                                && result["funding"] == state.policy.funding,
                            "invalid search ceiling"
                        );
                    }
                    ensure!(
                        head.is_null()
                            && search == *family
                            && pin(&request["policy"])? == state.rule,
                        "invalid search root"
                    );
                } else {
                    let parent = field(request, "search")?;
                    ensure!(
                        result["parent"] == parent
                            && result["from_event"]
                                == *latest.get(parent).context("missing fork origin")?,
                        "invalid fork origin"
                    );
                }
                branches.insert(
                    search.clone(),
                    json!({"id":search,"family":family,
                    "parent":result["parent"],"initial":result["baseline"],"stopped":null}),
                );
            }
            latest.insert(search.clone(), id.clone());
            let baseline = || {
                revisions
                    .get(head.as_str().context("missing head")?)
                    .context("missing baseline")
            };
            let mut advance = None;
            match kind.as_str() {
                "search.open/1" => advance = Some(json!(state.policy.baseline)),
                "search.fork/1" => (),
                "search.result/1" => {
                    reuse::verify_link(request, result, family)?;
                    if tracked {
                        ensure!(result["members"].is_array(), "missing result membership");
                        self.disclosures.records.insert(pin(&body)?);
                    }
                }
                "search.offer/1" => {
                    let input = &result["input"];
                    if tracked {
                        ensure!(result["time"].is_i64(), "missing offer time");
                    }
                    ensure!(
                        input["id"] == id
                            && input["search"] == search
                            && input["revision"] == head
                            && input["baseline"] == baseline()?["candidate"]
                            && input["strategy"] == request["strategy"]
                            && result["funding"] == state.policy.funding
                            && result["disclosure"] == "possibly_delivered",
                        "invalid proposal view"
                    );
                    if state.policy.semantics.is_some() {
                        ensure!(
                            result["view_revision"] == pin(input)?
                                && result["recipient"] == input["strategy"]
                                && result["indirect"]["through_revision"] == revision - 1
                                && result["indirect"]["head_decision"] == baseline()?["decision"]
                                && result["indirect"]["latest_comparison"] == latest_comparison,
                            "invalid disclosure link"
                        );
                    }
                    self.disclosures.offers += 1;
                    self.disclosures.records.insert(pin(result)?);
                    proposals.insert(id.clone(),json!({"id":id,"search":search,"baseline":head,
                        "reply":null,"candidate":null,"accepted":null,"units":result["proposal_units"]}));
                }
                "search.propose/1" => {
                    let offer = field(request, "offer")?;
                    ensure!(result["proposal"] == offer, "proposal mismatch");
                    let p = pending(&mut proposals, offer, &search, "reply")?;
                    p["reply"] = json!(id);
                    p["candidate"] = request["candidate"].clone();
                    p["accepted"] = json!(i64::from(
                        result["accepted"].as_bool().context("missing verdict")?
                    ));
                }
                "search.freeze/1" => {
                    ensure!(
                        request["expected"] == head
                            && result["comparison"] == id
                            && result["baseline"] == head
                            && result["rule"] == state.rule
                            && result["selection"]["winner"] == request["candidate"],
                        "invalid comparison"
                    );
                    comparisons.insert(
                        id.clone(),
                        json!({"id":id,"search":search,"baseline":head,
                        "candidate":request["candidate"],"decision":null}),
                    );
                }
                "search.trial/1" => {
                    let chosen = field(request, "selection")?;
                    let single = request["phase"] == "explore";
                    let selection = if single {
                        proposals
                            .get(chosen)
                            .filter(|p| p["accepted"] == 1)
                            .context("missing proposal")?
                    } else {
                        pending(&mut comparisons, chosen, &search, "decision")?
                    };
                    ensure!(
                        selection["search"] == search
                            && selection["baseline"] == head
                            && selection["candidate"] == result["candidate"]
                            && result["trial"] == id
                            && result["installation"] == *installation,
                        "invalid trial selection"
                    );
                    let reference = &baseline()?["candidate"];
                    self.material
                        .push(material_position(db, state, &body, reference, tracked)?);
                    trials.insert(id.clone(),json!({"id":id,"search":search,"phase":request["phase"],
                        "candidate":result["candidate"],"proposal":single.then_some(chosen),
                        "comparison":(!single).then_some(chosen),"challenger":result["experiment"],
                        "reference":result["reference"]["experiment"],"outcome":null,"released":null}));
                }
                "search.release/1" | "search.score/1" | "search.abandon/1" => {
                    let trial = field(request, "trial")?;
                    let t = pending(&mut trials, trial, &search, "outcome")?;
                    ensure!(
                        t["released"].is_null() && result["trial"] == trial,
                        "invalid trial outcome"
                    );
                    if kind == "search.release/1" {
                        ensure!(result["released"] == true, "invalid release");
                        t["released"] = json!(id);
                    } else {
                        t["outcome"] = json!(id);
                        if kind == "search.score/1" {
                            check_score(db, t, result)?;
                            // Preserve the original recovery digest on earlier homes.
                            let phase = field(t, "phase")?;
                            if tracked
                                && material::excludes(phase, result)?
                                && (advancement || phase == "explore")
                            {
                                self.disclosures.records.insert(pin(result)?);
                            }
                        } else if let Some(key) = t["comparison"].as_str() {
                            pending(&mut comparisons, key, &search, "decision")?["decision"] =
                                json!(id);
                            latest_comparison = json!(id);
                        }
                    }
                }
                "search.decide/1" | "search.supersede/1" => {
                    let c = pending(
                        &mut comparisons,
                        field(request, "comparison")?,
                        &search,
                        "decision",
                    )?;
                    c["decision"] = json!(id);
                    latest_comparison = json!(id);
                    if kind == "search.decide/1" {
                        check_pairs(db, request, revision)?;
                        ensure!(
                            request["expected"] == head
                                && c["baseline"] == head
                                && result["decision"] == id
                                && request["rule"] == state.rule
                                && request["promote"] == result["promoted"],
                            "invalid decision link"
                        );
                        if result["promoted"] == true {
                            ensure!(
                                result["accepted"] == true
                                    && (!state.policy.independent
                                        || request["confirmation"].is_string()),
                                "unaccepted promotion"
                            );
                            advance = Some(c["candidate"].clone());
                        } else {
                            ensure!(result["baseline"] == head, "retention changed head");
                        }
                    } else {
                        ensure!(
                            c["baseline"] != head
                                && result["baseline"] == head
                                && result["superseded"] == c["id"],
                            "invalid supersession"
                        );
                    }
                }
                "search.reverse/1" => {
                    let prior = field(request, "restore")?;
                    ensure!(
                        request["expected"] == head
                            && result["restored"] == prior
                            && result["decision"] == id
                            && head != prior,
                        "invalid reversal"
                    );
                    advance = Some(
                        revisions.get(prior).context("missing reversal source")?["candidate"]
                            .clone(),
                    );
                }
                "search.stop/1" => {
                    branches.get_mut(&search).context("missing branch")?["stopped"] = json!(id);
                    for c in comparisons
                        .values_mut()
                        .filter(|c| c["search"] == search && c["decision"].is_null())
                    {
                        c["decision"] = json!(id);
                        latest_comparison = json!(id);
                    }
                }
                _ => bail!("unknown optimization event"),
            }
            if let Some(candidate) = advance {
                let next = field(result, "baseline")?;
                ensure!(
                    revisions
                        .insert(
                            next.into(),
                            json!({"family":family,"id":next,"previous":head,
                    "candidate":candidate,"decision":id,"restored":result["restored"]})
                        )
                        .is_none(),
                    "duplicate baseline"
                );
                head = json!(next);
            }
        }
        ensure!(
            head == state.head && trials.is_empty() == installation.is_null(),
            "optimization head mismatch"
        );
        check_rows(
            db,
            family,
            "SELECT * FROM baseline_revision WHERE family=? ORDER BY id",
            &revisions,
        )?;
        check_rows(
            db,
            family,
            "SELECT * FROM searches WHERE family=? ORDER BY id",
            &branches,
        )?;
        check_rows(
            db,
            family,
            "SELECT p.* FROM proposals p JOIN searches s ON s.id=p.search WHERE family=? ORDER BY p.id",
            &proposals,
        )?;
        check_rows(
            db,
            family,
            "SELECT c.* FROM comparisons c JOIN searches s ON s.id=c.search WHERE family=? ORDER BY c.id",
            &comparisons,
        )?;
        check_rows(
            db,
            family,
            "SELECT t.* FROM search_trials t JOIN searches s ON s.id=t.search WHERE family=? ORDER BY t.id",
            &trials,
        )?;
        self.revisions += revisions.len();
        for (search, event) in latest {
            self.branches
                .push(json!({"search":search,"family":family,"latest":event,
                "stopped":branches[&search]["stopped"]}));
        }
        Ok(())
    }
}

// Check the membership and funding behind both arms, including earlier uses
// and proven releases. Never infer release or cessation from a terminal state.
fn material_position(
    db: &Connection,
    state: &Search,
    body: &Value,
    reference: &Value,
    tracked: bool,
) -> Result<Value> {
    let result = &body["result"];
    let request = &body["request"];
    let trial = field(result, "trial")?;
    let rows = query::rows(
        db,
        "SELECT member,source,ceiling FROM trial_members WHERE trial=? ORDER BY member",
        trial,
    )?;
    ensure!(
        !rows.is_empty()
            && rows
                .iter()
                .all(|m| m["source"] == request["source"] && m["ceiling"] == state.policy.reuse),
        "invalid trial membership"
    );
    let members = rows
        .iter()
        .map(|m| field(m, "member").map(str::to_owned))
        .collect::<Result<BTreeSet<_>>>()?;
    if request["phase"] == "confirm" && tracked {
        ensure!(
            result["confirmation_exposure"] == "clear"
                && result["members_sha"] == wire::digest(&members)?,
            "invalid confirmation reservation"
        );
    }
    let status: String = db.query_row(
        "SELECT CASE WHEN released IS NOT NULL THEN 'released'
        WHEN outcome IS NULL THEN 'reserved' ELSE 'retained' END FROM search_trials WHERE id=?",
        [trial],
        |r| r.get(0),
    )?;
    for (arm, candidate) in [
        (result, &result["candidate"]),
        (&result["reference"], reference),
    ] {
        if arm.is_null() {
            continue;
        }
        let e = field(arm, "experiment")?;
        if status == "released" {
            trial::nonstart(db, e)?;
        }
        let frozen: Vec<u8> = db.query_row(
            "SELECT p.frozen FROM plans p JOIN executions x ON x.experiment=p.experiment
             JOIN search_events v ON v.caller=x.owner AND v.command=x.origin
             JOIN evaluations a ON a.source_run=x.id AND a.predecessor IS NULL
             JOIN activities w ON w.id=x.activity AND w.funding=p.work_funding
             JOIN activities q ON q.id=a.activity AND q.funding=p.evaluation_funding
             WHERE v.id=? AND p.experiment=? AND p.revision=1 AND p.preview=? AND x.id=?
             AND p.work_funding=?5 AND p.evaluation_funding=?5",
            params![
                trial,
                e,
                field(arm, "preview_sha")?,
                arm["runs"][0].as_str(),
                state.policy.funding
            ],
            |r| r.get(0),
        )?;
        let d: Definition = wire::decode(&frozen)?;
        let actual = governance::case_pins(&d.plan.tasks)?;
        ensure!(
            members == actual
                && members.len() == d.plan.tasks.len()
                && result["installation"] == wire::digest(&(&d.pins, &d.controller))?
                && d.plan.method == state.policy.method
                && candidate.as_str().and_then(|c| state.policy.space.get(c))
                    == Some(&d.plan.config),
            "trial arm mismatch"
        );
        if state.policy.semantics.is_some() {
            ensure!(
                result["cases"] == members.len() && result["population"] == trial::population(&d)?,
                "trial population mismatch"
            );
        }
        if state.policy.allocation.is_some() {
            let allocated = funding::arm(db, state, e, &d)?;
            ensure!(
                result["allocation"] == json!(allocated)
                    && result["funding"] == state.policy.funding,
                "trial allocation mismatch"
            );
        }
    }
    Ok(
        json!({"trial":trial,"state":status,"phase":request["phase"],"source_sha":pin(&request["source"])?,
        "ceiling":state.policy.reuse,"cases":members.len(),"members_sha":wire::digest(&members)?}),
    )
}

pub(crate) fn positions(db: &Connection, disclosures: Disclosures) -> Result<Value> {
    let rows = |sql: &str| query::rows(db, sql, "");
    let mut families =
        rows("SELECT id AS family,rule,installation FROM search_families WHERE ?='' ORDER BY id")?;
    let mut p = Positions {
        disclosures,
        ..Default::default()
    };
    for family in &mut families {
        let state = Search::load(db, field(family, "family")?)?;
        ensure!(
            state.family == state.id && family["rule"] == state.rule,
            "invalid family"
        );
        p.family(db, &state, &family["installation"])?;
        family["funding"] = json!(state.policy.funding);
        family["baseline"] = json!(state.head);
        family["remaining"] = policy::remaining(db, &state)?;
        family["resources"] = funding::positions(db, &state)?;
    }
    ensure!(
        p.events
            == db.query_row("SELECT count(*) FROM search_events", [], |r| r
                .get::<_, i64>(0))?,
        "invalid optimization receipt or authority"
    );
    let offers = rows(
        "SELECT p.id,p.search,p.baseline,p.units,p.reply FROM proposals p
         WHERE ?='' AND (p.reply IS NULL OR (p.accepted=1 AND NOT EXISTS
             (SELECT 1 FROM search_trials t WHERE t.proposal=p.id))) ORDER BY p.id",
    )?;
    let comparisons = rows(
        "SELECT id,search,baseline FROM comparisons WHERE decision IS NULL AND ?='' ORDER BY id",
    )?;
    let trials = rows(
        "SELECT id,search,phase,proposal,comparison,challenger,reference FROM search_trials
        WHERE outcome IS NULL AND released IS NULL AND ?='' ORDER BY id",
    )?;
    let d = p.disclosures;
    Ok(
        json!({"events":p.events,"revisions":p.revisions,"families":families,"branches":p.branches,
        "open_proposals":offers,"open_comparisons":comparisons,"open_trials":trials,"material":p.material,
        "disclosures":{"views":d.views,"imports":d.imports,"unclassified":d.unclassified,
        "offers":d.offers,"sha":wire::digest(&d.records)?}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::experiment::{Acceptance, accept};

    #[test]
    fn reject_disconnected_optimization_links_with_intact_foreign_keys() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut store = Store::open(temp.path(), true)?;
        let mut apply = |change| -> Result<Value> {
            let cmd = Command {
                command_id: fresh(),
                on_behalf_of: None,
                request: Action::Optimize { change },
            };
            let (cmd, hash) = commands::decode(&serde_json::to_vec(&cmd)?)?;
            let Acceptance::Done(receipt, true) = accept(&mut store, None, &cmd, &hash, None)?
            else {
                bail!("missing receipt")
            };
            Ok(receipt["references"].clone())
        };
        let open = apply(json!({"schema":"search.open/1","policy":{
            "name":"search","method":"example.1","funding":"study","provenance":"control",
            "baseline":"a","space":{"a":{"n":1},"b":{"n":2}},"resources":{"admissions":30},
            "iterations":3,"trials":10,"validations":3,"reuse":1,"feedback":"none","independent":true,
            "objectives":[{"metric":"passes","direction":"max","tolerance":0}]}}))?;
        let fork =
            apply(json!({"schema":"search.fork/1","search":open["search"],"reason":"repeat"}))?;
        apply(json!({"schema":"search.offer/1","search":fork["search"],
            "strategy":{"name":"sweep","revision":"a".repeat(64),"settings":{}}}))?;
        let valid = positions(&store.db, Disclosures::default())?;
        assert_eq!(valid["events"], 3);
        assert_eq!(valid["open_proposals"][0]["search"], fork["search"]);
        for mutation in [
            "UPDATE search_events SET previous=NULL WHERE previous IS NOT NULL",
            "UPDATE search_events SET command=(SELECT command FROM search_events WHERE kind='search.open/1') WHERE kind='search.offer/1'",
            "UPDATE receipt_access SET target='other'",
            "UPDATE baseline_revision SET candidate='b'",
            "UPDATE searches SET parent=NULL WHERE parent IS NOT NULL",
            "UPDATE proposals SET units=2",
            "DELETE FROM proposals",
        ] {
            let tx = store.db.transaction()?;
            assert!(tx.execute(mutation, [])? > 0);
            assert!(!tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)",
                [],
                |r| r.get::<_, bool>(0)
            )?);
            assert!(
                positions(&tx, Disclosures::default()).is_err(),
                "{mutation}"
            );
            tx.rollback()?;
        }
        assert_eq!(valid, positions(&store.db, Disclosures::default())?);
        Ok(())
    }
}

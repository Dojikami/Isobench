//! The trusted writer commissions trials. A strategy exchanges data only,
//! through a committed input view and one strictly typed proposal.
mod funding;
mod material;
mod policy;
pub(crate) mod recovery;
mod reuse;
mod trial;
use super::*;
use crate::governance::pin;
use crate::{governance, integrity::History};
use policy::{Policy, Strategy};
use rusqlite::Transaction;
use serde::Deserialize;
use wire::commands::canonical;

#[derive(Deserialize)]
#[serde(tag = "schema", deny_unknown_fields)]
enum Change {
    #[serde(rename = "search.open/1")]
    Open { policy: Policy },
    #[serde(rename = "search.fork/1")]
    Fork { search: String, reason: String },
    #[serde(rename = "search.result/1")]
    UseResult {
        search: String,
        purpose: reuse::Purpose,
        source: reuse::Source,
    },
    #[serde(rename = "search.offer/1")]
    Offer { search: String, strategy: Strategy },
    #[serde(rename = "search.propose/1")]
    Propose {
        search: String,
        offer: String,
        candidate: String,
        reason: String,
    },
    #[serde(rename = "search.trial/1")]
    Trial {
        search: String,
        phase: String,
        selection: String,
        source: String,
        input: Value,
        key: Value,
        expect: Option<String>,
    },
    #[serde(rename = "search.score/1")]
    Score { search: String, trial: String },
    #[serde(rename = "search.abandon/1")]
    Abandon {
        search: String,
        trial: String,
        reason: String,
    },
    #[serde(rename = "search.supersede/1")]
    Supersede {
        search: String,
        comparison: String,
        reason: String,
    },
    #[serde(rename = "search.release/1")]
    Release {
        search: String,
        trial: String,
        reason: String,
    },
    #[serde(rename = "search.freeze/1")]
    Freeze {
        search: String,
        candidate: String,
        expected: String,
        reason: String,
    },
    #[serde(rename = "search.decide/1")]
    Decide {
        search: String,
        comparison: String,
        expected: String,
        rule: String,
        validation: String,
        confirmation: Option<String>,
        promote: bool,
        reason: String,
    },
    #[serde(rename = "search.reverse/1")]
    Reverse {
        search: String,
        expected: String,
        restore: String,
        reason: String,
    },
    #[serde(rename = "search.stop/1")]
    Stop { search: String, reason: String },
}
impl Change {
    fn search(&self) -> String {
        match self {
            Self::Open { .. } => id(),
            Self::Fork { search, .. }
            | Self::UseResult { search, .. }
            | Self::Offer { search, .. }
            | Self::Propose { search, .. }
            | Self::Trial { search, .. }
            | Self::Score { search, .. }
            | Self::Abandon { search, .. }
            | Self::Supersede { search, .. }
            | Self::Release { search, .. }
            | Self::Freeze { search, .. }
            | Self::Decide { search, .. }
            | Self::Reverse { search, .. }
            | Self::Stop { search, .. } => search.clone(),
        }
    }
}

fn reason(text: &str) -> Result<()> {
    ensure!(
        !text.trim().is_empty() && text.len() <= 512,
        "reason_required"
    );
    Ok(())
}
fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().context("missing search reference")
}
pub(super) fn access(db: &Connection, h: &History) -> Result<()> {
    // This installation's private custodian is also the authorized validation
    // process. Never pass a controller channel or its credentials to a plugin.
    let actions = ["administer", "analyze", "read", "evaluate"];
    if h.actor() != "local" {
        for a in actions {
            governance::authorize(db, h, a, "*")?;
        }
        bail!("operator_required");
    }
    governance::search_checks(db, h, ["*"], &actions)
}

struct Search {
    id: String,
    family: String,
    policy: Policy,
    rule: String,
    head: String,
    baseline: String,
    stopped: bool,
}
impl Search {
    fn load(db: &Connection, id: &str) -> Result<Self> {
        let (family,bytes,rule,head,baseline,stopped):(String,Vec<u8>,String,String,String,bool)=db.query_row(
            "SELECT s.family,f.policy,f.rule,h.revision,b.candidate,s.stopped IS NOT NULL
             FROM searches s JOIN search_families f ON f.id=s.family JOIN baseline_head h ON h.family=f.id
             JOIN baseline_revision b ON b.id=h.revision WHERE s.id=?",[id],
             |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).optional()?.context("search_missing")?;
        ensure!(wire::hash(&bytes) == rule, "policy_changed");
        Ok(Self {
            id: id.into(),
            family,
            policy: wire::decode(&bytes)?,
            rule,
            head,
            baseline,
            stopped,
        })
    }
    fn current(&self, expected: &str) -> Result<()> {
        ensure!(expected == self.head, "baseline_changed {}", self.head);
        Ok(())
    }
    fn idle(&self, db: &Connection) -> Result<()> {
        ensure!(!db.query_row("SELECT EXISTS(SELECT 1 FROM comparisons WHERE search=?1 AND decision IS NULL)
            OR EXISTS(SELECT 1 FROM proposals WHERE search=?1 AND reply IS NULL)
            OR EXISTS(SELECT 1 FROM search_trials WHERE search=?1 AND outcome IS NULL AND released IS NULL)",
            [&self.id],|r| r.get::<_,bool>(0))?,"pending_search_work");
        Ok(())
    }
    fn advance(
        &self,
        db: &Connection,
        event: &str,
        candidate: &str,
        restore: Option<&str>,
    ) -> Result<String> {
        let next = id();
        db.execute(
            "INSERT INTO baseline_revision VALUES(?,?,?,?,?,?)",
            params![self.family, next, self.head, candidate, event, restore],
        )?;
        ensure!(
            db.execute(
                "UPDATE baseline_head SET revision=? WHERE family=? AND revision=?",
                params![next, self.family, self.head]
            )? == 1,
            "baseline_changed"
        );
        Ok(next)
    }
}

pub(super) struct Prepared {
    doc: Value,
    change: Change,
    search: String,
    arms: Vec<planning::Prepared>,
}
pub(super) fn prepare(s: &Store, doc: &Value, profile: Option<&Path>) -> Result<Prepared> {
    access(&s.db, &s.history)?;
    let bytes = canonical(doc)?;
    ensure!(
        bytes.len() <= 512 * 1024 && crate::preservation::permitted(&bytes),
        "restricted optimization document"
    );
    let change: Change = wire::decode(&bytes)?;
    let search = change.search();
    let mut doc = doc.clone();
    let mut arms = vec![];
    if let Change::Trial {
        phase,
        selection,
        input,
        key,
        ..
    } = &change
    {
        s.permit("start", "*")?;
        let state = Search::load(&s.db, &search)?;
        let candidate = trial::selection(&s.db, &state, phase, selection)?;
        let install = Installation::load(profile.context("installation_required")?)?;
        for name in
            std::iter::once(&candidate).chain((phase != "explore").then_some(&state.baseline))
        {
            let mut spec = input.clone();
            let config = &state.policy.space[name];
            match spec["schema"].as_str() {
                Some("workload/2") => spec["config"] = config.clone(),
                Some("resolve/1") => spec["overrides"] = config.clone(),
                _ => bail!("invalid trial template"),
            }
            let p = planning::prepare_input(spec, key.clone(), None, Some(s), &install, None)?;
            ensure!(
                p.definition.plan.config == *config
                    && p.definition.plan.method == state.policy.method
                    && p.definition.coordinates().len() == 1,
                "trial_configuration_mismatch"
            );
            arms.push(p);
        }
        // Keep task and key bytes in the protected plans alone.
        doc["input"] = json!(pin(input)?);
        doc["key"] = json!(pin(key)?);
    }
    Ok(Prepared {
        doc,
        change,
        search,
        arms,
    })
}

fn event(db: &Connection, id: &str) -> Result<Value> {
    let bytes: Vec<u8> = db
        .prepare_cached("SELECT body FROM search_events WHERE id=?")?
        .query_row([id], |r| r.get(0))?;
    Ok(wire::decode(&bytes)?)
}
fn previous(db: &Connection, search: &str) -> Result<Option<String>> {
    Ok(db
        .query_row(
            "SELECT id FROM search_events WHERE search=? ORDER BY revision DESC LIMIT 1",
            [search],
            |r| r.get(0),
        )
        .optional()?)
}

pub(super) fn apply(
    s: &Store,
    tx: &Transaction<'_>,
    p: Prepared,
    cmd: &CommandId,
) -> Result<Value> {
    let Prepared {
        mut doc,
        change,
        mut search,
        arms,
    } = p;
    let h = &s.history;
    access(tx, h)?;
    let key = id();
    if let Change::Open { policy } = &change {
        policy.validate()?;
        crate::storage::disclosure::check_selectors(tx, &policy.selectors)?;
        if policy.independent {
            material::tracked(tx)?;
        }
        doc["policy"]["semantics"] = json!(policy::SEMANTICS);
        doc["policy"]["allocation"] = json!(policy::ALLOCATION);
        doc["policy"]["selectors"] = json!(policy.selectors);
        let raw = canonical(&doc["policy"])?;
        let head = id();
        tx.execute(
            "INSERT INTO search_families VALUES(?,?,?,NULL)",
            params![search, raw, wire::hash(&raw)],
        )?;
        tx.execute(
            "INSERT INTO baseline_revision VALUES(?,?,NULL,?,?,NULL)",
            params![search, head, policy.baseline, key],
        )?;
        tx.execute(
            "INSERT INTO baseline_head VALUES(?,?)",
            params![search, head],
        )?;
        tx.execute(
            "INSERT INTO searches VALUES(?,?,NULL,?,NULL)",
            params![search, search, head],
        )?;
    }
    let st = Search::load(tx, &search)?;
    // Old decisions and receipts remain readable. Do not re-score or promote
    // a historical comparison or extend a family under different limits.
    ensure!(
        (st.policy.semantics.as_deref() == Some(policy::SEMANTICS)
            && st.policy.allocation.as_deref() == Some(policy::ALLOCATION))
            || matches!(
                change,
                Change::Release { .. }
                    | Change::Abandon { .. }
                    | Change::Stop { .. }
                    | Change::Supersede { .. }
                    | Change::Reverse { .. }
            ),
        "historical_search_policy"
    );
    ensure!(
        !st.stopped
            || matches!(
                change,
                Change::Reverse { .. } | Change::Score { .. } | Change::Release { .. }
            ),
        "search_stopped"
    );
    let prior = previous(tx, &search)?;
    let mut result = match change {
        Change::Open { .. } => {
            json!({"rule":st.rule,"baseline":st.head,"semantics":policy::SEMANTICS,
                "allocation":policy::ALLOCATION,"funding":st.policy.funding,"resources":st.policy.resources})
        }
        Change::Fork { reason: r, .. } => {
            reason(&r)?;
            search = id();
            tx.execute(
                "INSERT INTO searches VALUES(?,?,?,?,NULL)",
                params![search, st.family, st.id, st.head],
            )?;
            json!({"parent":st.id,"from_event":prior,"baseline":st.head,"rule":st.rule})
        }
        Change::UseResult {
            source, purpose, ..
        } => reuse::record(s, &st.family, source, purpose)?,
        Change::Offer { strategy, .. } => policy::offer(s, &st, &key, strategy)?,
        Change::Propose {
            offer,
            candidate,
            reason: r,
            ..
        } => {
            reason(&r)?;
            ensure!(wire::id(&candidate), "invalid_candidate");
            let head: String = tx
                .query_row(
                    "SELECT baseline FROM proposals WHERE id=? AND search=? AND reply IS NULL",
                    params![offer, search],
                    |r| r.get(0),
                )
                .optional()?
                .context("proposal_closed")?;
            let rejection = if head != st.head {
                Some("baseline_changed")
            } else if !st.policy.space.contains_key(&candidate) {
                Some("outside_space")
            } else {
                None
            };
            tx.execute(
                "UPDATE proposals SET reply=?,candidate=?,accepted=? WHERE id=?",
                params![key, candidate, rejection.is_none(), offer],
            )?;
            json!({"accepted":rejection.is_none(),"rejection":rejection,"proposal":offer})
        }
        Change::Trial {
            phase,
            selection,
            source,
            expect,
            ..
        } => {
            governance::authorize(tx, h, "start", "*")?;
            ensure!(
                expect.is_none_or(|v| v == arms[0].fingerprint),
                "plan_changed"
            );
            trial::reserve(
                s,
                tx,
                &st,
                trial::Request {
                    phase,
                    selection,
                    source,
                    arms,
                    key: &key,
                    origin: (h.owner(), cmd),
                },
            )?
        }
        Change::Score { trial, .. } => trial::score(s, &st, &trial, &key)?,
        Change::Abandon {
            trial, reason: r, ..
        } => {
            reason(&r)?;
            trial::abandon(s, &st, &trial, &key)?
        }
        Change::Supersede {
            comparison,
            reason: r,
            ..
        } => {
            reason(&r)?;
            ensure!(tx.execute("UPDATE comparisons SET decision=? WHERE id=? AND search=? AND decision IS NULL
                AND baseline<>? AND NOT EXISTS(SELECT 1 FROM search_trials t WHERE t.comparison=comparisons.id AND outcome IS NULL AND released IS NULL)",
                params![key,comparison,search,st.head])?==1,"comparison_not_superseded");
            json!({"superseded":comparison,"baseline":st.head})
        }
        Change::Release {
            trial, reason: r, ..
        } => {
            reason(&r)?;
            trial::release(s, &st, &trial, &key)?
        }
        Change::Freeze {
            candidate,
            expected,
            reason: r,
            ..
        } => {
            reason(&r)?;
            st.current(&expected)?;
            st.idle(tx)?;
            let selection = policy::select(s, &st)?;
            ensure!(
                selection["winner"] == candidate && candidate != st.baseline,
                "selection_mismatch"
            );
            ensure!(!tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM comparisons WHERE baseline=? AND candidate=? AND decision IS NULL)",
                params![expected,candidate],|r| r.get::<_,bool>(0))?, "comparison_pending");
            let continuation = policy::continuation(tx, &st, &selection)?;
            let population = trial::acceptance(tx, &st, field(&selection, "winning_trial")?)?;
            tx.execute(
                "INSERT INTO comparisons VALUES(?,?,?,?,NULL)",
                params![key, search, expected, candidate],
            )?;
            json!({"comparison":key,"selection":selection,"baseline":expected,"rule":st.rule,"method":st.policy.method,
                "population":population,"continuation":continuation,
                "configuration":pin(&st.policy.space[&candidate])?})
        }
        Change::Decide {
            comparison,
            expected,
            rule,
            validation,
            confirmation,
            promote,
            reason: r,
            ..
        } => {
            reason(&r)?;
            st.current(&expected)?;
            ensure!(rule == st.rule, "rule_changed");
            let candidate:String=tx.query_row("SELECT candidate FROM comparisons WHERE id=? AND search=? AND baseline=? AND decision IS NULL",
                params![comparison,search,expected],|r|r.get(0)).optional()?.context("comparison_unavailable")?;
            let (mut accepted, target) =
                trial::eligible(s, &st, &comparison, &validation, confirmation.as_deref())?;
            let exposure = confirmation
                .as_deref()
                .map(|id| material::recheck(s, &st, id))
                .transpose()?;
            if let Some(status) = &exposure {
                if promote {
                    status.require_clear()?;
                }
                accepted &= *status == material::Exposure::Clear;
            }
            ensure!(!promote || accepted, "acceptance_failed");
            if promote {
                let frozen = &event(tx, &comparison)?["result"];
                let selection = policy::select(s, &st)?;
                ensure!(
                    selection == frozen["selection"]
                        && policy::continuation(tx, &st, &selection)? == frozen["continuation"]
                        && trial::acceptance(tx, &st, field(&selection, "winning_trial")?)?
                            == frozen["population"],
                    "selection_changed"
                );
            }
            let head = if promote {
                st.advance(tx, &key, &candidate, None)?
            } else {
                expected
            };
            tx.execute(
                "UPDATE comparisons SET decision=? WHERE id=?",
                params![key, comparison],
            )?;
            json!({"baseline":head,"accepted":accepted,"promoted":promote,"decision":key,
                "target_met":promote && target,"confirmation_exposure":exposure})
        }
        Change::Reverse {
            expected,
            restore,
            reason: r,
            ..
        } => {
            reason(&r)?;
            st.current(&expected)?;
            let name: String = tx
                .query_row(
                    "SELECT candidate FROM baseline_revision WHERE family=? AND id=? AND id<>?",
                    params![st.family, restore, expected],
                    |r| r.get(0),
                )
                .optional()?
                .context("unknown_predecessor")?;
            let head = st.advance(tx, &key, &name, Some(&restore))?;
            json!({"baseline":head,"restored":restore,"decision":key})
        }
        Change::Stop { reason: r, .. } => {
            reason(&r)?;
            ensure!(!tx.query_row("SELECT EXISTS(SELECT 1 FROM search_trials WHERE search=? AND outcome IS NULL AND released IS NULL)",[&search],|r|r.get::<_,bool>(0))?,"pending_search_work");
            tx.execute(
                "UPDATE searches SET stopped=? WHERE id=?",
                params![key, search],
            )?;
            tx.execute(
                "UPDATE comparisons SET decision=? WHERE search=? AND decision IS NULL",
                params![key, search],
            )?;
            json!({"stopped":true,"baseline":st.head})
        }
    };
    result["search"] = json!(search);
    result["event"] = json!(key);
    let body =
        canonical(&json!({"request":doc,"result":result,"head_before":st.head,"policy":st.rule}))?;
    tx.execute(
        "INSERT INTO search_events VALUES(?,?,?,?,?,?,?,?,?)",
        params![
            key,
            search,
            h.next_revision(),
            previous(tx, &search)?,
            h.actor(),
            field(&doc, "schema")?,
            body,
            cmd.as_str(),
            h.owner()
        ],
    )?;
    Ok(result)
}

pub(super) fn ordinary(db: &Connection, e: &str) -> Result<()> {
    ensure!(
        !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM search_trials WHERE challenger=?1 OR reference=?1)",
            [e],
            |r| r.get::<_, bool>(0)
        )?,
        "frozen_trial"
    );
    Ok(())
}
pub(super) fn history(s: &Store, id: &str) -> Result<Value> {
    let db = &s.db;
    // Offline inspection already pins a read transaction. A resident read
    // must bind the permissions, family membership and projection to one cut.
    let _snapshot = db
        .is_autocommit()
        .then(|| db.unchecked_transaction())
        .transpose()?;
    access(db, &s.history)?;
    let st = Search::load(db, id)?;
    // Keep a large projection off the service poll loop. Count at most one
    // feedback window of events and inspect lengths without decoding bodies.
    if s.runtime
        .as_ref()
        .is_some_and(|r| r.observing || !r.live.is_empty())
    {
        let small: bool = db.query_row(
            "SELECT count(*)<=64 AND coalesce(sum(n),0)<=? FROM (
             SELECT length(v.body) AS n FROM searches s JOIN search_events v ON v.search=s.id
             WHERE s.family=? LIMIT 65)",
            params![wire::LIMIT as i64, st.family],
            |r| r.get(0),
        )?;
        ensure!(small, "controller_busy");
    }
    authorize_family(db, &s.history, id)?;
    let mut events = query::rows(
        db,
        "SELECT id,revision,previous,actor,kind,command FROM search_events WHERE search=? ORDER BY revision",
        id,
    )?;
    let tracked = crate::storage::disclosure::tracked(db)?;
    for item in &mut events {
        item["record"] = event(db, field(item, "id")?)?;
        // Keep the original decision and replayed receipt exactly as issued.
        // Older installations did not capture all values seen by selectors.
        if !tracked
            && item["record"]["request"]["confirmation"].is_string()
            && item["record"]["result"]["confirmation_exposure"] != "exposed"
        {
            item["historical_independence"] = json!(material::Exposure::Unknown);
        }
    }
    let revisions = query::rows(
        db,
        "SELECT * FROM baseline_revision WHERE family=? ORDER BY rowid",
        &st.family,
    )?;
    // Keep the original history projection for pre-ceiling families.
    let attribution = if st.policy.allocation.is_some() {
        "a.experiment,o.actor,CASE WHEN a.experiment=t.challenger THEN 'challenger' ELSE 'reference' END AS arm,"
    } else {
        ""
    };
    let charges=query::rows(db,&format!("SELECT t.search,t.id AS trial,t.phase,a.id AS activity,a.funding,o.action,{attribution}c.*
        FROM search_trials t JOIN searches s ON s.id=t.search JOIN activities a ON a.experiment IN (t.challenger,t.reference)
        JOIN operations o ON o.activity=a.id JOIN charges c ON c.operation=o.id WHERE s.family=? ORDER BY c.rowid"),&st.family)?;
    let proposals=query::rows(db,"SELECT p.search,p.id AS offer,p.reply,p.accepted,
        json_extract(CAST(v.body AS TEXT),'$.result.input.strategy.name') AS strategy,
        json_extract(CAST(v.body AS TEXT),'$.result.input.strategy.revision') AS strategy_revision,
        p.units
        FROM proposals p JOIN search_events v ON v.id=p.id JOIN searches s ON s.id=p.search WHERE s.family=? ORDER BY v.revision",&st.family)?;
    let mut totals = std::collections::BTreeMap::<String, i64>::new();
    for charge in &charges {
        if charge["final"].is_string() {
            *totals.entry(field(charge, "unit")?.into()).or_default() +=
                charge["verified"].as_i64().context("missing charge")?;
        }
    }
    let mut view = json!({"schema":"search.history/1","search":id,"family":st.family,"rule":st.rule,"baseline":st.head,
        "candidate":st.baseline,"stopped":st.stopped,"revisions":revisions,"events":events,"charges":charges,"final_totals":totals,
        "remaining":policy::remaining(db,&st)?,"proposal_charges":proposals,"funding":st.policy.funding,
        "trials":query::rows(db,"SELECT t.*,
            CASE WHEN released IS NOT NULL THEN 'released'
             WHEN outcome IS NOT NULL THEN 'closed'
             WHEN EXISTS(SELECT 1 FROM executions x JOIN operations o ON x.id=o.run WHERE x.experiment IN (t.challenger,t.reference)) THEN 'started'
             ELSE 'reserved' END AS state FROM search_trials t JOIN searches s ON s.id=t.search WHERE s.family=? ORDER BY t.rowid",&st.family)?});
    if st.policy.allocation.is_some() {
        view["allocation"] = json!(st.policy.allocation);
        view["resources"] = funding::positions(db, &st)?;
    }
    Ok(view)
}

pub(super) fn authorize_family(db: &Connection, h: &History, search: &str) -> Result<()> {
    let mut stmt = db.prepare(
        "SELECT t.challenger,t.reference FROM search_trials t JOIN searches s ON s.id=t.search
        WHERE s.family=(SELECT family FROM searches WHERE id=?)",
    )?;
    let mut rows = stmt.query([search])?;
    let mut targets = Vec::new();
    while let Some(row) = rows.next()? {
        for target in [Some(row.get::<_, String>(0)?), row.get(1)?]
            .into_iter()
            .flatten()
        {
            targets.push(target);
            if targets.len() == 32 {
                check_arms(db, h, &targets)?;
                targets.clear();
            }
        }
    }
    check_arms(db, h, &targets)
}

fn check_arms<'a>(
    db: &Connection,
    h: &History,
    arms: impl IntoIterator<Item = &'a String>,
) -> Result<()> {
    governance::search_checks(
        db,
        h,
        arms.into_iter().map(String::as_str),
        &["read", "evaluate", "analyze"],
    )
}

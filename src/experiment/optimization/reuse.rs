//! Record which existing result a family uses, without releasing the result.
//! The reference and purpose are part of the immutable, receipted search event.
use super::*;
use crate::storage::disclosure;
use std::collections::BTreeSet;

#[derive(Deserialize, serde::Serialize, PartialEq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub(super) enum Purpose {
    Selection,
    Reporting,
}

impl Purpose {
    fn delivery(self, family: &str) -> (&str, &'static str) {
        match self {
            Self::Selection => (family, "possibly_delivered"),
            Self::Reporting => ("local", "reporting_only"),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Source {
    Trial(String),
    Run(String),
    Import(String),
    View(String),
    Untraced(String),
}

// Historical attribution needs the recorded outcome and its Tasks. Re-ranking
// with today's approval or correction policy could erase a genuine exposure.
fn trial_result(store: &Store, id: &str) -> Result<(String, BTreeSet<String>, bool)> {
    let db = &store.db;
    let arms = trial::arms(db, id)?;
    check_arms(db, &store.history, &arms)?;
    let body = event(db, &disclosure::trial_outcome(db, id)?)?;
    let result = &body["result"];
    let pins = disclosure::members(db, id)?;
    ensure!(
        result["trial"] == id && !pins.is_empty(),
        "missing_trial_members"
    );
    let abandoned = body["request"]["schema"] == "search.abandon/1" && result["abandoned"] == true;
    ensure!(
        abandoned
            || (body["request"]["schema"] == "search.score/1"
                && result["scores"].as_array().map(Vec::len) == Some(arms.len())),
        "invalid_trial_outcome"
    );
    for (index, arm) in arms.iter().enumerate() {
        if abandoned {
            // An explicit negative outcome may have no score for either arm.
            ensure!(
                crate::experiment::case_pins(db, arm)? == pins,
                "invalid_trial_members"
            );
        } else {
            let score = &result["scores"][index];
            let report = assessment::read(
                store,
                &arm.parse().map_err(anyhow::Error::msg)?,
                field(score, "evaluation")?,
            )?;
            let r = store.load(field(&report, "source_run")?)?;
            ensure!(
                score["experiment"] == *arm
                    && score["run"] == r.run
                    && score["report_sha"] == wire::digest(&report)?
                    && score["record_sha"] == wire::digest(&r)?
                    && governance::result_pins(&r)? == pins,
                "trial_evidence_changed"
            );
            crate::preservation::verify(store, &r)?;
        }
    }
    Ok((pin(result)?, pins, true))
}

impl Source {
    fn validate(&self) -> Result<()> {
        ensure!(
            match self {
                Self::Trial(id) | Self::Run(id) => crate::valid_id(id),
                Self::View(sha) | Self::Import(sha) | Self::Untraced(sha) =>
                    crate::catalog::sha(sha),
            },
            "invalid_result_source"
        );
        Ok(())
    }

    // A score, its source revision and the population are different things.
    // Never try to reconstruct lineage from equality of aggregate numbers.
    fn resolve(
        &self,
        store: &Store,
        revision: Option<&str>,
    ) -> Result<(String, BTreeSet<String>, bool)> {
        self.validate()?;
        match self {
            Self::Trial(id) => trial_result(store, id),
            Self::Run(id) => {
                let target = store.run_scope(id)?;
                // A trial has its own outcome and checks for both arms.
                ordinary(&store.db, &target)?;
                store.permit("read", &target)?;
                let mut r = store.load(id)?;
                crate::preservation::permit_record(store, &r)?;
                // load() checks the entire revision chain. A later assessment
                // or check leaves the original sealed Result verifiable.
                if let Some(sha) = revision {
                    r.log
                        .truncate(disclosure::run_revision(&store.db, id, sha)?);
                }
                let pins = governance::result_pins(&r)?;
                ensure!(!pins.is_empty(), "result_unavailable");
                Ok((wire::digest(&r)?, pins, true))
            }
            Self::Import(receipt) => crate::portable::result_material(store, receipt),
            Self::View(receipt) => {
                let entry = store.history.read_access(receipt)?;
                let d = &entry["decision"];
                let pins = material::view_members(d)?;
                store.permit("read", field(d, "target")?)?;
                Ok((field(&d["context"], "revision")?.to_owned(), pins, true))
            }
            Self::Untraced(sha) => Ok((sha.clone(), BTreeSet::new(), false)),
        }
    }
}

pub(super) fn record(
    store: &Store,
    family: &str,
    source: Source,
    purpose: Purpose,
) -> Result<Value> {
    let (revision, pins, complete) = source.resolve(store, None)?;
    let (recipient, disclosure) = purpose.delivery(family);
    Ok(
        json!({"purpose":purpose,"source_revision":revision,"members_sha":wire::digest(&pins)?,"members":pins,
        "complete":complete,"time":governance::now()?,
        "recipient":recipient,"disclosure":disclosure}),
    )
}

// Recovery validates the historical link without applying present permissions
// or rescoring a past decision. Eligibility below checks the actual source.
pub(super) fn verify_link(
    request: &Value,
    result: &Value,
    family: &str,
) -> Result<(Purpose, Source)> {
    let purpose: Purpose = serde_json::from_value(request["purpose"].clone())?;
    let source: Source = serde_json::from_value(request["source"].clone())?;
    source.validate()?;
    let (recipient, disclosure) = purpose.delivery(family);
    ensure!(
        result["purpose"] == request["purpose"]
            && result["recipient"] == recipient
            && result["disclosure"] == disclosure
            && result["time"].is_i64()
            && result["complete"].is_boolean()
            && (!matches!(source, Source::Untraced(_)) || result["complete"] == false)
            && crate::catalog::sha(field(result, "source_revision")?)
            && crate::catalog::sha(field(result, "members_sha")?),
        "invalid result link"
    );
    // Earlier link receipts only bound the digest. Keep them readable.
    if let Some(value) = result.get("members") {
        let members: BTreeSet<String> = serde_json::from_value(value.clone())?;
        ensure!(
            result["members_sha"] == wire::digest(&members)?
                && (result["complete"] != true || !members.is_empty())
                && members.iter().all(|m| crate::catalog::sha(m)),
            "invalid result membership"
        );
    }
    Ok((purpose, source))
}

pub(super) fn selected(
    store: &Store,
    family: &str,
    event: &Value,
) -> Result<(BTreeSet<String>, bool)> {
    let request = &event["request"];
    let result = &event["result"];
    let (purpose, source) = verify_link(request, result, family)?;
    if purpose == Purpose::Reporting {
        return Ok((BTreeSet::new(), true));
    }
    // The private receipt preserves known exposure even if the original
    // package is later unavailable. Without its proof a non-match is unknown.
    let pins: BTreeSet<String> = serde_json::from_value(result["members"].clone())?;
    let complete = result["complete"] == true
        && source
            .resolve(store, result["source_revision"].as_str())
            .is_ok_and(|(revision, current, known)| {
                known && result["source_revision"] == revision && pins == current
            });
    Ok((pins, complete))
}

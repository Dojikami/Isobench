//! Record which existing result a family uses, without releasing the result.
//! The reference and purpose are part of the immutable, receipted search event.
use super::*;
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
    fn resolve(&self, store: &Store) -> Result<(String, BTreeSet<String>, bool)> {
        self.validate()?;
        match self {
            Self::Trial(id) => {
                let result = trial::verify(store, id)?;
                let mut pins = crate::storage::disclosure::members(&store.db, id)?;
                ensure!(!pins.is_empty(), "missing_trial_members");
                for arm in result["scores"].as_array().context("missing scores")? {
                    pins.extend(governance::material_pins(&arm["metrics"])?);
                }
                Ok((pin(&result)?, pins, true))
            }
            Self::Run(id) => {
                let target = store.run_scope(id)?;
                // A trial has its own scored result and checks for both arms.
                ordinary(&store.db, &target)?;
                store.permit("read", &target)?;
                let r = store.load(id)?;
                let stage = r.verify()?;
                ensure!(
                    !stage.running() && stage.next().is_none(),
                    "result_unavailable"
                );
                crate::preservation::permit_record(store, &r)?;
                Ok((wire::digest(&r)?, governance::record_pins(&r)?, true))
            }
            Self::Import(receipt) => crate::portable::result_material(store, receipt),
            Self::View(receipt) => {
                let entry = store.history.read_access(receipt)?;
                let d = &entry["decision"];
                let c = &d["context"];
                ensure!(
                    d["allowed"] == true
                        && c["schema"] == "material.view/3"
                        && material::access(d, &BTreeSet::new()) == material::Exposure::Clear,
                    "invalid_result_view"
                );
                store.permit("read", field(d, "target")?)?;
                let pins = c["members"]
                    .as_array()
                    .context("missing members")?
                    .iter()
                    .map(|v| v.as_str().map(str::to_owned).context("invalid member"))
                    .collect::<Result<_>>()?;
                Ok((field(c, "revision")?.to_owned(), pins, true))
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
    let (revision, pins, complete) = source.resolve(store)?;
    let (recipient, disclosure) = purpose.delivery(family);
    Ok(
        json!({"purpose":purpose,"source_revision":revision,"members_sha":wire::digest(&pins)?,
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
    Ok((purpose, source))
}

pub(super) fn selected(
    store: &Store,
    family: &str,
    bytes: &[u8],
) -> Result<(BTreeSet<String>, bool)> {
    let event: Value = wire::decode(bytes)?;
    let request = &event["request"];
    let result = &event["result"];
    let (purpose, source) = verify_link(request, result, family)?;
    if purpose == Purpose::Reporting {
        return Ok((BTreeSet::new(), true));
    }
    let (revision, pins, complete) = source.resolve(store)?;
    ensure!(
        result["source_revision"] == revision && result["members_sha"] == wire::digest(&pins)?,
        "result_changed"
    );
    Ok((pins, complete && result["complete"] == true))
}

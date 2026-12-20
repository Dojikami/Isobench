//! The operator selects the applicable units. Each additional service limit
//! requires a scoped review of the proposed bound and its observation source.
use crate::{
    catalog::{Capability, Control},
    installation::Pins,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub type Amounts = BTreeMap<String, i64>;
pub type Parts = BTreeMap<(String, String), i64>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Limit {
    pub total: i64,
    pub activity: i64,
    pub assignment: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Pool {
    pub positions: u32,
    pub sharing: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GuestPool {
    pub physical: String,
    pub positions: u32,
    pub sharing: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Prices {
    pub revision: String,
    pub max_prompt_tokens: u32,
    pub input_per_thousand: i64,
    pub output_per_thousand: i64,
    pub request_fee: i64,
    pub tool_fee: i64,
}
#[derive(Default, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    #[serde(default)]
    pub limits: BTreeMap<String, Limit>,
    #[serde(default)]
    pub actors: BTreeMap<String, Amounts>,
    pub inference: Option<Pool>,
    pub tool: Option<Pool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest: Option<GuestPool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub resources: BTreeMap<String, String>,
    pub location: Option<String>,
    pub prices: Option<Prices>,
}

impl Policy {
    pub fn validate(&self, pins: &Pins) -> Result<()> {
        ensure!(
            self.resources.iter().all(|(name, id)| wire::id(id)
                && !self.resources.contains_key(id)
                && (pins
                    .inference
                    .as_ref()
                    .is_some_and(|p| p.destination == *name)
                    || pins.tool.as_ref().is_some_and(|p| p.destination == *name))),
            "invalid physical resource mapping"
        );
        let available = |unit: &str| match unit {
            "admissions" => true,
            "calls" => pins.tool.is_some(),
            "requests" | "tokens" | "service_ms" | "usd_micros" => pins.inference.is_some(),
            _ => false,
        };
        for (unit, limit) in &self.limits {
            ensure!(
                available(unit)
                    && (0..=9_007_199_254_740_991).contains(&limit.total)
                    && limit.assignment > 0
                    && limit.assignment <= limit.activity
                    && limit.activity <= 9_007_199_254_740_991,
                "invalid allocation for {unit}"
            );
        }
        ensure!(
            self.actors.len() <= 128
                && self.actors.iter().all(|(id, limits)| wire::id(id)
                    && !limits.is_empty()
                    && limits.iter().all(|(u, n)| available(u)
                        && (self.limits.contains_key(u)
                            || matches!(u.as_str(), "admissions" | "requests" | "calls"))
                        && (0..=9_007_199_254_740_991).contains(n))),
            "invalid actor budget"
        );
        ensure!(
            self.prices.is_some() == self.limits.contains_key("usd_micros"),
            "missing or unused price revision"
        );
        if let Some(p) = &self.prices {
            ensure!(
                wire::id(&p.revision)
                    && p.max_prompt_tokens > 0
                    && p.input_per_thousand >= 0
                    && p.output_per_thousand >= 0
                    && p.request_fee >= 0
                    && p.tool_fee >= 0,
                "invalid prices"
            );
        }
        for (pool, bound) in [
            (&self.inference, pins.inference.is_some()),
            (&self.tool, pins.tool.is_some()),
        ] {
            if let Some(p) = pool {
                ensure!(
                    bound && (1..=1024).contains(&p.positions) && wire::id(&p.sharing),
                    "invalid shared capacity"
                );
            }
        }
        if let Some(g) = &self.guest {
            ensure!(
                pins.environment_sha.is_some()
                    && wire::id(&g.physical)
                    && wire::id(&g.sharing)
                    && (1..=super::LOCAL_POSITIONS).contains(&g.positions)
                    && !self.resources.values().any(|id| id == &g.physical)
                    && !pins
                        .inference
                        .as_ref()
                        .is_some_and(|i| i.destination == g.physical)
                    && !pins
                        .tool
                        .as_ref()
                        .is_some_and(|t| t.destination == g.physical),
                "invalid guest capacity"
            );
        }
        if self.guest.is_some()
            || self.inference.is_some()
            || self.tool.is_some()
            || self
                .limits
                .keys()
                .any(|k| matches!(k.as_str(), "tokens" | "service_ms" | "usd_micros"))
        {
            ensure!(
                self.location.as_deref().is_some_and(wire::id),
                "missing data location"
            );
        }
        if let Some(i) = &pins.inference {
            let tariff = Tariff::new(pins, i.max_tokens);
            for tool in [false, true]
                .into_iter()
                .filter(|t| !t || pins.tool.is_some())
            {
                tariff.maximum(tool)?;
            }
        }
        Ok(())
    }

    // Declarations only. No policy can declare hard remote stop, agent
    // isolation, or general provider billing support through this interface.
    pub fn controls(&self, pins: &Pins) -> Vec<Capability> {
        let mut caps = vec![];
        let Some(i) = &pins.inference else {
            return caps;
        };
        if let Some(g) = &self.guest {
            caps.push(Capability {
                name: "capacity".into(),
                operation: pins.method.clone(),
                scope: "guest".into(),
                conditions: [("sharing".into(), g.sharing.clone())].into(),
                control: Some(Control {
                    target: g.physical.clone(),
                    location: self.location.clone().unwrap_or_default(),
                    unit: "positions".into(),
                    maximum: g.positions.into(),
                    max_delay_ms: None,
                    enforced_by: Some("controller".into()),
                    observed_by: Some("launcher".into()),
                }),
            });
        }
        for tool in [false, true] {
            let (target, ms, pool) = if tool {
                let Some(t) = &pins.tool else { continue };
                (&t.destination, t.timeout_ms, &self.tool)
            } else {
                (&i.destination, i.timeout_ms, &self.inference)
            };
            let mut declare = |name: &str, unit: &str, max: u32, condition: (&str, &str)| {
                caps.push(Capability {
                    name: name.into(),
                    operation: if tool { "invoke" } else { "generate" }.into(),
                    scope: if unit == "positions" {
                        "destination"
                    } else {
                        "request"
                    }
                    .into(),
                    conditions: [(condition.0.into(), condition.1.into())].into(),
                    control: Some(Control {
                        target: target.clone(),
                        location: self.location.clone().unwrap_or_default(),
                        unit: unit.into(),
                        maximum: max.into(),
                        max_delay_ms: None,
                        enforced_by: Some(
                            if unit == "positions" {
                                "controller"
                            } else {
                                "service"
                            }
                            .into(),
                        ),
                        observed_by: Some("adapter".into()),
                    }),
                });
            };
            if let Some(pool) = pool {
                declare(
                    "capacity",
                    "positions",
                    pool.positions,
                    ("sharing", &pool.sharing),
                );
            }
            if !tool && (self.limits.contains_key("tokens") || self.prices.is_some()) {
                declare(
                    "consumption",
                    "tokens",
                    i.max_tokens,
                    ("item", "completion"),
                );
            }
            if self.limits.contains_key("service_ms") {
                declare("consumption", "service_ms", ms, ("clock", "service"));
            }
            if let Some(p) = &self.prices {
                if !tool {
                    declare(
                        "consumption",
                        "prompt_tokens",
                        p.max_prompt_tokens,
                        ("item", "input"),
                    );
                }
                declare("pricing", "tariff", 1, ("revision", &p.revision));
            }
        }
        caps
    }
}

// Controller and supervisor use the same checked cost function. A missing
// measurement is never passed as zero. Each item rounds up independently.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Tariff {
    pub tokens: u32,
    pub meter_tokens: bool,
    pub chat_ms: u32,
    pub tool_ms: u32,
    pub prices: Option<Prices>,
}
impl Tariff {
    pub fn new(pins: &Pins, limit: u32) -> Self {
        let policy = pins.admission.as_ref();
        let has = |u: &str| policy.is_some_and(|p| p.limits.contains_key(u));
        Self {
            meter_tokens: has("tokens"),
            tokens: if has("tokens") || has("usd_micros") {
                limit
            } else {
                0
            },
            chat_ms: pins
                .inference
                .as_ref()
                .filter(|_| has("service_ms"))
                .map_or(0, |i| i.timeout_ms),
            tool_ms: pins
                .tool
                .as_ref()
                .filter(|_| has("service_ms"))
                .map_or(0, |t| t.timeout_ms),
            prices: policy.and_then(|p| p.prices.clone()),
        }
    }
    // Preserving tool milestones also requires the final generation. Shared
    // time and tariff units must cover the sum across both services.
    pub fn submission_minimum(&self, tools: i64) -> Result<Amounts> {
        let mut minimum = self.maximum(false)?;
        for (unit, cost) in self.maximum(true)? {
            let n = minimum.entry(unit).or_default();
            *n = n.saturating_add(cost.saturating_mul(tools));
        }
        Ok(minimum)
    }
    pub fn maximum(&self, tool: bool) -> Result<Amounts> {
        totals(&self.bounds(tool)?)
    }
    pub fn bounds(&self, tool: bool) -> Result<Parts> {
        let ms = if tool { self.tool_ms } else { self.chat_ms };
        self.parts(
            tool,
            Some((
                self.prices.as_ref().map_or(0, |p| p.max_prompt_tokens),
                self.tokens,
            )),
            Some(i64::from(ms) * 1000),
        )
    }
    pub fn parts(
        &self,
        tool: bool,
        usage: Option<(u32, u32)>,
        elapsed: Option<i64>,
    ) -> Result<Parts> {
        let mut result = Parts::new();
        let mut item = |unit: &str, part: &str, n: i64| {
            result.insert((unit.into(), part.into()), n);
        };
        item(if tool { "calls" } else { "requests" }, "invocation", 1);
        if let Some(us) = elapsed
            && (if tool { self.tool_ms } else { self.chat_ms }) > 0
        {
            ensure!(us >= 0, "negative duration");
            item(
                "service_ms",
                "duration",
                us.checked_add(999).context("time overflow")? / 1000,
            );
        }
        if !tool
            && let Some((_, output)) = usage
            && self.meter_tokens
        {
            item("tokens", "completion", output.into());
        }
        if let Some(p) = &self.prices {
            item(
                "usd_micros",
                "fee",
                if tool { p.tool_fee } else { p.request_fee },
            );
            if !tool && let Some((input, output)) = usage {
                ensure!(input <= p.max_prompt_tokens, "prompt bound exceeded");
                for (name, rate, n) in [
                    ("input", p.input_per_thousand, input),
                    ("output", p.output_per_thousand, output),
                ] {
                    item(
                        "usd_micros",
                        name,
                        i64::try_from((i128::from(rate) * i128::from(n) + 999) / 1000)?,
                    );
                }
            }
        }
        Ok(result)
    }
}
pub fn totals(parts: &Parts) -> Result<Amounts> {
    let mut units = Amounts::new();
    for ((unit, _), cost) in parts {
        let n = units.entry(unit.clone()).or_default();
        *n = n.checked_add(*cost).context("cost overflow")?;
    }
    units.retain(|_, n| *n > 0);
    Ok(units)
}

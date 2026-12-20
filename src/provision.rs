//! Declarations, observations and reviewed evidence have distinct lifetimes.
//! Neither a description nor a probe is an authorization decision.
use crate::{
    catalog::{Capability, Operation, Requirements, sha},
    evidence,
    installation::{Installation, Mechanism, Pins},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use wire::{digest, hash, id};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Description {
    schema: String,
    pub target: String,
    mechanism: Mechanism,
    pub operations: Vec<Operation>,
    capabilities: Vec<Capability>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inference: Option<crate::installation::Inference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<crate::installation::Tool>,
}
// Select enforcement and observation independently. The complete deployment
// digest also binds adapter dependencies, module hashes and policy settings.
fn covers(have: &Capability, need: &Capability) -> bool {
    if have.operation != need.operation
        || have.scope != need.scope
        || have.name != need.name
        || have.conditions != need.conditions
    {
        return false;
    }
    match (&have.control, &need.control) {
        (None, None) => true,
        (Some(h), Some(n)) => {
            h.target == n.target
                && h.location == n.location
                && h.unit == n.unit
                && h.maximum == n.maximum
                && (n.enforced_by.is_some() || n.observed_by.is_some())
                && (n.enforced_by.is_none() || h.enforced_by == n.enforced_by)
                && (n.observed_by.is_none() || h.observed_by == n.observed_by)
                && n.max_delay_ms
                    .is_none_or(|ms| h.max_delay_ms.is_some_and(|delay| delay <= ms))
        }
        _ => false,
    }
}
impl Description {
    pub fn for_installation(pins: &Pins, controller: &str) -> Result<Self> {
        Self::for_resolution(
            pins,
            controller,
            pins.inference.is_some() && pins.workload_sha.is_none(),
        )
    }
    pub fn declares_mediation(&self) -> bool {
        self.capabilities.iter().any(|cap| cap.name == "mediation")
    }
    pub fn for_resolution(pins: &Pins, controller: &str, executor_mediation: bool) -> Result<Self> {
        // New runners must explicitly declare their own supported guarantees.
        let mut capabilities = match pins.mechanism {
            Mechanism::RestrictedWasm => vec![Capability {
                operation: pins.method.clone(),
                control: None,
                name: "bounded-reply".into(),
                scope: "invocation".into(),
                conditions: [
                    ("access".into(), "offline".into()),
                    ("max_bytes".into(), wire::MESSAGE.to_string()),
                ]
                .into(),
            }],
        };
        if let Some(policy) = &pins.admission {
            capabilities.extend(policy.controls(pins));
            if policy.guest.is_some() && pins.session_sha.is_some() {
                capabilities.push(Capability {
                    operation: pins.method.clone(),
                    name: "isolation".into(),
                    scope: "member".into(),
                    conditions: [
                        ("context".into(), "disposable-guest".into()),
                        ("sharing".into(), "mediated-only".into()),
                    ]
                    .into(),
                    control: None,
                });
            }
        }
        // Only the built-in, import-free executor has a closed set of exits.
        // An operator-supplied workload launcher can expose additional routes.
        // Even here, a mandatory requirement needs a matching deployment review.
        if executor_mediation {
            ensure!(
                pins.inference.is_some() && pins.workload_sha.is_none(),
                "unsupported executor mediation"
            );
            for (operation, destination) in [
                ("generate", pins.inference.as_ref().map(|p| &p.destination)),
                ("invoke", pins.tool.as_ref().map(|p| &p.destination)),
            ] {
                if let Some(target) = destination {
                    capabilities.push(Capability {
                        operation: operation.into(),
                        name: "mediation".into(),
                        scope: "executor".into(),
                        conditions: [
                            ("destination".into(), target.clone()),
                            ("access".into(), "supervisor-only".into()),
                        ]
                        .into(),
                        control: None,
                    });
                }
            }
        }
        let mut operations = vec![Operation {
            name: pins.method.clone(),
            contract: pins.contract.clone(),
            input: "workload/2".into(),
        }];
        if pins.inference.is_some() {
            operations.push(Operation {
                name: "generate".into(),
                contract: "inference/1".into(),
                input: "chat/1".into(),
            });
        }
        if pins.session_sha.is_some() {
            operations.push(Operation {
                name: "session".into(),
                contract: "agent.session/1".into(),
                input: "workspace/1".into(),
            });
        }
        if pins.tool.is_some() {
            operations.push(Operation {
                name: "invoke".into(),
                contract: "tool/1".into(),
                input: "text/1".into(),
            });
        }
        Ok(Self {
            schema: "describe/1".into(),
            mechanism: pins.mechanism,
            target: digest(&("installation-target/1", controller, pins))?,
            operations,
            inference: pins.inference.clone(),
            tool: pins.tool.clone(),
            capabilities,
        })
    }
    pub fn supports(&self, op: &Operation) -> Result<()> {
        let available = self
            .operations
            .iter()
            .find(|a| a.name == op.name)
            .with_context(|| format!("missing operation {} on target {}", op.name, self.target))?;
        ensure!(
            available == op,
            "incompatible operation {}, expected {} with {}, available {} with {}",
            op.name,
            op.contract,
            op.input,
            available.contract,
            available.input
        );
        Ok(())
    }
    pub fn require(
        &self,
        requirements: &Requirements,
        scope: &str,
        reviews: &[Qualification],
    ) -> Result<()> {
        for op in &requirements.operations {
            self.supports(op)?;
        }
        for cap in &requirements.capabilities {
            self.match_capability(cap, scope, reviews)?;
        }
        Ok(())
    }
    pub fn contract(&self, scope: &str, reviews: &[Qualification]) -> Result<()> {
        for cap in self.capabilities.iter().filter(|c| c.control.is_some()) {
            self.match_capability(cap, scope, reviews)?;
        }
        Ok(())
    }
    fn match_capability(
        &self,
        cap: &Capability,
        scope: &str,
        reviews: &[Qualification],
    ) -> Result<()> {
        let qualified = |need: &Capability| {
            self.capabilities.iter().any(|c| covers(c, need))
                && reviews.iter().any(|q| {
                    q.target == self.target
                        && q.configuration == scope
                        && covers(&q.capability, need)
                })
        };
        let mut enforcement = cap.clone();
        let mut observation = cap.clone();
        if let Some(c) = &mut enforcement.control {
            c.observed_by = None;
        }
        if let Some(c) = &mut observation.control {
            c.enforced_by = None;
            c.max_delay_ms = None;
        }
        let matched = match &cap.control {
            None => qualified(cap),
            Some(c) => {
                (c.enforced_by.is_some() || c.observed_by.is_some())
                    && (c.enforced_by.is_none() || qualified(&enforcement))
                    && (c.observed_by.is_none() || qualified(&observation))
                    && (c.max_delay_ms.is_none() || c.enforced_by.is_some())
            }
        };
        let code = if cap.name == "isolation" {
            "isolation_unverified"
        } else {
            "capability_unverified"
        };
        ensure!(
            matched,
            "{code} for {cap:?}, target {}, configuration {scope}, available {:?}",
            self.target,
            self.capabilities
        );
        Ok(())
    }
}

// A link is operator policy. Its path never becomes part of a run or preview.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    file: PathBuf,
    review: Qualification,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Qualification {
    schema: String,
    pub target: String,
    pub configuration: String,
    capability: Capability,
    issuer: String,
    evidence_sha: String,
    limitations: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<i64>,
}
impl Qualification {
    pub fn member_isolation(&self) -> bool {
        self.capability.name == "isolation" && self.capability.scope == "member"
    }
    pub fn check(&self, desc: &Description) -> Result<()> {
        ensure!(
            self.schema
                == if self.capability.control.is_some() {
                    "qualification/2"
                } else {
                    "qualification/1"
                }
                && self.target == desc.target
                && sha(&self.configuration)
                && sha(&self.evidence_sha)
                && id(&self.issuer)
                && desc
                    .capabilities
                    .iter()
                    .any(|c| covers(c, &self.capability))
                && !self.limitations.trim().is_empty()
                && self.limitations.len() <= 1024,
            "invalid or out-of-scope qualification"
        );
        Ok(())
    }
}
impl Link {
    pub fn resolve(&self, root: &Path, desc: &Description) -> Result<Qualification> {
        self.review.check(desc)?;
        let data = evidence::bytes(&root.join(&self.file))?;
        ensure!(
            !data.is_empty() && hash(&data) == self.review.evidence_sha,
            "qualification evidence mismatch"
        );
        Ok(self.review.clone())
    }
}

const TTL: u64 = 30;
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Probe {
    schema: String,
    inventory_revision: String,
    observed_at: u64,
    expires_at: u64,
    healthy: bool,
    available_capacity: Option<u32>,
    qualification: String,
}
fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}
impl Probe {
    fn valid(&self, target: &str, t: u64) -> Result<()> {
        ensure!(
            self.schema == "probe/1"
                && self.inventory_revision == target
                && self.observed_at <= t
                && self.expires_at > t
                && self.observed_at.checked_add(TTL) == Some(self.expires_at)
                && self.available_capacity.is_none()
                && self.qualification == "unverified",
            "stale or mismatched probe"
        );
        Ok(())
    }
    pub fn query(install: &Installation, prior: Option<&Path>) -> Result<Self> {
        let target = Description::for_installation(&install.pins, &crate::build()?)?.target;
        if let Some(file) = prior {
            let p: Self = wire::decode(&evidence::bytes(file)?)?;
            p.valid(&target, now()?)?;
            return Ok(p);
        }
        let healthy = install.preflight().is_ok();
        let observed_at = now()?;
        Ok(Self {
            schema: "probe/1".into(),
            inventory_revision: target,
            observed_at,
            expires_at: observed_at + TTL,
            healthy,
            available_capacity: None,
            qualification: "unverified".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expiry_and_inventory_are_checked_separately_from_health() {
        let p = Probe {
            schema: "probe/1".into(),
            inventory_revision: "current".into(),
            observed_at: 7,
            expires_at: 37,
            healthy: true,
            available_capacity: None,
            qualification: "unverified".into(),
        };
        assert!(p.valid("current", 7).is_ok() && p.valid("current", 36).is_ok());
        assert!(
            p.valid("old", 7).is_err()
                && p.valid("current", 6).is_err()
                && p.valid("current", 37).is_err()
        );
    }
}

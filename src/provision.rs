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
impl Description {
    pub fn for_installation(pins: &Pins, controller: &str) -> Result<Self> {
        // New runners must explicitly declare their own supported guarantees.
        let capabilities = match pins.mechanism {
            Mechanism::RestrictedWasm => vec![Capability {
                operation: pins.method.clone(),
                name: "bounded-reply".into(),
                scope: "invocation".into(),
                conditions: [
                    ("access".into(), "offline".into()),
                    ("max_bytes".into(), wire::MESSAGE.to_string()),
                ]
                .into(),
            }],
        };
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
            ensure!(
                self.capabilities.contains(cap)
                    && reviews.iter().any(|q| q.target == self.target
                        && q.configuration == scope
                        && q.capability == *cap),
                "capability_unverified for {cap:?}, target {}, configuration {scope}",
                self.target
            );
        }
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
}
impl Qualification {
    pub fn check(&self, desc: &Description) -> Result<()> {
        ensure!(
            self.schema == "qualification/1"
                && self.target == desc.target
                && sha(&self.configuration)
                && sha(&self.evidence_sha)
                && id(&self.issuer)
                && desc.capabilities.contains(&self.capability)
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

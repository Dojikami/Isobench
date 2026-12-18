//! Method selection and the authenticated mapping from findings to preserved attempts.
use crate::{
    evidence, governance,
    installation::Pins,
    preservation,
    record::{Definition, Record},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use wire::{Assessment, Role, Target, digest};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    file: PathBuf,
    approval: Policy,
}
impl Link {
    pub fn resolve(self, root: &Path) -> Result<Policy> {
        let proof = evidence::bytes(&root.join(self.file))?;
        ensure!(
            !proof.is_empty() && wire::hash(&proof) == self.approval.evidence_sha,
            "evaluation qualification changed"
        );
        Ok(self.approval)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub revision: String,
    pub criterion: String,
    pub scope: String,
    scope_sha: String,
    rule: String,
    issuer: String,
    limitations: String,
    evidence_sha: String,
    expires: i64,
    assessor_sha: String,
    checker_sha: String,
    pub checker_key: bool,
    pub corrects: Option<String>,
}
impl Policy {
    pub fn validate(&self, pins: &Pins) -> Result<()> {
        ensure!(
            wire::id(&self.revision)
                && wire::id(&self.criterion)
                && wire::id(&self.issuer)
                && matches!(self.scope.as_str(), "submission" | "attempts" | "run")
                && self.rule == "latest_checked"
                && !self.limitations.trim().is_empty()
                && self.limitations.len() <= 2048
                && crate::catalog::sha(&self.scope_sha)
                && crate::catalog::sha(&self.evidence_sha)
                && self.corrects.as_deref().is_none_or(crate::catalog::sha)
                && self.assessor_sha == pins.roles[&Role::Assessor]
                && self.checker_sha == pins.roles[&Role::Checker]
                && self.checker_key == pins.checker_key,
            "invalid evaluation approval"
        );
        Ok(())
    }
    pub fn current(&self) -> Result<()> {
        ensure!(
            self.expires > governance::now()?,
            "expired evaluation approval"
        );
        Ok(())
    }
    pub fn bound(&self, d: &Definition) -> Result<()> {
        ensure!(
            self.scope_sha == scope(&d.plan, &d.key)?,
            "evaluation scope mismatch"
        );
        Ok(())
    }
    pub fn method(&self) -> Result<String> {
        digest(&(
            "evaluation-method/1",
            &self.revision,
            &self.assessor_sha,
            &self.checker_sha,
            self.checker_key,
            &self.scope,
        ))
    }
    pub fn contract(&self, input: &str, controller: &str) -> Result<(String, String, Option<i64>)> {
        Ok((
            digest(&("evaluation-assignment/1", self, input))?,
            digest(&("restricted-wasm/1", controller, self))?,
            Some(self.expires),
        ))
    }
}

pub fn scope(plan: &wire::Plan, key: &Value) -> Result<String> {
    digest(&("evaluation-scope/1", plan, key))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub id: String,
    pub controller: String,
    pub policy: Policy,
}

#[derive(Serialize)]
pub struct Selected {
    pub task: String,
    pub number: i64,
    pub target: String,
    pub boundary: String,
    pub source: String,
}

#[derive(Serialize)]
pub struct Inputs {
    pub input_sha: String,
    pub manifest: Option<String>,
    pub manifest_sha: Option<String>,
    pub attempts: Vec<Selected>,
}
impl Record {
    pub fn stream(&self) -> &str {
        self.review.as_ref().map_or(&self.run, |s| &s.id)
    }
    pub fn policy(&self) -> Option<&Policy> {
        self.review
            .as_ref()
            .map(|s| &s.policy)
            .or(self.definition.pins.evaluation.as_ref())
    }
    // Local method/1 installations remain diagnostic. The frozen definition
    // pins the code, key and method before execution, without an approval claim.
    pub fn policy_record(&self) -> Result<Policy> {
        if let Some(p) = self.policy() {
            return Ok(p.clone());
        }
        let pins = &self.definition.pins;
        Ok(Policy {
            revision: pins.method.clone(),
            criterion: pins.method.clone(),
            scope: "submission".into(),
            scope_sha: scope(&self.definition.plan, &self.definition.key)?,
            rule: "latest_checked".into(),
            issuer: "local".into(),
            limitations: "Diagnostic installation. Independent qualification not established."
                .into(),
            evidence_sha: self.fingerprint.clone(),
            expires: 0,
            corrects: None,
            assessor_sha: pins.roles[&Role::Assessor].clone(),
            checker_sha: pins.roles[&Role::Checker].clone(),
            checker_key: pins.checker_key,
        })
    }
    pub fn inputs(&self) -> Result<Inputs> {
        let m = preservation::manifest(self)?;
        let manifest = m
            .as_ref()
            .and_then(|v| v["manifest"].as_str())
            .map(str::to_owned);
        let manifest_sha = m.as_ref().map(digest).transpose()?;
        let input_sha = digest(&(
            "evaluation-input/1",
            &self.run,
            &self.fingerprint,
            self.submission().map(|(_, s)| s),
            &manifest_sha,
        ))?;
        let mut attempts = vec![];
        if let Some(m) = m {
            for a in m["attempts"]
                .as_array()
                .context("attempts")?
                .iter()
                .filter(|a| a["selected"] == true)
            {
                attempts.push(Selected {
                    task: a["task"].as_str().context("task")?.into(),
                    number: a["number"].as_i64().context("attempt")?,
                    boundary: a["boundary"].as_str().context("boundary")?.into(),
                    source: a["source"].as_str().context("attempt source")?.into(),
                    target: digest(&("assessment-target/1", &input_sha, a))?,
                });
            }
        }
        Ok(Inputs {
            input_sha,
            manifest,
            manifest_sha,
            attempts,
        })
    }

    pub fn evaluation_input(&self, t: Target) -> Result<Value> {
        let Some(p) = self.policy().filter(|p| p.scope != "submission") else {
            return Ok(serde_json::to_value(t)?);
        };
        let inputs = self.inputs()?;
        ensure!(inputs.manifest_sha.is_some(), "governed evidence required");
        Ok(
            json!({"schema":"evaluation/1","run":self.run,"inputs":inputs,"scope":p.scope,
            "method_sha":p.method()?,"criterion":p.criterion,"subject":t}),
        )
    }
    pub fn validate_assessment(&self, a: &Assessment) -> Result<()> {
        let (sub, seal) = self.submission().context("missing handoff")?;
        let Some(p) = self.policy().filter(|p| p.scope != "submission") else {
            return a.validate(sub, seal);
        };
        let inputs = self.inputs()?;
        ensure!(
            inputs.manifest_sha.is_some()
                && a.target == inputs.input_sha
                && serde_json::to_vec(a)?.len() <= 192 * 1024,
            "wrong evaluation target"
        );
        ensure!(
            if p.scope == "run" {
                a.findings.len() == 1 && a.findings[0].task.is_none()
            } else {
                a.findings
                    .iter()
                    .map(|f| f.task.as_ref())
                    .eq(inputs.attempts.iter().map(|s| Some(&s.target)))
            },
            "wrong assessment coverage"
        );
        Ok(())
    }
}

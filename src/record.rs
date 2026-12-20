//! The same transition checks apply on write, resume and offline import.
use crate::installation::{Installation, Pins};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wire::{Assessment, Output, Plan, Request, Role, Submission, Target, View, digest};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    pub plan: Plan,
    pub key: Value,
    pub pins: Pins,
    pub controller: String,
    pub selection: Option<crate::planning::Selection>,
}
impl Definition {
    pub fn validate(&self) -> Result<()> {
        self.pins.validate()?;
        if let Some(p) = &self.pins.evaluation {
            p.bound(self)?;
        }
        self.plan.validate()?;
        if self.pins.session_sha.is_some() {
            crate::harness::Workspace::open(&self.plan)?;
        }
        if let Some(s) = &self.selection {
            s.verify(self)?;
        } else {
            ensure!(self.pins.inference.is_none(), "missing engine selection");
        }
        ensure!(
            self.pins.method == self.plan.method,
            "wrong installed method"
        );
        ensure!(
            serde_json::to_vec(&self.key)?.len() <= 128 * 1024,
            "key too large"
        );
        ensure!(
            self.controller.len() == 64 && self.controller.bytes().all(|c| c.is_ascii_hexdigit()),
            "invalid controller hash"
        );
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<crate::evaluation::Review>,
    pub schema: String,
    pub run: String,
    pub command: String,
    pub definition: Definition,
    pub fingerprint: String,
    pub log: Vec<Event>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    Start {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instance_sha: Option<String>,
        role: Role,
        operation: String,
        request_sha: String,
    },
    Seal {
        submission: Submission,
        seal: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capture: Option<Box<crate::preservation::Capture>>,
    },
    Withheld {
        observation: Value,
    },
    Assessed {
        assessment: Assessment,
    },
    Checked {
        agrees: bool,
        independence: Independence,
    },
    Failure {
        reason: Failure,
    },
    Cancelled,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Independence {
    // Even distinct hashes could be builds of the same implementation.
    NotEstablished,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    BudgetExhausted,
    Cancelled,
    Revoked,
    Unconfirmed,
    Deadline,
    Interrupted,
    Rejected,
    Restricted,
    InvalidReply,
    Unavailable,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Pending,
    Executing,
    Sealed,
    Assessing,
    Assessed,
    Checking,
    Agreed,
    Disputed,
    Failed,
    Cancelled,
}
impl Stage {
    pub fn running(self) -> bool {
        matches!(self, Self::Executing | Self::Assessing | Self::Checking)
    }
    pub fn next(self) -> Option<Role> {
        match self {
            Self::Pending => Some(Role::Executor),
            Self::Sealed => Some(Role::Assessor),
            Self::Assessed => Some(Role::Checker),
            _ => None,
        }
    }
}
pub fn valid_id(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl Record {
    pub fn submission(&self) -> Option<(&Submission, &str)> {
        self.log.iter().find_map(|event| {
            if let Event::Seal {
                submission, seal, ..
            } = event
            {
                Some((submission, seal.as_str()))
            } else {
                None
            }
        })
    }
    pub fn assessment(&self) -> Option<&Assessment> {
        self.log.iter().find_map(|event| {
            if let Event::Assessed { assessment } = event {
                Some(assessment)
            } else {
                None
            }
        })
    }
    pub fn request(&self, role: Role, operation: &str) -> Result<Request> {
        let plan = &self.definition.plan;
        let body = match role {
            Role::Validator | Role::Executor => serde_json::to_value(plan)?,
            Role::Assessor | Role::Checker => {
                let (submission, seal) = self.submission().context("no sealed work")?;
                let key = if role == Role::Assessor
                    || self
                        .policy()
                        .map_or(self.definition.pins.checker_key, |p| p.checker_key)
                {
                    self.definition.key.clone()
                } else {
                    Value::Null
                };
                let t = Target {
                    plan: plan.clone(),
                    submission: submission.clone(),
                    seal: seal.into(),
                    key,
                };
                let t = self.evaluation_input(t)?;
                if role == Role::Checker {
                    serde_json::to_value((t, self.assessment().context("no assessment")?))?
                } else {
                    t
                }
            }
            Role::Reader => serde_json::to_value(View {
                states: self
                    .submission()
                    .map(|(s, _)| s.items.iter().map(|i| i.state).collect())
                    .unwrap_or_default(),
                verdicts: self
                    .assessment()
                    .map(|a| a.findings.iter().map(|v| v.verdict).collect())
                    .unwrap_or_default(),
            })?,
        };
        Request::new(role, &plan.method, &self.run, operation, body)
    }

    pub fn seal(&self, op: &str, sub: &Submission) -> Result<String> {
        digest(&("submission/2", &self.run, op, &self.fingerprint, sub))
    }

    pub fn verify(&self) -> Result<Stage> {
        use Stage::*;
        ensure!(
            self.schema == "record/3"
                && valid_id(&self.run)
                && valid_id(&self.command)
                && self.log.len() <= 6,
            "invalid record"
        );
        self.definition.validate()?;
        ensure!(
            self.fingerprint == digest(&self.definition)?,
            "plan or installation drift"
        );
        if let Some(review) = &self.review {
            ensure!(
                valid_id(&review.id) && self.log.len() >= 2 && self.submission().is_some(),
                "invalid review stream"
            );
            review.policy.bound(&self.definition)?;
        }
        let mut stage = Pending;
        let mut op = "";
        let mut seen = std::collections::BTreeSet::new();
        for entry in &self.log {
            stage = match entry {
                Event::Start {
                    role,
                    operation,
                    request_sha,
                    instance_sha,
                } if stage.next() == Some(*role) => {
                    ensure!(
                        instance_sha.is_some()
                            == (*role == Role::Executor
                                && self.definition.pins.environment_sha.is_some())
                            && instance_sha
                                .as_ref()
                                .is_none_or(|id| crate::catalog::sha(id)),
                        "invalid environment instance"
                    );
                    ensure!(
                        valid_id(operation) && seen.insert(operation),
                        "invalid operation"
                    );
                    op = operation;
                    let request = self.request(*role, op)?;
                    ensure!(&digest(&request)? == request_sha, "operation request drift");
                    match role {
                        Role::Executor => Executing,
                        Role::Assessor => Assessing,
                        Role::Checker => Checking,
                        _ => bail!("invalid stage"),
                    }
                }
                Event::Seal {
                    submission,
                    seal,
                    capture,
                } if stage == Executing => {
                    submission.validate(&self.definition.plan)?;
                    let expected =
                        if let Some(c) = capture.as_ref().filter(|c| c.collaboration.is_some()) {
                            c.team_seal(self, op, submission)?
                        } else {
                            self.seal(op, submission)?
                        };
                    ensure!(expected == *seal, "submission digest mismatch");
                    Sealed
                }
                Event::Assessed { assessment } if stage == Assessing => {
                    self.validate_assessment(assessment)?;
                    Assessed
                }
                Event::Checked { agrees, .. } if stage == Checking => {
                    if *agrees {
                        Agreed
                    } else {
                        Disputed
                    }
                }
                Event::Withheld { .. }
                    if stage == Executing
                        && self.definition.pins.inference.is_some()
                        && self.definition.pins.tool.is_none() =>
                {
                    Failed
                }
                Event::Failure { .. } if stage.running() => Failed,
                Event::Cancelled if stage.next().is_some() => Cancelled,
                _ => bail!("invalid transition"),
            };
        }
        Ok(stage)
    }
    pub fn summary(&self, stage: Stage) -> Result<Value> {
        let failure = self.log.last().and_then(|e| match e {
            Event::Failure { .. } => Some(json!(e)),
            Event::Withheld { .. } => Some(json!({"event":"failure","reason":"restricted"})),
            _ => None,
        });
        let last_role = self.log.iter().rev().find_map(|e| {
            if let Event::Start { role, .. } = e {
                Some(role)
            } else {
                None
            }
        });
        let outcome = match stage {
            Stage::Agreed => "agreed",
            Stage::Disputed => "disputed",
            _ => "unverified",
        };
        Ok(
            json!({"run":self.run,"command":self.command,"fingerprint":self.fingerprint,
            "selection":self.definition.selection.as_ref().map(crate::planning::Selection::summary),
            "stage":stage,"failure":failure,"last_role":last_role,"integrity":"consistent","record_sha":digest(self)?,
            "execution":if self.submission().is_some(){"sealed"}else if failure.is_some(){"failed"}else{"no_submission"},
            "items":self.submission().map(|(s,_)|s.items.iter().map(|x|(&x.task,x.state)).collect::<Vec<_>>()),
            "assessment":self.assessment().map(|a|a.findings.iter().map(|x|(&x.task,x.verdict)).collect::<Vec<_>>()),
            "recorded_semantics":outcome,"implementation_independence":Independence::NotEstablished,
            "same_assessor_checker_binary":self.definition.pins.roles[&Role::Assessor]==self.definition.pins.roles[&Role::Checker],"deployment":"unqualified"}),
        )
    }
    pub fn recheck(&self, install: &Installation) -> Result<bool> {
        // Offline verification needs the original method roles but never
        // service access or a retired connection profile.
        let mut expected = self.definition.pins.clone();
        if install.pins.inference.is_none() {
            if expected.session_sha.is_some() {
                // Session admission can reference retired services. The sealed
                // definition still validates it. Compare it if supplied locally.
                if install.pins.admission.is_none() {
                    expected.admission = None;
                }
                expected.session_sha = None;
                expected.workload_sha = None;
                expected.environment_sha = None;
                expected.observer_sha = None;
            }
            expected.inference = None;
            expected.tool = None;
        }
        ensure!(install.pins == expected, "different method revision");
        let op = self
            .log
            .iter()
            .find_map(|e| match e {
                Event::Start {
                    operation,
                    role: Role::Checker,
                    ..
                } => Some(operation.as_str()),
                _ => None,
            })
            .unwrap_or("offline");
        let result = install.invoke(&self.request(Role::Checker, op)?)?;
        match result {
            Output::Checked(b) => Ok(b),
            _ => bail!("no checker verdict"),
        }
    }
}

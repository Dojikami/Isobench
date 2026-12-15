//! Strict JSON contracts. Workload requests have no answer key or controller paths.
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, io::Read};

pub const LIMIT: u64 = 1024 * 1024;
pub fn read<T: DeserializeOwned>(r: impl Read) -> Result<T> {
    let mut bytes = vec![];
    r.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= LIMIT, "document too large");
    Ok(serde_json::from_slice(&bytes)?)
}
pub fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn digest(value: &impl Serialize) -> Result<String> {
    Ok(hash(&serde_json::to_vec(value)?))
}
pub fn valid_id(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
fn name(s: &str) -> bool {
    (1..=100).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_./:@".contains(&c))
}
fn nonempty(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 4096
}

macro_rules! record {
    ($n:ident { $($f:ident : $t:ty),* $(,)? }) => {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct $n { $(pub $f : $t),* }
    }
}
record!(Example {
    text: String,
    label: String
});
record!(Task {
    id: String,
    text: String,
    expected: String,
    split: Split
});
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Split {
    Search,
    Validation,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    Majority,
    Nearest,
    Chat,
    Review,
}
record!(Variant {
    name: String,
    model: String,
    method: Method,
    instruction: String,
    max_tokens: u32
});
record!(Criteria {
    min_accuracy_bps: u32,
    max_p95_us: u32,
    max_calls_per_task: u32
});
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub schema: String,
    pub objective: String,
    pub benchmark: String,
    pub repetitions: u32,
    pub timeout_s: u32,
    pub examples: Vec<Example>,
    pub tasks: Vec<Task>,
    pub variants: Vec<Variant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub criteria: Option<Criteria>,
}
record!(Budget {
    runs: u32,
    calls: u32,
    requested_tokens: u32
});
impl Plan {
    pub fn validate(&self, external: bool) -> Result<Budget> {
        ensure!(
            matches!(self.schema.as_str(), "experiment/1" | "confirmation/1"),
            "unsupported experiment schema"
        );
        ensure!(
            nonempty(&self.objective) && name(&self.benchmark),
            "invalid objective or benchmark"
        );
        ensure!(
            (1..=16).contains(&self.repetitions) && (1..=1200).contains(&self.timeout_s),
            "invalid repetition count or timeout"
        );
        ensure!(
            (1..=64).contains(&self.examples.len())
                && (1..=32).contains(&self.tasks.len())
                && (1..=8).contains(&self.variants.len()),
            "invalid matrix size"
        );
        let mut inputs = HashSet::new();
        let mut labels = HashSet::new();
        for e in &self.examples {
            ensure!(
                nonempty(&e.text) && inputs.insert(e.text.trim().to_lowercase()) && name(&e.label),
                "invalid or duplicate example"
            );
            labels.insert(&e.label);
        }
        ensure!(labels.len() >= 2, "need two or more classes");
        let mut ids = HashSet::new();
        for t in &self.tasks {
            ensure!(
                name(&t.id)
                    && ids.insert(&t.id)
                    && nonempty(&t.text)
                    && inputs.insert(t.text.trim().to_lowercase())
                    && labels.contains(&t.expected),
                "invalid, overlapping or duplicate task"
            );
        }
        let search = self.tasks.iter().any(|t| t.split == Split::Search);
        if self.schema == "confirmation/1" {
            ensure!(
                !search && self.variants.len() == 2 && self.criteria.is_some(),
                "invalid confirmation plan"
            );
        } else {
            ensure!(search, "missing search tasks");
        }
        if let Some(c) = &self.criteria {
            ensure!(
                c.min_accuracy_bps <= 10000
                    && c.max_p95_us > 0
                    && (1..=2).contains(&c.max_calls_per_task)
                    && self.tasks.iter().any(|t| t.split == Split::Validation),
                "qualification requires valid thresholds and validation tasks"
            );
        }
        let mut names = HashSet::new();
        let mut b = Budget {
            runs: self.repetitions * self.variants.len() as u32,
            calls: 0,
            requested_tokens: 0,
        };
        for v in &self.variants {
            ensure!(
                name(&v.name)
                    && names.insert(&v.name)
                    && name(&v.model)
                    && v.instruction.len() <= 2048,
                "invalid or duplicate variant"
            );
            match v.method {
                Method::Chat | Method::Review => ensure!(
                    external && nonempty(&v.instruction) && (1..=2048).contains(&v.max_tokens),
                    "chat requires an approved adapter, instruction and token cap"
                ),
                _ => ensure!(
                    v.model == "lexical@1" && v.instruction.is_empty() && v.max_tokens == 0,
                    "invalid reference model configuration"
                ),
            }
            let calls = self.tasks.len() as u32
                * self.repetitions
                * if v.method == Method::Review { 2 } else { 1 };
            b.calls += calls;
            b.requested_tokens += calls * v.max_tokens;
        }
        ensure!(
            b.runs <= 32 && b.calls <= 128 && b.requested_tokens <= 65536,
            "experiment exceeds admission limits"
        );
        ensure!(
            serde_json::to_vec(self)?.len() <= 128 * 1024,
            "plan too large"
        );
        Ok(b)
    }
    pub fn work(&self, variant: usize) -> Work {
        Work {
            variant: self.variants[variant].clone(),
            examples: self.examples.clone(),
            inputs: self
                .tasks
                .iter()
                .map(|t| Input {
                    id: t.id.clone(),
                    text: t.text.clone(),
                })
                .collect(),
        }
    }
}
record!(Input {
    id: String,
    text: String
});
record!(Work {variant:Variant, examples:Vec<Example>,inputs:Vec<Input>});
record!(Call {task:String,role:String,output:String,elapsed_us:u64,input_tokens:Option<u32>,generated_tokens:Option<u32>,finish:String});
record!(Environment {
    instance: String,
    runtime: String,
    model: String,
    hardware: String
});
record!(Submission {environment:Environment,calls:Vec<Call>});
record!(Check {
    task: String,
    output: String,
    expected: String
});
record!(Evaluation {target:String,checks:Vec<Check>});
record!(Verdict {
    task: String,
    pass: bool
});
record!(Report {instance:String,target:String,verdicts:Vec<Verdict>});
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Job {
    Work(Work),
    Evaluate(Evaluation),
}
record!(Request {
    schema: String,
    operation: String,
    run: String,
    timeout_s: u32,
    job: Job
});
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Outcome {
    Submission(Submission),
    Report(Report),
    Failed { reason: Failure },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    Infrastructure,
    Workload,
    Evaluator,
    TimedOut,
    Interrupted,
    Protocol,
}
record!(Receipt {
    schema: String,
    operation: String,
    run: String,
    outcome: Outcome
});

impl Request {
    pub fn check_reply(&self, r: &Receipt) -> Result<()> {
        ensure!(
            r.schema == "receipt/1" && r.operation == self.operation && r.run == self.run,
            "receipt identity mismatch"
        );
        match (&self.job, &r.outcome) {
            (_, Outcome::Failed { .. }) => Ok(()),
            (Job::Work(w), Outcome::Submission(s)) => {
                let env = &s.environment;
                ensure!(
                    nonempty(&env.instance)
                        && nonempty(&env.runtime)
                        && nonempty(&env.hardware)
                        && env.model == w.variant.model,
                    "invalid runtime identity"
                );
                let roles: &[_] = if w.variant.method == Method::Review {
                    &["predict", "review"]
                } else {
                    &["predict"]
                };
                ensure!(
                    s.calls.len() == roles.len() * w.inputs.len(),
                    "wrong number of calls"
                );
                for (i, c) in s.calls.iter().enumerate() {
                    ensure!(
                        c.task == w.inputs[i / roles.len()].id
                            && c.role == roles[i % roles.len()]
                            && c.output.len() <= 4096
                            && name(&c.finish)
                            && c.elapsed_us <= u64::from(self.timeout_s) * 1_000_000,
                        "invalid call record"
                    );
                    ensure!(
                        c.generated_tokens.unwrap_or(0) <= w.variant.max_tokens,
                        "reported usage above request limit"
                    );
                }
                Ok(())
            }
            (Job::Evaluate(e), Outcome::Report(v)) => {
                ensure!(
                    v.target == e.target
                        && nonempty(&v.instance)
                        && v.verdicts.len() == e.checks.len(),
                    "wrong evaluation target or coverage"
                );
                for (c, d) in e.checks.iter().zip(&v.verdicts) {
                    ensure!(
                        c.task == d.task && (c.output == c.expected) == d.pass,
                        "verdict disagrees with exact-match@1"
                    );
                }
                Ok(())
            }
            _ => bail!("unexpected receipt kind"),
        }
    }
}

pub fn evaluation(plan: &Plan, variant: usize, s: &Submission, target: String) -> Evaluation {
    let width = if plan.variants[variant].method == Method::Review {
        2
    } else {
        1
    };
    let checks = plan
        .tasks
        .iter()
        .zip(s.calls.chunks_exact(width))
        .map(|(t, c)| Check {
            task: t.id.clone(),
            output: c[width - 1].output.clone(),
            expected: t.expected.clone(),
        })
        .collect();
    Evaluation { target, checks }
}

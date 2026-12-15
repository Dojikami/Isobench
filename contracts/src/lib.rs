//! Strict JSON contracts. Workload requests have no answer key or controller paths.
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, io::Read};
mod panel;
pub use panel::{Arbitration, Panel};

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
pub fn material_key(text: &str) -> String {
    hash(
        text.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
            .as_bytes(),
    )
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
    ($n:ident { $($(#[$attr:meta])* $f:ident : $t:ty),* $(,)? }) => {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct $n { $($(#[$attr])* pub $f : $t),* }
    }
}
pub mod program;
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
    Panel,
    Reader,
    Direct,
    Interactive,
}
impl Method {
    pub fn max_calls(self) -> u32 {
        match self {
            Self::Interactive => 4,
            Self::Review => 2,
            Self::Panel => 3,
            _ => 1,
        }
    }
}
record!(Variant {
    name: String,
    model: String,
    method: Method,
    instruction: String,
    max_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    panel: Option<Panel>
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub examples: Vec<Example>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<Task>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<program::Problem>,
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
    pub fn is_program(&self) -> bool {
        self.schema == "program/1"
    }
    pub fn is_ablation(&self) -> bool {
        self.schema == "ablation/1"
    }

    /// Only expand user input. A sealed plan must already contain both controls.
    pub fn expand(mut self) -> Result<Self> {
        if self.is_ablation() && self.variants.len() == 1 {
            self.variants.extend(self.variants[0].controls()?);
        }
        Ok(self)
    }

    /// Zero-based variant at a slot in a one-based repetition.
    pub fn scheduled(&self, repetition: u32, slot: usize) -> usize {
        if self.is_ablation() || self.is_program() {
            (slot + (repetition - 1) as usize) % self.variants.len()
        } else {
            slot
        }
    }

    pub fn validate(&self, external: bool) -> Result<Budget> {
        ensure!(
            matches!(
                self.schema.as_str(),
                "experiment/1" | "confirmation/1" | "ablation/1" | "program/1"
            ),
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
        if self.is_program() {
            return program::validate(self, external)?.admit(self);
        }
        ensure!(self.problems.is_empty(), "unexpected program problems");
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
        if self.is_ablation() {
            ensure!(
                !search && self.criteria.is_some() && self.variants.len() == 3,
                "ablation requires validation tasks, criteria and one panel with two controls"
            );
            ensure!(
                self.variants[1..] == self.variants[0].controls()?,
                "unmatched ablation controls"
            );
            let mut texts = HashSet::new();
            for value in self
                .examples
                .iter()
                .map(|e| &e.text)
                .chain(self.tasks.iter().map(|t| &t.text))
            {
                ensure!(
                    texts.insert(material_key(value)),
                    "overlapping ablation material"
                );
            }
        } else if self.schema == "confirmation/1" {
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
                    && (1..=3).contains(&c.max_calls_per_task)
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
            ensure!(
                (v.method == Method::Panel) == v.panel.is_some(),
                "panel policy mismatch"
            );
            if let Some(panel) = &v.panel {
                panel.validate()?;
            }
            match v.method {
                Method::Direct | Method::Interactive => bail!("program policy requires program/1"),
                Method::Reader => ensure!(
                    self.is_ablation() && external,
                    "reader requires a panel ablation"
                ),
                Method::Chat | Method::Review | Method::Panel => ensure!(
                    external && nonempty(&v.instruction) && (1..=2048).contains(&v.max_tokens),
                    "chat requires an approved adapter, instruction and token cap"
                ),
                _ => ensure!(
                    v.model == "lexical@1" && v.instruction.is_empty() && v.max_tokens == 0,
                    "invalid reference model configuration"
                ),
            }
            let calls = self.tasks.len() as u32 * self.repetitions * v.method.max_calls();
            b.calls += calls;
            b.requested_tokens += calls * v.max_tokens;
        }
        b.admit(self)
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
impl Budget {
    fn admit(self, plan: &Plan) -> Result<Self> {
        ensure!(
            self.runs <= 32 && self.calls <= 128 && self.requested_tokens <= 65536,
            "experiment exceeds admission limits"
        );
        ensure!(
            serde_json::to_vec(plan)?.len() <= 128 * 1024,
            "plan too large"
        );
        Ok(self)
    }
}
record!(Input {
    id: String,
    text: String
});
record!(Work {variant:Variant, examples:Vec<Example>,inputs:Vec<Input>});
record!(Call {
    task: String, role: String, output: String, elapsed_us: u64,
    input_tokens: Option<u32>, generated_tokens: Option<u32>, finish: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    messages_sha: Option<String>
});
record!(Environment {
    instance: String,
    runtime: String,
    model: String,
    hardware: String
});
record!(Submission {environment:Environment,calls:Vec<Call>});
impl Submission {
    fn validate(&self, v: &Variant, timeout_s: u32) -> Result<()> {
        let env = &self.environment;
        ensure!(
            nonempty(&env.instance)
                && nonempty(&env.runtime)
                && nonempty(&env.hardware)
                && env.model == v.model,
            "invalid runtime identity"
        );
        for c in &self.calls {
            ensure!(
                c.output.len() <= 4096
                    && name(&c.finish)
                    && c.elapsed_us <= u64::from(timeout_s) * 1_000_000,
                "invalid call record"
            );
            ensure!(
                c.generated_tokens.unwrap_or(0) <= v.max_tokens,
                "reported usage above request limit"
            );
        }
        Ok(())
    }
    /// Only consume groups after validating the complete ordered ledger.
    pub fn groups(&self) -> impl Iterator<Item = &[Call]> {
        self.calls.chunk_by(|a, b| a.task == b.task)
    }
}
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
    Build(program::Build),
    Grade(program::Grade),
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
    Grades(program::Grades),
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
            (Job::Grade(g), Outcome::Grades(r)) => g.verify(r),
            (Job::Build(b), Outcome::Submission(s)) => {
                s.validate(&b.variant, self.timeout_s)?;
                b.replay(s).map(|_| ())
            }
            (Job::Work(w), Outcome::Submission(s)) => {
                s.validate(&w.variant, self.timeout_s)?;
                let mut groups = s.groups();

                for input in &w.inputs {
                    let group = groups
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("missing task calls"))?;
                    ensure!(group[0].task == input.id, "wrong call order");
                    if w.variant.method == Method::Panel {
                        panel::check(w, input, group)?;
                    } else if w.variant.method == Method::Reader {
                        ensure!(
                            group.len() == 1 && group[0].role == "predict",
                            "invalid standalone reader"
                        );
                        panel::check_reader(w, input, &group[0])?;
                    } else {
                        let roles: &[_] = if w.variant.method == Method::Review {
                            &["predict", "review"]
                        } else {
                            &["predict"]
                        };
                        ensure!(
                            group
                                .iter()
                                .map(|c| c.role.as_str())
                                .eq(roles.iter().copied())
                                && group.iter().all(|c| c.messages_sha.is_none()),
                            "invalid call roles"
                        );
                    }
                }
                ensure!(groups.next().is_none(), "extra task calls");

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

pub fn evaluation(plan: &Plan, s: &Submission, target: String) -> Evaluation {
    let checks = plan
        .tasks
        .iter()
        .zip(s.groups())
        .map(|(t, c)| Check {
            task: t.id.clone(),
            output: c.last().unwrap().output.clone(),
            expected: t.expected.clone(),
        })
        .collect();
    Evaluation { target, checks }
}

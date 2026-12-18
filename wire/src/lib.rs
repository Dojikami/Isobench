//! Logical method messages. The guest macro below implements one transport.
#[cfg(any(not(target_arch = "wasm32"), feature = "harness"))]
pub mod authority;
#[cfg(any(not(target_arch = "wasm32"), feature = "harness"))]
pub mod commands;
mod decode;
use anyhow::{Result, ensure};
pub use decode::decode;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const LIMIT: u64 = 4 * 1024 * 1024;
pub const MESSAGE: usize = 1024 * 1024;
pub fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn digest<T: Serialize>(value: &T) -> Result<String> {
    Ok(hash(&serde_json::to_vec(value)?))
}
pub fn id(s: &str) -> bool {
    (1..=96).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        && !s.starts_with('.')
}
macro_rules! record {
    ($name:ident { $($f:ident:$t:ty),* }) => {
        #[derive(Clone,Debug,Serialize,Deserialize,PartialEq,Eq)]
        #[serde(deny_unknown_fields)]
        pub struct $name { $(pub $f:$t),* }
    }
}
record!(Plan {schema:String,method:String,objective:String,config:Value,tasks:Vec<Task>});
record!(Task {id:String,needs:Vec<Source>,input:Value,outputs:Vec<String>});
record!(Source {
    task: String,
    name: String
});
record!(Artifact {name:String,bytes:Vec<u8>});
record!(Item {task:String,state:State,inputs:Vec<String>,artifacts:Vec<Artifact>});
record!(Event {seq:u32,task:Option<String>,data:Value});
record!(Submission {items:Vec<Item>,events:Vec<Event>});
record!(Finding {task:Option<String>,verdict:Verdict,detail:Value});
record!(Assessment {target:String,findings:Vec<Finding>});
record!(Target {
    plan: Plan,
    submission: Submission,
    seal: String,
    key: Value
});
record!(View {states:Vec<State>,verdicts:Vec<Verdict>});

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Produced,
    Unattempted,
    Blocked,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    Fail,
    Inconclusive,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Ord, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Validator,
    Executor,
    Assessor,
    Checker,
    Reader,
}
pub const ROLES: [Role; 5] = [
    Role::Validator,
    Role::Executor,
    Role::Assessor,
    Role::Checker,
    Role::Reader,
];

record!(Binding {
    schema: String,
    method: String,
    run: String,
    operation: String,
    role: Role,
    request_sha: String
});
record!(Request {
    binding: Binding,
    body: Value
});
record!(Reply {
    binding: Binding,
    output: Output
});
// A request for one text artifact. Only the trusted installation can
// select a service, transport, model or budget.
record!(Generation {
    prompt: String,
    max_tokens: u32
});
// Only the operator selects the tool. The executor supplies bounded input.
record!(Turn {
    action: String,
    result: String
});
record!(Continuation { plan: Plan, turns: Vec<Turn> });

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Output {
    Valid,
    Generate(Generation),
    Tool(String),
    Submission(Submission),
    Assessment(Assessment),
    Checked(bool),
    View(Value),
    Rejected,
}

impl Plan {
    /// Require topological order. Every named input refers to an earlier output.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema == "workload/2"
                && id(&self.method)
                && !self.objective.trim().is_empty()
                && self.objective.len() <= 2048
                && self.tasks.len() <= 64,
            "invalid definition"
        );
        ensure!(
            serde_json::to_vec(self)?.len() <= 128 * 1024,
            "definition too large"
        );
        let mut previous = BTreeMap::new();
        for task in &self.tasks {
            ensure!(
                id(&task.id) && !previous.contains_key(&task.id),
                "invalid task identity"
            );
            ensure!(
                task.needs.len() <= 32 && task.outputs.len() <= 16,
                "too many artifact references"
            );
            let mut seen = BTreeSet::new();
            for s in &task.needs {
                ensure!(
                    seen.insert((&s.task, &s.name))
                        && previous
                            .get(&s.task)
                            .is_some_and(|o: &&Vec<String>| o.contains(&s.name)),
                    "unknown, cyclic, unordered or duplicate dependency"
                );
            }
            let mut names = BTreeSet::new();
            ensure!(
                task.outputs.iter().all(|n| id(n) && names.insert(n)),
                "invalid output names"
            );
            previous.insert(&task.id, &task.outputs);
        }
        Ok(())
    }
}
impl Submission {
    pub fn validate(&self, plan: &Plan) -> Result<()> {
        ensure!(
            self.items.len() == plan.tasks.len() && self.events.len() <= 1024,
            "submission coverage"
        );
        ensure!(
            serde_json::to_vec(self)?.len() <= 384 * 1024,
            "submission too large"
        );
        let mut files = BTreeMap::new();
        for (task, item) in plan.tasks.iter().zip(&self.items) {
            ensure!(task.id == item.task, "wrong submission task");
            let expected: Option<Vec<String>> = task
                .needs
                .iter()
                .map(|n| files.get(&(&n.task, &n.name)).cloned())
                .collect();
            ensure!(
                (item.state == State::Blocked) == expected.is_none(),
                "wrong dependency state"
            );
            if item.state != State::Produced {
                ensure!(
                    item.inputs.is_empty() && item.artifacts.is_empty(),
                    "unexpected partial output"
                );
                continue;
            }
            ensure!(
                Some(&item.inputs) == expected.as_ref()
                    && item.artifacts.len() == task.outputs.len(),
                "input or artifact coverage"
            );
            for (name, a) in task.outputs.iter().zip(&item.artifacts) {
                ensure!(name == &a.name, "artifact substitution");
                files.insert((&item.task, name), source_seal(&item.task, a)?);
            }
        }
        let mut last = 0;
        for event in &self.events {
            ensure!(
                event.seq > last
                    && event.task.as_ref().is_none_or(|t| self
                        .items
                        .iter()
                        .any(|i| &i.task == t && i.state == State::Produced)),
                "invalid event"
            );
            last = event.seq;
        }
        Ok(())
    }
}
pub fn source_seal(task: &str, a: &Artifact) -> Result<String> {
    digest(&(task, &a.name, hash(&a.bytes)))
}

impl Assessment {
    pub fn validate(&self, sub: &Submission, seal: &str) -> Result<()> {
        ensure!(self.target == seal, "wrong sealed target");
        let mut expected: Vec<_> = sub
            .items
            .iter()
            .filter(|i| i.state == State::Produced)
            .map(|i| Some(i.task.clone()))
            .collect();
        if sub.items.is_empty() {
            expected.push(None);
        }
        ensure!(
            self.findings.iter().map(|f| &f.task).eq(expected.iter()),
            "wrong assessment coverage"
        );
        ensure!(
            serde_json::to_vec(self)?.len() <= 192 * 1024,
            "assessment too large"
        );
        Ok(())
    }
}

impl Request {
    pub fn new<T: Serialize>(
        role: Role,
        method: &str,
        run: &str,
        operation: &str,
        body: T,
    ) -> Result<Self> {
        let body = serde_json::to_value(body)?;
        let binding = Binding {
            schema: "method/1".into(),
            method: method.into(),
            run: run.into(),
            operation: operation.into(),
            role,
            request_sha: digest(&body)?,
        };
        Ok(Self { binding, body })
    }
    pub fn verify(&self, r: Reply) -> Result<Output> {
        ensure!(self.binding == r.binding, "method binding mismatch");
        ensure!(
            matches!(
                (&r.output, self.binding.role),
                (Output::Valid, Role::Validator)
                    | (Output::Generate(_), Role::Executor)
                    | (Output::Tool(_), Role::Executor)
                    | (Output::Submission(_), Role::Executor)
                    | (Output::Assessment(_), Role::Assessor)
                    | (Output::Checked(_), Role::Checker)
                    | (Output::View(_), Role::Reader)
                    | (Output::Rejected, _)
            ),
            "unexpected role output"
        );
        Ok(r.output)
    }
}

/// One request per instance. The module retains ownership of both buffers until
/// the supervisor drops the instance. No imports, filesystem or ambient I/O.
#[macro_export]
macro_rules! guest {
    ($revision:literal, $handler:path) => {
        #[cfg(target_arch = "wasm32")]
        #[unsafe(no_mangle)]
        pub extern "C" fn method_v1() -> u64 {
            let name = $revision.as_bytes();
            ((name.as_ptr() as u64) << 32) | name.len() as u64
        }
        #[cfg(target_arch = "wasm32")]
        #[unsafe(no_mangle)]
        pub extern "C" fn reserve(len: u32) -> u32 {
            vec![0u8; len as usize].leak().as_mut_ptr() as u32
        }
        #[cfg(target_arch = "wasm32")]
        #[unsafe(no_mangle)]
        /// # Safety
        /// The host must pass exactly the region allocated by reserve.
        pub unsafe extern "C" fn invoke(addr: u32, len: u32) -> u64 {
            // SAFETY: the supervisor writes the complete request into that allocation.
            let bytes = unsafe { std::slice::from_raw_parts(addr as *const u8, len as usize) };
            let request: $crate::Request = serde_json::from_slice(bytes).unwrap();
            let output = $handler(&request).unwrap_or($crate::Output::Rejected);
            let data = serde_json::to_vec(&$crate::Reply {
                binding: request.binding,
                output,
            })
            .unwrap()
            .leak();
            ((data.as_ptr() as u64) << 32) | data.len() as u64
        }
    };
}

/// Deserialize directly from the authenticated request without duplicating its JSON tree.
pub fn decode_body<T: serde::de::DeserializeOwned>(
    value: &serde_json::Value,
) -> serde_json::Result<T> {
    T::deserialize(value)
}

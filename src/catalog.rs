//! Logical definitions only. Installation policy owns the implementation of an operation.
pub mod config;
mod persistence;
use anyhow::{Context, Result, bail, ensure};
use config::{Fields, Restrictions, Values};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use wire::{Plan, Task, digest, id};

pub use persistence::CatalogCommand;
pub(crate) use persistence::graph_members;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Operation {
    pub name: String,
    pub contract: String,
    pub input: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Capability {
    pub operation: String,
    pub name: String,
    pub scope: String,
    pub conditions: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<Control>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Control {
    pub target: String,
    pub location: String,
    pub unit: String,
    pub maximum: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enforced_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_delay_ms: Option<u32>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Requirements {
    #[serde(default)]
    pub operations: Vec<Operation>,
    #[serde(default)]
    pub capabilities: Vec<Capability>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub method: String,
    pub objective: String,
    pub tasks: Vec<Task>,
    pub metrics: Values,
    pub criteria: Values,
    pub preservation: String,
    pub collection: Values,
    #[serde(default)]
    pub requires: Requirements,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Configuration {
    pub method: String,
    pub settings: Values,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<Box<Load>>,
    #[serde(default)]
    pub components: Vec<String>,
    #[serde(default)]
    pub constraints: Restrictions,
    #[serde(default)]
    pub requires: Requirements,
}

/// One revision of an offered workload. Placement and engine settings
/// describe the operator's deployment, never an instruction to change it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Load {
    pub schema: String,
    pub model: String,
    pub engine_settings: Values,
    pub resource: String,
    pub allocation: Values,
    pub context_tokens: u32,
    pub prompt_bytes: usize,
    pub concurrency: u32,
    pub pattern: String,
    pub criterion: String,
    pub eligibility: String,
    pub max_first_ns: String,
    pub max_elapsed_ns: String,
    pub max_occupied_bytes: String,
    pub require_phases: bool,
}
impl Load {
    fn validate(&self, graph: &Graph) -> Result<()> {
        let positive = |s: &str| s.parse::<i64>().is_ok_and(|n| n > 0 && n.to_string() == s);
        ensure!(
            self.schema == "load/1"
                && matches!(body(graph, &self.model)?, Body::Model { .. })
                && [&self.engine_settings, &self.allocation]
                    .into_iter()
                    .all(|m| (1..=32).contains(&m.len()) && m.keys().all(|k| id(k)))
                && id(&self.resource)
                && (1..=32768).contains(&self.prompt_bytes)
                && self.context_tokens > 0
                && (1..=crate::admission::LOCAL_POSITIONS).contains(&self.concurrency)
                && matches!(self.pattern.as_str(), "closed_loop" | "waves")
                && id(&self.criterion)
                && matches!(self.eligibility.as_str(), "independent" | "diagnostic")
                && positive(&self.max_first_ns)
                && positive(&self.max_elapsed_ns)
                && positive(&self.max_occupied_bytes),
            "invalid load profile"
        );
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Body {
    Method {
        operation: Operation,
        fields: Fields,
    },
    Workload(Workload),
    Benchmark {
        workload: String,
        defaults: Values,
        #[serde(default)]
        constraints: Restrictions,
        #[serde(default)]
        requires: Requirements,
    },
    Profile(Configuration),
    Model {
        artifact_sha: String,
        settings: Values,
    },
    Engine {
        operations: Vec<Operation>,
        settings: Values,
    },
    Tool {
        operations: Vec<Operation>,
        settings: Values,
    },
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Provenance {
    source: String,
    revision: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    schema: String,
    pub id: String,
    provenance: Provenance,
    #[serde(default)]
    dependencies: Vec<String>,
    pub body: Body,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub definition: Definition,
    // The content identity of each dependency includes its own dependency map.
    pins: BTreeMap<String, String>,
}
pub type Graph = BTreeMap<String, Entry>;

pub fn revision(s: &str) -> Result<()> {
    let (name, v) = s.split_once('@').context("use an exact name@revision")?;
    ensure!(id(name) && positive(v), "invalid revision {s}");
    Ok(())
}
fn positive(s: &str) -> bool {
    !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit()) && s.parse::<u32>().is_ok()
}
pub fn sha(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn versioned(s: &str) -> bool {
    s.split_once('/')
        .is_some_and(|(name, v)| id(name) && positive(v))
}
impl Operation {
    fn validate(&self) -> Result<()> {
        ensure!(
            id(&self.name) && versioned(&self.contract) && versioned(&self.input),
            "invalid operation or schema version"
        );
        Ok(())
    }
}
fn operations(ops: &[Operation]) -> Result<()> {
    let mut names = BTreeSet::new();
    for op in ops {
        op.validate()?;
        ensure!(names.insert(&op.name), "duplicate operation");
    }
    Ok(())
}
impl Requirements {
    fn validate(&self) -> Result<()> {
        operations(&self.operations)?;
        for cap in &self.capabilities {
            ensure!(
                id(&cap.operation)
                    && id(&cap.name)
                    && id(&cap.scope)
                    && cap.control.as_ref().is_none_or(|c| c.maximum > 0
                        && id(&c.target)
                        && id(&c.unit)
                        && id(&c.location)
                        && (c.enforced_by.is_some() || c.observed_by.is_some()))
                    && cap.conditions.iter().all(|(k, v)| id(k) && id(v)),
                "invalid capability requirement"
            );
        }
        Ok(())
    }
}

pub fn body<'a>(graph: &'a Graph, key: &str) -> Result<&'a Body> {
    Ok(&graph
        .get(key)
        .with_context(|| format!("missing definition {key}"))?
        .definition
        .body)
}
pub fn method<'a>(graph: &'a Graph, key: &str) -> Result<(&'a Operation, &'a Fields)> {
    let Body::Method { operation, fields } = body(graph, key)? else {
        bail!("expected method {key}")
    };
    Ok((operation, fields))
}
impl Workload {
    pub fn plan(&self, operation: &Operation, config: Values) -> Result<Plan> {
        Ok(Plan {
            schema: operation.input.clone(),
            method: operation.name.clone(),
            objective: self.objective.clone(),
            config: serde_json::to_value(config)?,
            tasks: self.tasks.clone(),
        })
    }
    fn validate(&self, graph: &Graph) -> Result<()> {
        let (op, _) = method(graph, &self.method)?;
        ensure!(
            !self.metrics.is_empty()
                && !self.criteria.is_empty()
                && id(&self.preservation)
                && self
                    .metrics
                    .keys()
                    .chain(self.criteria.keys())
                    .chain(self.collection.keys())
                    .all(|s| id(s)),
            "missing or invalid measurement definitions"
        );
        self.requires.validate()?;
        self.plan(op, Values::new())?.validate()
    }
}
impl Definition {
    fn references(&self) -> Result<BTreeSet<&str>> {
        revision(&self.id)?;
        ensure!(
            self.schema == "definition/1"
                && !self.provenance.source.trim().is_empty()
                && !self.provenance.revision.trim().is_empty(),
            "invalid definition or provenance"
        );
        let mut keys = BTreeSet::new();
        for dep in &self.dependencies {
            ensure!(keys.insert(dep.as_str()), "duplicate dependency");
        }
        match &self.body {
            Body::Workload(w) => {
                keys.insert(&w.method);
            }
            Body::Benchmark { workload, .. } => {
                keys.insert(workload);
            }
            Body::Profile(c) => {
                keys.insert(&c.method);
                if let Some(load) = &c.load {
                    keys.insert(&load.model);
                }
                for component in &c.components {
                    ensure!(keys.insert(component), "duplicate component");
                }
            }
            _ => {}
        }
        for key in &keys {
            revision(key)?;
            ensure!(*key != self.id, "cyclic dependency");
        }
        ensure!(keys.len() <= 32, "too many dependencies");
        Ok(keys)
    }
    fn validate(&self, graph: &Graph) -> Result<()> {
        match &self.body {
            Body::Method { operation, fields } => {
                operation.validate()?;
                config::validate(fields)?;
            }
            Body::Workload(w) => w.validate(graph)?,
            Body::Benchmark {
                workload,
                defaults,
                constraints,
                requires,
            } => {
                let Body::Workload(w) = body(graph, workload)? else {
                    bail!("expected workload {workload}")
                };
                config::layer(method(graph, &w.method)?.1, defaults, constraints)?;
                requires.validate()?;
            }
            Body::Profile(c) => {
                if let Some(load) = &c.load {
                    load.validate(graph)?;
                }
                config::layer(method(graph, &c.method)?.1, &c.settings, &c.constraints)?;
                for key in &c.components {
                    ensure!(
                        matches!(
                            body(graph, key)?,
                            Body::Model { .. } | Body::Engine { .. } | Body::Tool { .. }
                        ),
                        "invalid provision component {key}"
                    );
                }
                c.requires.validate()?;
            }
            Body::Model { artifact_sha, .. } => {
                ensure!(sha(artifact_sha), "invalid model identity")
            }
            Body::Engine {
                operations: ops, ..
            }
            | Body::Tool {
                operations: ops, ..
            } => {
                ensure!(!ops.is_empty(), "missing operation declaration");
                operations(ops)?;
            }
        }
        Ok(())
    }
}

// Validate a portable closure without consulting a mutable installation or registry.
// Bounded, postorder traversal avoids repeated work on shared dependencies.
pub fn validate(graph: &Graph, roots: &[String]) -> Result<()> {
    fn visit(
        key: &str,
        graph: &Graph,
        active: &mut BTreeSet<String>,
        seen: &mut BTreeSet<String>,
    ) -> Result<()> {
        if seen.contains(key) {
            return Ok(());
        }
        ensure!(
            active.len() < 32 && active.insert(key.into()),
            "deep or cyclic dependency"
        );
        let e = graph
            .get(key)
            .with_context(|| format!("missing definition {key}"))?;
        ensure!(key == e.definition.id, "reference mismatch");
        let refs = e.definition.references()?;
        ensure!(refs.len() == e.pins.len(), "incomplete dependency pins");
        for dep in refs {
            visit(dep, graph, active, seen)?;
            ensure!(
                e.pins.get(dep) == Some(&digest(&graph[dep])?),
                "dependency drift {dep}"
            );
        }
        e.definition.validate(graph)?;
        active.remove(key);
        seen.insert(key.into());
        Ok(())
    }
    ensure!(
        graph.len() <= 64 && serde_json::to_vec(graph)?.len() <= 512 * 1024,
        "definition closure too large"
    );
    let mut seen = BTreeSet::new();
    for key in roots {
        visit(key, graph, &mut BTreeSet::new(), &mut seen)?;
    }
    ensure!(seen.len() == graph.len(), "unexpected definition");
    Ok(())
}

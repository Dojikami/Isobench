//! Pure resolution over a closed graph. Online preparation additionally checks
//! installed bytes and invokes only the isolated method validator.
mod matrix;
use crate::{
    Inputs,
    catalog::{
        self, Body, Graph, Requirements, Workload,
        config::{Restrictions, Values},
    },
    evidence,
    installation::Installation,
    provision::{Description, Qualification},
    record::Definition,
    storage::Store,
};
use anyhow::{Context, Result, bail, ensure};
use matrix::{Axis, Exclusion, Row};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;
use wire::{Output, Plan, Request, Role, digest};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    schema: String,
    source: String,
    profile: String,
    #[serde(default)]
    overrides: Values,
    #[serde(default)]
    axes: Vec<Axis>,
    #[serde(default)]
    exclude: Vec<Exclusion>,
    #[serde(default = "once")]
    repetitions: usize,
}
fn once() -> usize {
    1
}
impl Spec {
    fn roots(&self) -> [String; 2] {
        [self.source.clone(), self.profile.clone()]
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Resolution {
    request: Spec,
    definitions: Graph,
    combinations: Vec<Row>,
    reviews: Vec<Qualification>,
    // Capability declarations participate in both configuration and preview
    // digests. Never silently add a declaration to an archived resolution.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    executor_mediation: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    resolution: Resolution,
    combination: usize,
    repetition: usize,
    preview_sha: String,
}

impl Resolution {
    fn expand(&self, desc: &Description, key: &Value) -> Result<(Vec<Row>, &Workload)> {
        let s = &self.request;
        ensure!(s.schema == "resolve/1", "unknown resolution schema");
        let graph = &self.definitions;
        catalog::validate(graph, &s.roots())?;
        let empty = (Values::new(), Restrictions::new(), Requirements::default());
        let (w, defaults, limits, requires) = match catalog::body(graph, &s.source)? {
            Body::Workload(w) => (w, &empty.0, &empty.1, &empty.2),
            Body::Benchmark {
                workload,
                defaults,
                constraints,
                requires,
            } => {
                let Body::Workload(w) = catalog::body(graph, workload)? else {
                    bail!("missing workload")
                };
                (w, defaults, constraints, requires)
            }
            _ => bail!("source must be a benchmark or workload"),
        };
        let Body::Profile(profile) = catalog::body(graph, &s.profile)? else {
            bail!("expected profile")
        };
        let (operation, fields) = catalog::method(graph, &w.method)?;
        ensure!(
            profile.method == w.method,
            "incompatible profile {}, requires method {} for operation {}, provides {}",
            s.profile,
            w.method,
            operation.name,
            profile.method
        );
        desc.supports(operation)?;
        if desc
            .operations
            .iter()
            .any(|op| op.contract == "agent.session/1")
        {
            ensure!(
                w.requires.operations.iter().any(|op| op.name == "session"),
                "workload must declare the workspace session contract"
            );
        }
        if let Some(load) = &profile.load {
            ensure!(
                desc.inference.as_ref().is_some_and(|i| i.stream)
                    && desc.tool.is_none()
                    && w.tasks.len() == 1
                    && w.tasks[0]
                        .input
                        .as_str()
                        .is_some_and(|p| p.len() == load.prompt_bytes)
                    && s.repetitions >= load.concurrency as usize
                    && s.axes.iter().all(|a| a.field == "limit"),
                "load requires direct streaming and a matching request shape"
            );
        }
        if let Some(pin) = &desc.inference {
            ensure!(
                profile.components.len() == 1 + usize::from(desc.tool.is_some()),
                "one bound engine required with matching tools"
            );
            if let Some(tool) = &desc.tool {
                let Body::Tool {
                    operations,
                    settings,
                } = catalog::body(graph, &profile.components[1])?
                else {
                    bail!("expected tool")
                };
                ensure!(
                    operations.len() == 1
                        && operations[0].name == "invoke"
                        && serde_json::to_value(settings)?
                            == json!({"destination":tool.destination}),
                    "incompatible tool configuration"
                );
                desc.supports(&operations[0])?;
            }
            let Body::Engine {
                operations,
                settings,
            } = catalog::body(graph, &profile.components[0])?
            else {
                bail!("expected engine");
            };
            ensure!(
                operations.len() == 1
                    && operations[0].name == "generate"
                    && serde_json::to_value(settings)?
                        == json!({"destination":pin.destination,"model":pin.model})
                    && w.tasks.len() == 1
                    && w.tasks[0].outputs.len() == 1,
                "incompatible inference configuration"
            );
            desc.supports(&operations[0])?;
        } else if let Some(component) = profile.components.first() {
            match catalog::body(graph, component)? {
                Body::Model { .. } => bail!("missing model provision for {component}"),
                Body::Engine { operations, .. } | Body::Tool { operations, .. } => {
                    for op in operations {
                        desc.supports(op)?;
                    }
                    bail!("no installed service binding for {component}");
                }
                _ => bail!("invalid component"),
            }
        }
        // Only this evidence policy is implemented by the current handoff.
        ensure!(
            w.preservation == "sealed",
            "unsupported attempt preservation policy"
        );
        let mut rows = matrix::expand(
            s,
            fields,
            defaults,
            &profile.settings,
            [limits, &profile.constraints],
        )?;
        let context = digest(&("configuration/1", desc, s, graph, digest(key)?))?;
        for row in &mut rows {
            row.configuration = digest(&(&context, &row.settings))?;
            if row.excluded.is_empty() {
                if let Some(pin) = &desc.inference {
                    let limit = row
                        .settings
                        .get("limit")
                        .context("missing generation limit")?;
                    ensure!(
                        limit["unit"] == "tokens"
                            && limit["value"]
                                .as_u64()
                                .is_some_and(|n| (1..=u64::from(pin.max_tokens)).contains(&n)),
                        "generation limit exceeds binding"
                    );
                    if let Some(load) = &profile.load {
                        ensure!(
                            limit["value"].as_u64().unwrap() < u64::from(load.context_tokens),
                            "output limit exceeds context"
                        );
                    }
                }
                desc.contract(&row.configuration, &self.reviews)?;
                for needed in [&w.requires, requires, &profile.requires] {
                    desc.require(needed, &row.configuration, &self.reviews)?;
                }
            }
        }
        Ok((rows, w))
    }
    fn fingerprint(&self, desc: &Description, key: &Value) -> Result<String> {
        digest(&("preview/1", desc, self, digest(key)?))
    }
    fn check_reviews(&self, desc: &Description) -> Result<()> {
        ensure!(self.reviews.len() <= 32, "too many reviews");
        for r in &self.reviews {
            r.check(desc)?;
            ensure!(self.includes(r), "review outside preview");
        }
        Ok(())
    }
    fn includes(&self, r: &Qualification) -> bool {
        self.combinations
            .iter()
            .any(|row| row.excluded.is_empty() && row.configuration == r.configuration)
    }
}

impl Selection {
    pub(crate) fn definitions(&self) -> &Graph {
        &self.resolution.definitions
    }

    pub(crate) fn criteria(&self) -> Result<&Values> {
        let graph = self.definitions();
        let mut source = catalog::body(graph, &self.resolution.request.source)?;
        if let Body::Benchmark { workload, .. } = source {
            source = catalog::body(graph, workload)?;
        }
        let Body::Workload(workload) = source else {
            bail!("missing workload")
        };
        Ok(&workload.criteria)
    }
    pub fn reviewed_isolation(&self) -> Result<bool> {
        let config = &self.selected()?.configuration;
        Ok(self
            .resolution
            .reviews
            .iter()
            .any(|q| &q.configuration == config && q.member_isolation()))
    }
    fn profile(&self) -> Result<&catalog::Configuration> {
        let Body::Profile(p) = catalog::body(
            &self.resolution.definitions,
            &self.resolution.request.profile,
        )?
        else {
            bail!("expected profile")
        };
        Ok(p)
    }
    pub fn load(&self) -> Result<Option<&catalog::Load>> {
        Ok(self.profile()?.load.as_deref())
    }
    pub fn configuration(&self, d: &Definition) -> Result<Value> {
        let load = self.load()?.context("no direct load profile")?;
        let graph = &self.resolution.definitions;
        let engine = &self.profile()?.components[0];
        let pin = d.pins.inference.as_ref().context("missing inference")?;
        let row = self.selected()?;
        Ok(
            json!({"schema":"operating-point/1","preview_sha":self.preview_sha,
            "configuration":row.configuration,"profile":self.resolution.request.profile,
            "load":load,"declared_model":catalog::body(graph,&load.model)?,
            "engine":engine,"declared_engine":catalog::body(graph,engine)?,
            "binding":pin,"controls_expire":self.contract(d)?.2,"request":{"prompt_sha":wire::hash(d.plan.tasks[0].input.as_str().context("expected text")?.as_bytes()),
                "max_tokens":row.settings["limit"]["value"],"stream":pin.stream},
            "combination":self.combination,"repetitions":row.repetitions.len()}),
        )
    }
    pub(crate) fn request(&self) -> Result<Value> {
        Ok(serde_json::to_value(&self.resolution.request)?)
    }

    pub fn verify(&self, d: &Definition) -> Result<()> {
        let p = &self.resolution;
        let desc = Description::for_resolution(&d.pins, &d.controller, p.executor_mediation)?;
        p.check_reviews(&desc)?;
        let (rows, w) = p.expand(&desc, &d.key)?;
        ensure!(
            rows == p.combinations && self.preview_sha == p.fingerprint(&desc, &d.key)?,
            "resolution drift"
        );
        let row = self.selected()?;
        if let Some(load) = self.load()? {
            let pin = d.pins.inference.as_ref().context("missing inference")?;
            let policy = d.pins.admission.as_ref();
            let physical = policy
                .and_then(|p| p.resources.get(&pin.destination))
                .unwrap_or(&pin.destination);
            ensure!(
                *physical == load.resource
                    && load.concurrency
                        <= policy
                            .and_then(|p| p.inference.as_ref())
                            .map_or(1, |p| p.positions)
                    && (d.pins.workload_sha.is_none() || load.concurrency == 1),
                "load exceeds resource binding"
            );
        }
        ensure!(
            w.plan(
                catalog::method(&p.definitions, &w.method)?.0,
                row.settings.clone()
            )? == d.plan,
            "selected workload mismatch"
        );
        Ok(())
    }
    pub fn contract(&self, d: &Definition) -> Result<(String, String, Option<i64>)> {
        let desc = Description::for_resolution(
            &d.pins,
            &d.controller,
            self.resolution.executor_mediation,
        )?;
        let scope = &self.selected()?.configuration;
        let reviews: Vec<_> = self
            .resolution
            .reviews
            .iter()
            .filter(|r| r.configuration == *scope)
            .collect();
        let expires = reviews.iter().filter_map(|r| r.expires).min();
        let sha = digest(&("enforcement/1", desc, scope, reviews))?;
        Ok((scope.clone(), sha, expires))
    }
    fn selected(&self) -> Result<&Row> {
        self.resolution
            .combinations
            .iter()
            .find(|r| r.combination == self.combination && r.repetitions.contains(&self.repetition))
            .context("excluded or unknown combination or repetition")
    }
    pub fn current(&self, install: &Installation, d: &Definition) -> Result<()> {
        let desc = Description::for_resolution(
            &install.pins,
            &d.controller,
            self.resolution.executor_mediation,
        )?;
        let now: Vec<_> = install
            .reviews(&desc)?
            .into_iter()
            .filter(|r| self.resolution.includes(r))
            .collect();
        ensure!(now == self.resolution.reviews, "qualification changed");
        let at = crate::governance::now()?;
        ensure!(
            self.contract(d)?.2.is_none_or(|end| at < end),
            "capability_unverified expired qualification"
        );
        Ok(())
    }
    pub fn summary(&self) -> Value {
        json!({"preview_sha":self.preview_sha,"combination":self.combination,"repetition":self.repetition,
            "source":self.resolution.request.source,"profile":self.resolution.request.profile})
    }
}

pub struct Prepared {
    pub fingerprint: String,
    pub preview: Value,
    pub definition: Definition,
}

fn validate(install: &Installation, p: &Plan) -> Result<()> {
    p.validate()?;
    if let Some(rt) = &install.session {
        crate::harness::Workspace::open(p)?.check_seed(rt)?;
    }
    crate::preservation::admit(&install.pins, p)?;
    let request = Request::new(Role::Validator, &p.method, "preview", "validate", p)?;
    ensure!(
        install.invoke(&request)? == Output::Valid,
        "method rejected definition"
    );
    Ok(())
}
pub fn prepare(
    inputs: Inputs,
    home: Option<&Path>,
    actor: Option<&str>,
    install: &Installation,
    select: Option<(Option<usize>, Option<usize>)>,
    session: &mut crate::storage::Session,
) -> Result<Prepared> {
    let bytes = evidence::bytes(&inputs.file)?;
    let input: Value = wire::decode(&bytes)?;
    let key = if let Some(f) = inputs.key {
        wire::decode(&evidence::bytes(&f)?)?
    } else {
        Value::Null
    };
    ensure!(
        serde_json::to_vec(&key)?.len() <= 128 * 1024,
        "key too large"
    );
    let catalog = if input["schema"] == "resolve/1" || actor.is_some() {
        Some(session.open(actor, || {
            Store::view_store(home.context("supply --home for registry")?, actor)
        })?)
    } else {
        None
    };
    if actor.is_some() && input["schema"] != "resolve/1" {
        catalog
            .as_deref()
            .context("missing home")?
            .permit("catalog_read", "*")?;
    }
    let submitted = actor
        .filter(|a| *a != "local")
        .map(|_| crate::governance::material_pins(&input))
        .transpose()?;
    let prepared = prepare_input(input, key, home, catalog.as_deref(), install, select)?;
    if let Some(mut members) = submitted {
        members.extend(crate::governance::material_pins(&serde_json::to_value(
            &prepared.definition,
        )?)?);
        members.extend(crate::governance::material_pins(&prepared.preview)?);
        catalog
            .context("missing home")?
            .disclose("plan", "*", &prepared.fingerprint, &members)?;
    }
    Ok(prepared)
}

pub fn prepare_input(
    input: Value,
    key: Value,
    home: Option<&Path>,
    store: Option<&Store>,
    install: &Installation,
    select: Option<(Option<usize>, Option<usize>)>,
) -> Result<Prepared> {
    ensure!(
        serde_json::to_vec(&key)?.len() <= 128 * 1024,
        "key too large"
    );
    wire::commands::canonical(&input)?;
    wire::commands::canonical(&key)?;
    crate::governance::validate_definition(&input)?;
    let controller = crate::build()?;
    let pins = install.pins.clone();
    if let Some(p) = &pins.evaluation {
        p.current()?;
        ensure!(p.corrects.is_none(), "unexpected evaluation correction");
    }
    let desc = Description::for_installation(&pins, &controller)?;
    if input["schema"] == "workload/2" {
        ensure!(
            pins.inference.is_none(),
            "inference requires a registered engine"
        );
        ensure!(
            select.is_none_or(|s| s == (None, None)),
            "direct workload has no matrix"
        );
        let plan: Plan = serde_json::from_value(input)?;
        let d = Definition {
            plan,
            key,
            pins,
            controller,
            selection: None,
        };
        d.validate()?;
        install.preflight()?;
        validate(install, &d.plan)?;
        let fingerprint = digest(&d)?;
        let preview = json!({"schema":"preview/1","evaluation_scope":crate::evaluation::scope(&d.plan,&d.key)?,"preservation":d.pins.preservation.clone().unwrap_or_default(),"method":d.plan.method,"tasks":d.plan.tasks.len(),"fingerprint":fingerprint,
            "deployment":"unqualified","qualification":"unverified","description":desc});
        return Ok(Prepared {
            definition: d,
            fingerprint,
            preview,
        });
    }
    ensure!(
        input["schema"] == "resolve/1" && serde_json::to_vec(&input)?.len() <= 128 * 1024,
        "unsupported or oversized resolution request"
    );
    let request: Spec = serde_json::from_value(input)?;
    let definitions = match store {
        Some(s) => s.resolve(&request.roots())?,
        None => Store::catalog(home.context("supply --home for registry")?)?
            .resolve(&request.roots())?,
    };
    // Legacy registered definitions must obey the same numeric domain.
    wire::commands::canonical(&serde_json::to_value(&definitions)?)?;
    let mut resolution = Resolution {
        request,
        definitions,
        combinations: vec![],
        reviews: install.reviews(&desc)?,
        executor_mediation: desc.declares_mediation(),
    };
    let at = crate::governance::now()?;
    ensure!(
        resolution
            .reviews
            .iter()
            .all(|r| r.expires.is_none_or(|end| at < end)),
        "capability_unverified expired qualification"
    );
    let (rows, w) = resolution.expand(&desc, &key)?;
    install.preflight()?;
    let op = catalog::method(&resolution.definitions, &w.method)?.0;
    let active: Vec<_> = rows.iter().filter(|r| r.excluded.is_empty()).collect();
    for row in &active {
        validate(install, &w.plan(op, row.settings.clone())?)
            .with_context(|| format!("combination {} failed validation", row.combination))?;
    }
    let first = active[0];
    let (combination, repetition) = match select {
        None => (first.combination, 1),
        Some((combination, repetition)) => {
            ensure!(
                active.len() == 1 || combination.is_some(),
                "select --combination"
            );
            ensure!(
                first.repetitions.len() == 1 || repetition.is_some(),
                "select --repetition"
            );
            (
                combination.unwrap_or(first.combination),
                repetition.unwrap_or(1),
            )
        }
    };
    let row = active
        .iter()
        .find(|r| r.combination == combination && r.repetitions.contains(&repetition))
        .context("excluded or unknown combination or repetition")?;
    let plan = w.plan(op, row.settings.clone())?;
    resolution.combinations = rows;
    resolution.reviews = std::mem::take(&mut resolution.reviews)
        .into_iter()
        .filter(|r| resolution.includes(r))
        .collect();
    resolution.check_reviews(&desc)?;
    let fingerprint = resolution.fingerprint(&desc, &key)?;
    let revisions = resolution
        .definitions
        .iter()
        .map(|(k, e)| Ok((k, digest(e)?)))
        .collect::<Result<std::collections::BTreeMap<_, _>>>()?;
    let preview = json!({"schema":"preview/1","evaluation_scope":crate::evaluation::scope(&plan,&key)?,"preservation":pins.preservation.clone().unwrap_or_default(),"fingerprint":fingerprint,"deployment":"unqualified",
        "description":desc,"method":plan.method,"tasks":plan.tasks.len(),"revisions":revisions,
        "request":resolution.request,"combinations":resolution.combinations,"reviews":resolution.reviews,
        "qualification":if resolution.reviews.is_empty(){"unverified"}else{"scoped_evidence_only"}});
    let selection = Selection {
        resolution,
        combination,
        repetition,
        preview_sha: fingerprint.clone(),
    };
    let definition = Definition {
        plan,
        key,
        pins,
        controller,
        selection: Some(selection),
    };
    definition.validate()?;
    if definition.pins.evaluation.is_some() {
        for (c, n) in definition.coordinates() {
            definition.clone().at(c, n)?;
        }
    }
    ensure!(
        serde_json::to_vec(&definition)?.len() <= 2 * 1024 * 1024,
        "plan too large"
    );
    Ok(Prepared {
        fingerprint,
        preview,
        definition,
    })
}

impl Definition {
    pub fn coordinates(&self) -> Vec<(usize, usize)> {
        match &self.selection {
            None => vec![(1, 1)],
            Some(s) => s
                .resolution
                .combinations
                .iter()
                .flat_map(|r| r.repetitions.iter().map(move |n| (r.combination, *n)))
                .collect(),
        }
    }
    pub fn at(mut self, combination: usize, repetition: usize) -> Result<Self> {
        if let Some(s) = &mut self.selection {
            s.combination = combination;
            s.repetition = repetition;
            self.plan.config = serde_json::to_value(&s.selected()?.settings)?;
        } else {
            ensure!((combination, repetition) == (1, 1), "unknown coordinate");
        }
        self.validate()?;
        Ok(self)
    }
}

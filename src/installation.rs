//! Code selection belongs to the operator. Plans, reports and portable records
//! contain no paths to executable code.
use crate::{
    evidence,
    provision::{Description, Link, Qualification},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use wire::{Output, ROLES, Request, Role, digest, hash, id};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    schema: String,
    contract: String,
    mechanism: Mechanism,
    method: String,
    checker_key: bool,
    roles: BTreeMap<Role, Module>,
    #[serde(default)]
    reviews: Vec<Link>,
    admission: Option<crate::admission::Policy>,
    inference: Option<Adapter>,
    tool: Option<ToolAdapter>,
    workload: Option<Workload>,
    session: Option<crate::harness::Runtime>,
    observer: Option<Observer>,
    instance: Option<Instance>,
    evaluation: Option<crate::evaluation::Link>,
    preservation: Option<crate::preservation::Policy>,
}

/// A trusted operator-installed command. Only a digest of the private
/// launch specification and its dependencies belongs in portable pins.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Adapter {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub run_transport: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub persistent: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    stream: bool,
    pub program: PathBuf,
    pub args: Vec<String>,
    dependencies: Vec<PathBuf>,
    destination: String,
    model: String,
    requests: u32,
    max_tokens: u32,
    timeout_ms: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Inference {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stream: bool,
    pub adapter_sha: String,
    pub destination: String,
    pub model: String,
    pub requests: u32,
    pub max_tokens: u32,
    pub timeout_ms: u32,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolAdapter {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub run_transport: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub persistent: bool,
    pub program: PathBuf,
    pub args: Vec<String>,
    dependencies: Vec<PathBuf>,
    destination: String,
    calls: u32,
    timeout_ms: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Tool {
    pub adapter_sha: String,
    pub destination: String,
    pub calls: u32,
    pub timeout_ms: u32,
}
fn dependencies(program: &Path, args: &[String], files: &[PathBuf]) -> Result<Vec<String>> {
    let mut hashes = vec![];
    ensure!(files.len() <= 16 && args.len() <= 64, "invalid adapter");
    for path in std::iter::once(program).chain(files.iter().map(PathBuf::as_path)) {
        ensure!(
            path.is_absolute() && path.is_file(),
            "expected absolute adapter file"
        );
        let mut file = std::fs::File::open(path)?;
        use sha2::{Digest, Sha256};
        let mut sha = Sha256::new();
        std::io::copy(&mut file, &mut sha)?;
        hashes.push(format!("{:x}", sha.finalize()));
    }
    Ok(hashes)
}
/// Operator-provided private pipe to an isolated assignment. The launcher,
/// bridge and harness bytes are all bound before any role data is sent.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_sha: Option<String>,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub harness: PathBuf,
    pub bridge: PathBuf,
    dependencies: Vec<PathBuf>,
}
/// A private, one-use selection. The trusted adapter resolves this
/// identity and verifies the actual deployment before reporting ready.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Instance {
    run: String,
    instance_sha: String,
    position: Option<u32>,
}

/// A separately pinned, status-only channel survives retirement of the
/// workload launcher. It cannot be selected after a dispatch is lost.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Observer {
    program: PathBuf,
    args: Vec<String>,
    dependencies: Vec<PathBuf>,
}
impl Observer {
    fn pin(&self) -> Result<String> {
        digest(&(
            "observer/1",
            self,
            dependencies(&self.program, &self.args, &self.dependencies)?,
        ))
    }
}

impl Workload {
    pub fn pin(&self) -> Result<String> {
        let files = dependencies(&self.program, &self.args, &self.dependencies)?;
        ensure!(
            self.harness.is_absolute() && self.bridge.is_absolute(),
            "invalid workload path"
        );
        digest(&(
            "workload/1",
            self,
            files,
            self.runtime()?,
            hash(&evidence::bytes(&self.bridge)?),
        ))
    }
    pub fn runtime(&self) -> Result<String> {
        Ok(hash(&evidence::bytes(&self.harness)?))
    }
}
impl ToolAdapter {
    pub fn pin(&self) -> Result<Tool> {
        let hashes = dependencies(&self.program, &self.args, &self.dependencies)?;
        Ok(Tool {
            adapter_sha: digest(&("tool.adapter/1", self, hashes))?,
            destination: self.destination.clone(),
            calls: self.calls,
            timeout_ms: self.timeout_ms,
        })
    }
}
impl Adapter {
    pub fn pin(&self) -> Result<Inference> {
        let hashes = dependencies(&self.program, &self.args, &self.dependencies)?;
        Ok(Inference {
            stream: self.stream,
            adapter_sha: digest(&("chat.adapter/1", self, hashes))?,
            destination: self.destination.clone(),
            model: self.model.clone(),
            requests: self.requests,
            max_tokens: self.max_tokens,
            timeout_ms: self.timeout_ms,
        })
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Module {
    file: PathBuf,
    sha256: String,
}

/// The installation selects the runner. Nothing in a logical method
/// request can opt into a more privileged mechanism.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Mechanism {
    #[serde(rename = "restricted-wasm/1")]
    RestrictedWasm,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Pins {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evaluation: Option<crate::evaluation::Policy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preservation: Option<crate::preservation::Policy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission: Option<crate::admission::Policy>,
    pub contract: String,
    pub mechanism: Mechanism,
    pub method: String,
    pub roles: BTreeMap<Role, String>,
    pub checker_key: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inference: Option<Inference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<Tool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workload_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observer_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_sha: Option<String>,
}
impl Pins {
    pub fn validate(&self) -> Result<()> {
        if let Some(policy) = &self.admission {
            policy.validate(self)?;
        }
        if let Some(hash) = &self.observer_sha {
            ensure!(crate::catalog::sha(hash), "invalid observer pin");
        }
        if let Some(hash) = &self.session_sha {
            ensure!(
                crate::catalog::sha(hash)
                    && self.environment_sha.is_some()
                    && self.method != "session",
                "session requires a disposable environment"
            );
        }
        if let Some(hash) = &self.environment_sha {
            ensure!(
                crate::catalog::sha(hash)
                    && self.workload_sha.is_some()
                    && self.observer_sha.is_some(),
                "invalid environment definition"
            );
        }
        if let Some(hash) = &self.workload_sha {
            ensure!(
                self.tool.is_some() && crate::catalog::sha(hash),
                "invalid workload pin"
            );
        }
        if let Some(t) = &self.tool {
            ensure!(
                self.inference.is_some()
                    && self.method != "invoke"
                    && id(&t.destination)
                    && crate::catalog::sha(&t.adapter_sha)
                    && (1..=30000).contains(&t.timeout_ms),
                "invalid tool binding"
            );
        }
        if let Some(i) = &self.inference {
            ensure!(
                id(&i.destination)
                    && (!i.stream || self.tool.is_none())
                    && id(&i.model)
                    && crate::catalog::sha(&i.adapter_sha)
                    && (1..=32768).contains(&i.max_tokens)
                    && (1..=30000).contains(&i.timeout_ms)
                    && self.method != "generate",
                "invalid inference binding"
            );
        }
        ensure!(
            self.contract == "method/1"
                && id(&self.method)
                && self.roles.len() == ROLES.len()
                && self.roles.values().all(|sha| sha.len() == 64
                    && sha
                        .bytes()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())),
            "invalid role pins"
        );
        if let Some(policy) = &self.evaluation {
            policy.validate(self)?;
        }
        Ok(())
    }
}

pub struct Installation {
    pub pins: Pins,
    pub adapter: Option<Adapter>,
    pub tool: Option<ToolAdapter>,
    pub workload: Option<Workload>,
    pub session: Option<crate::harness::Runtime>,
    instance: Option<Instance>,
    modules: BTreeMap<Role, PathBuf>,
    reviews: Vec<Link>,
    root: PathBuf,
}
impl Installation {
    pub fn guest_position(&self) -> Option<u32> {
        self.instance.as_ref()?.position
    }
    pub fn instance(&self, db: &rusqlite::Connection, run: &str) -> Result<Option<String>> {
        if self.pins.environment_sha.is_none() {
            return Ok(None);
        }
        let instance = self
            .instance
            .as_ref()
            .context("environment_instance_required")?;
        ensure!(
            instance.run == run && crate::catalog::sha(&instance.instance_sha),
            "environment_instance_mismatch"
        );
        let pool = self.pins.admission.as_ref().and_then(|p| p.guest.as_ref());
        ensure!(
            match (pool, instance.position) {
                (Some(g), Some(n)) => (1..=g.positions).contains(&n),
                (None, None) => true,
                _ => false,
            },
            "environment_instance_mismatch"
        );
        ensure!(
            !db.query_row(
                "SELECT EXISTS(SELECT 1 FROM admissions WHERE instance_sha=?)",
                [&instance.instance_sha],
                |row| row.get::<_, bool>(0)
            )?,
            "environment_instance_used"
        );
        Ok(Some(instance.instance_sha.clone()))
    }

    // A late structured result still requires the original session pin.
    // The retired environment and its launcher need not remain installed.
    pub fn native_status(path: &Path, original: &Pins) -> Result<bool> {
        let Some(pin) = &original.session_sha else {
            return Ok(false);
        };
        let profile: Profile = wire::decode(&evidence::bytes(path)?)?;
        let runtime = profile.session.context("missing original session")?;
        ensure!(&runtime.pin()? == pin, "installation_changed");
        Ok(runtime.native())
    }

    pub fn status_channel(
        path: &Path,
        original: &Pins,
        tool: bool,
    ) -> Result<supervision::adapter::Session> {
        use supervision::adapter::Session;
        if let Some(pin) = &original.observer_sha {
            let profile: Profile = wire::decode(&evidence::bytes(path)?)?;
            let obs = profile.observer.context("missing original observer")?;
            ensure!(
                profile.schema == "installation/2" && &obs.pin()? == pin,
                "installation_changed"
            );
            return Session::start(&obs.program, &obs.args);
        }
        let install = Self::load(path)?;
        ensure!(&install.pins == original, "installation_changed");
        if tool {
            let a = install.tool.context("missing tool adapter")?;
            Session::start(&a.program, &a.args)
        } else {
            let a = install.adapter.context("missing adapter")?;
            Session::start(&a.program, &a.args)
        }
    }

    pub fn load(path: &Path) -> Result<Self> {
        let profile: Profile = wire::decode(&evidence::bytes(path)?)?;
        ensure!(
            profile.schema == "installation/2",
            "unsupported installation"
        );
        let root = path.parent().context("no installation root")?;
        let mut modules = BTreeMap::new();
        let mut roles = BTreeMap::new();
        for (role, entry) in profile.roles {
            modules.insert(role, root.join(entry.file));
            roles.insert(role, entry.sha256);
        }
        let pins = Pins {
            evaluation: profile
                .evaluation
                .map(|link| link.resolve(root))
                .transpose()?,
            preservation: profile.preservation,
            admission: profile.admission,
            inference: profile.inference.as_ref().map(Adapter::pin).transpose()?,
            observer_sha: profile.observer.as_ref().map(Observer::pin).transpose()?,
            environment_sha: profile
                .workload
                .as_ref()
                .and_then(|w| w.environment_sha.clone()),
            session_sha: profile
                .session
                .as_ref()
                .map(crate::harness::Runtime::pin)
                .transpose()?,
            workload_sha: profile.workload.as_ref().map(Workload::pin).transpose()?,
            tool: profile.tool.as_ref().map(ToolAdapter::pin).transpose()?,
            contract: profile.contract,
            mechanism: profile.mechanism,
            method: profile.method,
            roles,
            checker_key: profile.checker_key,
        };
        pins.validate()?;
        if profile.tool.as_ref().is_some_and(|t| t.run_transport)
            || profile.inference.as_ref().is_some_and(|a| a.run_transport)
        {
            ensure!(
                cfg!(windows) && pins.session_sha.is_some() && pins.environment_sha.is_some(),
                "run transport requires a Windows-supervised disposable session"
            );
        }
        if pins.session_sha.is_some() {
            ensure!(
                !profile.session.as_ref().is_some_and(|rt| rt.native())
                    || pins.inference.as_ref().is_some_and(|chat| !chat.stream),
                "native chat requires a synchronous adapter"
            );
            ensure!(
                profile.tool.as_ref().is_some_and(|t| !t.persistent)
                    && profile.inference.as_ref().is_some_and(|a| !a.persistent),
                "session requires fresh adapters"
            );
        }
        ensure!(
            profile.instance.is_none() || pins.environment_sha.is_some(),
            "environment_instance_mismatch"
        );
        ensure!(profile.reviews.len() <= 32, "too many qualification links");
        Ok(Self {
            pins,
            adapter: profile.inference,
            tool: profile.tool,
            workload: profile.workload,
            session: profile.session,
            instance: profile.instance,
            modules,
            reviews: profile.reviews,
            root: root.to_owned(),
        })
    }
    pub fn reviews(&self, desc: &Description) -> Result<Vec<Qualification>> {
        self.reviews
            .iter()
            .map(|link| link.resolve(&self.root, desc))
            .collect()
    }

    pub fn code(&self, role: Role) -> Result<Vec<u8>> {
        let code = evidence::bytes(&self.modules[&role])?;
        ensure!(
            hash(&code) == self.pins.roles[&role],
            "installed module changed"
        );
        Ok(code)
    }
    pub fn preflight(&self) -> Result<()> {
        let mut reviewed = std::collections::BTreeSet::new();
        for role in ROLES {
            let code = self.code(role)?;
            if reviewed.insert(&self.pins.roles[&role]) {
                match self.pins.mechanism {
                    Mechanism::RestrictedWasm => supervision::inspect(&code, &self.pins.method)?,
                }
            }
        }
        Ok(())
    }
    pub fn invoke_bound(
        &self,
        r: &Request,
        exchange: &wire::authority::Exchange,
    ) -> Result<Output> {
        ensure!(
            r.binding.method == self.pins.method && r.binding.request_sha == digest(&r.body)?,
            "invocation mismatch"
        );
        supervision::launch_bound(&self.code(r.binding.role)?, r, exchange)
    }
    pub fn invoke(&self, r: &Request) -> Result<Output> {
        ensure!(
            r.binding.method == self.pins.method && r.binding.request_sha == digest(&r.body)?,
            "invocation mismatch"
        );
        let code = self.code(r.binding.role)?;
        match self.pins.mechanism {
            Mechanism::RestrictedWasm => supervision::launch(&code, r),
        }
    }
}

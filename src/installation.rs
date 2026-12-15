//! Code selection belongs to the operator. Plans, reports and portable records
//! contain no paths to executable code.
use crate::evidence;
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
    method: String,
    checker_key: bool,
    roles: BTreeMap<Role, Module>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Module {
    file: PathBuf,
    sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Pins {
    pub method: String,
    pub roles: BTreeMap<Role, String>,
    pub checker_key: bool,
}
impl Pins {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            id(&self.method)
                && self.roles.len() == ROLES.len()
                && self.roles.values().all(|sha| sha.len() == 64
                    && sha
                        .bytes()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())),
            "invalid role pins"
        );
        Ok(())
    }
}

pub struct Installation {
    pub pins: Pins,
    modules: BTreeMap<Role, PathBuf>,
}
impl Installation {
    pub fn load(path: &Path) -> Result<Self> {
        let profile: Profile = serde_json::from_slice(&evidence::bytes(path)?)?;
        ensure!(
            profile.schema == "installation/1",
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
            method: profile.method,
            roles,
            checker_key: profile.checker_key,
        };
        pins.validate()?;
        Ok(Self { pins, modules })
    }

    fn code(&self, role: Role) -> Result<Vec<u8>> {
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
                supervision::inspect(&code, &self.pins.method)?;
            }
        }
        Ok(())
    }
    pub fn invoke(&self, r: &Request) -> Result<Output> {
        ensure!(
            r.binding.method == self.pins.method && r.binding.request_sha == digest(&r.body)?,
            "invocation mismatch"
        );
        let code = self.code(r.binding.role)?;
        supervision::launch(&code, r)
    }
}

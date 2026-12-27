//! Data-only transfer. The caller pins an independent release receipt.
//! Never give the receiver a profile, a command or a path from a record.
use crate::{
    evidence,
    experiment::{self, measurement},
    governance, id, preservation,
    record::{Record, Stage},
    storage::Store,
    valid_id,
};
use anyhow::{Context, Result, ensure};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};
use wire::{
    commands::{ExperimentId, canonical},
    digest, hash,
};

#[derive(clap::Subcommand, Serialize, Deserialize)]
pub enum Action {
    /// Select a sealed run. Measurements are experiment-wide protected inputs.
    Export {
        run: String,
        dir: PathBuf,
        #[arg(long)]
        recipient: String,
        #[arg(long, conflicts_with = "summary")]
        include_protected: bool,
        #[arg(long)]
        summary: bool,
        #[arg(long)]
        measurement: Vec<String>,
    },
    /// Check an independently received release digest without any installation.
    Inspect {
        dir: PathBuf,
        #[arg(long)]
        expect: String,
        #[arg(long)]
        sender: String,
        #[arg(long)]
        recipient: String,
    },
    /// Admit a package to a fresh non-executable namespace of this installation.
    Import {
        dir: PathBuf,
        #[arg(long)]
        expect: String,
        #[arg(long)]
        sender: String,
        #[arg(long)]
        origin: PathBuf,
        #[arg(long)]
        release: String,
        /// Finish this previously receipted import without a new admission.
        #[arg(long)]
        resume: Option<String>,
    },
    /// Recheck an admitted namespace against its local receipt.
    Show {
        namespace: String,
        #[arg(long)]
        receipt: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: String,
    encoding: String,
    checkpoint: Value,
    recipient: String,
    scope: String,
    selection: String,
    revision: String,
    dependencies: Value,
    omissions: Vec<String>,
    coverage: String,
    transformation: Option<Value>,
    files: BTreeMap<String, FileRef>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileRef {
    format: String,
    sha256: String,
    length: usize,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cut {
    id: String,
    inputs: String,
    artifact: String,
    definition: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Summary {
    schema: String,
    run: String,
    id: String,
    stage: Stage,
}

#[derive(Default)]
struct Package(BTreeMap<String, Vec<u8>>);
impl Package {
    fn visit_material(&self, mut visit: impl FnMut(BTreeSet<String>)) -> Result<()> {
        let run = &self.0["records/run.jsonl"];
        let doc: Value = wire::decode(run)?;
        if doc["schema"] == "record/3" {
            visit(governance::record_pins(&wire::decode(run)?)?);
        } else {
            visit(governance::material_pins(&doc)?);
        }
        // Selected measurement cuts can carry additional inputs, outputs,
        // evaluation reports and batches of JSON observations.
        for (name, data) in &self.0 {
            if name == "records/run.jsonl" {
                continue;
            }
            visit(governance::output_pins(data)?);
        }
        Ok(())
    }

    fn object(&mut self, bytes: Vec<u8>) -> String {
        let sha = hash(&bytes);
        self.0.entry(format!("objects/{sha}")).or_insert(bytes);
        sha
    }
    fn get(&self, sha: &str) -> Result<&[u8]> {
        ensure!(crate::catalog::sha(sha), "invalid reference");
        Ok(self
            .0
            .get(&format!("objects/{sha}"))
            .context("missing reference")?)
    }
    fn add_cut(&mut self, s: &Store, e: &ExperimentId, id: &str) -> Result<Cut> {
        ensure!(valid_id(id), "invalid measurement");
        let result = measurement::read(s, e, id, false, None)?;
        let (inputs,artifact,definition):(String,String,Vec<u8>)=s.db.query_row(
            "SELECT m.inputs,m.artifact,d.definition FROM measurements m JOIN metrics d USING(experiment,name,revision)
             WHERE m.id=? AND m.experiment=?",params![id,e.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        let definition = self.object(definition);
        let bytes = preservation::measurement_file(&s.root, &artifact, None)?;
        let v: Value = wire::decode(&bytes)?;
        self.object(bytes);
        if let Some(sha) = v["data_sha"].as_str() {
            self.object(preservation::measurement_file(&s.root, sha, None)?);
        }
        let data = &result["input"]["data"];
        if let Some(sources) = data["sources"].as_array() {
            for src in sources {
                for item in src["records"].as_array().context("missing observations")? {
                    let sha = item["artifact"].as_str().context("missing batch")?;
                    if !self.0.contains_key(&format!("objects/{sha}")) {
                        self.object(preservation::measurement_file(&s.root, sha, None)?);
                    }
                }
            }
        }
        if let Some(reports) = data["reports"].as_object() {
            for key in reports.keys() {
                self.object(serde_json::to_vec(&experiment::assessment::read(
                    s, e, key,
                )?)?);
            }
        }
        Ok(Cut {
            id: id.into(),
            inputs,
            artifact,
            definition,
        })
    }
    fn write(&self, path: &Path, manifest: &[u8]) -> Result<()> {
        preservation::parents(path)?;
        ensure!(!path.try_exists()?, "destination exists");
        preservation::directory(path, true)?;
        for name in ["records", "objects"] {
            preservation::directory(&path.join(name), true)?;
        }
        for (name, data) in &self.0 {
            evidence::protected(&path.join(name), data)?;
        }
        evidence::protected(&path.join("export.json"), manifest)
    }
    fn check_cut(&self, cut: &Cut, scope: &str, used: &mut BTreeSet<String>) -> Result<bool> {
        ensure!(valid_id(&cut.id), "invalid measurement");
        let mut object = |sha: &str| {
            used.insert(sha.to_string());
            self.get(sha)
        };
        let metric = measurement::portable_metric(object(&cut.definition)?)?;
        let raw = object(&cut.artifact)?;
        let meta: Value = wire::decode(raw)?;
        if !matches!(
            meta["schema"].as_str(),
            Some("measurement/1" | "measurement/2")
        ) {
            return Ok(false);
        }
        let result = measurement::expand(raw, |k| Ok(object(k)?.to_vec()))?;
        let input = &result["input"];
        ensure!(
            input["experiment"] == scope
                && digest(input)? == cut.inputs
                && input["definition_sha"] == cut.definition
                && metric["name"] == input["name"]
                && metric["revision"] == input["revision"],
            "measurement selection mismatch"
        );
        let data = &input["data"];
        if let Some(reports) = data["reports"].as_object() {
            for report in reports.values() {
                let _: Value = wire::decode(object(
                    report["report_sha"].as_str().context("report pin")?,
                )?)?;
            }
        }
        if !data["reports"].is_object() || metric["reduction"] == "inference" {
            for source in data["sources"].as_array().context("missing sources")? {
                for r in source["records"].as_array().context("missing records")? {
                    let raw = object(r["artifact"].as_str().context("batch pin")?)?;
                    let offset = usize::try_from(r["offset"].as_u64().context("offset")?)?;
                    let len = usize::try_from(r["length"].as_u64().context("length")?)?;
                    let record = raw
                        .get(offset..offset.checked_add(len).context("length")?)
                        .context("observation range")?;
                    measurement::portable_event(record, r, &source["registration"])?;
                }
            }
        }
        Ok(true)
    }
}
fn exact(dir: &Path, names: &BTreeSet<String>) -> Result<()> {
    preservation::directory(dir, false)?;
    let seen = fs::read_dir(dir)?
        .map(|f| {
            f?.file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("invalid name"))
        })
        .collect::<Result<BTreeSet<String>>>()?;
    ensure!(seen == *names, "transfer inventory mismatch");
    Ok(())
}
fn read(path: &Path, protected: bool) -> Result<Vec<u8>> {
    let (mut f, n) = evidence::open_file(path, wire::LIMIT, protected)?;
    preservation::single(&f)?;
    let mut raw = vec![0; n as usize];
    use std::io::Read;
    f.read_exact(&mut raw)?;
    ensure!(f.read(&mut [0])? == 0, "file grew");
    Ok(raw)
}
fn check(
    dir: &Path,
    expected: &str,
    sender: &str,
    recipient: &str,
    protected: bool,
) -> Result<(Value, Package, Vec<u8>)> {
    preservation::parents(dir)?;
    exact(
        dir,
        &BTreeSet::from(["export.json".into(), "records".into(), "objects".into()]),
    )?;
    let raw = read(&dir.join("export.json"), protected)?;
    ensure!(hash(&raw) == expected, "release digest mismatch");
    let m: Manifest = wire::decode(&raw)?;
    ensure!(
        canonical(&serde_json::to_value(&m)?)? == raw
            && m.schema == "export/1"
            && m.encoding == "canonical-json/1"
            && valid_id(sender)
            && valid_id(recipient)
            && m.checkpoint["installation"] == sender
            && m.checkpoint["schema"] == "checkpoint/1"
            && m.recipient == recipient
            && valid_id(&m.selection)
            && valid_id(&m.scope)
            && crate::catalog::sha(&m.revision),
        "origin or recipient mismatch"
    );
    let mut names = BTreeSet::new();
    let mut records = BTreeSet::new();
    let mut size = 0usize;
    for (name, pin) in &m.files {
        ensure!(
            pin.length <= wire::LIMIT as usize && crate::catalog::sha(&pin.sha256),
            "invalid file pin"
        );
        size = size.checked_add(pin.length).context("package size")?;
        if name == &format!("objects/{}", pin.sha256) {
            names.insert(pin.sha256.clone());
        } else {
            ensure!(
                matches!(
                    name.as_str(),
                    "records/run.jsonl" | "records/measurements.jsonl"
                ),
                "invalid transfer path"
            );
            records.insert(name[8..].to_owned());
        }
    }
    ensure!(size <= 64 * 1024 * 1024, "package limit");
    exact(&dir.join("objects"), &names)?;
    exact(&dir.join("records"), &records)?;
    let mut pkg = Package::default();
    for (name, pin) in &m.files {
        let data = read(&dir.join(name), protected)?;
        ensure!(
            data.len() == pin.length && hash(&data) == pin.sha256,
            "file mismatch"
        );
        pkg.0.insert(name.clone(), data);
    }
    let path = "records/run.jsonl";
    let line = pkg
        .0
        .get(path)
        .context("missing run")?
        .strip_suffix(b"\n")
        .context("missing terminator")?;
    ensure!(
        !line.contains(&b'\n') && hash(line) == m.revision,
        "wrong selection"
    );
    let doc: Value = wire::decode(line)?;
    let schema = &m.files[path].format;
    ensure!(
        doc["schema"] == *schema && doc["run"] == m.selection,
        "record binding"
    );
    let mut used = BTreeSet::new();
    let mut supported = names
        .iter()
        .all(|sha| m.files[&format!("objects/{sha}")].format == "octets/1");
    match schema.as_str() {
        "record/3" => {
            let r: Record = wire::decode(line)?;
            ensure!(
                digest(&r)? == m.revision
                    && !r.verify()?.running()
                    && r.review.is_none()
                    && m.transformation.is_none(),
                "invalid revision"
            );
            for (sha, data) in preservation::objects(&r)? {
                ensure!(pkg.get(&sha)? == data, "artifact mismatch");
                used.insert(sha);
            }
        }
        "summary/1" => {
            let r: Summary = wire::decode(line)?;
            let t = m
                .transformation
                .as_ref()
                .context("missing transformation")?;
            ensure!(
                r.schema == "summary/1"
                    && r.run == m.selection
                    && valid_id(&r.id)
                    && !r.stage.running()
                    && r.id != r.run
                    && t["id"] == r.id
                    && t["method"] == "stage-only/1"
                    && t["from"].as_str().is_some_and(crate::catalog::sha)
                    && t["from"] != m.revision
                    && names.is_empty()
                    && records.len() == 1
                    && m.coverage == "stage_only",
                "invalid summary"
            );
        }
        _ => supported = false,
    }
    let mut cuts = BTreeSet::new();
    let key = "records/measurements.jsonl";
    if let Some(data) = pkg.0.get(key) {
        ensure!(data.ends_with(b"\n"), "missing terminator");
        for line in data[..data.len() - 1].split(|b| *b == b'\n') {
            let _: Value = wire::decode(line)?;
            if m.files[key].format != "cut/1" {
                supported = false;
                continue;
            }
            let cut: Cut = wire::decode(line)?;
            ensure!(cuts.insert(cut.id.clone()), "duplicate measurement");
            supported &= pkg.check_cut(&cut, &m.scope, &mut used)?;
        }
    }
    ensure!(!supported || used == names, "unreferenced evidence");
    Ok((
        json!({"schema":"inspection/1","sender":sender,"recipient":recipient,"manifest_sha":expected,
      "selection":m.selection,"revision":m.revision,"format":schema,"readable":supported,"files":m.files.len(),
      "measurements":cuts,"coverage":if supported{m.coverage.as_str()}else{"opaque"},"omissions":m.omissions,
      "dependencies":m.dependencies,"semantic_recheck":"unverified","authority":false}),
        pkg,
        raw,
    ))
}
fn import_context(entry: &Value) -> Result<&Value> {
    let d = &entry["decision"];
    let c = &d["context"];
    ensure!(
        d["allowed"] == true
            && d["action"] == "administer"
            && d["actor"] == "local"
            && d["target"] == "*"
            && c["schema"] == "import/1"
            && c["namespace"].as_str().is_some_and(valid_id)
            && c["release"].as_str().is_some_and(crate::catalog::sha),
        "import not authorized"
    );
    Ok(c)
}

// The receipt commits one verified package. Only the owner repeating the
// original, independently authenticated import can finish its publication.
fn finish_import(
    db: &Store,
    key: &str,
    sender: &str,
    local: &str,
    expect: &str,
    release: &str,
) -> Result<Value> {
    let entry = db.history.read_access(key)?;
    let c = import_context(&entry)?;
    ensure!(
        c["sender"] == sender && c["manifest_sha"] == expect && c["release"] == release,
        "different import receipt"
    );
    let namespace = c["namespace"].as_str().context("namespace")?;
    let stage = db.root.join(format!(".import-{namespace}"));
    let imports = db.root.join("imports");
    let dest = imports.join(namespace);
    if fs::symlink_metadata(&stage).is_ok() || stage.try_exists()? {
        check(&stage, expect, sender, local, true)?;
        preservation::directory(&imports, true)?;
        evidence::move_new(&stage, &dest)?;
    }
    let mut result = check(&dest, expect, sender, local, true)?.0;
    crate::recovery::retain_import(&db.history, namespace)?;
    result["receipt"] = json!(key);
    result["namespace"] = json!(namespace);
    Ok(result)
}

// Import receipts are deliberately outside the operational database. Match
// both directions, including receipts issued after an older recovery cut.
pub(crate) fn verify_imports(
    s: &Store,
    entries: impl Iterator<Item = Result<Value>>,
) -> Result<()> {
    visit_imports(s, entries, |_, _| Ok(())).map(drop)
}

// Reuse the recovery inventory and receipt checks. A summary or an opaque
// import carries no trustworthy list of the originally executed cases.
pub(crate) fn inspect_cases(
    s: &Store,
    entries: impl Iterator<Item = Result<Value>>,
    mut inspect: impl FnMut(BTreeSet<String>),
) -> Result<bool> {
    let mut complete = true;
    let namespaces = visit_imports(s, entries, |info, package| {
        complete &= info["readable"] == true && info["format"] == "record/3";
        // Even a partial package can establish a positive match.
        inspect(governance::material_pins(info)?);
        package.visit_material(&mut inspect)?;
        Ok(())
    })?;
    Ok(complete && namespaces == crate::recovery::retained_imports(s.history.guard())?)
}

fn visit_imports(
    s: &Store,
    entries: impl Iterator<Item = Result<Value>>,
    mut visit: impl FnMut(&Value, &Package) -> Result<()>,
) -> Result<BTreeSet<String>> {
    let root = s.root.join("imports");
    let mut namespaces = BTreeSet::new();
    let checkpoint = s.history.status();
    let recipient = checkpoint["installation"]
        .as_str()
        .context("installation")?;
    let mut inspect = |entry: Value| -> Result<()> {
        let d = &entry["decision"];
        let c = &d["context"];
        if c["schema"] == "import/1" && d["allowed"] == true {
            import_context(&entry)?;
            let name = c["namespace"].as_str().context("namespace")?;
            ensure!(
                namespaces.insert(name.to_owned()),
                "duplicate import receipt"
            );
            let (info, package, _) = check(
                &root.join(name),
                c["manifest_sha"].as_str().context("manifest")?,
                c["sender"].as_str().context("sender")?,
                recipient,
                true,
            )?;
            visit(&info, &package)?;
        }
        Ok(())
    };
    // A damaged namespace must not hide a later positive match. Recovery
    // still rejects the inventory if any proof or package failed.
    let mut result = Ok(());
    for entry in entries {
        result = result.and(entry.and_then(&mut inspect));
    }
    result?;
    if !namespaces.is_empty() || root.try_exists()? {
        exact(&root, &namespaces)?;
    }
    Ok(namespaces)
}
impl Action {
    pub fn run(self, home: Option<&Path>, actor: Option<&str>) -> Result<Value> {
        if let Self::Inspect {
            dir,
            expect,
            sender,
            recipient,
        } = self
        {
            ensure!(actor.is_none(), "local_operator_only");
            return Ok(check(&dir, &expect, &sender, &recipient, false)?.0);
        }
        let mut db = Store::for_write(home.context("supply --home")?, false)?.acting(actor)?;
        let checkpoint = db.history.status();
        let local = checkpoint["installation"]
            .as_str()
            .context("missing installation")?;
        match self {
            Self::Export {
                dir,
                run,
                recipient,
                include_protected,
                summary,
                measurement: ids,
            } => {
                ensure!(
                    valid_id(&recipient)
                        && include_protected != summary
                        && (include_protected || ids.is_empty()),
                    "select --include-protected or --summary"
                );
                let scope = db.run_scope(&run)?;
                db.permit("read", &scope)?;
                db.permit_copy("export", &scope, &dir)?;
                experiment::execution::exportable(&db, &run)?;
                let r = db.load(&run)?;
                let stage = r.verify()?;
                ensure!(!stage.running(), "operation unresolved");
                let mut pkg = Package::default();
                let mut omissions =
                    vec!["authority, service journals, credentials and unrelated revisions".into()];
                let (mut line, schema, transformation) = if summary {
                    omissions.push("protected run and evidence omitted, no recalculation".into());
                    let key = id();
                    (
                        canonical(&json!({"schema":"summary/1","run":run,"id":key,"stage":stage}))?,
                        "summary/1",
                        Some(json!({"id":key,"from":digest(&r)?,"method":"stage-only/1"})),
                    )
                } else {
                    if preservation::permit_record(&db, &r)? {
                        omissions[0] = "live authority, peer message content, service journals, credentials and unrelated revisions omitted. Includes historical team decisions".into();
                    }
                    for (_, bytes) in preservation::objects(&r)? {
                        pkg.object(bytes);
                    }
                    (serde_json::to_vec(&r)?, "record/3", None)
                };
                let revision = hash(&line);
                line.push(b'\n');
                pkg.0.insert("records/run.jsonl".into(), line);
                if !ids.is_empty() {
                    let experiment =
                        ExperimentId::try_from(scope.clone()).map_err(anyhow::Error::msg)?;
                    let mut lines = Vec::new();
                    let mut seen = BTreeSet::new();
                    for key in ids {
                        ensure!(seen.insert(key.clone()), "duplicate measurement");
                        let cut = pkg.add_cut(&db, &experiment, &key)?;
                        lines.extend(canonical(&serde_json::to_value(cut)?)?);
                        lines.push(b'\n');
                    }
                    pkg.0.insert("records/measurements.jsonl".into(), lines);
                }
                let mut files = BTreeMap::new();
                for (name, bytes) in &pkg.0 {
                    let format = match name.as_str() {
                        "records/run.jsonl" => schema,
                        "records/measurements.jsonl" => "cut/1",
                        _ => "octets/1",
                    };
                    files.insert(
                        name.clone(),
                        FileRef {
                            format: format.into(),
                            length: bytes.len(),
                            sha256: hash(bytes),
                        },
                    );
                }
                ensure!(
                    files.values().all(|f| f.length <= wire::LIMIT as usize)
                        && files.values().map(|f| f.length).sum::<usize>() <= 64 * 1024 * 1024,
                    "package limit"
                );
                // Bind the recipient and all selected evidence before writing
                // any files. The release below still names the resulting cut.
                let mut members = BTreeSet::new();
                pkg.visit_material(|pins| members.extend(pins))?;
                let mut context =
                    governance::material_context("portable.export", &revision, &members);
                context["recipient"] = json!(recipient);
                let tx = db
                    .db
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                governance::decide(
                    &tx,
                    &db.history,
                    db.history.actor(),
                    "export",
                    &scope,
                    context,
                )?
                .require()?;
                db.history.commit(tx, "material.disclose")?;
                let manifest = Manifest {
                    schema: "export/1".into(),
                    encoding: "canonical-json/1".into(),
                    checkpoint: db.history.status(),
                    recipient: recipient.clone(),
                    scope: scope.clone(),
                    selection: run,
                    revision,
                    files,
                    dependencies: if summary {
                        json!([])
                    } else {
                        json!({"controller":r.definition.controller,"roles":r.definition.pins.roles,
                        "external":"authorized method, reducer, proof and service dependencies supplied separately"})
                    },
                    omissions,
                    transformation,
                    coverage: if summary {
                        "stage_only"
                    } else {
                        "sealed_inputs_and_selected_cuts"
                    }
                    .into(),
                };
                let raw = canonical(&serde_json::to_value(manifest)?)?;
                ensure!(raw.len() <= wire::LIMIT as usize, "manifest limit");
                pkg.write(&dir, &raw)?;
                let sha = hash(&raw);
                let mut result = check(&dir, &sha, local, &recipient, true)?.0;
                let release = governance::decide(
                    &db.db,
                    &db.history,
                    db.history.actor(),
                    "export",
                    &scope,
                    json!({"schema":"release/1","recipient":recipient,"manifest_sha":sha}),
                )?
                .require()?;
                result["release"] = json!(release.digest);
                Ok(result)
            }
            Self::Import {
                dir,
                expect,
                sender,
                origin,
                release,
                resume,
            } => {
                ensure!(actor.is_none(), "local_operator_only");
                db.permit("administer", "*")?;
                db.permit("read", "*")?;
                // The protected sender store is selected independently by the
                // operator. Neither its location nor its release ID comes from the package.
                let (_, pkg, raw) = check(&dir, &expect, &sender, local, false)?;
                let m: Manifest = wire::decode(&raw)?;
                let proof = crate::recovery::receipt(&origin, &release)?;
                let d = &proof["decision"];
                ensure!(
                    !origin.canonicalize()?.starts_with(dir.canonicalize()?)
                        && proof["destination"] == sender
                        && proof["generation"] == m.checkpoint["generation"]
                        && proof["head"] == m.checkpoint["digest"]
                        && d["allowed"] == true
                        && d["action"] == "export"
                        && d["target"] == m.scope
                        && d["context"]
                            == json!({"schema":"release/1","recipient":local,"manifest_sha":expect}),
                    "unconfirmed export origin"
                );
                if let Some(key) = resume {
                    return finish_import(&db, &key, &sender, local, &expect, &release);
                }
                // Unreceipted scratch is never part of the managed inventory.
                ensure!(
                    cfg!(any(windows, target_os = "linux")),
                    "atomic directory publication unavailable"
                );
                let namespace = id();
                let stage = db.root.join(format!(".import-{namespace}"));
                pkg.write(&stage, &raw)?;
                check(&stage, &expect, &sender, local, true)?;
                let receipt=governance::decide(&db.db,&db.history,"local","administer","*",
                  json!({"schema":"import/1","namespace":namespace,"sender":sender,"manifest_sha":expect,"release":release}))?.require()?;
                finish_import(&db, &receipt.digest, &sender, local, &expect, &release)
            }
            Self::Show { namespace, receipt } => {
                ensure!(
                    actor.is_none() && valid_id(&namespace),
                    "local_operator_only"
                );
                db.permit("administer", "*")?;
                db.permit("read", "*")?;
                let access = db.history.read_access(&receipt)?;
                let context = import_context(&access)?;
                ensure!(context["namespace"] == namespace, "import not authorized");
                Ok(check(
                    &db.root.join("imports").join(namespace),
                    context["manifest_sha"].as_str().context("manifest")?,
                    context["sender"].as_str().context("sender")?,
                    local,
                    true,
                )?
                .0)
            }
            Self::Inspect { .. } => unreachable!(),
        }
    }
}

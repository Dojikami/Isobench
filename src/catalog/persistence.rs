use super::*;
use crate::{evidence, storage::Store};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use wire::{decode, hash};

#[derive(clap::Subcommand, serde::Serialize, serde::Deserialize)]
pub enum CatalogCommand {
    /// Atomically register a definition or a dependency-first array.
    Register { file: PathBuf },
    /// List available revisions with content digests.
    List,
    /// Inspect an exact name@revision and its full dependency closure.
    Inspect { revision: String },
}
impl CatalogCommand {
    pub fn run(
        self,
        home: &Path,
        actor: Option<&str>,
        session: &mut crate::storage::Session,
    ) -> Result<Value> {
        match self {
            Self::Register { file } => {
                let data = evidence::bytes(&file)?;
                let raw = decode(&data)?;
                wire::commands::canonical(&raw)?;
                crate::governance::validate_definition(&raw)?;
                let defs: Vec<Definition> =
                    if data.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'[') {
                        decode(&data)?
                    } else {
                        vec![decode(&data)?]
                    };
                ensure!((1..=64).contains(&defs.len()), "invalid batch size");
                for def in &defs {
                    ensure!(
                        serde_json::to_vec(def)?.len() <= 192 * 1024,
                        "definition too large"
                    );
                    def.references()?;
                }
                let store = session.open(actor, || Store::for_write(home, actor.is_none()))?;
                store.permit("catalog_write", "*")?;
                let tx = store
                    .db
                    .transaction_with_behavior(TransactionBehavior::Immediate)?;
                let mut registered = BTreeMap::new();
                let mut submitted = BTreeSet::new();
                for definition in defs {
                    if actor.is_some()
                        && let Body::Workload(w) = &definition.body
                    {
                        submitted.extend(crate::governance::case_pins(&w.tasks)?);
                    }
                    let key = definition.id.clone();
                    ensure!(
                        !registered.contains_key(&key),
                        "duplicate batch revision {key}"
                    );
                    let refs: Vec<_> = definition
                        .references()?
                        .into_iter()
                        .map(str::to_owned)
                        .collect();
                    let mut graph = load(&tx, &refs)?;
                    let pins = refs
                        .iter()
                        .map(|dep| Ok((dep.clone(), digest(&graph[dep])?)))
                        .collect::<Result<_>>()?;
                    ensure!(
                        graph
                            .insert(key.clone(), Entry { definition, pins })
                            .is_none(),
                        "cyclic reference"
                    );
                    validate(&graph, std::slice::from_ref(&key))?;
                    let data = serde_json::to_vec(&graph[&key])?;
                    let sha = hash(&data);
                    // Require the stored form to round-trip, including method-defined payloads.
                    ensure!(
                        digest(&decode::<Entry>(&data)?)? == sha,
                        "unstable definition encoding"
                    );
                    let old: Option<(String, Vec<u8>)> = tx
                        .query_row("SELECT sha,data FROM definitions WHERE id=?", [&key], |r| {
                            Ok((r.get(0)?, r.get(1)?))
                        })
                        .optional()?;
                    if let Some((prior, bytes)) = old {
                        ensure!(
                            prior == sha && data == bytes,
                            "immutable revision conflict {key}"
                        );
                    } else {
                        tx.execute(
                            "INSERT INTO definitions(id,sha,data) VALUES(?,?,?)",
                            params![key, sha, data],
                        )?;
                    }
                    registered.insert(key, sha);
                }
                if actor.is_some() {
                    crate::governance::material_view(
                        &tx,
                        &store.history,
                        "catalog.register",
                        &digest(&registered)?,
                        &submitted,
                    )?;
                } else {
                    crate::governance::authorize(&tx, &store.history, "catalog_write", "*")?;
                }
                store.history.commit(tx, "catalog.register")?;
                Ok(json!({"registered":registered}))
            }
            Self::Inspect { revision } => {
                let store = session.open(actor, || Store::view_store(home, actor))?;
                let graph = store.resolve(std::slice::from_ref(&revision))?;
                if actor.is_some() {
                    store.disclose(
                        "catalog.inspect",
                        &digest(&graph[&revision])?,
                        &graph_members(&graph)?,
                    )?;
                }
                Ok(
                    json!({"revision":revision,"sha":digest(&graph[&revision])?,"definitions":graph}),
                )
            }
            Self::List => {
                let store = session.open(actor, || Store::catalog(home))?;
                store.permit("catalog_read", "*")?;
                let mut stmt = store
                    .db
                    .prepare("SELECT id,sha,data FROM definitions ORDER BY id")?;
                let mut rows = stmt.query([])?;
                let mut entries = vec![];
                while let Some(row) = rows.next()? {
                    let key: String = row.get(0)?;
                    let sha: String = row.get(1)?;
                    let e = read(&key, &sha, row.get(2)?)?;
                    let kind = serde_json::to_value(e.definition.body)?["kind"].clone();
                    entries.push(json!({"id":key,"kind":kind,"sha":sha}));
                }
                Ok(json!({"definitions":entries}))
            }
        }
    }
}

fn read(key: &str, sha: &str, data: Vec<u8>) -> Result<Entry> {
    ensure!(hash(&data) == sha, "registry digest mismatch {key}");
    let e: Entry = decode(&data)?;
    ensure!(
        e.definition.id == key && digest(&e)? == sha,
        "registry identity mismatch {key}"
    );
    Ok(e)
}
fn load(db: &Connection, roots: &[String]) -> Result<Graph> {
    let mut graph = Graph::new();
    let mut todo = roots.to_vec();
    let mut size = 0;
    while let Some(key) = todo.pop() {
        if graph.contains_key(&key) {
            continue;
        }
        revision(&key)?;
        let (sha, data): (String, Vec<u8>) = db
            .query_row("SELECT sha,data FROM definitions WHERE id=?", [&key], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?
            .with_context(|| format!("missing definition {key}"))?;
        size += data.len();
        ensure!(
            size <= 512 * 1024 && graph.len() < 64,
            "definition closure too large"
        );
        let entry = read(&key, &sha, data)?;
        todo.extend(entry.pins.keys().cloned());
        graph.insert(key, entry);
    }
    validate(&graph, roots)?;
    Ok(graph)
}
pub(crate) fn graph_members(graph: &Graph) -> Result<BTreeSet<String>> {
    let mut members = BTreeSet::new();
    for entry in graph.values() {
        if let Body::Workload(work) = &entry.definition.body {
            members.extend(crate::governance::case_pins(&work.tasks)?);
        }
    }
    Ok(members)
}

impl Store {
    pub(crate) fn view_store(home: &Path, actor: Option<&str>) -> Result<Self> {
        if actor.is_some() {
            Self::for_write(home, false)
        } else {
            Self::catalog(home)
        }
    }
    pub(crate) fn disclose(
        &mut self,
        view: &str,
        revision: &str,
        members: &BTreeSet<String>,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        crate::governance::material_view(&tx, &self.history, view, revision, members)?;
        self.history.commit(tx, "material.disclose")
    }
    pub fn resolve(&self, roots: &[String]) -> Result<Graph> {
        self.permit("catalog_read", "*")?;
        load(&self.db, roots)
    }
}

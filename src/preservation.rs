//! The authenticated seal is also the durable publication intent. IDs are
//! allocated in its fresh namespace, never from a submitted name or path.
use crate::{
    installation::Pins,
    record::{Event, Record},
    storage::{Store, id},
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path};
use wire::{Submission, digest, hash};

mod files;
pub(crate) use files::{directory, measurement_file, parents, report, single};

/// The sealed team projection includes decisions about other principals.
/// Apply the same disclosure rule to both full-record copy formats.
pub(crate) fn permit_record(store: &Store, r: &Record) -> Result<bool> {
    let team = matches!(r.log.get(1), Some(Event::Seal { capture: Some(c), .. })
        if c.collaboration.is_some());
    if team {
        store.permit("administer", "*")?;
    }
    Ok(team)
}

pub(crate) fn objects(r: &Record) -> Result<Vec<(String, Vec<u8>)>> {
    let Some((_, b)) = sealed(r)? else {
        return Ok(vec![]);
    };
    let mut objects = Vec::new();
    for bytes in b.files {
        objects.push((hash(bytes), bytes.to_vec()));
    }
    let bytes = serde_json::to_vec(&b.manifest)?;
    objects.push((hash(&bytes), bytes));
    Ok(objects)
}

pub(crate) fn manifest(r: &Record) -> Result<Option<Value>> {
    Ok(sealed(r)?.map(|(_, b)| b.manifest))
}
mod retirement;
pub use retirement::Retirement;
pub(crate) use retirement::disposition;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Boundary {
    #[default]
    Submission,
    ToolThenSubmission,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Selection {
    #[default]
    Final,
    All,
    Milestones,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    boundary: Boundary,
    selection: Selection,
    #[serde(default)]
    milestones: Vec<u32>,
    max_artifact_bytes: Option<u32>,
}
impl Policy {
    pub fn required_tools(&self) -> i64 {
        self.milestones.last().copied().unwrap_or_default().into()
    }
    fn selects(&self, n: u32) -> bool {
        self.selection == Selection::All || self.milestones.contains(&n)
    }
}
pub fn tools(pins: &Pins) -> bool {
    pins.preservation
        .as_ref()
        .is_some_and(|p| p.boundary == Boundary::ToolThenSubmission)
}

fn safe(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    wire::id(name)
        && !name.ends_with('.')
        && !matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        && !(stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.as_bytes()[3].is_ascii_digit())
}
pub fn admit(pins: &Pins, plan: &wire::Plan) -> Result<()> {
    let mut tasks = BTreeSet::new();
    for task in &plan.tasks {
        let mut names = BTreeSet::new();
        ensure!(
            safe(&task.id)
                && tasks.insert(task.id.to_ascii_lowercase())
                && task
                    .outputs
                    .iter()
                    .all(|n| safe(n) && names.insert(n.to_ascii_lowercase())),
            "unsafe or conflicting evidence name"
        );
    }
    let Some(p) = &pins.preservation else {
        return Ok(());
    };
    let limit = if tools(pins) {
        ensure!(plan.tasks.len() == 1, "attempt coverage unavailable");
        pins.tool
            .as_ref()
            .context("attempt coverage unavailable")?
            .calls
            .min(63)
    } else {
        0
    };
    ensure!(
        (p.selection == Selection::Milestones) == !p.milestones.is_empty()
            && p.milestones.windows(2).all(|pair| pair[0] < pair[1])
            && p.milestones.iter().all(|n| *n > 0 && *n <= limit)
            && p.max_artifact_bytes
                .is_none_or(|n| (1..=384 * 1024).contains(&n)),
        "attempt coverage unavailable"
    );
    Ok(())
}

// No credential channel is available to the guest. Reject explicit credential
// fields, common literals and key material as an additional, bounded check.
// Opaque data still requires an approved, credential-free input domain.
pub fn permitted(bytes: &[u8]) -> bool {
    let lower = String::from_utf8_lossy(bytes).to_ascii_lowercase();
    let compact = lower.replace([' ', '\r', '\t', '\n', '"', '\'', '_', '-'], "");
    ![
        "-----begin private key",
        "-----begin rsa private key",
        "-----begin openssh private key",
        "bearer ",
        "authorization:",
        "sk-proj-",
        "github_pat_",
        "ghp_",
    ]
    .iter()
    .any(|s| lower.contains(s))
        && ![
            "apikey",
            "password",
            "clientsecret",
            "accesstoken",
            "authtoken",
            "privatekey",
            "secret",
            "credential",
            "authorization",
        ]
        .iter()
        .any(|s| compact.contains(&format!("{s}=")) || compact.contains(&format!("{s}:")))
        && serde_json::from_slice::<Value>(bytes)
            .map_or(true, |v| crate::governance::validate_definition(&v).is_ok())
}
pub fn allowed(sub: &Submission, limit: Option<u32>) -> bool {
    let ok = |b: &[u8]| limit.is_none_or(|n| b.len() <= n as usize) && permitted(b);
    sub.items
        .iter()
        .flat_map(|i| &i.artifacts)
        .all(|a| ok(&a.bytes))
        && sub.events.iter().all(|e| {
            serde_json::to_vec(&e.data).is_ok_and(|b| permitted(&b))
                && e.data["tool_result"]
                    .as_str()
                    .is_none_or(|s| ok(s.as_bytes()))
        })
}
pub fn limit(pins: &Pins) -> Option<u32> {
    pins.preservation
        .as_ref()
        .and_then(|p| p.max_artifact_bytes)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Capture {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) collaboration: Option<Value>,
    publication: String,
    experiment: String,
    activity: String,
    assignment: String,
    actor: String,
    manifest_sha: String,
}
impl Capture {
    pub(crate) fn team_seal(&self, r: &Record, op: &str, sub: &Submission) -> Result<String> {
        let proof = self
            .collaboration
            .as_ref()
            .context("missing collaboration")?;
        crate::organization::proof::validate(proof, &r.run, op, &self.actor)?;
        digest(&("submission/3", &r.run, op, &r.fingerprint, sub, proof))
    }
    fn manifest_id(&self) -> Result<String> {
        digest(&("manifest/1", &self.publication))
    }
    fn receipt(&self) -> Result<String> {
        digest(&(
            "verified/1",
            &self.publication,
            self.manifest_id()?,
            &self.manifest_sha,
            "private_local_volume",
            "restricted",
            "operator_managed",
        ))
    }
}
fn start(r: &Record) -> Result<(&str, &str, Option<&str>)> {
    let Some(Event::Start {
        operation,
        request_sha,
        instance_sha,
        ..
    }) = r.log.first()
    else {
        anyhow::bail!("missing execution")
    };
    Ok((operation, request_sha, instance_sha.as_deref()))
}
pub fn prepare(db: &Connection, r: &Record, event: &mut Event) -> Result<()> {
    let Event::Seal {
        submission,
        seal,
        capture,
    } = event
    else {
        return Ok(());
    };
    let (op, request, instance) = start(r)?;
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM executions WHERE id=?)",
        [&r.run],
        |row| row.get::<_, bool>(0),
    )? {
        ensure!(capture.is_none(), "unexpected publication");
        return Ok(());
    }
    let collaboration = crate::organization::proof::snapshot(db, op)?;
    let mut c=db.query_row("SELECT x.experiment,o.activity,o.assignment,o.actor FROM operations o
        JOIN executions x ON x.id=o.run AND o.activity=x.activity JOIN admissions a ON a.operation=o.id
        WHERE o.id=? AND o.run=? AND o.request_sha=? AND a.instance_sha IS ? AND o.action='execute' AND o.state='running'",
        params![op,r.run,request,instance],|row|Ok(Capture{
            collaboration,
            publication:capture.as_ref().map_or_else(id,|c|c.publication.clone()),
            experiment:row.get(0)?,activity:row.get(1)?,assignment:row.get(2)?,actor:row.get(3)?,manifest_sha:String::new()
        }))?;
    if c.collaboration.is_some() {
        let expected = c.team_seal(r, op, submission)?;
        ensure!(
            if capture.is_none() {
                *seal == r.seal(op, submission)?
            } else {
                *seal == expected
            },
            "unbound collaboration"
        );
        *seal = expected;
    }
    c.manifest_sha = digest(&build(r, submission, seal, &c)?.manifest)?;
    ensure!(
        capture.as_deref().is_none_or(|prior| prior == &c),
        "publication intent changed"
    );
    *capture = Some(Box::new(c));
    Ok(())
}

struct Bundle<'a> {
    manifest: Value,
    files: Vec<&'a [u8]>,
}
impl<'a> Bundle<'a> {
    fn add(
        &mut self,
        task: &str,
        number: u32,
        source: &str,
        name: &str,
        bytes: &'a [u8],
        media: &str,
    ) -> Result<()> {
        let artifact = digest(&(
            "artifact/1",
            &self.manifest["publication"],
            self.files.len(),
        ))?;
        self.manifest["entries"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "task":task,"attempt":number,"source":source,"name":name,"artifact":artifact,
                "length":bytes.len(),"media_type":media,"sha256":hash(bytes)
            }));
        self.files.push(bytes);
        Ok(())
    }
}
fn build<'a>(r: &Record, sub: &'a Submission, seal: &str, c: &Capture) -> Result<Bundle<'a>> {
    let pins = &r.definition.pins;
    admit(pins, &r.definition.plan)?;
    sub.validate(&r.definition.plan)?;
    let (op, request, instance) = start(r)?;
    ensure!(
        crate::valid_id(&c.publication)
            && crate::valid_id(&c.assignment)
            && crate::valid_id(&c.experiment)
            && crate::valid_id(&c.activity)
            && allowed(sub, limit(pins)),
        "invalid capture"
    );
    let policy = pins.preservation.clone().unwrap_or_default();
    let mut b = Bundle {
        manifest: json!({
            "schema":"manifest/1","manifest":c.manifest_id()?,"publication":c.publication,
            "experiment":c.experiment,"activity":c.activity,"assignment":c.assignment,"actor":c.actor,
            "run":r.run,"execution":op,"instance_sha":instance,"request_sha":request,
            "fingerprint":r.fingerprint,"seal":seal,"submission_sha":digest(sub)?,
            "collector":"controller/1","controller":r.definition.controller,"rule":"preservation/1",
            "policy":policy,"access":"restricted","retention":"operator_managed","store":"private_local_volume",
            "entries":[]
        }),
        files: vec![],
    };
    let mut attempts = vec![];
    let mut observations = vec![];
    let mut tool_no = 0;
    let mut seen = BTreeSet::new();
    let mut previous = 0;
    for (i, e) in sub.events.iter().enumerate() {
        let observed = pins.inference.is_some();
        ensure!(
            !observed || e.seq == previous + 1,
            "incomplete supervisor observations"
        );
        let mut reference = json!({"source":op,"sequence":e.seq,"task":e.task,"index":i,
            "sha256":digest(e)?,"scope":if observed {"supervisor"}else{"method_report"},
            "missing_before":e.seq-previous-1});
        previous = e.seq;
        if pins.tool.is_some() {
            let data = &e.data;
            let child = data["operation"].as_str().context("missing child")?;
            ensure!(
                crate::valid_id(child)
                    && seen.insert(child)
                    && data["schema"] == "agent.observation/1"
                    && data["actor"] == c.actor
                    && e.task.as_ref() == Some(&r.definition.plan.tasks[0].id),
                "unbound observation"
            );
            // Validated supervisor segment: received, accepted, dispatch,
            // then reserved, intent, observation for every successful turn.
            reference["journal_sequence"] = json!(3 + 3 * e.seq);
            reference["operation"] = json!(child);
            if tools(pins) && data["action"] == "tool" {
                tool_no += 1;
                let task = &r.definition.plan.tasks[0].id;
                let bytes = data["tool_result"]
                    .as_str()
                    .context("missing tool result")?
                    .as_bytes();
                ensure!(hash(bytes) == data["result_sha"], "changed tool result");
                let selected = policy.selects(tool_no);
                attempts.push(
                    json!({"task":task,"number":tool_no,"source":child,"boundary":"tool",
                    "intent_sequence":2+3*e.seq,"observation":i,"selected":selected}),
                );
                if selected {
                    b.add(
                        task,
                        tool_no,
                        child,
                        "result",
                        bytes,
                        "text/plain;charset=utf-8",
                    )?;
                }
            }
        }
        observations.push(reference);
    }
    let mut gaps = vec![];
    for n in &policy.milestones {
        if *n > tool_no {
            gaps.push(
                json!({"task":r.definition.plan.tasks[0].id,"boundary":"tool",
            "number":n,"reason":"missing_milestone"}),
            );
        }
    }
    for (index, item) in sub.items.iter().enumerate() {
        if item.state == wire::State::Produced {
            let number = tool_no + 1;
            attempts.push(
                json!({"task":item.task,"number":number,"source":op,"boundary":"submission",
                "item":index,"selected":true}),
            );
            for a in &item.artifacts {
                b.add(
                    &item.task,
                    number,
                    op,
                    &a.name,
                    &a.bytes,
                    "application/octet-stream",
                )?;
            }
        }
    }
    b.manifest["attempts"] = json!(attempts);
    b.manifest["gaps"] = json!(gaps);
    b.manifest["observations"] = json!(observations);
    if let Some(proof) = &c.collaboration {
        b.manifest["collaboration_sha"] = json!(digest(proof)?);
    }
    b.manifest["terminal_sequence"] = if pins.inference.is_some() {
        json!(sub.events.len())
    } else {
        Value::Null
    };
    Ok(b)
}

fn sealed(r: &Record) -> Result<Option<(&Capture, Bundle<'_>)>> {
    let Some(Event::Seal {
        capture: Some(c),
        submission,
        seal,
    }) = r.log.get(1)
    else {
        return Ok(None);
    };
    let b = build(r, submission, seal, c)?;
    ensure!(
        digest(&b.manifest)? == c.manifest_sha,
        "manifest intent mismatch"
    );
    Ok(Some((c, b)))
}

// Called only from verified, ordered supervisor import. A torn intent may
// create a liability but cannot establish an attempt start.
pub fn tool_boundary(
    tx: &Connection,
    r: &Record,
    child: &str,
    intent: bool,
    observed: bool,
) -> Result<()> {
    if !tools(&r.definition.pins) {
        return Ok(());
    }
    let task = &r.definition.plan.tasks[0].id;
    let n: u32 = tx.query_row(
        "SELECT count(*)+1 FROM attempts WHERE run=? AND task=?",
        params![r.run, task],
        |row| row.get(0),
    )?;
    if intent {
        tx.execute(
            "INSERT INTO attempts VALUES(?,?,?,?,0)",
            params![r.run, task, n, child],
        )?;
    }
    if !observed {
        tx.execute(
            "INSERT INTO capture_gaps VALUES(?,?,'tool',?,?)",
            params![
                r.run,
                task,
                n,
                if intent {
                    "observation_unavailable"
                } else {
                    "intent_unconfirmed"
                }
            ],
        )?;
    }
    Ok(())
}

pub fn journal(tx: &Connection, r: &Record, reason: &str) -> Result<()> {
    let (op, _, _) = start(r)?;
    let policy = r.definition.pins.preservation.clone().unwrap_or_default();
    let prior: u32 = tx.query_row(
        "SELECT count(*) FROM attempts WHERE run=?",
        [&r.run],
        |row| row.get(0),
    )?;
    for n in policy.milestones.iter().filter(|n| **n > prior) {
        tx.execute(
            "INSERT OR IGNORE INTO capture_gaps VALUES(?,?,'tool',?,'missing_milestone')",
            params![r.run, r.definition.plan.tasks[0].id, n],
        )?;
    }
    if let Some((c, b)) = sealed(r)? {
        tx.execute("INSERT INTO publications VALUES(?,?,?,'pending',NULL,NULL,'restricted','operator_managed','private_local_volume')",
            params![r.run,c.publication,c.manifest_id()?])?;
        for a in b.manifest["attempts"].as_array().unwrap() {
            let task = a["task"].as_str().context("task")?;
            let n = a["number"].as_i64().context("number")?;
            if a["boundary"] == "submission" {
                ensure!(n == i64::from(prior) + 1, "attempt mismatch");
                tx.execute(
                    "INSERT INTO attempts VALUES(?,?,?,?,0)",
                    params![r.run, task, n, op],
                )?;
            } else {
                ensure!(tx.query_row("SELECT EXISTS(SELECT 1 FROM attempts WHERE run=? AND task=? AND number=? AND source=?)",
                    params![r.run,task,n,a["source"].as_str()],|row|row.get::<_,bool>(0))?,"attempt mismatch");
            }
        }
    } else {
        ensure!(r.submission().is_none(), "missing capture");
        tx.execute("INSERT INTO capture_gaps SELECT run,task,'submission',?,? FROM planned_tasks WHERE run=?",
            params![prior+1,reason,r.run])?;
    }
    Ok(())
}

pub fn publish(store: &Store, r: &Record) -> Result<()> {
    let (c, b) = sealed(r)?.context("missing publication intent")?;
    let path = store.root.join("published").join(&r.run);
    files::install(&path, c, &b, r, false)
}
pub fn attach(tx: &Connection, r: &Record, success: bool) -> Result<()> {
    let (c, b) = sealed(r)?.context("missing publication intent")?;
    ensure!(
        tx.execute(
            "UPDATE publications SET state=?,manifest_sha=?,receipt=?
        WHERE run=? AND operation=? AND manifest=? AND state='pending'",
            params![
                if success { "verified" } else { "conflict" },
                success.then_some(&c.manifest_sha),
                success.then_some(c.receipt()?),
                r.run,
                c.publication,
                c.manifest_id()?
            ]
        )? == 1,
        "stale publication"
    );
    for a in b.manifest["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["selected"] == true)
    {
        let task = a["task"].as_str();
        let number = a["number"].as_i64();
        if success {
            ensure!(tx.execute("UPDATE attempts SET selected=1 WHERE run=? AND task=? AND number=? AND source=? AND selected=0",
                params![r.run,task,number,a["source"].as_str()])?==1,"missing capture");
        } else {
            tx.execute(
                "INSERT INTO capture_gaps VALUES(?,?,?,?,'publication_failed')",
                params![r.run, task, a["boundary"].as_str(), number],
            )?;
        }
    }
    Ok(())
}

pub fn verify(store: &Store, r: &Record) -> Result<()> {
    if let Some((c, b)) = sealed(r)? {
        if c.collaboration.is_some() {
            ensure!(
                c.collaboration == crate::organization::proof::snapshot(&store.db, start(r)?.0)?,
                "team provenance mismatch"
            );
        }
        ensure!(
            store.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM publications WHERE run=? AND operation=?
             AND manifest=? AND manifest_sha=? AND receipt=? AND state='verified')",
                params![
                    r.run,
                    c.publication,
                    c.manifest_id()?,
                    c.manifest_sha,
                    c.receipt()?
                ],
                |row| row.get::<_, bool>(0)
            )?,
            "unverified publication"
        );
        files::verify(&store.root.join("published").join(&r.run), c, &b, r, false)?;
    }
    Ok(())
}
pub fn export(dir: &Path, r: &Record) -> Result<String> {
    if let Some((c, b)) = sealed(r)? {
        files::install(dir, c, &b, r, true)?;
        digest(r)
    } else {
        crate::evidence::save(&dir.join("record.json"), r)
    }
}
pub fn check(dir: &Path, r: &Record) -> Result<()> {
    if let Some((c, b)) = sealed(r)? {
        files::verify(dir, c, &b, r, true)?;
    }
    Ok(())
}

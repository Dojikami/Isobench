//! A restricted, payload-free projection of decisions already committed by
//! the resident writer. No runtime-supplied observation can create a link.
use super::*;

pub(crate) fn report(store: &Store, run: &str) -> Result<Value> {
    ensure!(
        crate::storage::current(&store.db)?,
        "historical_provenance_unavailable"
    );
    let record = store.load(run)?;
    let (parent,state,custody):(String,String,String)=store.db.query_row(
        "SELECT o.id,o.state,o.reconciliation FROM operations o JOIN seats s ON s.parent=o.id WHERE s.run=?",
        [run],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    let proof = snapshot(&store.db, &parent)?.context("missing team evidence")?;
    let sealed = match record.log.get(1) {
        Some(crate::Event::Seal {
            capture: Some(c), ..
        }) => {
            ensure!(
                c.collaboration.is_some(),
                "historical_provenance_unavailable"
            );
            ensure!(
                c.collaboration.as_ref() == Some(&proof),
                "team provenance mismatch"
            );
            true
        }
        _ => false,
    };
    let evidence = json!({"schema":"collaboration.status/1","checkpoint":store.history.status(),
        "record_sha":wire::digest(&record)?,"state":state,"reconciliation":custody,
        "sealed":sealed,"proof":proof});
    Ok(json!({"digest":wire::digest(&evidence)?,"evidence":evidence}))
}

fn rows(v: &Value, k: &str) -> Result<Vec<Value>> {
    Ok(v[k].as_array().context("missing team evidence")?.clone())
}

pub(crate) fn snapshot(db: &Connection, parent: &str) -> Result<Option<Value>> {
    if !assigned(db, parent)? {
        return Ok(None);
    }
    let (org, run, activation): (String, String, Option<i64>) = db.query_row(
        "SELECT s.organization,s.run,c.revision FROM seats s LEFT JOIN supervisor_checkpoints c
         ON c.operation=s.parent WHERE s.parent=?",
        [parent],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let team = show(db, &org)?;
    let all = rows(&team, "exchanges")?;
    let turns: Vec<_> = all.iter().filter(|x| x["parent"] == parent).collect();
    let mut sources = vec![];
    for receipt in &turns {
        if let Some(id) = receipt["source"].as_str() {
            sources.push(
                all.iter()
                    .find(|x| x["id"] == id)
                    .context("missing source")?,
            );
        }
    }
    let mut runs = BTreeSet::from([run.as_str()]);
    let mut versions = BTreeSet::new();
    let mut decisions = BTreeSet::new();
    if let Some(a) = activation {
        decisions.insert((parent, a));
    }
    for x in turns.iter().chain(&sources) {
        runs.insert(x["peer_run"].as_str().context("peer run")?);
        for k in ["revision", "terminal_revision"] {
            versions.extend(x[k].as_i64());
        }
        for k in ["authority", "start_authority", "terminal_authority"] {
            if let Some(rev) = x[k].as_i64() {
                decisions.insert((x["parent"].as_str().context("parent")?, rev));
            }
        }
    }
    let mut endpoints = vec![];
    for seat in rows(&team, "assignments")? {
        if !runs.contains(seat["run"].as_str().context("seat run")?) {
            continue;
        }
        versions.insert(seat["joined"].as_i64().context("join version")?);
        let mut entry = json!({"run":seat["run"],"joined":seat["joined"],"name":seat["name"],"principal":seat["principal"]});
        // An unstarted recipient may acquire an assignment after sealing.
        if seat["run"] == run || sources.iter().any(|s| s["run"] == seat["run"]) {
            entry["parent"] = seat["parent"].clone();
            entry["assignment"] = seat["assignment"].clone();
        }
        endpoints.push(entry);
    }
    let revisions: Vec<_> = rows(&team, "history")?
        .into_iter()
        .filter(|h| {
            h["revision"]
                .as_i64()
                .is_some_and(|i| versions.contains(&i))
        })
        .collect();
    let authority: Vec<_> = rows(&team, "authority")?
        .into_iter()
        .filter(|d| {
            decisions.contains(&(
                d["parent"].as_str().unwrap_or_default(),
                d["revision"].as_i64().unwrap_or_default(),
            ))
        })
        .collect();
    // Receipts describe controller commits. Neither a sent message nor a
    // committed receive proves that the recipient runtime processed it.
    Ok(Some(
        json!({"schema":"collaboration/1","organization":org,"run":run,
        "parent":parent,"activation":activation,"endpoints":endpoints,"revisions":revisions,
        "authority":authority,"turns":turns,"sources":sources,
        "coverage":"controller_commits_only","peer_content":"not_included"}),
    ))
}

pub(crate) fn validate(proof: &Value, run: &str, parent: &str, actor: &str) -> Result<()> {
    let turns = rows(proof, "turns")?;
    let sources = rows(proof, "sources")?;
    let mut seen = BTreeSet::new();
    let mut links = sources.iter();
    ensure!(
        proof["schema"] == "collaboration/1"
            && proof["run"] == run
            && proof["parent"] == parent
            && proof["coverage"] == "controller_commits_only"
            && proof["peer_content"] == "not_included"
            && proof["activation"].is_i64()
            && turns.len() <= 64,
        "invalid team provenance"
    );
    for (n, x) in turns.iter().enumerate() {
        ensure!(
            x["seq"] == n + 1
                && x["actor"] == actor
                && x["run"] == run
                && x["parent"] == parent
                && x["authority"] == proof["activation"]
                && x["terminal_revision"].is_i64()
                && seen.insert(x["id"].as_str().context("turn id")?)
                && matches!(
                    (x["action"].as_str(), x["outcome"].as_str()),
                    (Some("wait"), Some("received"))
                        | (Some("send"), Some("sent"))
                        | (Some("ready"), Some("observed"))
                ),
            "invalid exchange proof"
        );
        if x["outcome"] == "received" {
            let sent = links.next().context("missing source proof")?;
            ensure!(
                sent["id"] == x["source"]
                    && sent["run"] == x["peer_run"]
                    && sent["peer_run"] == run
                    && sent["key"] == x["key"]
                    && sent["outcome"] == "sent"
                    && sent["action"] == "send"
                    && sent["sha256"] == x["sha256"]
                    && sent["sha256"].is_string(),
                "wrong source proof"
            );
        }
    }
    ensure!(links.next().is_none(), "unexpected source proof");
    Ok(())
}

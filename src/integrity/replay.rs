//! Advance only an isolated copy. Archive entries supply data, never SQL.
//! The database schema is part of the independently witnessed prefix.
use super::*;
use rusqlite::{config::DbConfig, params_from_iter, types::Value as Sql};

impl History {
    pub(crate) fn order(&self) -> String {
        self.index.order()
    }

    pub(crate) fn advance(
        db: &mut Connection,
        root: &Path,
        home: &Path,
        from: i64,
        through: i64,
        order: &str,
    ) -> Result<Value> {
        db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON;")?;
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)?;
        let mut history = Self::open(db, root, Access::Prefix(home))?;
        ensure!(
            history.seq == from && from > 0 && through > from,
            "invalid recovery range"
        );
        for seq in from + 1..=through {
            let archive = history.archive.join(format!("{seq:020}.json"));
            let bytes = evidence::read_file(&archive, MAX_ENTRY as u64, false)?;
            history
                .apply_entry(db, seq, &bytes)
                .with_context(|| format!("invalid transaction {seq}"))?;
        }
        ensure!(history.order() == order, "replayed row order mismatch");
        // Installation copies the main file alone. Refuse any uncheckpointed WAL.
        let busy: i64 = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
        ensure!(busy == 0, "unfinished replay");
        Ok(history.status())
    }

    fn apply_entry(&mut self, db: &mut Connection, seq: i64, bytes: &[u8]) -> Result<()> {
        ensure!(seq == self.seq + 1, "history gap");
        let sha = hash(bytes);
        // An intent alone is not a commit. Abandonment has a separate,
        // authorized no-op entry which authenticates the original intent.
        verify_protected(
            &self.guard.join(format!("{seq:020}.json")),
            &canonical(&self.checkpoint_for(seq, &sha))?,
        )?;
        let entry = self.decode_entry(seq, bytes, &mut BTreeMap::new())?;
        ensure!(
            entry.schema == "recovery/4"
                && !entry.decision.starts_with("schema.upgrade")
                && canonical(&serde_json::to_value(&entry)?)? == bytes,
            "unsupported replay entry"
        );
        verify_protected(
            &self.intent(seq),
            &canonical(&self.checkpoint_for(seq, entry.abandoned.as_deref().unwrap_or(&sha)))?,
        )?;
        for change in &entry.changes {
            ensure!(
                self.index.rows.get(&change.key) == change.before.as_ref()
                    && change.row.as_ref().map(fingerprint).transpose()? == change.after,
                "invalid recovery delta"
            );
        }
        let tx = db.transaction()?;
        // The log orders final rows by table and rowid. Parent rows can
        // follow their children within one committed transaction.
        tx.execute_batch("PRAGMA defer_foreign_keys=ON")?;
        for change in &entry.changes {
            apply(&tx, change)?;
        }
        // Check the keys, types and order SQLite actually stored, using
        // the writer's own observation path before each commit.
        let dirty = std::mem::take(&mut *self.dirty.lock().expect("history tracking"));
        ensure!(
            snapshot(&tx, &mut self.index, Some(&dirty))? == entry.changes,
            "replayed changes differ"
        );
        self.index.apply(&entry.changes);
        ensure!(
            entry.state == Some(self.index.root()),
            "replayed state mismatch"
        );
        tx.execute(
            "INSERT INTO history VALUES(?,?,?)",
            params![seq, bytes, sha],
        )?;
        tx.commit()?;
        #[cfg(test)]
        interrupt("during_replay");
        self.head = sha;
        self.seq = seq;
        Ok(())
    }
}

// Strict tables distinguish integers from text. Both are strings in
// recovery/4, so bind according to the verified schema.
fn typed(kind: &str, v: &Value) -> Result<Sql> {
    Ok(match (kind, v) {
        (_, Value::Null) => Sql::Null,
        ("TEXT", Value::String(s)) => Sql::Text(s.clone()),
        ("INTEGER", Value::String(s)) => {
            let n = s.parse::<i64>()?;
            ensure!(n.to_string() == *s, "noncanonical integer");
            Sql::Integer(n)
        }
        ("BLOB", Value::Object(o)) if o.len() == 1 => {
            let hex = o
                .get("hex")
                .and_then(Value::as_str)
                .context("invalid recovery blob")?;
            ensure!(
                hex.len().is_multiple_of(2) && hex.is_ascii(),
                "invalid recovery blob"
            );
            Sql::Blob(
                (0..hex.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
                    .collect::<std::result::Result<_, _>>()?,
            )
        }
        _ => bail!("wrong recovery type"),
    })
}

fn identifier(name: &str) -> Result<String> {
    ensure!(
        !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
        "invalid identifier"
    );
    Ok(format!("\"{name}\""))
}

fn apply(db: &Connection, change: &Change) -> Result<()> {
    let (name, keys): (String, Vec<Value>) = serde_json::from_str(&change.key)?;
    let table = identifier(&name)?;
    ensure!(
        name != "history"
            && !name.starts_with("sqlite_")
            && db.query_row(
                "SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE type='table' AND name=?)",
                [&name],
                |r| r.get::<_, bool>(0)
            )?,
        "invalid recovery table"
    );
    let mut columns =
        db.prepare_cached("SELECT name,type,pk FROM pragma_table_info(?) ORDER BY cid")?;
    let mut info = columns.query([&name])?;
    let row = change
        .row
        .as_ref()
        .map(|v| v.as_object().context("invalid row"))
        .transpose()?;
    let mut binds = vec![];
    let mut fields = vec![];
    let mut predicate = vec![];
    let mut prior = vec![];
    while let Some(col) = info.next()? {
        let column: String = col.get(0)?;
        let kind: String = col.get(1)?;
        let pk = usize::from(col.get::<_, u16>(2)?);
        let ident = identifier(&column)?;
        if pk > 0 {
            let key = keys.get(pk - 1).context("missing key")?;
            ensure!(
                !key.is_null() && row.is_none_or(|v| v.get(&column) == Some(key)),
                "invalid recovery key"
            );
            predicate.push(format!("{ident}=?"));
            prior.push(typed(&kind, key)?);
        }
        if let Some(row) = row {
            binds.push(typed(&kind, row.get(&column).context("missing column")?)?);
            fields.push(format!("{ident}=?"));
        }
    }
    ensure!(
        !prior.is_empty()
            && prior.len() == keys.len()
            && row.is_none_or(|v| v.len() == fields.len()),
        "invalid recovery columns"
    );
    let sql = match (change.before.is_some(), row.is_some()) {
        (false, true) => format!(
            "INSERT INTO {table} VALUES({})",
            vec!["?"; fields.len()].join(",")
        ),
        (true, present) => {
            binds.extend(prior);
            let prefix = if present {
                format!("UPDATE {table} SET {}", fields.join(","))
            } else {
                format!("DELETE FROM {table}")
            };
            format!("{prefix} WHERE {}", predicate.join(" AND "))
        }
        _ => bail!("empty change"),
    };
    ensure!(
        db.prepare_cached(&sql)?.execute(params_from_iter(binds))? == 1,
        "replay row mismatch"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Even a deliberately re-pinned test record must satisfy the transition
    // rules. Failures must roll back both the row and the history insertion.
    #[test]
    fn invalid_commits_cannot_advance_the_copy() -> Result<()> {
        for fault in [
            "intent_only",
            "bad_intent",
            "fork",
            "generation",
            "installation",
            "version",
            "schema",
            "sequence",
            "caller",
            "check",
            "before",
            "after",
            "state",
            "duplicate",
            "table",
            "key",
        ] {
            let tmp = tempfile::tempdir()?;
            let mut s = crate::storage::Store::for_write(&tmp.path().join("home"), true)?;
            let h = &mut s.history;
            let seq = h.seq + 1;
            let row = json!({"id":"w","kind":"agent","principal":null});
            let change = json!({"key":r#"["actors",["w"]]"#,"row":row,"before":null,"after":fingerprint(&row)?});
            let mut index = Index::default();
            index.rows.clone_from(&h.index.rows);
            index.rebuild();
            index.apply(&[serde_json::from_value(change.clone())?]);
            let mut entry = json!({"schema":"recovery/4","sequence":seq.to_string(),
                "previous":h.head,"generation":h.binding.generation,"installation":h.binding.installation,
                "actor":"local","caller":h.owner(),"decision":"fixture","checks":[],
                "changes":[change],"state":index.root()});
            match fault {
                "intent_only" | "bad_intent" => (),
                "fork" => entry["previous"] = json!("0".repeat(64)),
                "generation" => entry["generation"] = json!("2"),
                "installation" => entry["installation"] = json!(id()),
                "version" => entry["schema"] = json!("recovery/99"),
                "schema" => entry["decision"] = json!("schema.upgrade 1400 1401"),
                "sequence" => entry["sequence"] = json!(seq.to_string() + "1"),
                "caller" => entry["caller"] = json!("anonymous"),
                "check" => entry["checks"] = json!(["0".repeat(64)]),
                "before" => entry["changes"][0]["before"] = json!(hash(b"prior")),
                "after" => entry["changes"][0]["after"] = json!(hash(b"after")),
                "state" => entry["state"] = json!(h.index.root()),
                "duplicate" => entry["changes"] = json!([change, change]),
                "table" => entry["changes"][0]["key"] = json!(r#"["history",["2"]]"#),
                "key" => entry["changes"][0]["key"] = json!(r#"["actors",["wrong"]]"#),
                _ => unreachable!(),
            }
            let bytes = canonical(&entry)?;
            let pin = canonical(&h.checkpoint_for(seq, &hash(&bytes)))?;
            if fault != "intent_only" {
                evidence::protected(&h.guard.join(format!("{seq:020}.json")), &pin)?;
            }
            evidence::protected(
                &h.intent(seq),
                if fault == "bad_intent" {
                    b"other"
                } else {
                    &pin
                },
            )?;
            assert!(h.apply_entry(&mut s.db, seq, &bytes).is_err(), "{fault}");
            assert_eq!(
                s.db.query_row("SELECT max(seq) FROM history", [], |r| r.get::<_, i64>(0))?,
                seq - 1
            );
            assert!(!s.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM actors WHERE id='w')",
                [],
                |r| r.get::<_, bool>(0)
            )?);
        }
        Ok(())
    }
}

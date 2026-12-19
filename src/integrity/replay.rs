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
    ) -> Result<Value> {
        db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON;")?;
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)?;
        let mut history = Self::open(db, root, Access::Prefix(home))?;
        ensure!(
            history.seq == from && from > 0 && through > from,
            "invalid recovery range"
        );
        // This private staging copy is discarded on interruption. Installation
        // independently verifies and syncs the finished, checkpointed image.
        db.pragma_update(None, "synchronous", "OFF")?;
        for seq in from + 1..=through {
            let archive = history.archive.join(format!("{seq:020}.json"));
            let bytes = evidence::read_file(&archive, MAX_ENTRY as u64, false)?;
            history
                .apply_entry(db, seq, &bytes)
                .with_context(|| format!("invalid transaction {seq}"))?;
        }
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
                (change.before.is_some() || change.after.is_some())
                    && self.index.rows.get(&change.key) == change.before.as_ref()
                    && change.row.as_ref().map(fingerprint).transpose()? == change.after,
                "invalid recovery delta"
            );
        }
        let rowids = self.forward_rows(seq, bytes)?;
        let tx = db.transaction()?;
        // The entry describes final rows, not the original statement order.
        // Vacate every changed key (including both sides of a UNIQUE swap)
        // before inserting any final row. Parent rows may follow children.
        tx.execute_batch("PRAGMA defer_foreign_keys=ON")?;
        for change in &entry.changes {
            if change.before.is_some() {
                apply(&tx, change, None)?;
            }
        }
        let mut ids = rowids.iter();
        for change in &entry.changes {
            if change.after.is_some() {
                let id = ids.next().context("missing replay rowid")?;
                apply(&tx, change, Some(*id))?;
            }
        }
        // Check the keys, types and order SQLite actually stored, using
        // the writer's own observation path before each commit.
        let dirty = std::mem::take(&mut *self.dirty.lock().expect("history tracking"));
        let (actual, order) = rows::snapshot_ordered(&tx, &mut self.index, Some(&dirty))?;
        ensure!(actual == entry.changes, "replayed changes differ");
        ensure!(order == rowids, "replayed row order mismatch");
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

// None removes the preimage by its verified logical key. Some binds the
// postimage at its exact slot, including gaps left by transient inserts.
fn apply(db: &Connection, change: &Change, rowid: Option<i64>) -> Result<()> {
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
    let row = rowid
        .map(|_| {
            change
                .row
                .as_ref()
                .and_then(Value::as_object)
                .context("invalid row")
        })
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
            fields.push(ident);
        }
    }
    ensure!(
        !prior.is_empty()
            && prior.len() == keys.len()
            && row.is_none_or(|v| v.len() == fields.len()),
        "invalid recovery columns"
    );
    let sql = if let Some(rowid) = rowid {
        binds.push(Sql::Integer(rowid));
        format!(
            "INSERT INTO {table}({},rowid) VALUES({})",
            fields.join(","),
            vec!["?"; binds.len()].join(",")
        )
    } else {
        binds = prior;
        format!("DELETE FROM {table} WHERE {}", predicate.join(" AND "))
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
    use crate::storage::Store;

    fn replay_from_seed(write: impl FnOnce(&mut Store) -> Result<()>) -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut store = Store::for_write(&tmp.path().join("home"), true)?;
        let tx = store.db.transaction()?;
        tx.execute_batch(
            "INSERT INTO actors VALUES('a','agent','one'),('b','agent','two');
            INSERT INTO policies VALUES(81,'a','read','*','allow',NULL);",
        )?;
        store.history.commit(tx, "seed")?;
        let copy = tmp.path().join("copy.sqlite");
        store.db.backup("main", &copy, None)?;
        let prior = store.history.seq;
        write(&mut store)?;
        let mut replay = Connection::open(copy)?;
        let h = History::open(&store.db, store.history.root(), Access::Snapshot)?;
        assert_eq!(h.order(), store.history.order());
        let head = History::advance(&mut replay, h.root(), h.root(), prior, h.seq)?;
        assert_eq!(head, h.status());
        let actual = History::open(&replay, h.root(), Access::Snapshot)?;
        assert_eq!(actual.index.rows, h.index.rows);
        assert_eq!(actual.index.root(), h.index.root());
        assert_eq!(actual.order(), h.order());
        Ok(())
    }

    fn replay_mutation(sql: &str) -> Result<()> {
        replay_from_seed(|store| {
            let tx = store.db.transaction()?;
            tx.execute_batch(sql)?;
            store.history.commit(tx, "fixture")
        })
    }

    #[test]
    fn reuse_highest_rowid() -> Result<()> {
        replay_mutation(
            "DELETE FROM actors WHERE id='b';
            INSERT INTO actors VALUES('c','agent',NULL);",
        )
    }

    #[test]
    fn reuse_unique_value() -> Result<()> {
        replay_mutation(
            "DELETE FROM actors WHERE id='b';
            INSERT INTO actors VALUES('c','agent','two');",
        )
    }

    #[test]
    fn rewrite_primary_key() -> Result<()> {
        replay_mutation("UPDATE actors SET id='c',principal=NULL WHERE id='a';")
    }

    #[test]
    fn mixed_changes_and_savepoint_rollback() -> Result<()> {
        replay_mutation(
            "UPDATE actors SET kind='operator' WHERE id='local';
            UPDATE actors SET id='c' WHERE id='a';
            SAVEPOINT s; UPDATE actors SET principal=NULL; ROLLBACK TO s; RELEASE s;
            DELETE FROM actors WHERE id='b';
            INSERT INTO actors VALUES('d','agent','two');",
        )
    }

    #[test]
    fn rewrite_integer_primary_key() -> Result<()> {
        replay_mutation("UPDATE policies SET revision=82 WHERE revision=81;")
    }

    #[test]
    fn move_to_vacated_slot() -> Result<()> {
        replay_mutation(
            "DELETE FROM actors WHERE id='b';
            UPDATE actors SET rowid=3 WHERE id='a';",
        )
    }

    #[test]
    fn rebind_parent_and_reference() -> Result<()> {
        replay_mutation(
            "UPDATE actors SET kind='operator' WHERE id='local';
            INSERT INTO actors VALUES('c','agent',NULL);
            INSERT INTO actor_roles VALUES('c','researcher');",
        )
    }

    #[test]
    fn swap_unique_values() -> Result<()> {
        replay_mutation(
            "UPDATE actors SET principal=NULL WHERE id='b';
            UPDATE actors SET principal='two' WHERE id='a';
            UPDATE actors SET principal='one' WHERE id='b';",
        )
    }

    #[test]
    fn transient_insert_leaves_a_gap() -> Result<()> {
        replay_mutation(
            "INSERT INTO actors VALUES('temp','agent',NULL),('c','agent',NULL);
            DELETE FROM actors WHERE id='temp';",
        )
    }

    #[test]
    fn move_unchanged_rows() -> Result<()> {
        replay_mutation(
            "DELETE FROM actors WHERE id IN ('a','b');
            INSERT INTO actors VALUES('b','agent','two'),('a','agent','one');",
        )
    }

    #[test]
    fn mixed_series_with_partial_unique_index() -> Result<()> {
        replay_from_seed(|store| {
            let dir = store.history.root().join("measurements");
            fs::create_dir_all(&dir)?;
            let artifact = hash(b"{}");
            evidence::protected(&dir.join(&artifact), b"{}")?;
            let tx = store.db.transaction()?;
            tx.execute_batch(&format!(
                "INSERT INTO experiments VALUES('e','active',1,'test',NULL);
                INSERT INTO collection_profiles(experiment,maximum,reserve) VALUES('e',10,1);
                INSERT INTO observation_sources(experiment,id,collector,definition)
                    VALUES('e','s','local',X'7b7d');
                INSERT INTO observation_batches VALUES('e','s','{artifact}',2,'c','1',1,'0');
                INSERT INTO observations VALUES
                    ('e','s',1,'0','{artifact}',0,1,'accepted',NULL),
                    ('e','s',1,'1','{artifact}',1,1,'conflict',NULL);"
            ))?;
            store.history.commit(tx, "fixture")?;
            // Move the first_observation slot in both directions while
            // swapping keys, leaving rowid gaps, and adding child rows.
            for i in 1..=64 {
                let tx = store.db.transaction()?;
                tx.execute_batch(&format!(
                    "UPDATE observations SET disposition='conflict';
                    UPDATE observations SET disposition='accepted' WHERE sha='{}';
                    UPDATE actors SET id='tmp' WHERE id='a';
                    UPDATE actors SET id='a' WHERE id='b';
                    UPDATE actors SET id='b' WHERE id='tmp';
                    UPDATE actors SET rowid=-{i} WHERE id='a';
                    UPDATE policies SET revision=revision+1;
                    INSERT INTO actors VALUES('scratch','agent',NULL),('x{i}','agent',NULL);
                    DELETE FROM actors WHERE id='scratch';
                    INSERT INTO actor_roles VALUES('x{i}','researcher');",
                    i % 2
                ))?;
                store.history.commit(tx, "fixture")?;
            }
            Ok(())
        })
    }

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
            "no_forward",
            "missing_rowid",
            "extra_rowid",
            "occupied_rowid",
            "rollback",
        ] {
            let tmp = tempfile::tempdir()?;
            let mut s = Store::for_write(&tmp.path().join("home"), true)?;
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
                "intent_only" | "bad_intent" | "no_forward" | "missing_rowid" | "extra_rowid"
                | "occupied_rowid" => (),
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
                "rollback" => {
                    // Both the delete and insert succeed, then the state check fails.
                    let key = r#"["actors",["local"]]"#;
                    let row = json!({"id":"local","kind":"agent","principal":null});
                    entry["changes"][0] = json!({"key":key,"row":row,
                        "before":h.index.rows[key],"after":fingerprint(&row)?});
                }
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
            if fault != "no_forward" {
                let ids: &[i64] = match fault {
                    "missing_rowid" => &[],
                    "extra_rowid" => &[2, 3],
                    "occupied_rowid" | "rollback" => &[1],
                    _ => &[2],
                };
                h.save_forward(seq, &bytes, ids)?;
            }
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
            assert_eq!(
                s.db.query_row("SELECT principal FROM actors WHERE id='local'", [], |r| {
                    r.get::<_, String>(0)
                })?,
                h.owner()
            );
        }
        Ok(())
    }
}

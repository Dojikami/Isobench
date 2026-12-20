//! Recovery entries use logical keys and exact values. The independent
//! replay copy also records the rowid of each final row in entry order.
use super::{Change, fingerprint};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, hooks::Action, types::ValueRef};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

// Recovery entries use two lowercase digits per byte. Avoid a separate
// formatting operation for every byte while the writer holds the transaction.
fn blob_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(2 * bytes.len());
    for &byte in bytes {
        hex.push(HEX[(byte >> 4) as usize] as char);
        hex.push(HEX[(byte & 15) as usize] as char);
    }
    hex
}

// Controller transactions use ordinary INSERT, UPDATE and targeted DELETE
// on rowid tables. SQLite can omit update-hook notifications for implicit
// REPLACE deletions and a DELETE with no WHERE clause (truncate optimization).
// Those statements would require a full rescan or different tracking before
// use. Initialization and schema migrations already use a full snapshot.
#[derive(Default)]
pub(super) struct Dirty {
    rows: BTreeMap<String, BTreeSet<i64>>,
    updates: BTreeSet<(String, i64)>,
    deletes: BTreeSet<String>,
}

impl Dirty {
    pub(super) fn record(&mut self, action: Action, table: &str, row: i64) {
        self.rows.entry(table.into()).or_default().insert(row);
        match action {
            Action::SQLITE_UPDATE => {
                self.updates.insert((table.into(), row));
            }
            Action::SQLITE_DELETE => {
                self.deletes.insert(table.into());
            }
            _ => (),
        }
    }
}

type Hash = [u8; 32];

#[derive(Default)]
pub(super) struct Index {
    pub rows: BTreeMap<String, String>,
    keys: BTreeMap<(String, i64), String>,
    buckets: BTreeMap<u16, BTreeMap<Hash, String>>,
    leaves: BTreeMap<u16, Hash>,
    branches: BTreeMap<u8, Hash>,
}

// recovery/4 commits to the same complete key -> digest relation, in
// SHA-256(key) order. Two prefix levels bound rehashing to affected
// buckets and their ancestors. Internal entries have fixed widths.
impl Index {
    // Finish publication after a crash, when the writer's transaction-local
    // observation is gone. The database has already passed full verification.
    pub(super) fn rowids(&self, changes: &[Change]) -> Result<Vec<i64>> {
        let ids: BTreeMap<_, _> = self.keys.iter().map(|((_, id), key)| (key, *id)).collect();
        changes
            .iter()
            .filter(|c| c.after.is_some())
            .map(|c| ids.get(&c.key).copied().context("missing replay row"))
            .collect()
    }

    // Historical logical roots intentionally omit physical rowids. Several
    // projections use insertion order, so pin the target ordering separately.
    pub(super) fn order(&self) -> String {
        let mut h = Sha256::new_with_prefix(b"row-order/1");
        for ((table, id), key) in &self.keys {
            if table != "sqlite_schema" {
                h.update(id.to_be_bytes());
                h.update(Sha256::digest(key));
            }
        }
        format!("{:x}", h.finalize())
    }

    pub fn rebuild(&mut self) {
        self.buckets.clear();
        self.leaves.clear();
        self.branches.clear();
        let mut dirty = BTreeSet::new();
        for (key, sha) in &self.rows {
            let k: Hash = Sha256::digest(key).into();
            let prefix = u16::from_be_bytes([k[0], k[1]]);
            self.buckets
                .entry(prefix)
                .or_default()
                .insert(k, sha.clone());
            dirty.insert(prefix);
        }
        self.refresh(dirty);
    }
    pub fn apply(&mut self, changes: &[Change]) {
        let mut dirty = BTreeSet::new();
        for change in changes {
            let k: Hash = Sha256::digest(&change.key).into();
            let prefix = u16::from_be_bytes([k[0], k[1]]);
            let bucket = self.buckets.entry(prefix).or_default();
            if let Some(sha) = &change.after {
                self.rows.insert(change.key.clone(), sha.clone());
                bucket.insert(k, sha.clone());
            } else {
                self.rows.remove(&change.key);
                bucket.remove(&k);
            }
            dirty.insert(prefix);
        }
        self.refresh(dirty);
    }
    fn refresh(&mut self, dirty: BTreeSet<u16>) {
        let mut branches = BTreeSet::new();
        for i in dirty {
            let mut h = Sha256::new_with_prefix(b"rows/1");
            let bucket = &self.buckets[&i];
            if bucket.is_empty() {
                self.leaves.remove(&i);
            } else {
                for (key, sha) in bucket {
                    h.update(key);
                    h.update(sha);
                }
                self.leaves.insert(i, h.finalize().into());
            }
            branches.insert((i >> 8) as u8);
        }
        for i in branches {
            let first = u16::from(i) << 8;
            let mut entries = self.leaves.range(first..=first + 255).peekable();
            if entries.peek().is_none() {
                self.branches.remove(&i);
                continue;
            }
            let mut h = Sha256::new_with_prefix(b"branch/1");
            for (prefix, hash) in entries {
                h.update(prefix.to_be_bytes());
                h.update(hash);
            }
            self.branches.insert(i, h.finalize().into());
        }
    }
    pub fn root(&self) -> String {
        let mut h = Sha256::new_with_prefix(b"state/1");
        for (i, hash) in &self.branches {
            h.update([*i]);
            h.update(hash);
        }
        format!("{:x}", h.finalize())
    }
}

pub(super) fn snapshot(
    db: &Connection,
    prior: &mut Index,
    dirty: Option<&Dirty>,
) -> Result<Vec<Change>> {
    Ok(snapshot_ordered(db, prior, dirty)?.0)
}

pub(super) fn snapshot_ordered(
    db: &Connection,
    prior: &mut Index,
    dirty: Option<&Dirty>,
) -> Result<(Vec<Change>, Vec<i64>)> {
    let tables = if let Some(dirty) = dirty {
        dirty.rows.keys().cloned().collect::<Vec<_>>()
    } else {
        let mut s=db.prepare("SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name!='history' ORDER BY name")?;
        let mut tables = s
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        tables.push("sqlite_schema".into());
        tables
    };
    let mut changes = vec![];
    let mut rowids = vec![];
    let mut seen = BTreeSet::new();
    let mut removed = BTreeSet::new();
    if dirty.is_none() {
        prior.keys.clear();
    }
    for table in &tables {
        ensure!(
            table
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_'),
            "unexpected schema"
        );
        let pk = if table == "sqlite_schema" {
            vec!["type".to_owned(), "name".to_owned()]
        } else {
            let mut s =
                db.prepare_cached("SELECT name FROM pragma_table_info(?) WHERE pk>0 ORDER BY pk")?;
            s.query_map([table], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        ensure!(!pk.is_empty(), "table missing key");
        let filter = if dirty.is_some() {
            "WHERE rowid=?"
        } else {
            "ORDER BY rowid"
        };
        let mut s = db.prepare_cached(&format!(r#"SELECT rowid,* FROM "{table}" {filter}"#))?;
        let names: Vec<String> = s
            .column_names()
            .into_iter()
            .skip(1)
            .map(String::from)
            .collect();
        let mut absent = Vec::new();
        // SQLite's update hook reports only the destination of a rowid
        // (including INTEGER PRIMARY KEY) move. If an UPDATE can have used
        // a new or vacated slot, check old slots for the missing source.
        let mut check = BTreeSet::new();
        if let Some(dirty) = dirty
            && dirty.updates.iter().any(|k| {
                &k.0 == table && (dirty.deletes.contains(table) || !prior.keys.contains_key(k))
            })
        {
            check.extend(
                prior
                    .keys
                    .range((table.clone(), i64::MIN)..=(table.clone(), i64::MAX))
                    .map(|((_, id), _)| *id),
            );
        }
        let mut collect = |r: &rusqlite::Row<'_>| -> Result<()> {
            let mut row = serde_json::Map::new();
            for (i, name) in names.iter().enumerate() {
                if table == "sqlite_schema" && name == "rootpage" {
                    continue;
                }
                let v = match r.get_ref(i + 1)? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(n) => json!(n.to_string()),
                    ValueRef::Text(t) => json!(std::str::from_utf8(t)?),
                    ValueRef::Blob(b) => json!({"hex":blob_hex(b)}),
                    ValueRef::Real(_) => bail!("inexact recovery value"),
                };
                row.insert(name.clone(), v);
            }
            let key =
                serde_json::to_string(&(table, pk.iter().map(|k| &row[k]).collect::<Vec<_>>()))?;
            let row = Value::Object(row);
            let sha = fingerprint(&row)?;

            ensure!(seen.insert(key.clone()), "duplicate row identity");
            let id = r.get(0)?;
            let old = prior.keys.insert((table.clone(), id), key.clone());
            let moved = dirty.is_some() && old.as_ref() != Some(&key);
            if let Some(old) = old {
                removed.insert(old);
            }
            // A delete and reinsert can leave the same key and bytes at a
            // different rowid. It is still a change for ordered projections.
            if moved || prior.rows.get(&key) != Some(&sha) {
                rowids.push(id);
                changes.push(Change {
                    before: prior.rows.get(&key).cloned(),
                    key,
                    after: Some(sha),
                    row: Some(row),
                });
            }
            Ok(())
        };
        if let Some(dirty) = dirty {
            for id in dirty.rows[table].union(&check) {
                if let Some(row) = s.query([id])?.next()? {
                    collect(row)?;
                } else {
                    absent.push(*id);
                }
            }
            for id in absent {
                if let Some(old) = prior.keys.remove(&(table.clone(), id)) {
                    removed.insert(old);
                }
            }
        } else {
            let mut rows = s.query([])?;
            while let Some(row) = rows.next()? {
                collect(row)?;
            }
        }
    }
    if dirty.is_none() {
        removed.extend(prior.rows.keys().filter(|k| !seen.contains(*k)).cloned());
    }
    for key in removed.difference(&seen) {
        if let Some(sha) = prior.rows.get(key) {
            changes.push(Change {
                key: key.clone(),
                before: Some(sha.clone()),
                after: None,
                row: None,
            });
        }
    }
    Ok((changes, rowids))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blob_encoding_matches_historical_rows() {
        assert_eq!(blob_hex(&[]), "");
        let bytes: Vec<u8> = (0..=255).collect();
        let historical: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(blob_hex(&bytes), historical);
    }

    #[test]
    fn point_changes_match_a_rebuild_after_deletion_and_rowid_reuse() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE t(k TEXT PRIMARY KEY, v INTEGER) STRICT;
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<1024)
            INSERT INTO t SELECT printf('name%d',i),i FROM n;",
        )?;
        let mut index = Index::default();
        let initial = snapshot(&db, &mut index, None)?;
        index.apply(&initial);
        let mut dirty = Dirty::default();
        for id in [1, 2, 3, 4, 1024] {
            dirty.record(Action::SQLITE_UPDATE, "t", id);
        }
        db.execute_batch(
            "UPDATE t SET v=7 WHERE rowid=1;
            UPDATE t SET k='new' WHERE rowid=2;
            SAVEPOINT s; UPDATE t SET v=9 WHERE rowid=4; ROLLBACK TO s; RELEASE s;
            DELETE FROM t WHERE rowid IN (3,1024);
            INSERT INTO t VALUES('other',42)",
        )?;
        let (delta, ids) = snapshot_ordered(&db, &mut index, Some(&dirty))?;
        assert_eq!(delta.len(), 6);
        assert_eq!(ids, [1, 2, 1024]);
        index.apply(&delta);
        let mut check = Index::default();
        let all = snapshot(&db, &mut check, None)?;
        check.apply(&all);
        assert_eq!(index.rows, check.rows);
        assert_eq!(index.root(), check.root());
        assert_eq!(index.keys, check.keys);
        assert_eq!(check.rowids(&delta)?, ids);
        Ok(())
    }
}

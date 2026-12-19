//! Expand only after checking the product. Preserve input order, including rejected rows.
use super::Spec;
use crate::catalog::config::{self, Fields, Restrictions, Values};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Axis {
    pub(super) field: String,
    values: Vec<Value>,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Exclusion {
    when: Values,
    reason: String,
}
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Row {
    pub combination: usize,
    pub settings: Values,
    origins: BTreeMap<String, String>,
    pub excluded: Vec<String>,
    pub repetitions: Vec<usize>,
    pub configuration: String,
}
impl Row {
    fn put(&mut self, name: &str, value: &Value, source: &str) {
        self.settings.insert(name.into(), value.clone());
        self.origins.insert(name.into(), source.into());
    }
}

pub fn expand(
    spec: &Spec,
    fields: &Fields,
    defaults: &Values,
    settings: &Values,
    limits: [&Restrictions; 2],
) -> Result<Vec<Row>> {
    ensure!(
        (1..=64).contains(&spec.repetitions) && spec.axes.len() <= 8 && spec.exclude.len() <= 64,
        "invalid repetition, axis or exclusion count"
    );
    config::layer(fields, &spec.overrides, &Restrictions::new())?;
    let mut base = Row::default();
    for (name, f) in fields {
        if let Some(value) = &f.default {
            base.put(name, value, "schema");
        }
    }
    for (values, source) in [
        (defaults, "benchmark"),
        (settings, "profile"),
        (&spec.overrides, "override"),
    ] {
        for (name, value) in values {
            base.put(name, value, source);
        }
    }
    let mut count = 1;
    let mut axes = BTreeSet::new();
    for axis in &spec.axes {
        let k = &axis.field;
        ensure!(
            axes.insert(k) && !spec.overrides.contains_key(k),
            "ambiguous axis {k}"
        );
        config::choices(k, config::field(fields, k)?, &axis.values)?;
        count *= axis.values.len();
        ensure!((1..=64).contains(&count), "empty or oversized matrix");
    }
    for e in &spec.exclude {
        ensure!(
            !e.reason.trim().is_empty() && e.reason.len() <= 256 && !e.when.is_empty(),
            "invalid exclusion"
        );
        for (key, value) in &e.when {
            ensure!(
                spec.axes
                    .iter()
                    .any(|a| a.field == *key && a.values.contains(value)),
                "unknown exclusion coordinate {key}"
            );
        }
    }
    for (name, f) in fields {
        if !base.settings.contains_key(name) && !axes.contains(name) {
            let mut permitted = (!f.options.is_empty()).then_some(f.options.clone());
            for allowed in limits.iter().filter_map(|l| l.get(name)) {
                permitted
                    .get_or_insert_with(|| allowed.clone())
                    .retain(|v| allowed.contains(v));
            }
            anyhow::bail!(
                "required setting {name}, permitted {}",
                permitted.map_or_else(
                    || "any value of the declared type".into(),
                    |v| serde_json::json!(v).to_string()
                )
            );
        }
    }
    let mut rows = vec![];
    let mut total = 0;
    for n in 0..count {
        let mut row = base.clone();
        row.combination = n + 1;
        let mut stride = count;
        for a in &spec.axes {
            stride /= a.values.len();
            row.put(&a.field, &a.values[n / stride % a.values.len()], "axis");
        }
        for (source, allowed) in ["benchmark", "profile"].into_iter().zip(limits) {
            for (key, options) in allowed {
                if !options.contains(&row.settings[key]) {
                    row.excluded.push(format!("{source} constraint on {key}"));
                }
            }
        }
        for e in &spec.exclude {
            if e.when.iter().all(|(k, v)| row.settings[k] == *v) {
                row.excluded.push(e.reason.clone());
            }
        }
        if row.excluded.is_empty() {
            row.repetitions = (1..=spec.repetitions).collect();
        }
        total += serde_json::to_vec(&row)?.len();
        ensure!(total <= 512 * 1024, "oversized expansion");
        rows.push(row);
    }
    ensure!(
        rows.iter().any(|r| r.excluded.is_empty()),
        "all combinations excluded by constraints or rules: {:?}",
        rows[0].excluded
    );
    Ok(rows)
}

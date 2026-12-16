//! Fields are the unit of replacement. A list or opaque object is a single value.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use wire::id;

pub type Values = BTreeMap<String, Value>;
pub type Fields = BTreeMap<String, Field>;
pub type Restrictions = BTreeMap<String, Vec<Value>>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    #[serde(rename = "type")]
    kind: Kind,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default)]
    pub default: Option<Value>,
    #[serde(default)]
    pub options: Vec<Value>,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Text,
    Integer,
    Decimal,
    Boolean,
    List,
    Object,
}

// Exact decimal strings have a single spelling. Never round through f64.
fn decimal(value: &str) -> bool {
    let unsigned = value.strip_prefix('-').unwrap_or(value);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    !whole.is_empty()
        && (whole == "0" || !whole.starts_with('0'))
        && whole.bytes().all(|b| b.is_ascii_digit())
        && (!unsigned.contains('.')
            || (!fraction.is_empty()
                && !fraction.ends_with('0')
                && fraction.bytes().all(|b| b.is_ascii_digit())))
        && value != "-0"
}

impl Field {
    pub fn check(&self, name: &str, value: &Value) -> Result<()> {
        let scalar = if let Some(unit) = &self.unit {
            ensure!(
                value
                    .as_object()
                    .is_some_and(|v| v.len() == 2 && v.contains_key("value"))
                    && value["unit"].as_str() == Some(unit),
                "incompatible unit for {name}, expected {unit}"
            );
            &value["value"]
        } else {
            value
        };
        let valid = match self.kind {
            Kind::Text => scalar.is_string(),
            Kind::Boolean => scalar.is_boolean(),
            Kind::Integer => scalar.as_i64().is_some_and(|i| i.unsigned_abs() < 1 << 53),
            Kind::Decimal => scalar.as_str().is_some_and(decimal),
            Kind::List => scalar.is_array(),
            Kind::Object => scalar.is_object(),
        };
        ensure!(valid, "invalid type for {name}, expected {:?}", self.kind);
        ensure!(
            self.options.is_empty() || self.options.contains(value),
            "invalid choice for {name}, permitted {:?}",
            self.options
        );
        Ok(())
    }
}
#[cfg(test)]
#[test]
fn exact_decimals_have_one_spelling() {
    for valid in ["0", "1", "-1", "0.7", "-0.01", "99999999999999999999999.9"] {
        assert!(decimal(valid));
    }
    for invalid in [
        "", "-0", "00", "0.", ".5", "1.00", "03.01", "-0.0", "+1", "1e2", "NaN", "1.2.3", " 1",
    ] {
        assert!(!decimal(invalid));
    }
}
pub fn validate(fields: &Fields) -> Result<()> {
    ensure!(fields.len() <= 64, "too many settings");
    for (name, f) in fields {
        ensure!(
            id(name)
                && f.unit
                    .as_ref()
                    .is_none_or(|u| id(u) && matches!(f.kind, Kind::Integer | Kind::Decimal)),
            "invalid setting or unit"
        );
        choices(name, f, &f.options)?;
        if let Some(value) = &f.default {
            f.check(name, value)?;
        }
    }
    Ok(())
}
pub fn field<'a>(fields: &'a Fields, name: &str) -> Result<&'a Field> {
    fields
        .get(name)
        .ok_or_else(|| anyhow::anyhow!("unknown setting {name}"))
}
pub fn choices(name: &str, field: &Field, options: &[Value]) -> Result<()> {
    ensure!(options.len() <= 64, "too many options for {name}");
    for (i, value) in options.iter().enumerate() {
        field.check(name, value)?;
        ensure!(!options[..i].contains(value), "duplicate option for {name}");
    }
    Ok(())
}
pub fn layer(fields: &Fields, values: &Values, restrictions: &Restrictions) -> Result<()> {
    for (name, v) in values {
        field(fields, name)?.check(name, v)?;
    }
    for (name, allowed) in restrictions {
        ensure!(!allowed.is_empty(), "empty restriction on {name}");
        choices(name, field(fields, name)?, allowed)?;
    }
    Ok(())
}

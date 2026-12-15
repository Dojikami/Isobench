//! Table/1 has no names to resolve, data-dependent jumps or external effects.
//! An instruction never increases the row count. Keep width even on empty tables.
use super::Table;
use serde_json::Value;
use std::collections::BTreeMap;

type Fault = &'static str;
const INVALID: Fault = "invalid";
pub(super) const LIMIT: i64 = 1_000_000_000;
const WIDTH: usize = 12;

fn bounded(n: i64) -> Result<i64, Fault> {
    if (-LIMIT..=LIMIT).contains(&n) {
        Ok(n)
    } else {
        Err("overflow")
    }
}

pub(super) struct Action {
    pub verb: String,
    steps: Vec<Value>,
}
impl Action {
    pub fn parse(raw: &str) -> Option<Self> {
        // The wire alphabet excludes objects, escapes, and alternate number encodings.
        if raw.len() > 4096
            || raw.contains("-0")
            || raw
                .split(|c: char| !c.is_ascii_digit())
                .any(|n| n.len() > 10)
            || raw
                .as_bytes()
                .windows(2)
                .any(|p| p[0].is_ascii_digit() && p[1] == b'e')
            || raw.matches('[').count() > 13
            || !raw.bytes().all(|c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || b"[]\", -\t\r\n".contains(&c)
            })
        {
            return None;
        }
        let mut steps: Vec<Value> = serde_json::from_str(raw).ok()?;
        if !(2..=13).contains(&steps.len()) {
            return None;
        }
        let verb = steps.remove(0);
        let verb = verb.as_str()?;
        matches!(verb, "test" | "preview" | "submit").then(|| Self {
            verb: verb.into(),
            steps,
        })
    }

    pub fn run(&self, input: &Table, mut width: usize) -> Result<Table, Fault> {
        let mut rows = input.clone();
        for step in &self.steps {
            let args = step.as_array().ok_or(INVALID)?;
            let col = |v: &Value| {
                v.as_u64()
                    .filter(|&n| n < width as u64)
                    .map(|n| n as usize)
                    .ok_or(INVALID)
            };
            let op = args.first().and_then(Value::as_str).ok_or(INVALID)?;
            match (op, &args[1..]) {
                ("where", [i, cmp, k]) => {
                    let i = col(i)?;
                    let k = k.as_i64().filter(|&n| bounded(n).is_ok()).ok_or(INVALID)?;
                    let pred: fn(i64, i64) -> bool = match cmp.as_str() {
                        Some("eq") => |a, b| a == b,
                        Some("ne") => |a, b| a != b,
                        Some("lt") => |a, b| a < b,
                        Some("le") => |a, b| a <= b,
                        Some("gt") => |a, b| a > b,
                        Some("ge") => |a, b| a >= b,
                        _ => return Err(INVALID),
                    };
                    rows.retain(|r| pred(r[i], k))
                }
                ("derive", [f, i, j]) if width < WIDTH => {
                    let (i, j) = (col(i)?, col(j)?);
                    let compute: fn(i64, i64) -> i64 = match f.as_str() {
                        Some("add") => |a, b| a + b,
                        Some("sub") => |a, b| a - b,
                        Some("mul") => |a, b| a * b,
                        _ => return Err(INVALID),
                    };
                    for r in &mut rows {
                        r.push(bounded(compute(r[i], r[j]))?)
                    }
                    width += 1;
                }
                ("group", [key, f, i]) => {
                    let (key, i) = (col(key)?, col(i)?);
                    let agg = f
                        .as_str()
                        .filter(|&x| matches!(x, "count" | "sum" | "min" | "max"))
                        .ok_or(INVALID)?;
                    let mut groups = BTreeMap::new();
                    for r in &rows {
                        let seed = if matches!(agg, "sum" | "count") {
                            0
                        } else {
                            r[i]
                        };
                        let n = groups.entry(r[key]).or_insert(seed);
                        *n = match agg {
                            "sum" => *n + r[i],
                            "count" => *n + 1,
                            "min" => (*n).min(r[i]),
                            "max" => (*n).max(r[i]),
                            _ => unreachable!(),
                        };
                    }
                    rows = groups
                        .into_iter()
                        .map(|(k, v)| Ok(vec![k, bounded(v)?]))
                        .collect::<Result<_, Fault>>()?;
                    width = 2;
                }
                ("sort", [i, dir]) => {
                    let i = col(i)?;
                    match dir.as_str() {
                        Some("asc") => rows.sort_by_key(|r| r[i]),
                        Some("desc") => rows.sort_by_key(|r| -r[i]),
                        _ => return Err(INVALID),
                    }
                }
                ("select", fields) if (1..=WIDTH).contains(&fields.len()) => {
                    let indices = fields.iter().map(col).collect::<Result<Vec<_>, _>>()?;
                    width = indices.len();
                    for r in &mut rows {
                        *r = indices.iter().map(|&i| r[i]).collect()
                    }
                }
                ("take", [n]) => {
                    let count = n.as_u64().filter(|n| (1..=64).contains(n)).ok_or(INVALID)?;
                    rows.truncate(count as usize);
                }
                _ => return Err(INVALID),
            }
        }
        Ok(rows)
    }
}

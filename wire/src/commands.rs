//! Local controller protocol. Method/1 and historical evidence keep their original encodings.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{Read, Write};

pub const FRAME: usize = 1024 * 1024;

macro_rules! identifier {
    ($($name:ident),*)=>{$(
        #[derive(Clone,Debug,Eq,PartialEq,Ord,PartialOrd,Deserialize,Serialize)]
        #[serde(try_from="String")]
        pub struct $name(String);
        impl TryFrom<String> for $name {
            type Error=&'static str;
            fn try_from(v:String)->Result<Self,Self::Error>{
                if v.len()==32 && v.bytes().all(|c| c.is_ascii_hexdigit()&&!c.is_ascii_uppercase()){
                    Ok(Self(v))
                }else{Err(concat!("invalid ",stringify!($name)))}
            }
        }
        impl std::str::FromStr for $name {
            type Err=&'static str;
            fn from_str(s:&str)->Result<Self,Self::Err>{Self::try_from(s.to_owned())}
        }
        impl $name{pub fn as_str(&self)->&str{&self.0}}
    )*}
}
identifier!(
    CommandId,
    ExperimentId,
    PlannedRunId,
    RunId,
    ActivityId,
    AssignmentId,
    EvaluationId,
    OperationId,
    ObligationId
);

/// Logical task names retain their workload-defined spelling.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct TaskId(String);
impl TryFrom<String> for TaskId {
    type Error = &'static str;
    fn try_from(name: String) -> Result<Self, Self::Error> {
        if crate::id(&name) {
            Ok(Self(name))
        } else {
            Err("invalid task id")
        }
    }
}
impl TaskId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Command {
    pub command_id: CommandId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_behalf_of: Option<String>,
    pub request: Action,
}

/// Narrow a normal resume to one original direct-load coordinate.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LoadStep {
    Offer(RunId),
    Finish(RunId),
}
impl LoadStep {
    // Only an omitted selector allows an untargeted resume. An explicit
    // null must never broaden a finish request to include execution.
    fn selected<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Self>, D::Error> {
        Self::deserialize(d).map(Some)
    }

    pub fn steps(&self) -> u16 {
        match self {
            // Publish the sealed submission to close the workload's
            // activity budget before offering another coordinate.
            Self::Offer(_) => 2,
            Self::Finish(_) => 3,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "schema", deny_unknown_fields)]
pub enum Action {
    #[serde(rename = "experiment.start/1")]
    Start {
        input: Value,
        key: Value,
        expect: Option<String>,
        work_funding: String,
        evaluation_funding: String,
    },
    #[serde(rename = "experiment.replicate/1")]
    Replicate {
        source: ExperimentId,
        expect: String,
        work_funding: String,
        evaluation_funding: String,
    },
    #[serde(rename = "measurement.apply/1")]
    Measure {
        experiment: ExperimentId,
        change: Value,
    },
    #[serde(rename = "optimization.apply/1")]
    Optimize { change: Value },
    #[serde(rename = "analysis.create/1")]
    Analyze {
        experiment: ExperimentId,
        specification: Value,
    },
    #[serde(rename = "experiment.resume/1")]
    Resume {
        experiment: ExperimentId,
        steps: u16,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "LoadStep::selected"
        )]
        load: Option<LoadStep>,
    },
    #[serde(rename = "evaluation.request/1")]
    Reassess {
        experiment: ExperimentId,
        run: RunId,
        previous: EvaluationId,
        target: String,
        kind: String,
        reason: String,
        funding: String,
    },
    #[serde(rename = "evaluation.resume/1")]
    Evaluate {
        experiment: ExperimentId,
        evaluation: EvaluationId,
        steps: u16,
    },
    #[serde(rename = "evaluation.cancel/1")]
    CancelEvaluation {
        experiment: ExperimentId,
        evaluation: EvaluationId,
    },
    #[serde(rename = "experiment.cancel/1")]
    Cancel { experiment: ExperimentId },
    #[serde(rename = "inference.reconcile/1")]
    Reconcile {
        experiment: ExperimentId,
        operation: OperationId,
    },
    #[serde(rename = "experiment.retry/1")]
    Retry {
        experiment: ExperimentId,
        run: RunId,
    },
    #[serde(rename = "experiment.conclude/1")]
    Conclude {
        experiment: ExperimentId,
        findings: String,
    },
    #[serde(rename = "obligation.record/1")]
    Charge {
        experiment: ExperimentId,
        operation: OperationId,
        unit: String,
        amount: String,
        source: String,
    },
    #[serde(rename = "obligation.settle/1")]
    Settle {
        experiment: ExperimentId,
        obligation: ObligationId,
        evidence: String,
    },
}

// RFC 8785 restricted to the interoperable integer subset. Use strings for
// exact decimals, wide counters and amounts. Object ordering uses UTF-16.
pub fn canonical(v: &Value) -> Result<Vec<u8>> {
    fn visit(v: &Value, out: &mut Vec<u8>, depth: usize) -> Result<()> {
        ensure!(depth <= 48, "nesting limit");
        match v {
            Value::Object(m) => {
                let mut keys: Vec<_> = m.keys().collect();
                keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
                out.push(b'{');
                for (i, k) in keys.into_iter().enumerate() {
                    if i > 0 {
                        out.push(b',');
                    }
                    serde_json::to_writer(&mut *out, k)?;
                    out.push(b':');
                    visit(&m[k], out, depth + 1)?;
                }
                out.push(b'}');
            }
            Value::Array(a) => {
                out.push(b'[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(b',');
                    }
                    visit(x, out, depth + 1)?;
                }
                out.push(b']');
            }
            Value::Number(n) => {
                ensure!(
                    n.as_i64().is_some_and(|i| i.unsigned_abs() < 1 << 53),
                    "use decimal strings for wide or fractional values"
                );
                serde_json::to_writer(out, n)?;
            }
            _ => serde_json::to_writer(out, v)?,
        }
        Ok(())
    }
    let mut out = vec![];
    visit(v, &mut out, 0)?;
    Ok(out)
}
pub fn decode(bytes: &[u8]) -> Result<(Command, String)> {
    ensure!(bytes.len() <= FRAME, "frame too large");
    let value: Value = crate::decode(bytes)?;
    let sha = crate::hash(&canonical(&value)?);
    Ok((serde_json::from_value(value)?, sha))
}
pub fn read(mut input: impl Read) -> Result<(Command, String)> {
    let mut size = [0; 4];
    input.read_exact(&mut size)?;
    let n = u32::from_be_bytes(size) as usize;
    ensure!((1..=FRAME).contains(&n), "invalid frame length");
    let mut bytes = vec![0; n];
    input.read_exact(&mut bytes)?;
    decode(&bytes)
}
pub fn write(mut output: impl Write, reply: &Value) -> Result<()> {
    let data = canonical(reply)?;
    ensure!(data.len() <= FRAME, "response too large");
    output.write_all(&(data.len() as u32).to_be_bytes())?;
    output.write_all(&data)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn canonical_order_and_exact_numbers() {
        let v = json!({"\u{e000}":"a","😀":"\n","a":[true,null,2]});
        assert_eq!(
            String::from_utf8(canonical(&v).unwrap()).unwrap(),
            "{\"a\":[true,null,2],\"😀\":\"\\n\",\"\u{e000}\":\"a\"}"
        );
        for v in [json!(1.5), json!(9007199254740992_u64)] {
            assert!(canonical(&v).is_err());
        }
        let mut v = Value::Null;
        for _ in 0..50 {
            v = json!([v]);
        }
        assert!(canonical(&v).is_err());
    }
    #[test]
    fn reject_bad_envelopes_before_use() {
        assert!(read(&[255u8; 4][..]).is_err());
        assert!(read(&[0, 0, 0, 2, 123][..]).is_err());
        let mut v = json!({"command_id":"a".repeat(32),"request":{"schema":"experiment.cancel/1","experiment":"b".repeat(32)}});
        let mut frame = vec![];
        write(&mut frame, &v).unwrap();
        assert_eq!(
            read(frame.as_slice()).unwrap().1,
            decode(&serde_json::to_vec_pretty(&v).unwrap()).unwrap().1
        );
        v["request"]["schema"] = json!("experiment.cancel/2");
        assert!(decode(&canonical(&v).unwrap()).is_err());
        assert!(decode(br#"{"a":1,"a":2}"#).is_err());
        assert!("bad".parse::<RunId>().is_err());
    }
}

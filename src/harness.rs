//! Agent session protocol. The protected transport selects a deployment,
//! while the runtime sees only the task and the two granted interfaces.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;
use wire::{Artifact, Generation, Item, Output, Plan, State, Submission, digest, hash};

// Omission preserves the original session/1 pin. An explicit null must
// never silently select a more permissive default.
fn supplied<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Runtime {
    schema: String,
    runtime: String,
    image_sha: String,
    context_bytes: usize,
    #[serde(
        default,
        deserialize_with = "supplied",
        skip_serializing_if = "Option::is_none"
    )]
    workspace_bytes: Option<usize>,
    #[serde(
        default,
        deserialize_with = "supplied",
        skip_serializing_if = "Option::is_none"
    )]
    max_calls: Option<usize>,
    #[serde(
        default,
        deserialize_with = "supplied",
        skip_serializing_if = "Option::is_none"
    )]
    duration_ms: Option<u64>,
    #[serde(
        default,
        deserialize_with = "supplied",
        skip_serializing_if = "Option::is_none"
    )]
    turn_ms: Option<u64>,
    #[serde(
        default,
        deserialize_with = "supplied",
        skip_serializing_if = "Option::is_none"
    )]
    inference_format: Option<String>,
}

impl Runtime {
    pub fn native(&self) -> bool {
        self.inference_format.as_deref() == Some("native")
    }
    fn workspace_bytes(&self) -> usize {
        self.workspace_bytes.unwrap_or(32768)
    }
    pub fn max_calls(&self) -> usize {
        self.max_calls.unwrap_or(64)
    }
    pub fn duration(&self) -> Duration {
        Duration::from_millis(self.duration_ms.unwrap_or(300_000))
    }
    pub fn turn(&self) -> Duration {
        self.turn_ms
            .map(Duration::from_millis)
            .unwrap_or_else(|| Duration::from_secs(10).min(self.duration()))
    }
    pub fn pin(&self) -> Result<String> {
        ensure!(
            self.schema == "agent.session/1"
                && wire::id(&self.runtime)
                && crate::catalog::sha(&self.image_sha)
                && (1..=32768).contains(&self.context_bytes)
                && (1..=32768).contains(&self.workspace_bytes())
                && (1..=64).contains(&self.max_calls())
                && self.duration() <= Duration::from_secs(300)
                && !self.turn().is_zero()
                && self.turn() <= self.duration()
                && (self.inference_format.is_none() || self.native()),
            "invalid runtime binding"
        );
        digest(self)
    }
}

pub struct Workspace<'a> {
    task: &'a wire::Task,
    file: &'a str,
    instructions: &'a str,
    initial: &'a str,
}

// Team deployments reserve a namespace on the existing serial tool pipe.
// The actor and its grants are never part of this workload-controlled input.
#[derive(Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Coordination {
    Send {
        peer: String,
        key: String,
        text: String,
    },
    Wait {
        peer: String,
        key: String,
        timeout_ms: u64,
    },
    Ready {
        peer: String,
        key: String,
    },
}

impl Coordination {
    pub fn parse(team: bool, output: &Output) -> Result<Option<Self>> {
        if team
            && let Output::Tool(body) = output
            && body.starts_with("team/")
        {
            // Invalid team messages must never fall through to the tool service.
            let data = body
                .strip_prefix("team/1 ")
                .context("unsupported team call")?;
            let request: Self = wire::decode(data.as_bytes())?;
            request.validate()?;
            return Ok(Some(request));
        }
        Ok(None)
    }

    pub fn validate(&self) -> Result<()> {
        let (peer, key) = match self {
            Self::Send { peer, key, text } => {
                ensure!(
                    (1..=4096).contains(&text.len())
                        && crate::preservation::permitted(text.as_bytes()),
                    "invalid team payload"
                );
                (peer, key)
            }
            Self::Wait {
                peer,
                key,
                timeout_ms,
            } => {
                ensure!((1..=30_000).contains(timeout_ms), "invalid team wait");
                (peer, key)
            }
            Self::Ready { peer, key } => (peer, key),
        };
        ensure!(wire::id(peer) && wire::id(key), "invalid team address");
        Ok(())
    }
}

impl<'a> Workspace<'a> {
    pub fn open(plan: &'a Plan) -> Result<Self> {
        let [task] = plan.tasks.as_slice() else {
            bail!("one workspace task required")
        };
        let [file] = task.outputs.as_slice() else {
            bail!("one workspace deliverable required")
        };
        let instructions = task.input["instructions"]
            .as_str()
            .context("missing instructions")?;
        let initial = task.input["initial"].as_str().context("missing seed")?;
        ensure!(
            task.needs.is_empty()
                && wire::id(file)
                && !file.ends_with('.')
                && task.input.as_object().is_some_and(|m| m.len() == 2)
                && !instructions.trim().is_empty()
                && instructions.len() <= 8192
                && initial.len() <= 32768,
            "invalid workspace"
        );
        Ok(Self {
            task,
            file,
            instructions,
            initial,
        })
    }

    pub fn check_seed(&self, runtime: &Runtime) -> Result<()> {
        ensure!(
            self.initial.len() <= runtime.workspace_bytes(),
            "workspace seed exceeds limit"
        );
        Ok(())
    }

    pub fn start(&self, runtime: &Runtime, model: &str, limit: u32, tool: &str) -> Result<Value> {
        self.check_seed(runtime)?;
        Ok(json!({"schema":"workspace.start/1","initial":self.initial,
            "start":{"schema":"agent.start/1","instructions":self.instructions,"file":self.file,
            "model":model,"limit":limit,"context_bytes":runtime.context_bytes,"tool":tool}}))
    }

    // Only the independent workspace collector can send this frame.
    // The runtime's done indication carries neither bytes nor a verdict.
    pub fn handoff(
        &self,
        runtime: &Runtime,
        reply: &Value,
        operation: &str,
        seq: usize,
    ) -> Result<Output> {
        let body = reply["contents"].as_str().context("missing file")?;
        ensure!(
            body.len() <= runtime.workspace_bytes()
                && *reply
                    == json!({"schema":"workspace.handoff/1",
            "operation":operation,"seq":seq,"file":self.file,"contents":body,"sha256":hash(body.as_bytes())}),
            "invalid workspace handoff"
        );
        Ok(Output::Submission(Submission {
            events: vec![],
            items: vec![Item {
                task: self.task.id.clone(),
                state: State::Produced,
                inputs: vec![],
                artifacts: vec![Artifact {
                    name: self.file.into(),
                    bytes: body.as_bytes().to_vec(),
                }],
            }],
        }))
    }
}

impl Runtime {
    pub fn invoke(&self, reply: &Value, seq: usize, limit: u32) -> Result<Output> {
        let body = reply["body"].as_str().context("missing arguments")?;
        let action = reply["action"].as_str().context("missing action")?;
        ensure!(
            !body.is_empty()
                && body.len() <= 32768
                && *reply
                    == json!({"schema":"agent.invoke/1","seq":seq,"action":action,"body":body}),
            "invalid session call"
        );
        Ok(match action {
            "inference" if body.len() <= self.context_bytes => Output::Generate(Generation {
                prompt: body.into(),
                max_tokens: limit,
            }),
            "tool" => Output::Tool(body.into()),
            _ => bail!("unsupported session call"),
        })
    }
}

#[derive(Default)]
pub struct Progress {
    count: usize,
    pending: Vec<Value>,
}
impl Progress {
    pub fn observe(&mut self, reply: &Value, elapsed_us: u64) -> Result<()> {
        let phase = reply["phase"].as_str().context("missing progress")?;
        ensure!(
            self.count < 32
                && matches!(phase, "working" | "checking" | "editing")
                && *reply == json!({"schema":"agent.progress/1","phase":phase}),
            "invalid progress"
        );
        self.count += 1;
        self.pending
            .push(json!({"reported":phase,"received_us":elapsed_us}));
        Ok(())
    }
    // Keep the call and intent offsets in existing manifests stable.
    pub fn attach(&mut self, entry: &mut Value) {
        if !self.pending.is_empty() {
            entry["progress"] = Value::Array(std::mem::take(&mut self.pending));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn runtime() -> Runtime {
        serde_json::from_value(json!({"schema":"agent.session/1","runtime":"fixture",
            "image_sha":hash(b"fixture"),"context_bytes":8}))
        .unwrap()
    }

    #[test]
    fn session_defaults_preserve_the_original_pin() -> Result<()> {
        let r = runtime();
        let original = format!(
            r#"{{"schema":"agent.session/1","runtime":"fixture","image_sha":"{}","context_bytes":8}}"#,
            hash(b"fixture")
        );
        assert_eq!(r.pin()?, hash(original.as_bytes()));
        assert_eq!((r.workspace_bytes(), r.max_calls()), (32768, 64));
        assert_eq!(r.turn(), Duration::from_secs(10));
        assert_eq!(r.duration(), Duration::from_secs(300));
        assert!(!r.native());
        let mut limited = r.clone();
        limited.duration_ms = Some(100);
        assert_eq!(limited.turn(), Duration::from_millis(100));
        assert_ne!(r.pin()?, limited.pin()?);
        limited.turn_ms = Some(101);
        assert!(limited.pin().is_err());
        let mut body = serde_json::to_value(r)?;
        body["duration_ms"] = Value::Null;
        assert!(serde_json::from_value::<Runtime>(body).is_err());
        Ok(())
    }

    #[test]
    fn channel_selects_identity_and_service() {
        let r = runtime();
        let call = json!({"schema":"agent.invoke/1","seq":1,"action":"inference","body":"hello"});
        assert!(matches!(
            r.invoke(&call, 1, 4),
            Ok(Output::Generate(Generation { max_tokens: 4, .. }))
        ));
        assert!(r.invoke(&call, 2, 4).is_err());
        for field in [
            "actor",
            "tool",
            "destination",
            "model",
            "authorization",
            "operation",
            "events",
        ] {
            let mut v = call.clone();
            v[field] = json!("spoof");
            assert!(r.invoke(&v, 1, 4).is_err());
        }
        let mut v = call;
        v["body"] = json!("1234567é");
        assert!(r.invoke(&v, 1, 4).is_err());
    }

    #[test]
    fn team_namespace_is_scoped_and_rejects_ambiguous_or_unbounded_calls() -> Result<()> {
        let parse = |body: &str| Coordination::parse(true, &Output::Tool(format!("team/1 {body}")));
        let send = r#"{"action":"send","peer":"reviewer","key":"patch","text":"change"}"#;
        let prior = Output::Tool(format!("team/1 {send}"));
        assert!(Coordination::parse(false, &prior)?.is_none());
        for malformed in ["team/1", "team/2 {}"] {
            assert!(Coordination::parse(true, &Output::Tool(malformed.into())).is_err());
        }
        assert!(Coordination::parse(true, &Output::Tool("select 1".into()))?.is_none());
        assert_eq!(serde_json::to_string(&parse(send)?.unwrap())?, send);
        assert!(matches!(
            parse(r#"{"action":"ready","peer":"worker","key":"reply"}"#)?,
            Some(Coordination::Ready { .. })
        ));
        for ms in [0, 1, 30_000, 30_001] {
            let request = json!({"action":"wait","peer":"worker","key":"reply","timeout_ms":ms});
            assert_eq!(
                parse(&request.to_string()).is_ok(),
                matches!(ms, 1 | 30_000)
            );
        }
        for path in [
            r#"{"action":"ready","peer":"lead","peer":"other","key":"reply"}"#,
            r#"{"action":"ready","actor":"other","peer":"lead","key":"reply"}"#,
            r#"{"action":"ready","peer":"lead","key":"../private"}"#,
            r#"{"action":"send","peer":"lead","key":"file","text":"password=1"}"#,
            r#"{"action":"wait","peer":"lead","key":"file"}"#,
        ] {
            assert!(parse(path).is_err());
        }
        for n in [0, 2048, 2049] {
            assert_eq!(
                parse(&send.replace("change", &"é".repeat(n))).is_ok(),
                n == 2048
            );
        }
        Ok(())
    }

    #[test]
    fn handoff_is_scoped_and_data_only() -> Result<()> {
        let plan = serde_json::from_value(
            json!({"schema":"workload/2","method":"method","objective":"edit","config":{},
            "tasks":[{"id":"edit","needs":[],"outputs":["file"],"input":{"instructions":"edit","initial":"éé"}}]}),
        )?;
        let ws = Workspace::open(&plan)?;
        let mut r = runtime();
        r.workspace_bytes = Some(3);
        let frame = json!({"schema":"workspace.handoff/1","operation":"op","seq":2,"file":"file","contents":"done","sha256":hash(b"done")});
        assert!(ws.start(&r, "model", 10, "tool").is_err());
        assert!(ws.handoff(&r, &frame, "op", 2).is_err());
        r.workspace_bytes = Some(4);
        assert!(ws.start(&r, "model", 10, "tool").is_ok());
        assert!(ws.handoff(&r, &frame, "op", 2).is_ok());
        for key in [
            "operation",
            "file",
            "contents",
            "sha256",
            "seq",
            "events",
            "assessment",
        ] {
            let mut changed = frame.clone();
            changed[key] = json!("other");
            assert!(ws.handoff(&r, &changed, "op", 2).is_err());
        }
        Ok(())
    }

    #[test]
    fn progress_is_bounded_across_turns() -> Result<()> {
        let mut p = Progress::default();
        let event = json!({"schema":"agent.progress/1","phase":"working"});
        for i in 0..32 {
            p.observe(&event, i)?;
            let mut v = json!({});
            p.attach(&mut v);
            assert_eq!(v["progress"][0]["received_us"], i);
        }
        assert!(p.observe(&event, 33).is_err());
        Ok(())
    }
}

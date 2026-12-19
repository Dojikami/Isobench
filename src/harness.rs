//! Agent session protocol. The protected transport selects a deployment,
//! while the runtime sees only the task and the two granted interfaces.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wire::{Artifact, Generation, Item, Output, Plan, State, Submission, digest, hash};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Runtime {
    schema: String,
    runtime: String,
    image_sha: String,
    context_bytes: usize,
}

impl Runtime {
    pub fn pin(&self) -> Result<String> {
        ensure!(
            self.schema == "agent.session/1"
                && wire::id(&self.runtime)
                && crate::catalog::sha(&self.image_sha)
                && (1..=32768).contains(&self.context_bytes),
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

    pub fn start(&self, runtime: &Runtime, model: &str, limit: u32, tool: &str) -> Value {
        json!({"schema":"workspace.start/1","initial":self.initial,
            "start":{"schema":"agent.start/1","instructions":self.instructions,"file":self.file,
            "model":model,"limit":limit,"context_bytes":runtime.context_bytes,"tool":tool}})
    }

    // Only the independent workspace collector can send this frame.
    // The runtime's done indication carries neither bytes nor a verdict.
    pub fn handoff(&self, reply: &Value, operation: &str, seq: usize) -> Result<Output> {
        let body = reply["contents"].as_str().context("missing file")?;
        ensure!(
            body.len() <= 32768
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
    #[test]
    fn channel_selects_identity_and_service() {
        let r = Runtime {
            schema: "agent.session/1".into(),
            runtime: "fixture".into(),
            image_sha: hash(b"fixture"),
            context_bytes: 8,
        };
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
    fn handoff_is_scoped_and_data_only() -> Result<()> {
        let plan = serde_json::from_value(
            json!({"schema":"workload/2","method":"method","objective":"edit","config":{},
            "tasks":[{"id":"edit","needs":[],"outputs":["file"],"input":{"instructions":"edit","initial":""}}]}),
        )?;
        let ws = Workspace::open(&plan)?;
        let frame = json!({"schema":"workspace.handoff/1","operation":"op","seq":2,"file":"file","contents":"done","sha256":hash(b"done")});
        assert!(ws.handoff(&frame, "op", 2).is_ok());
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
            assert!(ws.handoff(&changed, "op", 2).is_err());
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

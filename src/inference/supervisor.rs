//! Independent, single-owner local supervisor. Its private control pipe
//! carries authority from the installation writer, never from the guest.
//! Every service effect requires both an unused unit of the assignment
//! and a current one-use confirmation over the same protected channel.
use super::*;
use crate::installation::{Adapter, ToolAdapter};
use std::{
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc,
};
use wire::commands::canonical;

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Allocation {
    parent: String,
    installation: String,
    generation: String,
    run: String,
    caller: String,
    module_sha: String,
    actor: String,
    experiment: String,
    activity: String,
    pub(super) chat: crate::installation::Inference,
    tool: Option<crate::installation::Tool>,
    requests: u32,
    calls: u32,
    pub(super) limit: u32,
}

impl Allocation {
    fn permits(&self, x: &Exchange, now: i64) -> bool {
        x.schema == "local.exchange/1"
            && x.installation == self.installation
            && x.generation == self.generation
            && x.caller == self.caller
            && x.module_sha == self.module_sha
            && x.actor == self.actor
            && x.target == self.experiment
            && x.activity
                .as_ref()
                .is_some_and(|a| a.as_str() == self.activity)
            && x.assignment.is_some()
            && x.issued > 0
            && x.issued <= now
            && now < x.expires
            && x.expires - x.issued <= 30
            && crate::catalog::sha(&x.authorization)
    }

    pub(super) fn call(&self, output: wire::Output) -> Result<Option<Call<'_>>> {
        Ok(match output {
            wire::Output::Generate(g) => Call::generation(&self.chat, self.limit.into(), g)?,
            wire::Output::Tool(body) if !body.is_empty() && body.len() <= 32768 => {
                let tool = self.tool.as_ref().context("missing tool")?;
                Some(Call {
                    action: "tool",
                    destination: &tool.destination,
                    adapter_sha: &tool.adapter_sha,
                    timeout_ms: tool.timeout_ms,
                    parameters: hash(body.as_bytes()),
                    body,
                })
            }
            _ => None,
        })
    }

    pub fn issue(db: &Connection, r: &Record, scope: &Exchange, parent: &str) -> Result<Self> {
        let chat = r
            .definition
            .pins
            .inference
            .clone()
            .context("missing model")?;
        let tool = r.definition.pins.tool.clone();
        let (requests, calls) = if let Some(t) = &tool {
            let requests=db.query_row("SELECT requests-(SELECT count(*) FROM inference_calls WHERE experiment=?1 AND allocation<>'returned')
                FROM inference_budgets WHERE experiment=?1 AND destination=?2",params![scope.target,chat.destination],|r|r.get::<_,u32>(0))?;
            let calls=db.query_row("SELECT calls-(SELECT count(*) FROM agent_calls WHERE experiment=?1 AND tool_allocation<>'returned')
                FROM tool_budgets WHERE experiment=?1 AND destination=?2",params![scope.target,t.destination],|r|r.get::<_,u32>(0))?;
            (requests.min(64), calls.min(64))
        } else {
            (1, 0)
        };
        Ok(Self {
            parent: parent.into(),
            installation: scope.installation.clone(),
            generation: scope.generation.clone(),
            run: r.run.clone(),
            caller: scope.caller.clone(),
            module_sha: scope.module_sha.clone(),
            actor: scope.actor.clone(),
            experiment: scope.target.clone(),
            activity: scope
                .activity
                .as_ref()
                .context("no activity")?
                .as_str()
                .to_owned(),
            chat,
            tool,
            requests,
            calls,
            limit: r.definition.plan.config["limit"]["value"]
                .as_u64()
                .context("missing limit")?
                .try_into()?,
        })
    }
}

struct Budget {
    plan: Allocation,
    requests: u32,
    calls: u32,
    started: Instant,
}
impl Budget {
    fn reserve(&mut self, offer: &Value, tool: bool) -> Result<()> {
        let p = &self.plan;
        let x: &Exchange = &serde_json::from_value(offer["exchange"].clone())?;
        let now = governance::now()?;
        ensure!(
            p.permits(x, now)
                && (p.tool.is_none() || offer["parameters_sha"] == x.request_sha)
                && self.started.elapsed() < Duration::from_secs(300)
                && self.calls + self.requests < 64
                && offer["run"] == p.run
                && offer["ownership"] == 1
                && offer["revision"] == 1
                && offer["requests"] == 1,
            "unbound assignment"
        );
        if tool {
            let t = p.tool.as_ref().context("no tool permission")?;
            ensure!(
                offer["schema"] == "tool.assign/1"
                    && offer["destination"] == t.destination
                    && offer["adapter_sha"] == t.adapter_sha
                    && offer["timeout_ms"] == t.timeout_ms
                    && self.calls < p.calls
                    && p.calls <= t.calls,
                "tool allocation exceeded"
            );
            self.calls += 1;
        } else {
            let c = &p.chat;
            ensure!(
                offer["schema"] == "chat.assign/1"
                    && offer["destination"] == c.destination
                    && offer["adapter_sha"] == c.adapter_sha
                    && offer["timeout_ms"] == c.timeout_ms
                    && offer["model"] == c.model
                    && offer["max_tokens"] == p.limit
                    && (1..=c.max_tokens).contains(&p.limit)
                    && self.requests < p.requests
                    && p.requests <= c.requests,
                "model allocation exceeded"
            );
            self.requests += 1;
        }
        Ok(())
    }
}

mod journal;
use journal::Journal;
pub use journal::{Checkpoint, verify_all, verify_operation};

#[derive(Default)]
struct Channels {
    chat: Option<(String, Session)>,
    tool: Option<(String, Session)>,
}
impl Channels {
    fn connect(
        &mut self,
        tool: bool,
        config: Value,
        allocation: &Allocation,
        deadline: Instant,
    ) -> Result<(Session, bool, String)> {
        let (program, args, persistent, sha) = if tool {
            let a: ToolAdapter = serde_json::from_value(config)?;
            let pin = a.pin()?;
            ensure!(Some(&pin) == allocation.tool.as_ref(), "tool changed");
            (a.program, a.args, a.persistent, pin.adapter_sha)
        } else {
            let a: Adapter = serde_json::from_value(config)?;
            let pin = a.pin()?;
            ensure!(pin == allocation.chat, "model changed");
            (a.program, a.args, a.persistent, pin.adapter_sha)
        };
        let cached = if tool {
            self.tool.take()
        } else {
            self.chat.take()
        };
        if let Some((key, s)) = cached
            && key == sha
            && persistent
        {
            return Ok((s, true, sha));
        }
        let mut session = Session::start(&program, &args)?;
        if tool {
            session.enable_cooperative_stop();
        }
        if persistent {
            session.send(&json!({"schema":"session.open/1"}), deadline)?;
            ensure!(
                session.receive(deadline, || Ok(()))? == json!({"schema":"session.ready/1"}),
                "adapter session unavailable"
            );
        }
        Ok((session, persistent, sha))
    }
}

fn control() -> mpsc::Receiver<Value> {
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        loop {
            let mut bytes = vec![];
            if input
                .by_ref()
                .take(wire::MESSAGE as u64 + 1)
                .read_until(b'\n', &mut bytes)
                .is_err()
                || bytes.len() > wire::MESSAGE
                || bytes.pop() != Some(b'\n')
            {
                break;
            }
            let Ok(frame) = wire::decode(&bytes) else {
                break;
            };
            if tx.try_send(frame).is_err() {
                break;
            }
        }
    });
    rx
}

impl crate::runtime::Runtime {
    pub fn channel(&mut self, root: &Path) -> Result<Session> {
        if let Some(s) = self.supervisor.take() {
            return Ok(s);
        }
        let journal = root.join("supervisor");
        ensure!(
            std::fs::symlink_metadata(journal)?.is_dir(),
            "invalid journal directory"
        );
        let mut s = Session::private("__supervisor", root)?;
        s.enable_cooperative_stop();
        Ok(s)
    }
}

pub struct Pending {
    pub session: Session,
    pub cursor: Checkpoint,
    challenge: String,
    pub offer: String,
}
pub fn prepare(
    store: &mut Store,
    allocation: &Allocation,
    scope: &Exchange,
    dir: &Path,
) -> Result<Option<Pending>> {
    let Some(runtime) = &mut store.runtime else {
        return Ok(None);
    };
    let mut session = runtime.channel(&store.root)?;
    let frame =
        json!({"schema":"agent.assign/1","allocation":allocation,"scope":scope,"workspace":dir});
    let deadline = Instant::now() + Duration::from_secs(10);
    session.send(&frame, deadline)?;
    let reply = session.receive(deadline, || Ok(()))?;
    let offer = digest(&frame)?;
    let (cursor, accepted) = Checkpoint::read(store, &allocation.parent, reply, 2, &offer)?;
    let challenge = accepted["challenge"]
        .as_str()
        .context("missing challenge")?
        .to_owned();
    ensure!(crate::valid_id(&challenge), "invalid challenge");
    Ok(Some(Pending {
        session,
        cursor,
        offer,
        challenge,
    }))
}
impl Pending {
    pub fn activate(
        &mut self,
        request: &wire::Request,
        scope: &Exchange,
        authority: &str,
    ) -> Result<()> {
        self.session.send(
            &json!({"schema":"agent.activate/1","challenge":self.challenge,"scope":scope,
            "authority":authority,"request":request}),
            Instant::now() + Duration::from_secs(10),
        )
    }
}

struct Work {
    journal: Journal,
    harness: Session,
    turn: u32,
    next: wire::Output,
}
fn contact(input: &mpsc::Receiver<Value>) -> Result<()> {
    ensure!(
        matches!(input.try_recv(), Err(mpsc::TryRecvError::Empty)),
        "controller lost or stop"
    );
    Ok(())
}
impl Work {
    fn start(frame: &Value, plan: &Allocation, input: &mpsc::Receiver<Value>) -> Result<Self> {
        let dir: PathBuf = serde_json::from_value(frame["workspace"].clone())?;
        let scope: Exchange = serde_json::from_value(frame["scope"].clone())?;
        ensure!(
            dir.is_absolute()
                && plan.tool.is_some()
                && plan.permits(&scope, governance::now()?)
                && scope.module_sha == hash(&crate::evidence::bytes(&dir.join("executor.wasm"))?),
            "invalid workload"
        );
        let mut journal = Journal::create(&plan.parent)?;
        let mut harness = Session::private("__harness", &dir)?;
        let challenge = crate::id();
        journal.append("received",json!({"allocation":plan,"offer":digest(frame)?,"harness_pid":harness.id(),"supervisor_pid":std::process::id()}))?;
        let accepted = json!({"challenge":challenge});
        journal.append("accepted", json!({"digest":digest(&accepted)?}))?;
        journal.reply(accepted)?;
        let confirm = input.recv_timeout(Duration::from_secs(10))?;
        let request: wire::Request = serde_json::from_value(confirm["request"].clone())?;
        ensure!(
            confirm["schema"] == "agent.activate/1"
                && confirm["challenge"] == challenge
                && confirm["scope"] == frame["scope"]
                && confirm["authority"]
                    .as_str()
                    .is_some_and(crate::catalog::sha)
                && request.binding.operation == plan.parent
                && request.binding.run == plan.run
                && scope.request_sha == digest(&request)?
                && governance::now()? < scope.expires,
            "stale workload"
        );
        journal.append(
            "dispatch_intent",
            json!({"authority":confirm["authority"],"request":scope.request_sha}),
        )?;
        contact(input)?;
        harness.send(
            &json!({"scope":scope,"request":request}),
            Instant::now() + Duration::from_secs(10),
        )?;
        Ok(Self {
            journal,
            harness,
            turn: 0,
            next: wire::Output::Rejected,
        })
    }
    fn next(&mut self, input: &mpsc::Receiver<Value>) -> Result<bool> {
        let reply = self
            .harness
            .receive(Instant::now() + Duration::from_secs(10), || contact(input))?;
        self.turn += 1;
        ensure!(
            self.turn <= 65 && reply["seq"] == self.turn,
            "out of order turn"
        );
        self.next = serde_json::from_value(reply["output"].clone())?;
        if !matches!(self.next, wire::Output::Tool(_) | wire::Output::Generate(_)) {
            self.journal
                .append("observed", json!({"digest":digest(&reply)?}))?;
            self.journal.reply(reply)?;
            return Ok(false);
        }
        let mut out = io::stdout().lock();
        serde_json::to_writer(&mut out, &reply)?;
        out.write_all(b"\n")?;
        out.flush()?;
        Ok(true)
    }
}

pub fn run() -> Result<()> {
    let input = control();
    let mut channels = Channels::default();
    let mut budget: Option<Budget> = None;
    let mut work: Option<Work> = None;
    loop {
        let start = if work.is_some() {
            input.recv_timeout(Duration::from_secs(30))?
        } else if let Ok(frame) = input.recv() {
            frame
        } else {
            break;
        };
        let allocation: Allocation = serde_json::from_value(start["allocation"].clone())?;
        if start["schema"] == "agent.assign/1" {
            ensure!(work.is_none(), "unfinished workload");
            let mut w = Work::start(&start, &allocation, &input)?;
            budget = Some(Budget {
                plan: allocation,
                requests: 0,
                calls: 0,
                started: Instant::now(),
            });
            if w.next(&input)? {
                work = Some(w);
            }
            continue;
        }
        let offer = &start["offer"];
        let op = offer["operation"].as_str().context("operation required")?;
        let tool = offer["schema"] == "tool.assign/1";
        let protocol = if tool { "tool" } else { "chat" };
        let sha = digest(offer)?;
        let requested = if let Some(w) = &work {
            let call = allocation
                .call(w.next.clone())?
                .context("invalid harness call")?;
            ensure!(
                call.parameters == offer["parameters_sha"] && (call.action == "tool") == tool,
                "request substitution"
            );
            Some(call)
        } else {
            None
        };
        ensure!(
            allocation.tool.is_some() == work.is_some(),
            "no matching workload"
        );
        if allocation.tool.is_none() {
            ensure!(
                work.is_none() && op == allocation.parent,
                "invalid one-shot assignment"
            );
            budget = Some(Budget {
                plan: allocation.clone(),
                requests: 0,
                calls: 0,
                started: Instant::now(),
            });
        }
        let b = budget.as_mut().context("missing budget")?;
        ensure!(b.plan == allocation, "changed assignment");
        b.reserve(offer, tool)?;
        let mut journal = Journal::create(op)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let (mut adapter, reuse, key) =
            channels.connect(tool, start["adapter"].clone(), &allocation, deadline)?;
        journal.append("received",json!({"allocation":allocation,"offer":sha,"actor":allocation.actor,
            "requests":b.requests,"calls":b.calls,"adapter_pid":adapter.id(),"supervisor_pid":std::process::id()}))?;
        let check = || contact(&input);
        adapter.send(offer, deadline)?;
        let accepted = adapter.receive(deadline, check)?;
        ensure!(
            accepted["offer_sha"] == sha && accepted["schema"] == format!("{protocol}.accept/1"),
            "invalid acceptance"
        );
        let started = Instant::now();
        journal.append("accepted", json!({"digest":digest(&accepted)?}))?;
        journal.reply(accepted.clone())?;
        let activation = input.recv_timeout(Duration::from_secs(10))?;
        let valid = activation["valid_ms"].as_u64().context("missing lease")?;
        let expires = activation["expires"].as_i64().context("missing expiry")?;
        let body = activation["body"].as_str().context("missing request")?;
        let permitted = |k: &str| activation[k].as_str().is_some_and(crate::catalog::sha);
        ensure!(
            activation["schema"] == format!("{protocol}.activate/1")
                && activation["revision"] == 2
                && activation["offer_sha"] == sha
                && activation["challenge"] == accepted["challenge"]
                && permitted("authority")
                && permitted("execution")
                && hash(body.as_bytes()) == offer["parameters_sha"]
                && valid > 0
                && valid <= offer["timeout_ms"].as_u64().context("timeout")?
                && expires <= offer["exchange"]["expires"].as_i64().context("expiry")?,
            "invalid activation"
        );
        if tool {
            ensure!(
                !body.is_empty() && body.len() <= 32768,
                "invalid tool input"
            )
        } else {
            let request: Value = wire::decode(body.as_bytes())?;
            ensure!(
                request["model"] == allocation.chat.model
                    && request["max_tokens"] == allocation.limit
                    && request["stream"] == false,
                "invalid model request"
            );
        }
        let deadline =
            (started + Duration::from_millis(valid)).min(b.started + Duration::from_secs(300));
        journal.append(
            "dispatch_intent",
            json!({"authority":activation["authority"],"execution":activation["execution"],
            "parameters_sha":offer["parameters_sha"],"expires":expires,"offer":sha}),
        )?;
        let result = (|| -> Result<Value> {
            check()?;
            ensure!(
                Instant::now() < deadline && governance::now()? < expires,
                "expired activation"
            );
            adapter.send(&activation, deadline)?;
            adapter.receive(deadline, || {
                check()?;
                ensure!(governance::now()? < expires, "expired activation");
                Ok(())
            })
        })();
        let Ok(value) = result else {
            journal.append("stop", json!({"cessation":"unconfirmed"}))?;
            break;
        };
        journal.append("observed", json!({"digest":digest(&value)?}))?;
        journal.reply(value.clone())?;
        if let Some(mut w) = work.take() {
            let call = requested.context("missing action")?;
            let verified = agent::verify(&allocation, op, &call, &sha, value)?;
            contact(&input)?;
            ensure!(
                governance::now()? < expires && b.started.elapsed() < Duration::from_secs(300),
                "expired workload"
            );
            w.harness.send(
                &json!({"seq":w.turn,"action":call.action,"result":verified.text}),
                Instant::now() + Duration::from_secs(10),
            )?;
            if w.next(&input)? {
                work = Some(w);
            }
        }
        if reuse {
            let slot = if tool {
                &mut channels.tool
            } else {
                &mut channels.chat
            };
            *slot = Some((key, adapter));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supervisor_rejects_substitution_expiry_and_overspend() -> Result<()> {
        let now = governance::now()?;
        let plan = Allocation {
            parent: crate::id(),
            installation: crate::id(),
            generation: "1".into(),
            run: crate::id(),
            caller: hash(b"caller"),
            module_sha: hash(b"code"),
            actor: "worker".into(),
            experiment: crate::id(),
            activity: crate::id(),
            chat: Inference {
                adapter_sha: hash(b"adapter"),
                model: "fixture".into(),
                destination: "model".into(),
                requests: 5,
                max_tokens: 64,
                timeout_ms: 5000,
            },
            tool: None,
            requests: 1,
            calls: 0,
            limit: 32,
        };
        let offer = json!({"schema":"chat.assign/1","run":plan.run,"requests":1,"ownership":1,
            "revision":1,"destination":"model","adapter_sha":plan.chat.adapter_sha,"timeout_ms":5000,
            "model":"fixture","max_tokens":32,
            "exchange":{"schema":"local.exchange/1","installation":plan.installation,"generation":"1",
            "caller":plan.caller,"module_sha":plan.module_sha,"actor":"worker","target":plan.experiment,
            "activity":plan.activity,"assignment":crate::id(),"authorization":hash(b"grant"),
            "request_sha":hash(b"request"),"issued":now,"expires":now+30}});
        let mut budget = Budget {
            plan,
            requests: 0,
            calls: 0,
            started: Instant::now(),
        };
        for field in [
            "caller",
            "module_sha",
            "actor",
            "target",
            "activity",
            "generation",
        ] {
            let mut bad = offer.clone();
            bad["exchange"][field] = json!(crate::id());
            assert!(budget.reserve(&bad, false).is_err());
        }
        let mut expired = offer.clone();
        expired["exchange"]["expires"] = json!(now);
        assert!(budget.reserve(&expired, false).is_err());
        let mut excess = offer.clone();
        excess["max_tokens"] = json!(33);
        assert!(budget.reserve(&excess, false).is_err());
        assert!(budget.reserve(&offer, true).is_err());
        budget.reserve(&offer, false)?;
        assert!(budget.reserve(&offer, false).is_err());
        assert_eq!(budget.requests, 1);
        Ok(())
    }
}

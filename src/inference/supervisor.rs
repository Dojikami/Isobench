//! Independent, single-owner local supervisor. Its private control pipe
//! carries authority from the installation writer, never from the guest.
//! A trajectory delegates a bounded allocation once. Only the supervisor
//! creates adapter activations. Standalone chat has a single controller grant.
use super::*;
use crate::admission::{Amounts, Tariff, totals};
use crate::installation::{Adapter, ToolAdapter};
use std::{
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};
use wire::commands::canonical;

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Allocation {
    pub(super) parent: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) team: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) runtime: Option<crate::harness::Runtime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) workload_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) instance_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) guest_position: Option<u32>,
    installation: String,
    generation: String,
    pub(super) run: String,
    caller: String,
    module_sha: String,
    pub(super) actor: String,
    experiment: String,
    pub(super) activity: String,
    pub(super) chat: crate::installation::Inference,
    pub(super) tool: Option<crate::installation::Tool>,
    pub(super) share: Amounts,
    pub(super) tariff: Tariff,
    pub(super) limit: u32,
}

impl Allocation {
    // Only opaque controller identities cross this boundary. All executable
    // paths, templates and credential selection stay with the pinned adapter.
    fn bind_instance(&self, args: &mut Vec<String>) -> Result<()> {
        if let Some(id) = &self.instance_sha {
            ensure!(
                crate::catalog::sha(id)
                    && crate::valid_id(&self.run)
                    && crate::valid_id(&self.parent),
                "invalid environment instance"
            );
            args.extend([self.run.clone(), self.parent.clone(), id.clone()]);
        }
        Ok(())
    }
    pub(super) fn count(&self, unit: &str) -> i64 {
        self.share.get(unit).copied().unwrap_or(0)
    }
    pub(super) fn permits(&self, x: &Exchange, now: i64) -> bool {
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
            wire::Output::Generate(g) => Call::generation(
                &self.chat,
                self.limit.into(),
                g,
                self.runtime.as_ref().is_some_and(|rt| rt.native()),
            )?,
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

    pub fn issue(
        db: &Connection,
        r: &Record,
        scope: &Exchange,
        parent: &str,
        runtime: Option<crate::harness::Runtime>,
    ) -> Result<Self> {
        ensure!(
            runtime
                .as_ref()
                .map(crate::harness::Runtime::pin)
                .transpose()?
                == r.definition.pins.session_sha,
            "session binding changed"
        );
        let chat = r
            .definition
            .pins
            .inference
            .clone()
            .context("missing model")?;
        let tool = r.definition.pins.tool.clone();
        Ok(Self {
            parent: parent.into(),
            team: crate::organization::assigned(db, parent)?,
            runtime,
            workload_sha: r.definition.pins.workload_sha.clone(),
            guest_position: crate::admission::guest_position(db, &r.definition, parent)?,
            instance_sha: db.query_row(
                "SELECT instance_sha FROM admissions WHERE operation=?",
                [parent],
                |row| row.get(0),
            )?,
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
            share: crate::admission::shares(db, parent)?,
            tariff: crate::admission::tariff(&r.definition)?,
            limit: r.definition.plan.config["limit"]["value"]
                .as_u64()
                .context("missing limit")?
                .try_into()?,
        })
    }
}

struct Budget {
    plan: Allocation,
    spent: Amounts,
    started: Instant,
}
impl Budget {
    fn count(&self, unit: &str) -> i64 {
        self.spent.get(unit).copied().unwrap_or(0)
    }
    fn fits(&self, tool: bool) -> Result<bool> {
        Ok(self
            .plan
            .tariff
            .maximum(tool)?
            .into_iter()
            .all(|(u, n)| n <= self.plan.count(&u) - self.count(&u)))
    }
    fn observe(&mut self, tool: bool, result: &agent::Receipt) -> Result<()> {
        let usage = result
            .chat
            .as_ref()
            .map(|o| (o.prompt_tokens, o.completion_tokens));
        let actual = totals(&self.plan.tariff.parts(
            tool,
            usage,
            Some(result.elapsed.try_into()?),
        )?)?;
        for (unit, max) in self.plan.tariff.maximum(tool)? {
            let n = actual.get(&unit).copied().unwrap_or(0);
            ensure!(n <= max, "charge exceeds bound");
            *self.spent.get_mut(&unit).context("missing commitment")? -= max - n;
        }
        Ok(())
    }
    fn reserve(&mut self, offer: &Value, tool: bool) -> Result<()> {
        let p = &self.plan;
        let x: &Exchange = &serde_json::from_value(offer["exchange"].clone())?;
        let now = governance::now()?;
        ensure!(
            p.permits(x, now)
                && (p.tool.is_none() || offer["parameters_sha"] == x.request_sha)
                && self.started.elapsed() < Duration::from_secs(300)
                && self.count("calls") + self.count("requests") < 64
                && self.fits(tool)?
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
                    && p.count("calls") <= i64::from(t.calls),
                "tool allocation exceeded"
            );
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
                    && p.count("requests") <= i64::from(c.requests),
                "model allocation exceeded"
            );
        }
        for (u, n) in p.tariff.maximum(tool)? {
            *self.spent.entry(u).or_default() += n;
        }
        Ok(())
    }
}

mod acknowledgements;
pub use acknowledgements::acknowledge;
pub(crate) use acknowledgements::check_coverage;
mod control;
pub(crate) use control::{Link, OBSERVE, Owner};
mod journal;
use journal::Journal;
pub(crate) use journal::segment;
pub use journal::{Checkpoint, verify_all, verify_operation};

#[derive(Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
enum LocalRole {
    Harness,
    Chat,
    Tool,
}
type StopFailures = std::collections::BTreeMap<LocalRole, supervision::adapter::StopFailure>;

#[derive(Default)]
struct Channels {
    chat: Option<(String, Session)>,
    tool: Option<(String, Session)>,
}
impl Channels {
    fn slot(&mut self, tool: bool) -> &mut Option<(String, Session)> {
        if tool { &mut self.tool } else { &mut self.chat }
    }
    fn session(&mut self, tool: bool) -> Result<&mut Session> {
        Ok(&mut self.slot(tool).as_mut().context("missing adapter")?.1)
    }
    // Keep the owner in its slot from spawn through handshake, dispatch
    // and close receipt. A failed stop stays there with its negative result.
    fn retire(&mut self, tool: bool, check: impl FnMut() -> Result<()>) -> Result<()> {
        let slot = self.slot(tool);
        if let Some((_, session)) = slot {
            ensure!(
                session.stop_checked(check)?,
                "unconfirmed adapter termination"
            );
            *slot = None;
        }
        Ok(())
    }
    fn close(&mut self, harness: Option<Session>) -> StopFailures {
        Session::stop_failures(
            [
                (LocalRole::Harness, harness),
                (LocalRole::Chat, self.chat.take().map(|(_, s)| s)),
                (LocalRole::Tool, self.tool.take().map(|(_, s)| s)),
            ]
            .into_iter()
            .filter_map(|(role, s)| s.map(|s| (role, s))),
        )
    }
    fn connect(
        &mut self,
        tool: bool,
        config: Value,
        allocation: &Allocation,
        deadline: Instant,
        mut check: impl FnMut() -> Result<()>,
        abort: impl FnOnce(),
    ) -> Result<(&mut Session, bool, &'static str)> {
        let (program, mut args, persistent, transport, mut sha) = if tool {
            let a: ToolAdapter = serde_json::from_value(config)?;
            let pin = a.pin()?;
            ensure!(Some(&pin) == allocation.tool.as_ref(), "tool changed");
            (
                a.program,
                a.args,
                a.persistent,
                a.run_transport,
                pin.adapter_sha,
            )
        } else {
            let a: Adapter = serde_json::from_value(config)?;
            let pin = a.pin()?;
            ensure!(pin == allocation.chat, "model changed");
            (
                a.program,
                a.args,
                a.persistent,
                a.run_transport,
                pin.adapter_sha,
            )
        };
        ensure!(
            !transport
                || (cfg!(windows)
                    && !persistent
                    && allocation.runtime.is_some()
                    && allocation.instance_sha.is_some()),
            "invalid transport scope"
        );
        if let Some(instance) = &allocation.instance_sha {
            allocation.bind_instance(&mut args)?;
            sha = digest(&(&sha, instance, &allocation.parent))?;
        }
        let mode = if let Some((key, s)) = self.slot(tool) {
            if transport {
                ensure!(
                    *key == sha && s.transport_idle(),
                    "lost or changed transport"
                );
                check()?;
                return Ok((self.session(tool)?, false, "transport_reused"));
            }
            let compatible = *key == sha && persistent;
            if compatible && s.idle() {
                check()?;
                return Ok((self.session(tool)?, true, "reused"));
            }
            // Only replace a lost channel before offering this operation.
            // Once sent, even a broken write never triggers redelivery.
            self.retire(tool, &mut check)?;
            if compatible { "idle_lost" } else { "changed" }
        } else if transport {
            "transport_opened"
        } else if persistent {
            "fresh"
        } else {
            "single_use"
        };
        check()?;
        let session = &mut self
            .slot(tool)
            .insert((sha, Session::start(&program, &args)?))
            .1;
        if tool || allocation.runtime.is_some() {
            session.enable_cooperative_stop();
        }
        if transport {
            let mut binding = json!({"schema":"transport.open/1","service":if tool {"tool"} else {"chat"},
                "run":allocation.run,"parent":allocation.parent,"instance_sha":allocation.instance_sha});
            session.send_fenced(&binding, deadline, &mut check, abort)?;
            binding["schema"] = json!("transport.ready/1");
            ensure!(
                session.receive(deadline, check)? == binding,
                "wrong transport binding"
            );
            session.bind_transport()?;
        } else if persistent {
            session.send_fenced(
                &json!({"schema":"session.open/1"}),
                deadline,
                &mut check,
                abort,
            )?;
            ensure!(
                session.receive(deadline, check)? == json!({"schema":"session.ready/1"}),
                "adapter session unavailable"
            );
        }
        Ok((session, persistent, mode))
    }
}

fn control(on_eof: impl FnOnce() + Send + 'static) -> mpsc::Receiver<Value> {
    // One activation or renewal can be in flight when authority is lost.
    // Keep space for its stop without ever blocking the EOF watchdog.
    let (tx, rx) = mpsc::sync_channel(2);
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
        drop(tx);
        on_eof();
    });
    rx
}

fn eof_fence(cleaning: &AtomicBool) -> ! {
    let until = Instant::now() + control::CLEANUP;
    std::thread::sleep(Duration::from_millis(500));
    if cleaning.load(Ordering::Acquire) {
        std::thread::sleep(until.saturating_duration_since(Instant::now()));
    }
    std::process::exit(1);
}

pub(super) fn channel(store: &mut Store) -> Result<Session> {
    while let Some(mut s) = store.runtime.as_mut().and_then(|rt| rt.supervisors.pop()) {
        if s.idle() {
            return Ok(s);
        }
    }
    fresh(store)
}
fn fresh(store: &Store) -> Result<Session> {
    let journal = store.root.join("supervisor");
    std::fs::create_dir_all(&journal)?;
    ensure!(
        std::fs::symlink_metadata(journal)?.is_dir(),
        "invalid journal directory"
    );
    let mut s = Session::private("__supervisor", &store.root)?;
    s.enable_cooperative_stop();
    Ok(s)
}

pub(super) fn write_limit(deadline: Instant) -> Instant {
    deadline.min(Instant::now() + Duration::from_millis(200))
}

pub struct Pending {
    pub session: Session,
    pub cursor: Checkpoint,
    pub owner: Owner,
    challenge: String,
}
pub async fn prepare(
    writer: &Writer<'_>,
    allocation: &Allocation,
    scope: &Exchange,
    dir: &Path,
    install: &Installation,
) -> Result<Option<Pending>> {
    let mut session = channel(&mut writer.borrow_mut())?;
    let owner = Owner::bind(
        &writer.borrow(),
        &session,
        scope,
        &allocation.parent,
        allocation,
    )?;
    let frame = json!({"schema":"agent.assign/1","owner":owner,"allocation":allocation,"scope":scope,"workspace":dir,"workload":install.workload,"witness":writer.borrow().history.witnesses().canonicalize()?,"chat":install.adapter,"tool":install.tool});
    let deadline = Instant::now() + Duration::from_secs(10);
    session.send(&frame, write_limit(deadline))?;
    let Ok(reply) = receive(writer, &mut session, &allocation.parent, deadline, None).await? else {
        return Ok(None);
    };
    let offer = digest(&frame)?;
    let (cursor, accepted) =
        Checkpoint::read(&writer.borrow(), &allocation.parent, reply, 2, &offer)?;
    let challenge = accepted["challenge"]
        .as_str()
        .context("missing challenge")?
        .to_owned();
    ensure!(crate::valid_id(&challenge), "invalid challenge");
    Ok(Some(Pending {
        session,
        cursor,
        challenge,
        owner,
    }))
}
impl Pending {
    pub(super) fn activate(
        &mut self,
        request: &wire::Request,
        scope: &Exchange,
        authority: &Authority,
        link: &Link,
        deadline: Instant,
    ) -> Result<()> {
        self.session.send(
            &link.confirm(
                json!({"schema":"agent.activate/1","challenge":self.challenge,"scope":scope,
            "authority":authority,"request":request}),
            ),
            write_limit(deadline),
        )
    }
}

mod allocation;
pub(crate) mod role;
pub(super) use allocation::Authority;

// Keep ownership through the terminal observation window. No renewals,
// service effects or late results are permitted during this wait.
pub(super) async fn observe_stop(link: &mut Link, session: &mut Session) {
    link.stop(session, None);
    let until = Instant::now() + OBSERVE;
    while Instant::now() < until && session.poll().is_ok() {
        crate::runtime::turn().await;
    }
}

fn contact(input: &mpsc::Receiver<Value>) -> Result<()> {
    ensure!(
        matches!(input.try_recv(), Err(mpsc::TryRecvError::Empty)),
        "controller lost or stop"
    );
    Ok(())
}

pub(super) fn refusal(offer: &str) -> Value {
    json!({"schema":"supervision.refused/1","offer_sha":offer})
}

pub fn run() -> Result<()> {
    let cleaning = Arc::new(AtomicBool::new(false));
    let terminal = cleaning.clone();
    let input = control(move || eof_fence(&terminal));
    let mut channels = Channels::default();
    let mut controller = None;
    while let Ok(start) = input.recv() {
        if start["schema"] == "supervision.ack/1" {
            acknowledgements::accept(start)?;
            continue;
        }
        if start["schema"] == "role.assign/1" {
            ensure!(controller.is_none(), "role requires a fresh supervisor");
            return role::run(&start, &input);
        }
        ensure!(
            matches!(
                start["schema"].as_str(),
                Some("agent.assign/1" | "supervision.assign/1")
            ),
            "unexpected assignment"
        );
        let plan: Allocation = serde_json::from_value(start["allocation"].clone())?;
        let exchange = if plan.tool.is_some() {
            &start["scope"]
        } else {
            &start["offer"]["exchange"]
        };
        ensure!(
            plan.permits(
                &serde_json::from_value(exchange.clone())?,
                governance::now()?
            ),
            "invalid allocation"
        );
        let owner = Owner::start(&start, &plan.parent, &plan, &mut controller)?;
        let mut budget = Budget {
            plan,
            spent: Amounts::new(),
            started: Instant::now(),
        };
        if start["schema"] == "agent.assign/1" {
            allocation::run(
                &start,
                &mut budget,
                &mut channels,
                &input,
                &owner,
                &cleaning,
            )?;
            cleaning.store(false, Ordering::Release);
            if budget.plan.instance_sha.is_some() {
                channels = Channels::default();
            }
            continue;
        }
        let offer = &start["offer"];
        let allocation = &budget.plan;
        ensure!(
            allocation.tool.is_none() && offer["operation"] == allocation.parent,
            "unexpected call"
        );
        let op = allocation.parent.clone();
        let sha = digest(offer)?;
        let protocol = "chat";
        let allocation = allocation.clone();
        budget.reserve(offer, false)?;
        let b = &budget;
        let mut journal = Journal::create(&op)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let setup = Instant::now();
        let (adapter, reuse, mode) = channels.connect(
            false,
            start["adapter"].clone(),
            &allocation,
            deadline,
            || contact(&input),
            || cleaning.store(true, Ordering::Release),
        )?;
        journal.append("received",json!({"allocation":allocation,"owner":owner,"settings":control::settings(&allocation),"offer":sha,"actor":allocation.actor,
            "adapter_session":mode,"setup_us":setup.elapsed().as_micros(),
            "requests":b.count("requests"),"calls":b.count("calls"),"adapter_pid":adapter.id(),"supervisor_pid":std::process::id()}))?;
        let check = || contact(&input);
        let offered = Instant::now();
        let accepted = adapter
            .send_fenced(offer, deadline, check, || {
                cleaning.store(true, Ordering::Release)
            })
            .and_then(|_| adapter.receive(deadline, check));
        let accepted = match accepted {
            Ok(value) if accepted_challenge(&value, &sha).is_some() => value,
            _ => {
                // Seal a normal discovery refusal before leaving. No activation
                // can follow on this channel, even with a late adapter reply.
                let value = refusal(&sha);
                cleaning.store(true, Ordering::Release);
                ensure!(
                    channels.close(None).is_empty(),
                    "unconfirmed local termination"
                );
                journal.append("refused", json!({"digest":digest(&value)?}))?;
                journal.reply(value)?;
                return Ok(());
            }
        };
        // The original request budget includes acceptance and publication.
        let accepted_at = Instant::now();
        journal.append(
            "accepted",
            json!({"digest":digest(&accepted)?,"accept_us":offered.elapsed().as_micros()}),
        )?;
        journal.reply(accepted.clone())?;
        let confirmation = input.recv_timeout(Duration::from_secs(10))?;
        ensure!(
            confirmation["schema"] == "supervision.activate/1",
            "missing activation"
        );
        let activation = &confirmation["body"];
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
        {
            let request: Value = wire::decode(body.as_bytes())?;
            let generation = Generation {
                prompt: request["messages"][0]["content"]
                    .as_str()
                    .context("missing prompt")?
                    .into(),
                max_tokens: allocation.limit,
            };
            ensure!(
                Call::generation(&allocation.chat, allocation.limit.into(), generation, false)?
                    .is_some_and(|call| call.body == body),
                "invalid model request"
            );
        }
        let deadline =
            (accepted_at + Duration::from_millis(valid)).min(b.started + Duration::from_secs(300));
        let lease = control::Lease::activate_direct(
            &input,
            &owner,
            &confirmation,
            expires,
            deadline,
            &mut journal,
        )?;
        journal.append(
            "dispatch_intent",
            json!({"control":lease.progress(),"authority":activation["authority"],"execution":activation["execution"],
            "parameters_sha":offer["parameters_sha"],"expires":expires,"offer":sha}),
        )?;
        let result = (|| -> Result<Value> {
            lease.check()?;
            ensure!(
                Instant::now() < deadline && governance::now()? < expires,
                "expired activation"
            );
            adapter.send_fenced(
                activation,
                deadline,
                || lease.fast(),
                || allocation::fence(&lease, &cleaning),
            )?;
            adapter.receive(deadline, || {
                lease.check()?;
                ensure!(governance::now()? < expires, "expired activation");
                Ok(())
            })
        })();
        // The last read ends execution even on a successful one-use call.
        // A delayed OS wait cannot race an unfenced activation watchdog.
        allocation::fence(&lease, &cleaning);
        let Ok(value) = result else {
            let ceased = channels.close(None).is_empty();
            let mut data = json!({"cessation":"unconfirmed","local_ceased":ceased});
            if let Some(note) = lease.restriction(Duration::ZERO) {
                data["restriction"] = note;
            }
            journal.append("stop", data)?;
            break;
        };
        let reuse = reuse && adapter.idle();
        let ceased = (!reuse).then(|| adapter.stop_and_wait());
        journal.append(
            "observed",
            json!({"digest":digest(&value)?,"control":lease.progress(),"adapter_retained":reuse,"local_ceased":ceased}),
        )?;
        if !reuse {
            // Check the cached stop result before handoff or replacement.
            channels.retire(false, || Ok(()))?;
        }
        journal.reply(value)?;
        drop(lease);
        cleaning.store(false, Ordering::Release);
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
            team: false,
            runtime: None,
            workload_sha: None,
            instance_sha: None,
            guest_position: None,
            installation: crate::id(),
            generation: "1".into(),
            run: crate::id(),
            caller: hash(b"caller"),
            module_sha: hash(b"code"),
            actor: "worker".into(),
            experiment: crate::id(),
            activity: crate::id(),
            chat: Inference {
                stream: false,
                adapter_sha: hash(b"adapter"),
                model: "fixture".into(),
                destination: "model".into(),
                requests: 5,
                max_tokens: 64,
                timeout_ms: 5000,
            },
            tool: None,
            share: Amounts::from([("requests".into(), 1)]),
            tariff: Tariff {
                tokens: 0,
                meter_tokens: false,
                prices: None,
                chat_ms: 0,
                tool_ms: 0,
            },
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
            spent: Amounts::new(),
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
        assert_eq!(budget.count("requests"), 1);
        Ok(())
    }
}

//! Only this private pipe binds a workload to the assignment. Workload
//! replies carry neither authority nor destinations, sequence selects the call.
use super::*;
use crate::harness::{Coordination, Progress, Runtime, Workspace};
use wire::Output;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Authority {
    pub execute: String,
    pub tool: Option<String>,
    pub inference: String,
    pub revision: i64,
    pub expires: i64,
}

struct Work<'a> {
    lease: control::Lease<'a>,
    cleaning: &'a AtomicBool,
    frame: &'a Value,
    journal: Journal,
    harness: Session,
    scope: Exchange,
    authority: Authority,
    end: Instant,
    started: Instant,
    phase: &'static str,
    progress: Progress,
}

pub(super) fn fence(lease: &control::Lease<'_>, cleaning: &AtomicBool) {
    // A failed pipe write can get here while the activation guard is
    // still held. Never send a second watchdog transition or reset its clock.
    if !cleaning.load(Ordering::Acquire) {
        lease.end_execution();
        cleaning.store(true, Ordering::Release);
    }
}

impl Work<'_> {
    fn check(&self) -> Result<()> {
        self.lease.check()?;
        self.journal.check()?;
        let now = governance::now()?;
        ensure!(
            now >= self.scope.issued && now < self.authority.expires && Instant::now() < self.end,
            supervision::Deadline
        );
        Ok(())
    }
    fn elapsed(&self) -> u64 {
        self.started.elapsed().as_micros() as u64
    }
    fn coordinate(&self, seq: u32, request: &Coordination) -> Result<String> {
        let operation = crate::id();
        let (deadline, wait_until_us) = match request {
            Coordination::Wait { timeout_ms, .. } => {
                let start = crate::organization::micros()?;
                (
                    self.end
                        .min(Instant::now() + Duration::from_millis(*timeout_ms)),
                    Some(start + (*timeout_ms as i64) * 1000),
                )
            }
            _ => (self.end, None),
        };
        loop {
            self.check()?;
            ensure!(Instant::now() < deadline, supervision::Deadline);
            let reply = self
                .lease
                .coordinate(&operation, seq, request, deadline, wait_until_us)?;
            self.check()?;
            ensure!(Instant::now() < deadline, supervision::Deadline);
            if let Some(text) = reply {
                return Ok(text);
            }
            // Only a wait may be pending. Recheck the same durable operation,
            // retaining this assignment, REPL, transport and reservations.
            ensure!(
                matches!(request, Coordination::Wait { .. }),
                "unexpected wait"
            );
            std::thread::sleep(
                deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(100)),
            );
        }
    }
    fn trajectory(
        &mut self,
        request: wire::Request,
        budget: &mut Budget,
        channels: &mut Channels,
    ) -> Result<Value> {
        self.check()?;
        // Only the supervisor can authorize the start. The legacy Wasm
        // harness also validates its exchange against this admission time.
        let admitted = governance::now()?;
        ensure!(
            budget.plan.permits(&self.scope, admitted) && admitted < self.authority.expires,
            supervision::Deadline
        );
        let runtime = budget.plan.runtime.clone();
        let abort = || fence(&self.lease, self.cleaning);
        let max_calls = runtime.as_ref().map_or(64, Runtime::max_calls);
        let turn = runtime
            .as_ref()
            .map_or(Duration::from_secs(10), Runtime::turn);
        let plan = runtime
            .as_ref()
            .map(|_| serde_json::from_value(request.body.clone()))
            .transpose()?;
        let workspace = plan.as_ref().map(Workspace::open).transpose()?;
        let mut message = if let (Some(ws), Some(rt)) = (&workspace, &runtime) {
            ws.start(
                rt,
                &budget.plan.chat.model,
                budget.plan.limit,
                &budget
                    .plan
                    .tool
                    .as_ref()
                    .context("missing tool")?
                    .destination,
            )?
        } else {
            json!({"scope":self.scope,"request":request,"admitted_at":admitted})
        };
        let mut generated = false;
        let mut coordinated = 0;
        // The final response may hand off the workspace after the last
        // authorized call. It cannot start another service operation.
        for seq in 1..=max_calls + 1 {
            self.phase = "workload";
            self.check()?;
            let begin = self.elapsed();
            let deadline = (Instant::now() + turn).min(self.end);
            self.harness
                .send_fenced(&message, deadline, || self.lease.check(), abort)?;
            let reply = loop {
                let value = self.harness.receive(deadline, || self.check())?;
                self.check()?;
                ensure!(Instant::now() < deadline, supervision::Deadline);
                if runtime.is_none() || value["schema"] != "agent.progress/1" {
                    break value;
                }
                self.progress.observe(&value, self.elapsed())?;
            };
            ensure!(reply["seq"] == seq, "out of order turn");
            let invoked = self.elapsed();
            let output = if let (Some(ws), Some(rt)) = (&workspace, &runtime) {
                if reply["schema"] == "workspace.handoff/1" {
                    self.phase = "handoff";
                    ws.handoff(rt, &reply, &budget.plan.parent, seq)?
                } else {
                    rt.invoke(&reply, seq, budget.plan.limit)?
                }
            } else {
                serde_json::from_value(reply["output"].clone())?
            };
            match output {
                Output::Submission(ref sub) if generated && sub.events.is_empty() => {
                    return Ok(json!({"output":output}));
                }
                Output::Rejected => return Ok(json!({"failure":Failure::Rejected})),
                Output::Generate(_) | Output::Tool(_) => {}
                _ => return Ok(json!({"failure":Failure::InvalidReply})),
            }
            if seq > max_calls {
                return Ok(json!({"failure":Failure::BudgetExhausted}));
            }
            if let Some(request) = Coordination::parse(budget.plan.team, &output)? {
                ensure!(runtime.is_some(), "team session required");
                self.phase = "coordination";
                coordinated += 1;
                let result = self.coordinate(coordinated as u32, &request)?;
                message =
                    json!({"schema":"agent.result/1","seq":seq,"action":"tool","result":result});
                continue;
            }
            let plan = budget.plan.clone();
            let Some(call) = plan.call(output)? else {
                return Ok(json!({"failure":Failure::InvalidReply}));
            };
            let tool = call.action == "tool";
            if !budget.fits(tool)? {
                return Ok(json!({"failure":Failure::BudgetExhausted}));
            }
            let mut child = self.scope.clone();
            let op = crate::id();
            child.assignment = Some(crate::id().try_into().map_err(anyhow::Error::msg)?);
            child.authorization = if tool {
                self.authority.tool.clone().context("no tool permission")?
            } else {
                self.authority.inference.clone()
            };
            child.request_sha = call.parameters.clone();
            child.issued = governance::now()?;
            child.expires = (child.issued + 30).min(self.authority.expires);
            let offer = call.offer(&child, &plan, &op);
            let sha = digest(&offer)?;
            budget.reserve(&offer, tool)?;
            // Only external services consume this contiguous settlement sequence.
            let mut reservation = json!({"seq":seq-coordinated,"offer":offer,"revision":self.authority.revision,"maximum":plan.tariff.maximum(tool)?});
            self.progress.attach(&mut reservation);
            self.journal.append("reserved", reservation)?;
            let reserved = self.elapsed();
            let protocol = if tool { "tool" } else { "chat" };
            self.phase = "adapter_connect";
            let remaining = Duration::from_secs(child.expires.try_into()?).saturating_sub(
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?,
            );
            let discovery = (Instant::now() + remaining.min(Duration::from_secs(10))).min(self.end);
            let setup = Instant::now();
            let (session, reuse, mode) = channels.connect(
                tool,
                self.frame[protocol].clone(),
                &plan,
                discovery,
                || self.check(),
                abort,
            )?;
            let setup_us = setup.elapsed().as_micros();
            self.check()?;
            self.phase = "offer";
            let offered = Instant::now();
            let transport = self.frame[protocol]["run_transport"] == true;
            if transport {
                ensure!(session.transport_idle(), "transport lost before offer");
                session.send_fenced(
                    &json!({"schema":"transport.start/1","operation":op,
                    "offer_sha":sha}),
                    discovery,
                    || self.check(),
                    abort,
                )?;
            }
            session.send_fenced(&offer, discovery, || self.check(), abort)?;
            self.phase = if tool { "tool_accept" } else { "discovery" };
            let accepted = session.receive(discovery, || self.check())?;
            let accept_us = offered.elapsed().as_micros();
            let challenge = accepted["challenge"]
                .as_str()
                .context("missing challenge")?;
            ensure!(
                crate::valid_id(challenge)
                    && accepted
                        == json!({"schema":format!("{protocol}.accept/1"),"challenge":challenge,"offer_sha":sha}),
                "invalid acceptance"
            );
            self.check()?;
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
            let valid = Duration::from_secs(child.expires.try_into()?)
                .saturating_sub(now)
                .min(Duration::from_millis(call.timeout_ms.into()))
                .min(self.end.saturating_duration_since(Instant::now()));
            ensure!(valid.as_millis() > 0, supervision::Deadline);
            let deadline = (Instant::now() + valid).min(self.end);
            let activation = json!({"schema":format!("{protocol}.activate/1"),"revision":2,"offer_sha":sha,
                "challenge":challenge,"valid_ms":valid.as_millis(),"expires":child.expires,
                "execution":self.authority.execute,"authority":child.authorization,"body":call.body});
            self.check()?;
            let lease = &self.lease;
            let data = json!({"operation":op,"offer_sha":sha,"challenge":challenge,"adapter_pid":session.id(),
                "adapter_session":mode,"setup_us":setup_us,"accept_us":accept_us,
                "valid_ms":valid.as_millis(),"discovery_us":self.elapsed()-reserved});
            self.phase = "activation";
            self.journal.admit("call_intent", data, || {
                lease.fast()?;
                ensure!(
                    governance::now()? < child.expires && Instant::now() < deadline,
                    supervision::Deadline
                );
                session.send_fenced(
                    &activation,
                    deadline.min(Instant::now() + Duration::from_millis(120)),
                    || lease.fast(),
                    abort,
                )
            })?;
            self.phase = "service_reply";
            let response = session.receive(deadline, || self.check())?;
            let received = self.elapsed();
            let result = agent::verify(&plan, &op, &call, &sha, response)?;
            let mut worker = None;
            let reuse = if transport {
                self.phase = "worker_exit";
                let closed = session.receive(deadline, || self.check())?;
                let pid = closed["pid"].as_u64().context("missing worker pid")?;
                ensure!(
                    (1..=u32::MAX as u64).contains(&pid)
                        && closed
                            == json!({"schema":"transport.closed/1","operation":op,"offer_sha":sha,"pid":pid})
                        && session.transport_idle(),
                    "unconfirmed service worker exit"
                );
                worker = Some(pid);
                false
            } else {
                session.retain_checked(reuse, || self.lease.fast())?
            };
            self.check()?;
            budget.observe(tool, &result)?;
            let permitted = crate::preservation::permitted(result.text.as_bytes());
            let mut event = json!({"schema":"agent.observation/1","operation":op,"actor":plan.actor,"action":call.action,
                "assignment":child.assignment,"destination":call.destination,"parameters_sha":call.parameters,
                "offer_sha":sha,"result_sha":hash(result.text.as_bytes()),"service_us":result.elapsed,
                "inference":result.chat,"tool_result":(tool && permitted).then_some(&result.text),"revision":self.authority.revision,
                "adapter_retained":reuse,"admission_hold_us":self.journal.hold_us,"supervisor_us":[begin,invoked,reserved,received,self.elapsed()]});
            if let Some(pid) = worker {
                event["worker_pid"] = json!(pid);
            }
            self.journal.append("call_observed", event)?;
            if !tool && runtime.as_ref().is_some_and(|rt| rt.native()) && result.text.is_empty() {
                return Ok(json!({"failure":Failure::InvalidReply}));
            }
            if !permitted {
                return Ok(json!({"failure":Failure::Restricted}));
            }
            if !reuse && !transport {
                channels.retire(tool, || self.lease.fast())?;
            }
            generated |= !tool;
            message = json!({"seq":seq,"action":call.action,"result":result.text});
            if runtime.is_some() {
                message["schema"] = json!("agent.result/1");
            }
        }
        anyhow::bail!("too many calls")
    }
}

pub(super) fn run(
    frame: &Value,
    budget: &mut Budget,
    channels: &mut Channels,
    input: &mpsc::Receiver<Value>,
    owner: &Owner,
    cleaning: &AtomicBool,
) -> Result<()> {
    let plan = &budget.plan;
    if let Some(rt) = &plan.runtime {
        rt.pin()?;
    }
    let duration = plan
        .runtime
        .as_ref()
        .map_or(Duration::from_secs(300), Runtime::duration);
    let dir: PathBuf = serde_json::from_value(frame["workspace"].clone())?;
    let scope: Exchange = serde_json::from_value(frame["scope"].clone())?;
    ensure!(
        dir.is_absolute()
            && plan.tool.is_some()
            && plan.permits(&scope, governance::now()?)
            && scope.module_sha == hash(&crate::evidence::bytes(&dir.join("executor.wasm"))?),
        "invalid workload"
    );
    let chat: Adapter = serde_json::from_value(frame["chat"].clone())?;
    let tool: ToolAdapter = serde_json::from_value(frame["tool"].clone())?;
    ensure!(
        chat.pin()? == plan.chat && Some(tool.pin()?) == plan.tool,
        "changed service pins"
    );
    let harness = if let Some(pin) = &plan.workload_sha {
        let mut binding: crate::installation::Workload =
            serde_json::from_value(frame["workload"].clone())?;
        ensure!(&binding.pin()? == pin, "workload changed");
        ensure!(
            binding.environment_sha.is_some() == plan.instance_sha.is_some(),
            "environment_instance_mismatch"
        );
        plan.bind_instance(&mut binding.args)?;
        if let Some(position) = plan.guest_position {
            ensure!(
                plan.instance_sha.is_some() && position > 0,
                "missing guest binding"
            );
            binding.args.push(position.to_string());
        }
        let mut channel = Session::start(&binding.program, &binding.args)?;
        let until = (Instant::now() + Duration::from_secs(8)).min(budget.started + duration);
        if let Some(rt) = &plan.runtime {
            ensure!(
                plan.instance_sha.is_some() && !chat.persistent && !tool.persistent,
                "session requires fresh transport"
            );
            channel.enable_cooperative_stop();
            channel.send_checked(
                &json!({"schema":"workspace.open/1","session":rt}),
                until,
                || contact(input),
            )?;
        }
        let ready = channel.receive(until, || contact(input))?;
        let mut expected = json!({"schema":"workload.ready/1","harness":binding.runtime()?,"executor":scope.module_sha});
        if let Some(id) = &plan.instance_sha {
            expected["schema"] = json!("workload.ready/2");
            expected["environment_sha"] = json!(binding.environment_sha);
            expected["instance_sha"] = json!(id);
            expected["run"] = json!(plan.run);
            expected["operation"] = json!(plan.parent);
        }
        if let Some(rt) = &plan.runtime {
            expected["schema"] = json!("workload.ready/3");
            expected["session_sha"] = json!(rt.pin()?);
        }
        ensure!(ready == expected, "wrong workload");
        channel
    } else {
        ensure!(
            frame["workload"].is_null() && plan.runtime.is_none(),
            "unbound workload"
        );
        Session::private("__harness", &dir)?
    };
    // A failed deployment check is a preparation failure. The controller
    // retains the admission and instance hold, but no allocation exists
    // to account for an empty journal. Never start work before activation.
    contact(input)?;
    let mut journal = Journal::delegated(
        &plan.parent,
        &serde_json::from_value::<PathBuf>(frame["witness"].clone())?,
    )?;
    let challenge = crate::id();
    journal.append("received",json!({"allocation":plan,"settings":control::settings(plan),"owner":owner,"offer":digest(frame)?,"harness_pid":harness.id(),"supervisor_pid":std::process::id()}))?;
    let accepted = json!({"challenge":challenge});
    journal.append("accepted", json!({"digest":digest(&accepted)?}))?;
    let requested = Instant::now();
    journal.reply(accepted)?;
    let confirmation = input.recv_timeout(Duration::from_secs(10))?;
    ensure!(
        confirmation["schema"] == "supervision.activate/1",
        "missing activation"
    );
    let confirm = &confirmation["body"];
    let request: wire::Request = serde_json::from_value(confirm["request"].clone())?;
    let authority: Authority = serde_json::from_value(confirm["authority"].clone())?;
    let lease =
        control::Lease::activate(input, owner, &confirmation, authority.expires, requested)?;
    ensure!(
        confirmation["authority_revision"] == authority.revision,
        "authorization mismatch"
    );
    let now = governance::now()?;
    ensure!(
        confirm["schema"] == "agent.activate/1"
            && confirm["challenge"] == challenge
            && confirm["scope"] == frame["scope"]
            && authority
                .tool
                .as_ref()
                .map_or(plan.team && plan.count("calls") == 0, |s| {
                    crate::catalog::sha(s)
                })
            && [&authority.execute, &authority.inference]
                .into_iter()
                .all(|d| crate::catalog::sha(d))
            && authority.revision > 0
            && authority.expires > now
            && authority.expires <= now + 300
            && request.binding.operation == plan.parent
            && request.binding.run == plan.run
            && scope.request_sha == digest(&request)?
            && plan.permits(&scope, now),
        "stale workload"
    );
    journal.append(
        "dispatch_intent",
        json!({"authority":authority,"request":scope.request_sha,"control":lease.progress()}),
    )?;
    let end = (budget.started + duration)
        .min(Instant::now() + Duration::from_secs((authority.expires - now) as u64));
    let mut work = Work {
        lease,
        cleaning,
        frame,
        journal,
        harness,
        scope,
        authority,
        end,
        started: budget.started,
        phase: "admission",
        progress: Progress::default(),
    };
    let mut diagnostic = None;
    let result = match work.trajectory(request, budget, channels) {
        Ok(r) => r,
        Err(err) => {
            // Retain only bounded controller categories on the private journal.
            // Do not persist arbitrary adapter messages or change settlement.
            let class = if err.is::<supervision::Deadline>() {
                "deadline"
            } else if err.is::<std::io::Error>() {
                "io"
            } else {
                "unconfirmed"
            };
            diagnostic =
                Some(json!({"phase":work.phase,"class":class,"elapsed_us":work.elapsed()}));
            let reason = if err.is::<supervision::Deadline>() {
                Failure::Deadline
            } else {
                Failure::Unconfirmed
            };
            json!({"failure":reason})
        }
    };
    let runtime = budget.plan.runtime.is_some();
    fence(&work.lease, cleaning);
    let mut stop_sent = None;
    if budget.plan.runtime.is_some() && result.get("failure").is_some() {
        // No acknowledgement can release a remote hold. Bound the attempt
        // even when the runtime is stuck or its transport is broken.
        work.harness.allow_launcher_exit();
        stop_sent = Some(
            work.harness
                .send(
                    &json!({"schema":"agent.stop/1"}),
                    Instant::now() + Duration::from_millis(40),
                )
                .is_ok(),
        );
    }
    let stop_failures = if runtime || result.get("failure").is_some() {
        channels.close(Some(work.harness))
    } else {
        work.harness
            .stop_result()
            .err()
            .map(|f| (LocalRole::Harness, f))
            .into_iter()
            .collect()
    };
    let transport_ceased = stop_failures.is_empty();
    let local_ceased = transport_ceased && budget.plan.workload_sha.is_none();
    let elapsed = budget.started.elapsed().as_micros();
    let mut finish = json!({"digest":digest(&result)?,"control":work.lease.progress(),"elapsed_us":elapsed,"local_ceased":local_ceased,"failure":result.get("failure")});
    if budget.plan.runtime.is_some() {
        finish["transport_ceased"] = json!(transport_ceased);
        finish["stop_sent"] = json!(stop_sent);
    }
    if !transport_ceased {
        finish["stop_failures"] = json!(stop_failures);
    }
    work.progress.attach(&mut finish);
    if let Some(detail) = diagnostic {
        finish["diagnostic"] = detail;
    }
    if let Err(err) = work.journal.append("finished", finish.clone()) {
        // The only permitted post-fence write is an observation in the
        // protected witness. Its existence grants no activation or release.
        work.journal.teardown(journal::Teardown {
            owner: digest(owner)?,
            revision: work.authority.revision,
            elapsed_us: elapsed.try_into()?,
            stop_sent,
            transport_ceased,
            stop_failures,
            progress: finish["progress"].as_array().cloned().unwrap_or_default(),
            restriction: work.lease.restriction(Duration::from_millis(400)),
        })?;
        return Err(err);
    }
    work.journal.reply(result)
}

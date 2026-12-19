//! Only this private pipe binds a workload to the assignment. Workload
//! replies carry neither authority nor destinations, sequence selects the call.
use super::*;
use wire::Output;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Authority {
    pub execute: String,
    pub tool: String,
    pub inference: String,
    pub revision: i64,
    pub expires: i64,
}

struct Work<'a> {
    lease: control::Lease<'a>,
    frame: &'a Value,
    journal: Journal,
    harness: Session,
    scope: Exchange,
    authority: Authority,
    end: Instant,
    started: Instant,
    phase: &'static str,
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
    fn trajectory(
        &mut self,
        request: wire::Request,
        budget: &mut Budget,
        channels: &mut Channels,
    ) -> Result<Value> {
        self.check()?;
        // Only this trusted host enforces wall-clock validity. Pass the
        // checked admission time to the isolated, import-free guest.
        let admitted = governance::now()?;
        ensure!(
            budget.plan.permits(&self.scope, admitted) && admitted < self.authority.expires,
            supervision::Deadline
        );
        let mut message = json!({"scope":self.scope,"request":request,"admitted_at":admitted});
        let mut generated = false;
        for seq in 1..=65 {
            self.phase = "workload";
            self.check()?;
            let begin = self.elapsed();
            let deadline = (Instant::now() + Duration::from_secs(10)).min(self.end);
            self.harness
                .send_checked(&message, deadline, || self.lease.check())?;
            let reply = self.harness.receive(deadline, || self.check())?;
            self.check()?;
            ensure!(reply["seq"] == seq, "out of order turn");
            let invoked = self.elapsed();
            let output: Output = serde_json::from_value(reply["output"].clone())?;
            match output {
                Output::Submission(ref sub) if generated && sub.events.is_empty() => {
                    return Ok(json!({"output":output}));
                }
                Output::Rejected => return Ok(json!({"failure":Failure::Rejected})),
                Output::Generate(_) | Output::Tool(_) => {}
                _ => return Ok(json!({"failure":Failure::InvalidReply})),
            }
            let plan = budget.plan.clone();
            let Some(call) = plan.call(output)? else {
                return Ok(json!({"failure":Failure::InvalidReply}));
            };
            let tool = call.action == "tool";
            if seq > 64 || !budget.fits(tool)? {
                return Ok(json!({"failure":Failure::BudgetExhausted}));
            }
            let mut child = self.scope.clone();
            let op = crate::id();
            child.assignment = Some(crate::id().try_into().map_err(anyhow::Error::msg)?);
            child.authorization = if tool {
                self.authority.tool.clone()
            } else {
                self.authority.inference.clone()
            };
            child.request_sha = call.parameters.clone();
            child.issued = governance::now()?;
            child.expires = (child.issued + 30).min(self.authority.expires);
            let offer = call.offer(&child, &plan, &op);
            let sha = digest(&offer)?;
            budget.reserve(&offer, tool)?;
            self.journal.append(
                "reserved",
                json!({"seq":seq,"offer":offer,"revision":self.authority.revision,"maximum":plan.tariff.maximum(tool)?}),
            )?;
            let reserved = self.elapsed();
            let protocol = if tool { "tool" } else { "chat" };
            self.phase = "adapter_connect";
            let remaining = Duration::from_secs(child.expires.try_into()?).saturating_sub(
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?,
            );
            let discovery = (Instant::now() + remaining.min(Duration::from_secs(10))).min(self.end);
            let setup = Instant::now();
            let (mut session, reuse, key, mode) =
                channels.connect(tool, self.frame[protocol].clone(), &plan, discovery, || {
                    self.check()
                })?;
            let setup_us = setup.elapsed().as_micros();
            self.check()?;
            self.phase = "offer";
            let offered = Instant::now();
            session.send_checked(&offer, discovery, || self.check())?;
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
            let deadline = Instant::now() + valid;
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
                session.send_checked(
                    &activation,
                    deadline.min(Instant::now() + Duration::from_millis(120)),
                    || lease.fast(),
                )
            })?;
            self.phase = "service_reply";
            let response = session.receive(deadline, || self.check())?;
            let received = self.elapsed();
            let reuse = session.retain(reuse)?;
            let result = agent::verify(&plan, &op, &call, &sha, response)?;
            self.check()?;
            budget.observe(tool, &result)?;
            let permitted = crate::preservation::permitted(result.text.as_bytes());
            let event = json!({"schema":"agent.observation/1","operation":op,"actor":plan.actor,"action":call.action,
                "assignment":child.assignment,"destination":call.destination,"parameters_sha":call.parameters,
                "offer_sha":sha,"result_sha":hash(result.text.as_bytes()),"service_us":result.elapsed,
                "inference":result.chat,"tool_result":(tool && permitted).then_some(&result.text),"revision":self.authority.revision,
                "adapter_retained":reuse,"admission_hold_us":self.journal.hold_us,"supervisor_us":[begin,invoked,reserved,received,self.elapsed()]});
            self.journal.append("call_observed", event)?;
            if !permitted {
                return Ok(json!({"failure":Failure::Restricted}));
            }
            if reuse {
                *(if tool {
                    &mut channels.tool
                } else {
                    &mut channels.chat
                }) = Some((key, session));
            }
            generated |= !tool;
            message = json!({"seq":seq,"action":call.action,"result":result.text});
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
) -> Result<()> {
    let plan = &budget.plan;
    let dir: PathBuf = serde_json::from_value(frame["workspace"].clone())?;
    let scope: Exchange = serde_json::from_value(frame["scope"].clone())?;
    ensure!(
        dir.is_absolute()
            && plan.tool.is_some()
            && plan.permits(&scope, governance::now()?)
            && scope.module_sha == hash(&crate::evidence::bytes(&dir.join("executor.wasm"))?),
        "invalid workload"
    );
    let mut journal = Journal::delegated(
        &plan.parent,
        &serde_json::from_value::<PathBuf>(frame["witness"].clone())?,
    )?;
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
        let channel = Session::start(&binding.program, &binding.args)?;
        let ready = channel.receive(Instant::now() + Duration::from_secs(8), || contact(input))?;
        let mut expected = json!({"schema":"workload.ready/1","harness":binding.runtime()?,"executor":scope.module_sha});
        if let Some(id) = &plan.instance_sha {
            expected["schema"] = json!("workload.ready/2");
            expected["environment_sha"] = json!(binding.environment_sha);
            expected["instance_sha"] = json!(id);
            expected["run"] = json!(plan.run);
            expected["operation"] = json!(plan.parent);
        }
        ensure!(ready == expected, "wrong workload");
        channel
    } else {
        ensure!(frame["workload"].is_null(), "unbound workload");
        Session::private("__harness", &dir)?
    };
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
            && [&authority.execute, &authority.tool, &authority.inference]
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
    let end = (budget.started + Duration::from_secs(300))
        .min(Instant::now() + Duration::from_secs((authority.expires - now) as u64));
    let mut work = Work {
        lease,
        frame,
        journal,
        harness,
        scope,
        authority,
        end,
        started: budget.started,
        phase: "admission",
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
    let local_ceased = work.harness.stop_and_wait() && budget.plan.workload_sha.is_none();
    drop(work.harness);
    let elapsed = budget.started.elapsed().as_micros();
    let mut finish = json!({"digest":digest(&result)?,"control":work.lease.progress(),"elapsed_us":elapsed,"local_ceased":local_ceased,"failure":result.get("failure")});
    if let Some(detail) = diagnostic {
        finish["diagnostic"] = detail;
    }
    work.journal.append("finished", finish)?;
    work.journal.reply(result)
}

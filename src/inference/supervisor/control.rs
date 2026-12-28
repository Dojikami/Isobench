//! The controller creates the supervisor on a private child pipe. The
//! installation pin is checked against independent protected storage. An
//! ownership digest binds every subsequent message to this one offer.
use super::*;
use crate::harness::Coordination;
use crate::organization::TeamCall;
use std::{cell::Cell, sync::OnceLock};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Owner {
    installation: String,
    generation: String,
    controller: String,
    supervisor: u32,
    assignment: String,
    ownership: u32,
    operation: String,
    fingerprint: String,
    issued_revision: i64,
}
impl Owner {
    pub fn bind(
        store: &Store,
        session: &Session,
        scope: &Exchange,
        operation: &str,
        plan: &impl Serialize,
    ) -> Result<Self> {
        static CONTROLLER: OnceLock<String> = OnceLock::new();
        let assignment = scope
            .assignment
            .as_ref()
            .context("missing assignment")?
            .as_str()
            .to_owned();
        let issued_revision = store.db.query_row(
            "SELECT max(revision) FROM assignment_authority WHERE assignment=?",
            [&assignment],
            |r| r.get(0),
        )?;
        Ok(Self {
            installation: scope.installation.clone(),
            generation: scope.generation.clone(),
            controller: CONTROLLER.get_or_init(crate::id).clone(),
            supervisor: session.id(),
            assignment,
            ownership: 1,
            operation: operation.into(),
            fingerprint: digest(&(scope, plan))?,
            issued_revision,
        })
    }
    pub fn verify(
        &self,
        record: &Value,
        scope: &Exchange,
        operation: &str,
        plan: &impl Serialize,
    ) -> Result<()> {
        ensure!(
            record["schema"] == "owner/3"
                && record["generation"] == self.generation
                && record["installation"] == self.installation
                && record["owner"] == scope.caller
                && self.installation == scope.installation
                && self.generation == scope.generation
                && crate::valid_id(&self.controller)
                && self.supervisor == std::process::id()
                && self.ownership == 1
                && scope
                    .assignment
                    .as_ref()
                    .is_some_and(|a| a.as_str() == self.assignment)
                && self.operation == operation
                && self.fingerprint == digest(&(scope, plan))?
                && self.issued_revision > 0
                && governance::now()? < scope.expires,
            "stale supervisor ownership"
        );
        Ok(())
    }
    pub fn start(
        frame: &Value,
        operation: &str,
        plan: &impl Serialize,
        controller: &mut Option<String>,
    ) -> Result<Self> {
        let dir: PathBuf = serde_json::from_value(frame["witness"].clone())?;
        let guard = dir.parent().context("no checkpoint store")?;
        let pin = guard.join("owner.json");
        ensure!(
            pin.metadata()?.permissions().readonly() && dir == guard.join("allocations"),
            "unprotected owner"
        );
        let record: Value = wire::decode(&crate::evidence::bytes(&pin)?)?;
        let owner: Self = serde_json::from_value(frame["owner"].clone())?;
        let scope = if frame.get("scope").is_some() {
            &frame["scope"]
        } else {
            &frame["offer"]["exchange"]
        };
        owner.verify(
            &record,
            &serde_json::from_value(scope.clone())?,
            operation,
            plan,
        )?;
        ensure!(
            controller.get_or_insert_with(|| owner.controller.clone()) == &owner.controller,
            "controller replaced"
        );
        Ok(owner)
    }
}

// No disconnected authority. Renewal confirms ongoing contact. It cannot
// replace the original grant, extend expiry or change any allocation.
const LEASE: Duration = Duration::from_millis(1500);
// One terminal budget: a stop write (40 ms), a possible failed-write
// abort (500 ms), parallel launcher/service grace (850/160 ms), tree
// confirmation (500 ms), then scheduling and persistence margin.
pub(super) const CLEANUP: Duration = Duration::from_millis(2200);
pub(crate) const OBSERVE: Duration = Duration::from_millis(2500);
// A blocked journal flush must not allow an owned job to survive contact
// loss. Normal cancellation cooperates first. Closing this process releases
// the non-inheritable Windows job handles even if the main thread is stuck.
fn watchdog(since: Instant, end: Instant) -> mpsc::Sender<Option<Instant>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut start = since;
        loop {
            let bound = end.min(start + LEASE) + Duration::from_millis(200);
            match rx.recv_timeout(bound.saturating_duration_since(Instant::now())) {
                Ok(Some(next)) => start = next,
                // Only the irrevocably fenced terminal path can enter
                // this state. Never accept another renewal or reset its timer.
                Ok(None) => match rx.recv_timeout(CLEANUP) {
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    _ => std::process::exit(1),
                },
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => std::process::exit(1),
            }
        }
    });
    tx
}
pub(super) struct Lease<'a> {
    input: &'a mpsc::Receiver<Value>,
    owner: String,
    revision: i64,
    expiry: i64,
    since: Cell<Instant>,
    round: Cell<u32>,
    fenced: Cell<bool>,
    restriction: Cell<Option<Value>>,
    end: Instant,
    watchdog: mpsc::Sender<Option<Instant>>,
}
impl<'a> Lease<'a> {
    // Durable admission can outlast a contact interval. A queued activation
    // alone cannot establish fresh contact. Require a new challenge against
    // the active revision before handing the direct adapter any authority.
    pub fn activate_direct(
        input: &'a mpsc::Receiver<Value>,
        owner: &Owner,
        confirmation: &Value,
        expiry: i64,
        deadline: Instant,
        journal: &mut Journal,
    ) -> Result<Self> {
        ensure!(Instant::now() < deadline, supervision::Deadline);
        let lease = Self::activate(input, owner, confirmation, expiry, Instant::now())?;
        if let Err(err) = lease.fast().and_then(|()| lease.renew(None, deadline)) {
            // A bound stop can be queued or answer the first challenge.
            // The accepted prefix has no dispatch intent to carry this revision.
            if let Some(note) = lease.restriction(Duration::ZERO) {
                journal.append(
                    "stop",
                    json!({"cessation":"unconfirmed",
                    "authority_revision":lease.revision,"restriction":note}),
                )?;
            }
            return Err(err);
        }
        Ok(lease)
    }

    pub fn activate(
        input: &'a mpsc::Receiver<Value>,
        owner: &Owner,
        confirmation: &Value,
        expiry: i64,
        requested: Instant,
    ) -> Result<Self> {
        let id = digest(owner)?;
        let revision = confirmation["authority_revision"]
            .as_i64()
            .context("authorization revision")?;
        ensure!(
            confirmation["owner"] == id
                && revision > owner.issued_revision
                && confirmation["active_revision"] == 2
                && requested.elapsed() < LEASE
                && expiry > governance::now()?,
            "stale activation"
        );
        let start = Instant::now();
        let remaining = Duration::from_secs(expiry.try_into()?)
            .saturating_sub(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?);
        ensure!(!remaining.is_zero(), supervision::Deadline);
        let end = start + remaining;
        Ok(Self {
            input,
            owner: id,
            revision,
            expiry,
            since: Cell::new(requested),
            round: Cell::new(0),
            fenced: Cell::new(false),
            restriction: Cell::new(None),
            end,
            watchdog: watchdog(requested, end),
        })
    }
    pub fn end_execution(&self) {
        self.fenced.set(true);
        let _ = self.watchdog.send(None);
    }
    fn remaining(&self) -> Duration {
        self.end
            .min(self.since.get() + LEASE)
            .saturating_duration_since(Instant::now())
    }
    pub fn fast(&self) -> Result<()> {
        ensure!(!self.fenced.replace(true), "fenced authority");
        ensure!(
            !self.remaining().is_zero() && governance::now()? < self.expiry,
            supervision::Deadline
        );
        match self.input.try_recv() {
            Err(mpsc::TryRecvError::Empty) => {}
            Ok(message) => {
                self.observe(&message);
                anyhow::bail!("controller lost or stop");
            }
            Err(_) => anyhow::bail!("controller lost or stop"),
        }
        self.fenced.set(false);
        Ok(())
    }
    pub fn check(&self) -> Result<()> {
        self.fast()?;
        if self.since.get().elapsed() < Duration::from_millis(400) {
            return Ok(());
        }
        self.renew(None, self.end)?;
        Ok(())
    }

    // A team call travels on the assignment's protected control pipe. It
    // requires a fresh round even if the last ordinary renewal was recent.
    pub fn coordinate(
        &self,
        operation: &str,
        seq: u32,
        request: &Coordination,
        deadline: Instant,
        wait_until_us: Option<i64>,
    ) -> Result<Option<String>> {
        self.fast()?;
        // Charge time already spent on the pipe against the same lease.
        let now = crate::organization::micros()?;
        let left = self
            .remaining()
            .min(deadline.saturating_duration_since(Instant::now()));
        let mut until = now + i64::try_from(left.as_micros())?;
        if let Some(end) = wait_until_us {
            until = until.min(end);
        }
        ensure!(until > now, supervision::Deadline);
        let team = json!({"operation":operation,"seq":seq,"request":request,
            "until_us":until,"wait_until_us":wait_until_us});
        self.renew(Some(team), deadline)
    }

    fn renew(&self, team: Option<Value>, deadline: Instant) -> Result<Option<String>> {
        self.fenced.set(true);
        let start = Instant::now();
        let mut request = json!({"schema":"supervision.status/1","owner":self.owner,"revision":self.revision,
            "round":self.round.get()+1,"challenge":crate::id()});
        if let Some(call) = team {
            request["team"] = call;
        }
        {
            let mut out = io::stdout().lock();
            serde_json::to_writer(&mut out, &request)?;
            out.write_all(b"\n")?;
            out.flush()?;
        }
        let mut reply = self.input.recv_timeout(
            self.remaining()
                .min(deadline.saturating_duration_since(Instant::now())),
        )?;
        self.observe(&reply);
        let result = if request.get("team").is_some() {
            let result = reply
                .as_object_mut()
                .and_then(|obj| obj.remove("result"))
                .context("missing team decision")?;
            let text: Option<String> = serde_json::from_value(result)?;
            ensure!(
                text.as_ref().is_none_or(
                    |s| s.len() <= 32768 && crate::preservation::permitted(s.as_bytes())
                ),
                "invalid team result"
            );
            text
        } else {
            None
        };
        let mut expected = request;
        expected["schema"] = json!("supervision.renew/1");
        ensure!(
            reply == expected
                && !self.remaining().is_zero()
                && Instant::now() < deadline
                && governance::now()? < self.expiry,
            "lost renewal"
        );
        self.watchdog.send(Some(start))?;
        self.since.set(start);
        self.round.set(self.round.get() + 1);
        self.fenced.set(false);
        self.fast()?;
        Ok(result)
    }
    // Even a malformed or stale message still fails closed. Only a bound
    // stop can be attributed to a restriction in the terminal evidence.
    fn observe(&self, frame: &Value) {
        if frame.as_object().is_some_and(|o| o.len() == 4)
            && frame["schema"] == "supervision.stop/1"
            && frame["owner"] == self.owner
            && frame["revision"] == self.revision
            && let Some(mut note @ Value::Object(_)) = frame.get("restriction").cloned()
            && note.get("effect").is_none()
        {
            note["effect"] = json!("admission_closed");
            if journal::valid_restriction(&note, self.revision) {
                self.restriction.set(Some(note));
            }
        }
    }

    pub(super) fn restriction(&self, wait: Duration) -> Option<Value> {
        if let Some(note) = self.restriction.take() {
            return Some(note);
        }
        // The admission fence can win the race with the control pipe.
        // Only collect attribution after local cleanup, never renew or
        // extend the watchdog while waiting for it.
        if let Ok(frame) = self.input.recv_timeout(wait.min(self.remaining())) {
            self.observe(&frame);
        }
        self.restriction.take()
    }

    pub fn progress(&self) -> Value {
        json!({"owner":self.owner,"revision":self.revision,"renewals":self.round.get(),"expires":self.expiry})
    }
}

pub(crate) struct Link {
    pub owner: String,
    pub revision: i64,
    round: u32,
    stopped: bool,
}
impl Link {
    pub fn new(owner: &Owner, revision: i64) -> Result<Self> {
        Ok(Self {
            owner: digest(owner)?,
            revision,
            round: 0,
            stopped: false,
        })
    }
    pub fn confirm(&self, body: Value) -> Value {
        json!({"schema":"supervision.activate/1","owner":self.owner,"active_revision":2,
            "authority_revision":self.revision,"body":body})
    }
    pub fn respond(
        &mut self,
        session: &mut Session,
        value: Value,
        deadline: Instant,
        resident: Option<(&mut Store, &str)>,
    ) -> Result<Option<Value>> {
        if value["schema"] != "supervision.status/1" {
            return Ok(Some(value));
        }
        let revision = self.revision;
        let reply = self.renewal(value, |call| {
            let (store, parent) = resident.context("team requires resident controller")?;
            ensure!(Instant::now() < deadline, supervision::Deadline);
            crate::organization::coordinate(store, parent, revision, &call, deadline)
        })?;
        session.send(
            &reply,
            deadline.min(Instant::now() + Duration::from_millis(100)),
        )?;
        Ok(None)
    }
    fn renewal(
        &mut self,
        mut value: Value,
        decide: impl FnOnce(TeamCall) -> Result<Option<String>>,
    ) -> Result<Value> {
        ensure!(
            !self.stopped
                && value["schema"] == "supervision.status/1"
                && value["owner"] == self.owner
                && value["revision"] == self.revision
                && value["round"] == self.round + 1
                && value["challenge"].as_str().is_some_and(crate::valid_id)
                && value
                    .as_object()
                    .is_some_and(|m| m.len() == 5 + usize::from(m.contains_key("team"))),
            "stale status"
        );
        if let Some(team) = value.get("team") {
            let call: TeamCall = serde_json::from_value(team.clone())?;
            call.validate(LEASE)?;
            value["result"] = json!(decide(call)?);
        }
        value["schema"] = json!("supervision.renew/1");
        self.round += 1;
        Ok(value)
    }
    pub fn restrict(&mut self, session: &mut Session, db: &Connection, op: &str) {
        let note = governance::stop_evidence(db, op, self.revision)
            .ok()
            .flatten();
        self.stop(session, note);
    }
    pub fn stop(&mut self, session: &mut Session, restriction: Option<Value>) {
        if std::mem::replace(&mut self.stopped, true) {
            return;
        }
        let mut frame =
            json!({"schema":"supervision.stop/1","owner":self.owner,"revision":self.revision});
        if let Some(note) = restriction {
            frame["restriction"] = note;
        }
        let _ = session.send(&frame, Instant::now() + Duration::from_millis(40));
    }
}

pub(super) fn settings(plan: &Allocation) -> Value {
    let settings = json!({"share":plan.share,"tariff":plan.tariff,"generation_limit":plan.limit,"guest":plan.workload_sha,
        "chat":plan.chat.adapter_sha,"tool":plan.tool.as_ref().map(|t|&t.adapter_sha)});
    json!({"requested":settings,"sent":settings,"confirmed":settings,"source":"supervisor.local-pins/1",
        "effective":{"local_reservation":plan.share,"max_requests":plan.count("requests"),"max_calls":plan.count("calls"),
        "generation_request_ceiling":plan.limit,"provider":null},
        "isolation":"unqualified","provider_enforcement":"unverified"})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stalled_activation_fences_before_stop_confirmation() -> Result<()> {
        const CASE: &str = "ISOBENCH_TEST_STALLED_ACTIVATION";
        let Ok(mode) = std::env::var(CASE) else {
            for mode in ["expiry", "eof"] {
                let result = std::process::Command::new(std::env::current_exe()?)
                    .arg("stalled_activation_fences_before_stop_confirmation")
                    .env(CASE, mode)
                    .output()?;
                assert!(result.status.success(), "{mode}: {:?}", result);
            }
            return Ok(());
        };
        // No reader. Force an actual blocked write in an owned child.
        let mut channel =
            Session::start(&std::env::current_exe()?, &["sleeping_pipe_target".into()])?;
        let cache = Session::start(&std::env::current_exe()?, &["sleeping_pipe_target".into()])?;
        let cleaning = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let start = Instant::now();
        let end = start
            + if mode == "expiry" {
                Duration::from_millis(110)
            } else {
                Duration::from_secs(4)
            };
        let lease = Lease {
            input: &rx,
            owner: crate::id(),
            revision: 1,
            expiry: governance::now()? + 30,
            since: Cell::new(start),
            round: Cell::new(0),
            fenced: Cell::new(false),
            restriction: Cell::new(None),
            end,
            watchdog: watchdog(start, end),
        };
        let marker = cleaning.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(if mode == "eof" { 90 } else { 1500 }));
            drop(tx);
            super::super::eof_fence(&marker)
        });
        let result = channel.send_fenced(
            &json!("x".repeat(256 * 1024)),
            end,
            || lease.fast(),
            || {
                super::super::allocation::fence(&lease, &cleaning);
                // Model a slow OS confirmation after tree termination. RC1's
                // expiry and EOF watchdogs both preempted this close.
                std::thread::sleep(Duration::from_millis(660));
            },
        );
        assert!(result.is_err() && cleaning.load(Ordering::Acquire));
        assert!(lease.check().is_err() && lease.round.get() == 0);
        assert!(Session::stop_all([channel, cache]));
        assert!(start.elapsed() < CLEANUP);
        Ok(())
    }
    #[test]
    fn sleeping_pipe_target() {
        if std::env::args().any(|a| a == "sleeping_pipe_target") {
            std::thread::sleep(Duration::from_secs(5));
        }
    }
    #[test]
    fn tight_expiry_fences_dispatch_but_allows_terminal_cleanup() -> Result<()> {
        // Exercise the actual watchdog in a subprocess: a stuck supervisor
        // must die, including one stuck after the one-way cleanup transition.
        const CASE: &str = "ISOBENCH_WATCHDOG_TEST";
        if let Ok(scenario) = std::env::var(CASE) {
            let (_tx, rx) = mpsc::channel();
            let start = Instant::now();
            let end = start + Duration::from_millis(40);
            let lease = Lease {
                input: &rx,
                owner: crate::id(),
                revision: 1,
                expiry: governance::now()? + 30,
                since: Cell::new(start),
                round: Cell::new(0),
                fenced: Cell::new(false),
                restriction: Cell::new(None),
                end,
                watchdog: watchdog(start, end),
            };
            std::thread::sleep(Duration::from_millis(60));
            assert!(lease.fast().is_err());
            if scenario != "stalled" {
                lease.end_execution();
                assert!(lease.check().is_err());
                assert_eq!(lease.round.get(), 0);
            }
            std::thread::sleep(if scenario == "cleanup" {
                Duration::from_millis(600)
            } else {
                OBSERVE + Duration::from_secs(1)
            });
            return Ok(());
        }
        for scenario in ["cleanup", "stalled", "stalled_cleanup"] {
            let start = Instant::now();
            let output = std::process::Command::new(std::env::current_exe()?)
                .arg("tight_expiry_fences_dispatch_but_allows_terminal_cleanup")
                .env(CASE, scenario)
                .output()?;
            let elapsed = start.elapsed();
            if scenario == "cleanup" {
                assert!(output.status.success());
            } else {
                assert_eq!(output.status.code(), Some(1));
                let budget = if scenario == "stalled" {
                    Duration::from_millis(200)
                } else {
                    CLEANUP
                };
                assert!(elapsed >= budget && elapsed < budget + Duration::from_secs(1));
            }
        }
        Ok(())
    }

    #[test]
    fn only_fresh_team_rounds_can_request_a_decision() -> Result<()> {
        let mut link = Link {
            owner: hash(b"owner"),
            revision: 3,
            round: 0,
            stopped: false,
        };
        let mut status = json!({"schema":"supervision.status/1","owner":link.owner,
            "revision":3,"challenge":crate::id(),"round":1,
            "team":{"operation":crate::id(),"seq":1,"until_us":crate::organization::micros()?+1_400_000,
                "wait_until_us":crate::organization::micros()?+4_900_000,
                "request":{"action":"wait","peer":"beta","key":"reply","timeout_ms":5000}}});
        let refuse = |_| -> Result<Option<String>> { panic!("unexpected dispatch") };
        for (key, val) in [
            ("owner", json!(hash(b"other"))),
            ("revision", json!(4)),
            ("round", json!(2)),
            ("result", json!("forged")),
        ] {
            let mut wrong = status.clone();
            wrong[key] = val;
            assert!(link.renewal(wrong, refuse).is_err());
        }
        for (key, val) in [
            ("until_us", json!(crate::organization::micros()?)),
            (
                "until_us",
                json!(crate::organization::micros()? + 5_000_000),
            ),
            ("wait_until_us", json!(crate::organization::micros()?)),
            (
                "wait_until_us",
                json!(crate::organization::micros()? + 6_000_000),
            ),
            ("wait_until_us", Value::Null),
            ("until_ms", json!(1)),
            ("operation", json!("fake")),
            ("seq", json!(65)),
            ("actor", json!("beta")),
        ] {
            let mut wrong = status.clone();
            wrong["team"][key] = val;
            assert!(link.renewal(wrong, refuse).is_err());
        }
        let pending = link.renewal(status.clone(), |call| {
            assert_eq!(call.operation, status["team"]["operation"]);
            Ok(None)
        })?;
        assert_eq!(pending.get("result"), Some(&Value::Null));
        assert!(link.renewal(status.clone(), refuse).is_err());
        status["round"] = json!(2);
        status["challenge"] = json!(crate::id());
        let reply = link.renewal(status.clone(), |_| Ok(Some("answer".into())))?;
        assert_eq!(reply["result"], "answer");
        assert_eq!(reply["team"], status["team"]);
        assert_eq!(reply["challenge"], status["challenge"]);
        link.stopped = true;
        status["round"] = json!(3);
        assert!(link.renewal(status, refuse).is_err());
        Ok(())
    }

    #[test]
    fn activation_bound_to_original_generation_operation_and_owner() -> Result<()> {
        let now = governance::now()?;
        let scope: Exchange = serde_json::from_value(
            json!({"schema":"local.exchange/1","installation":crate::id(),"generation":"1",
            "caller":hash(b"caller"),"module_sha":hash(b"module"),"actor":"worker","target":crate::id(),
            "activity":crate::id(),"assignment":crate::id(),"authorization":hash(b"grant"),
            "request_sha":hash(b"request"),"issued":now,"expires":now+30}),
        )?;
        let op = crate::id();
        let plan = json!({"role":"assessor","operation":op});
        let record = json!({"schema":"owner/3","owner":scope.caller,"installation":scope.installation,"generation":scope.generation});
        let owner = Owner {
            installation: scope.installation.clone(),
            generation: scope.generation.clone(),
            controller: crate::id(),
            supervisor: std::process::id(),
            assignment: scope.assignment.as_ref().unwrap().as_str().into(),
            ownership: 1,
            operation: op.clone(),
            fingerprint: digest(&(&scope, &plan))?,
            issued_revision: 8,
        };
        owner.verify(&record, &scope, &op, &plan)?;
        for k in ["installation", "generation", "owner"] {
            let mut next = record.clone();
            next[k] = json!(crate::id());
            assert!(owner.verify(&next, &scope, &op, &plan).is_err());
        }
        assert!(owner.verify(&record, &scope, &crate::id(), &plan).is_err());
        assert!(owner.verify(&record, &scope, &op, &json!({})).is_err());
        let (tx, rx) = mpsc::channel();
        let confirm = Link::new(&owner, 9)?.confirm(json!({}));
        for (k, v) in [
            ("authority_revision", json!(8)),
            ("active_revision", json!(1)),
            ("owner", json!(crate::id())),
        ] {
            let mut bad = confirm.clone();
            bad[k] = v;
            assert!(Lease::activate(&rx, &owner, &bad, scope.expires, Instant::now()).is_err());
        }
        assert!(Lease::activate(&rx, &owner, &confirm, now, Instant::now()).is_err());
        assert!(
            Lease::activate(&rx, &owner, &confirm, scope.expires, Instant::now() - LEASE).is_err()
        );
        let grant = Lease::activate(&rx, &owner, &confirm, scope.expires, Instant::now())?;
        grant.fast()?;
        // A duplicate activation on a live channel cannot authorize a second start.
        tx.send(confirm.clone())?;
        assert!(grant.fast().is_err());
        assert!(grant.fast().is_err());
        let stop = json!({"schema":"supervision.stop/1","owner":digest(&owner)?,"revision":9,
            "restriction":{"command_id":crate::id(),"initiator":"local","revision":10,
                "scope":{"experiment":crate::id()}}});
        for (path, value) in [
            ("/owner", json!(hash(b"other"))),
            ("/revision", json!(8)),
            ("/restriction/revision", json!(9)),
            ("/restriction/initiator", json!("")),
            ("/restriction/scope", json!({})),
        ] {
            let mut invalid = stop.clone();
            *invalid.pointer_mut(path).unwrap() = value;
            let lease = Lease::activate(&rx, &owner, &confirm, scope.expires, Instant::now())?;
            tx.send(invalid)?;
            assert!(lease.fast().is_err());
            assert!(lease.restriction(Duration::ZERO).is_none());
        }
        let mut forged = stop.clone();
        forged["restriction"]["effect"] = json!("admission_closed");
        let lease = Lease::activate(&rx, &owner, &confirm, scope.expires, Instant::now())?;
        tx.send(forged.clone())?;
        assert!(lease.fast().is_err());
        assert!(lease.restriction(Duration::ZERO).is_none());
        let lease = Lease::activate(&rx, &owner, &confirm, scope.expires, Instant::now())?;
        tx.send(stop)?;
        assert!(lease.fast().is_err());
        assert_eq!(
            lease.restriction(Duration::ZERO).unwrap(),
            forged["restriction"]
        );
        Ok(())
    }
}

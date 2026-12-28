//! Pure, import-free roles use the same ownership and activation protocol.
//! They never share a supervisor with an executor or another evaluator.
use super::*;
use crate::evidence;
use wire::{Output, Request, Role};

fn running(store: &Store, r: &Record, op: &str) -> Result<bool> {
    let current = if let Some(review) = &r.review {
        store.load_review(&review.id)?
    } else {
        store.load(&r.run)?
    };
    Ok(current.verify()?.running()
        && matches!(current.log.last(),Some(Event::Start{operation,..}) if operation==op))
}

pub(crate) async fn execute(
    writer: &Writer<'_>,
    install: &Installation,
    r: &mut Record,
    request: &Request,
    scope: &Exchange,
) -> Result<()> {
    let b = &request.binding;
    let op = &b.operation;
    let assignment = scope
        .assignment
        .as_ref()
        .context("missing assignment")?
        .as_str();
    let dir = tempfile::tempdir()?;
    let code = install.code(b.role)?;
    scope.verify(&code, request, governance::now()?)?;
    std::fs::write(dir.path().join("role.wasm"), code)?;
    let plan = json!({"role":b.role,"run":b.run,"operation":op,"method":b.method,"module_sha":scope.module_sha});
    let (mut session, owner, offer) = {
        let store = &mut **writer.borrow_mut();
        let session = fresh(store)?;
        let owner = Owner::bind(store, &session, scope, op, &plan)?;
        let frame = json!({"schema":"role.assign/1","owner":owner,"scope":scope,"role":plan,
            "workspace":dir.path(),"witness":store.history.witnesses().canonicalize()?});
        (session, owner, frame)
    };
    let fingerprint = digest(&offer)?;
    let until = Instant::now() + Duration::from_secs(10);
    session.send(&offer, write_limit(until))?;
    let acceptance = poll_supervisor(writer, &mut session, op, until, None).await;
    let (mut link, confirmation) = {
        let s = &mut **writer.borrow_mut();
        if !running(s, r, op)? {
            return Ok(());
        }
        let mut fail = |s: &mut Store, reason| s.advance(r, Event::Failure { reason });
        if !allowed(s, op, false)? {
            return fail(s, Failure::Revoked);
        }
        let Ok(reply) = acceptance else {
            return fail(s, Failure::Unavailable);
        };
        let (head, accepted) = Checkpoint::read(s, op, reply, 2, &fingerprint)?;
        let challenge = accepted["challenge"]
            .as_str()
            .filter(|s| crate::valid_id(s))
            .context("invalid challenge")?;
        if r.review.is_none()
            && let Some(sel) = &r.definition.selection
        {
            sel.current(install, &r.definition)?;
        }
        let tx = s.db.transaction_with_behavior(Immediate)?;
        let h = &s.history;
        let action = if b.role == Role::Executor {
            "execute"
        } else {
            "evaluate"
        };
        let grant=governance::decide(&tx,h,h.actor(),action,&scope.target,
            json!({"phase":"activate","operation":op,"assignment":assignment,"offer":fingerprint,"challenge":challenge}))?.require()?;
        let expires = grant
            .expires()
            .into_iter()
            .chain(crate::admission::activate(&tx, op)?)
            .fold(scope.expires, i64::min);
        ensure!(expires > governance::now()?, "expired role");
        governance::index(&tx, h, assignment, &grant)?;
        activate(&tx, assignment, op, &r.run, scope)?;
        head.commit(&tx, op)?;
        let link = Link::new(&owner, h.next_revision())?;
        let confirm =
            link.confirm(json!({"challenge":challenge,"expires":expires,"authority":grant.digest}));
        s.history.commit(tx, "role.activate")?;
        (link, confirm)
    };
    crate::runtime::turn().await;
    let deadline = Instant::now() + Duration::from_secs(10);
    let response = async {
        writer.borrow_mut().check_session()?;
        ensure!(allowed(&writer.borrow(), op, true)?, "inactive role");
        evidence::save(&dir.path().join("request.json"), request)?;
        session.send(&confirmation, write_limit(deadline))?;
        poll_supervisor(writer, &mut session, op, deadline, Some(&mut link)).await
    }
    .await;
    // Keep the pipe open for bounded role cleanup and terminal journal sync.
    if response.is_err() {
        observe_stop(&mut link, &mut session).await;
    }
    let s = &mut **writer.borrow_mut();
    s.check_session()?;
    if !running(s, r, op)? {
        return Ok(());
    }
    if !allowed(s, op, true)? {
        return s.advance(
            r,
            Event::Failure {
                reason: Failure::Revoked,
            },
        );
    }
    let reply = match response {
        Ok(reply) => reply,
        Err(err) => {
            return s.advance(
                r,
                Event::Failure {
                    reason: if err.is::<supervision::Deadline>() {
                        Failure::Deadline
                    } else {
                        Failure::Unavailable
                    },
                },
            );
        }
    };
    let (head, result) = Checkpoint::read(s, op, reply, 4, &fingerprint)?;
    let event = if let Some(f) = result.get("failure") {
        Event::Failure {
            reason: serde_json::from_value(f.clone())?,
        }
    } else {
        let output: Output = evidence::checked(
            &dir.path().join("output.json"),
            result["sha"].as_str().context("missing role result")?,
        )?;
        crate::finish(r, op, output).unwrap_or(Event::Failure {
            reason: Failure::InvalidReply,
        })
    };
    s.advance_bound(r, event, None, Some((op, head)))
}

pub(super) fn run(frame: &Value, input: &mpsc::Receiver<Value>) -> Result<()> {
    let scope: Exchange = serde_json::from_value(frame["scope"].clone())?;
    let plan = &frame["role"];
    let op = plan["operation"]
        .as_str()
        .context("missing role operation")?;
    let owner = Owner::start(frame, op, plan, &mut None)?;
    let dir: PathBuf = serde_json::from_value(frame["workspace"].clone())?;
    ensure!(dir.is_absolute(), "invalid role directory");
    let code = evidence::bytes(&dir.join("role.wasm"))?;
    ensure!(
        hash(&code) == scope.module_sha && plan["module_sha"] == scope.module_sha,
        "invalid role"
    );
    let mut journal = Journal::create(op)?;
    let settings = json!({"module":scope.module_sha,"imports":false,"timeout_ms":10000});
    journal.append(
        "received",
        json!({"owner":owner,"offer":digest(frame)?,"settings":{
        "requested":settings,"sent":settings,"confirmed":settings,"effective":settings,"source":"restricted-wasm/1"}}),
    )?;
    let challenge = crate::id();
    let reply = json!({"challenge":challenge});
    journal.append("accepted", json!({"digest":digest(&reply)?}))?;
    let start = Instant::now();
    journal.reply(reply)?;
    let confirmation = input.recv_timeout(Duration::from_secs(10))?;
    let body = &confirmation["body"];
    let expires = body["expires"].as_i64().context("missing expiry")?;
    ensure!(
        confirmation["schema"] == "supervision.activate/1"
            && body["challenge"] == challenge
            && body["authority"].as_str().is_some_and(crate::catalog::sha)
            && expires <= scope.expires,
        "invalid activation"
    );
    let lease = control::Lease::activate(input, &owner, &confirmation, expires, start)?;
    let req: Request = evidence::checked(&dir.join("request.json"), &scope.request_sha)?;
    ensure!(
        req.binding.operation == op
            && plan["role"] == json!(req.binding.role)
            && plan["method"] == req.binding.method
            && plan["run"] == req.binding.run,
        "unbound role"
    );
    scope.verify(&code, &req, governance::now()?)?;
    journal.append("dispatch_intent",json!({"authority":body["authority"],"control":lease.progress(),"request":scope.request_sha}))?;
    let result = match supervision::launch_checked(&code, &req, &scope, || lease.check()) {
        Ok(Output::Submission(ref sub)) if !crate::preservation::allowed(sub, None) => {
            json!({"failure":Failure::Restricted})
        }
        Ok(output) => json!({"sha":evidence::save(&dir.join("output.json"),&output)?}),
        Err(err) if err.is::<supervision::Unconfirmed>() => {
            record_stop(&mut journal, &lease)?;
            return Err(err);
        }
        Err(err) if err.is::<supervision::Deadline>() => json!({"failure":Failure::Deadline}),
        Err(_) => json!({"failure":Failure::Unavailable}),
    };
    if let Err(err) = lease.check() {
        record_stop(&mut journal, &lease)?;
        return Err(err);
    }
    journal.append(
        "observed",
        json!({"digest":digest(&result)?,"control":lease.progress()}),
    )?;
    journal.reply(result)
}

fn record_stop(journal: &mut Journal, lease: &control::Lease<'_>) -> Result<()> {
    if let Some(note) = lease.restriction(Duration::ZERO) {
        journal.append(
            "stop",
            json!({"cessation":"unconfirmed","restriction":note}),
        )?;
    }
    Ok(())
}

//! Separate process. One durable start fence per operation. No database access.
use crate::evidence;
use anyhow::{Context, Result, bail, ensure};
use contracts::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Adapter {
    schema: String,
    program: PathBuf,
    args: Vec<String>,
    dependencies: Vec<PathBuf>,
}

fn binary(path: &Path) -> Result<String> {
    ensure!(
        path.is_absolute() && path.is_file(),
        "expected an absolute program or dependency path"
    );
    let mut hasher = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}
fn resolve(path: Option<&Path>) -> Result<(String, Command)> {
    let me = env::current_exe()?;
    let build = binary(&me)?;
    let mut cmd;
    let fingerprint = if let Some(path) = path {
        let a: Adapter = read(File::open(path)?)?;
        ensure!(a.schema == "adapter/1", "unsupported adapter profile");
        let mut pins = vec![binary(&a.program)?];
        for file in &a.dependencies {
            pins.push(binary(file)?);
        }
        cmd = Command::new(&a.program);
        cmd.args(&a.args);
        digest(&("external/1", build, a, pins))?
    } else {
        cmd = Command::new(me);
        cmd.arg("worker").env_clear();
        #[cfg(windows)]
        if let Some(root) = env::var_os("SystemRoot") {
            cmd.env("SystemRoot", root);
        }
        digest(&("reference/1", build))?
    };
    Ok((fingerprint, cmd))
}
pub fn identity(profile: Option<&Path>) -> Result<String> {
    Ok(resolve(profile)?.0)
}

fn invoke(mut cmd: Command, request: &Request, path: &Path, external: bool) -> Result<Receipt> {
    let dir = tempfile::tempdir()?;
    let mut child = cmd
        .current_dir(dir.path())
        .stdin(File::open(path)?)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let out = child.stdout.take().context("missing reply stream")?;
    let reader = thread::spawn(move || {
        let mut data = Vec::new();
        out.take(LIMIT + 1).read_to_end(&mut data).map(|_| data)
    });
    let deadline = Instant::now() + Duration::from_secs(request.timeout_s.into());
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            child.wait()?;
            ensure!(!external, "external timeout, reconciliation required");
            return Ok(failed(request, Failure::TimedOut));
        }
        thread::sleep(Duration::from_millis(10));
    };
    while !reader.is_finished() {
        ensure!(Instant::now() < deadline, "reply stream remains open");
        thread::sleep(Duration::from_millis(10));
    }
    let data = reader
        .join()
        .map_err(|_| anyhow::anyhow!("reader failed"))??;
    ensure!(status.success(), "worker exit without confirmed outcome");
    let receipt: Receipt = read(data.as_slice()).context("invalid receipt")?;
    request.check_reply(&receipt)?;
    dir.close()?;
    Ok(receipt)
}

fn failed(req: &Request, reason: Failure) -> Receipt {
    Receipt {
        schema: "receipt/1".into(),
        run: req.run.clone(),
        operation: req.operation.clone(),
        outcome: Outcome::Failed { reason },
    }
}

pub fn supervise(
    folder: &Path,
    profile: Option<&Path>,
    backend: &str,
    request_sha: &str,
    reconcile: bool,
) -> Result<()> {
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(folder.join("owner.lock"))?;
    lock.try_lock().context("supervisor still active")?;
    let path = folder.join("request.json");
    let request: Request = evidence::checked(&path, request_sha)?;
    ensure!(
        request.schema == "request/1"
            && valid_id(&request.run)
            && valid_id(&request.operation)
            && (1..=1200).contains(&request.timeout_s),
        "invalid assignment"
    );
    let result = folder.join("receipt.json");
    if result.try_exists()? {
        return Ok(());
    }
    let (current, mut cmd) = resolve(profile)?;
    ensure!(current == backend, "adapter or executable changed");
    let fence = folder.join("started");
    let started = fence.try_exists()?;
    let recovering = reconcile || started;
    if started {
        ensure!(
            evidence::bytes(&fence)? == request_sha.as_bytes(),
            "journal identity mismatch"
        );
    } else if !reconcile {
        evidence::publish(&fence, request_sha.as_bytes())?;
    }
    let receipt = if recovering && profile.is_none() {
        // The pure reference worker cannot mutate external state or start descendants.
        failed(&request, Failure::Interrupted)
    } else {
        if profile.is_some() {
            cmd.arg(if recovering { "recover" } else { "execute" });
        }
        match invoke(cmd, &request, &path, profile.is_some()) {
            Ok(r) => r,
            Err(e) if profile.is_some() => bail!("adapter outcome uncertain: {e}"),
            Err(_) => failed(&request, Failure::Protocol),
        }
    };
    evidence::save(&result, &receipt)?;
    Ok(())
}

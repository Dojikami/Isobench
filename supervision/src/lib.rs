//! The trusted child interprets one module. Only the request and linear memory
//! cross the boundary. No WASI, native plugins, inherited role handles or imports.
#[cfg(not(target_arch = "wasm32"))]
pub mod adapter;
pub mod harness;
#[cfg(not(target_arch = "wasm32"))]
mod tree;
use anyhow::{Context, Result, ensure};
#[cfg(not(target_arch = "wasm32"))]
use std::{
    env,
    io::{self, Read, Seek, Write},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use wasmi::{Config, Engine, Linker, Module, Store, StoreLimitsBuilder};
use wire::MESSAGE;
#[cfg(not(target_arch = "wasm32"))]
use wire::{Output, Reply, Request};

const MODULE_MAX: usize = 4 * 1024 * 1024;
#[derive(Debug)]
pub struct Deadline;
#[derive(Debug)]
pub struct Unconfirmed;
impl std::fmt::Display for Unconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("unconfirmed role termination")
    }
}
impl std::error::Error for Unconfirmed {}
impl std::fmt::Display for Deadline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("role deadline reached")
    }
}
impl std::error::Error for Deadline {}
#[cfg(not(target_arch = "wasm32"))]
const TIMEOUT: Duration = Duration::from_secs(10);

#[cfg(not(target_arch = "wasm32"))]
fn interpret(code: &[u8], input: &[u8]) -> Result<Vec<u8>> {
    let (engine, module) = compile(code)?;
    invoke(&engine, &module, input)
}
fn compile(code: &[u8]) -> Result<(Engine, Module)> {
    let mut cfg = Config::default();
    cfg.consume_fuel(true);
    let engine = Engine::new(&cfg);
    let module = Module::new(&engine, code)?;
    ensure!(module.imports().next().is_none(), "host imports prohibited");
    Ok((engine, module))
}
fn invoke(engine: &Engine, module: &Module, input: &[u8]) -> Result<Vec<u8>> {
    let limits = StoreLimitsBuilder::new()
        .memory_size(32 * 1024 * 1024)
        .table_elements(16384)
        .tables(1)
        .memories(1)
        .instances(1)
        .build();
    let mut store = Store::new(engine, limits);
    store.limiter(|s| s);
    store.set_fuel(200_000_000)?;
    let instance = Linker::new(engine).instantiate_and_start(&mut store, module)?;
    let memory = instance
        .get_memory(&store, "memory")
        .context("missing role memory")?;
    let reserve = instance.get_typed_func::<u32, u32>(&store, "reserve")?;
    let invoke = instance.get_typed_func::<(u32, u32), u64>(&store, "invoke")?;
    let revision = instance.get_typed_func::<(), u64>(&store, "method_v1")?;
    let result = if input.is_empty() {
        revision.call(&mut store, ())?
    } else {
        let size = u32::try_from(input.len())?;
        let ptr = reserve.call(&mut store, size)?;
        memory.write(&mut store, ptr as usize, input)?;
        invoke.call(&mut store, (ptr, size))?
    };
    let len = result as u32 as usize;
    ensure!(len <= MESSAGE, "role reply too large");
    let mut reply = vec![0; len];
    memory.read(&store, (result >> 32) as usize, &mut reply)?;
    Ok(reply)
}

/// Hidden child entry point. Never interpret file paths or commands from stdin.
#[cfg(not(target_arch = "wasm32"))]
pub fn child() -> Result<()> {
    let mut src = io::stdin().lock();
    let mut header = [0; 4];
    src.read_exact(&mut header)?;
    let n = u32::from_be_bytes(header) as usize;
    ensure!(n <= MODULE_MAX, "oversized method");
    let mut code = vec![0; n];
    src.read_exact(&mut code)?;
    let mut size = [0; 4];
    src.read_exact(&mut size)?;
    let size = u32::from_be_bytes(size) as usize;
    ensure!(size <= 4096, "oversized exchange");
    let mut envelope = vec![0; size];
    src.read_exact(&mut envelope)?;
    let mut input = vec![];
    src.take(MESSAGE as u64 + 1).read_to_end(&mut input)?;
    ensure!(input.len() <= MESSAGE, "oversized request");
    if !envelope.is_empty() {
        wire::authority::Exchange::receive(
            &envelope,
            env::args().nth(2).as_deref(),
            &code,
            &input,
            now()?,
        )?;
    } else {
        ensure!(env::args().nth(2).is_none(), "missing exchange");
    }
    let bytes = interpret(&code, &input)?;
    io::stdout().lock().write_all(&bytes)?;
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn now() -> Result<i64> {
    Ok(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs()
        .try_into()?)
}

/// The parent pins the envelope on a private one-child channel. Neither
/// the envelope nor controller authority is visible inside the module.
#[cfg(not(target_arch = "wasm32"))]
pub fn launch_bound(
    code: &[u8],
    req: &Request,
    scope: &wire::authority::Exchange,
) -> Result<Output> {
    launch_checked(code, req, scope, || Ok(()))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn launch_checked(
    code: &[u8],
    req: &Request,
    scope: &wire::authority::Exchange,
    check: impl FnMut() -> Result<()>,
) -> Result<Output> {
    scope.verify(code, req, now()?)?;
    let data = exchange(
        code,
        &serde_json::to_vec(req)?,
        &serde_json::to_vec(scope)?,
        check,
    )?;
    req.verify(wire::decode(&data)?)
}

/// Run only bytes loaded and digest-checked from the operator binding.
#[cfg(not(target_arch = "wasm32"))]
pub fn launch(code: &[u8], req: &Request) -> Result<Output> {
    let data = exchange(code, &serde_json::to_vec(req)?, &[], || Ok(()))?;
    let reply: Reply = wire::decode(&data).map_err(|_| anyhow::anyhow!("invalid role reply"))?;
    req.verify(reply)
}
/// A reviewed, pure reduction gets only the authorized numeric projection.
/// Use the same one-shot child, import prohibition and resource limits.
#[cfg(not(target_arch = "wasm32"))]
pub fn reduce(code: &[u8], input: &[u8]) -> Result<Vec<u8>> {
    ensure!(!input.is_empty(), "empty reduction");
    exchange(code, input, &[], || Ok(()))
}

/// Check the interface in a disposable process before supplying any role data.
#[cfg(not(target_arch = "wasm32"))]
pub fn inspect(code: &[u8], method: &str) -> Result<()> {
    ensure!(
        exchange(code, &[], &[], || Ok(()))? == method.as_bytes(),
        "module revision mismatch"
    );
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn exchange(
    code: &[u8],
    body: &[u8],
    scope: &[u8],
    mut check: impl FnMut() -> Result<()>,
) -> Result<Vec<u8>> {
    ensure!(
        code.len() <= MODULE_MAX && body.len() <= MESSAGE,
        "role limits exceeded"
    );
    let dir = tempfile::tempdir()?;
    let mut src = tempfile::tempfile_in(dir.path())?;
    src.write_all(&(code.len() as u32).to_be_bytes())?;
    src.write_all(code)?;
    src.write_all(&(scope.len() as u32).to_be_bytes())?;
    src.write_all(scope)?;
    src.write_all(body)?;
    src.rewind()?;
    let mut cmd = Command::new(env::current_exe()?);
    cmd.arg("__role").env_clear().current_dir(dir.path());
    if !scope.is_empty() {
        cmd.arg(wire::hash(scope));
    }
    #[cfg(windows)]
    if let Some(root) = env::var_os("SystemRoot") {
        cmd.env("SystemRoot", root);
    }
    check()?;
    let (mut child, tree) =
        tree::Tree::spawn(cmd.stdin(src).stdout(Stdio::piped()).stderr(Stdio::null()))?;
    let out = child.stdout.take().context("no reply channel")?;
    let (tx, reader) = std::sync::mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut data = vec![];
        if out.take(MESSAGE as u64 + 1).read_to_end(&mut data).is_ok() {
            let _ = tx.send(data);
        }
    });
    let start = Instant::now();
    let status = loop {
        if let Err(err) = check() {
            ensure!(tree.stop(&mut child), Unconfirmed);
            return Err(err);
        }
        if let Some(status) = child.try_wait().map_err(|_| Unconfirmed)? {
            break status;
        }
        if start.elapsed() >= TIMEOUT {
            ensure!(tree.stop(&mut child), Unconfirmed);
            return Err(Deadline.into());
        }
        thread::sleep(Duration::from_millis(4));
    };
    ensure!(tree.stop(&mut child), Unconfirmed);
    let data = reader
        .recv_timeout(TIMEOUT.saturating_sub(start.elapsed()))
        .context("reply channel failed")?;
    ensure!(
        status.success() && data.len() <= MESSAGE,
        "role failed or exceeded bounds"
    );
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn even_a_valid_import_is_denied() {
        // (module (import "env" "read" (func)))
        let module = b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x02\x0c\x01\x03env\x04read\0\0";
        assert_eq!(
            interpret(module, b"").unwrap_err().to_string(),
            "host imports prohibited"
        );
    }
}

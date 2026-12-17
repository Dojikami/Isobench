//! Isobench owns the serial loop in the isolated executor process.
//! The method receives its plan and prior turns, never an adapter handle,
//! a credential, a grant, a protected key or a path from the caller.
use super::{compile, invoke, now};
use anyhow::{Context, Result, ensure};
use std::io::{self, BufRead, Read, Write};
use wire::{Continuation, MESSAGE, Output, Request, Role, Turn, authority::Exchange};

fn read(src: &mut impl BufRead) -> Result<serde_json::Value> {
    let mut bytes = vec![];
    src.take(MESSAGE as u64 + 1).read_until(b'\n', &mut bytes)?;
    ensure!(
        bytes.len() <= MESSAGE && bytes.pop() == Some(b'\n'),
        "invalid harness frame"
    );
    Ok(wire::decode(&bytes)?)
}
pub fn run() -> Result<()> {
    let mut src = io::stdin().lock();
    let mut dst = io::stdout().lock();
    let start = read(&mut src)?;
    let file = std::fs::File::open("executor.wasm")?;
    let mut code = vec![];
    file.take(super::MODULE_MAX as u64 + 1)
        .read_to_end(&mut code)?;
    ensure!(code.len() <= super::MODULE_MAX, "module too large");
    let scope: Exchange = serde_json::from_value(start["scope"].clone())?;
    let mut request: Request = serde_json::from_value(start["request"].clone())?;
    ensure!(
        request.binding.role == Role::Executor && scope.assignment.is_some(),
        "executor assignment required"
    );
    scope.verify(&code, &request, now()?)?;
    let (engine, module) = compile(&code)?;
    let mut state = Continuation {
        plan: serde_json::from_value(request.body.clone())?,
        turns: vec![],
    };
    loop {
        let input = serde_json::to_vec(&request)?;
        ensure!(input.len() <= MESSAGE, "continuation too large");
        // Reuse compilation only. Fuel and all mutable memory are fresh.
        let output = request.verify(wire::decode(&invoke(&engine, &module, &input)?)?)?;
        let action = match &output {
            Output::Generate(_) => Some("inference"),
            Output::Tool(_) => Some("tool"),
            _ => None,
        };
        let seq = state.turns.len() + 1;
        let frame = serde_json::to_vec(&serde_json::json!({"seq":seq,"output":output}))?;
        ensure!(frame.len() < MESSAGE, "oversized harness reply");
        dst.write_all(&frame)?;
        dst.write_all(b"\n")?;
        dst.flush()?;
        let Some(action) = action else { return Ok(()) };
        ensure!(seq <= 64, "turn limit");
        let reply = read(&mut src)?;
        ensure!(
            reply["seq"] == seq && reply["action"] == action,
            "unexpected result"
        );
        let result = reply["result"].as_str().context("missing result")?;
        ensure!(result.len() <= 65536, "result too large");
        state.turns.push(Turn {
            action: action.into(),
            result: result.into(),
        });
        let b = &request.binding;
        request = Request::new(Role::Executor, &b.method, &b.run, &b.operation, &state)?;
    }
}

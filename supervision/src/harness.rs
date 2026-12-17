//! One executor loop for the local restricted process and the portable
//! workload module. Only the outer host owns a pipe. The inner method
//! has fresh memory and fuel, no imports and no access to transport state.
use super::{compile, invoke};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use wire::{Continuation, MESSAGE, Output, Request, Role, Turn, authority::Exchange};

struct Harness {
    engine: wasmi::Engine,
    module: wasmi::Module,
    request: Request,
    state: Continuation,
    waiting: Option<&'static str>,
}
impl Harness {
    fn open(code: &[u8], start: Value, now: i64) -> Result<Self> {
        ensure!(code.len() <= super::MODULE_MAX, "module too large");
        let scope: Exchange = serde_json::from_value(start["scope"].clone())?;
        let request: Request = serde_json::from_value(start["request"].clone())?;
        ensure!(
            request.binding.role == Role::Executor && scope.assignment.is_some(),
            "executor assignment required"
        );
        scope.verify(code, &request, now)?;
        let (engine, module) = compile(code)?;
        let state = Continuation {
            plan: serde_json::from_value(request.body.clone())?,
            turns: vec![],
        };
        Ok(Self {
            engine,
            module,
            request,
            state,
            waiting: None,
        })
    }
    fn resume(&mut self, reply: Value) -> Result<()> {
        let action = self.waiting.take().context("no outstanding call")?;
        ensure!(
            reply["seq"] == self.state.turns.len() + 1 && reply["action"] == action,
            "unexpected result"
        );
        let result = reply["result"].as_str().context("missing result")?;
        ensure!(result.len() <= 65536, "result too large");
        self.state.turns.push(Turn {
            action: action.into(),
            result: result.into(),
        });
        let b = &self.request.binding;
        self.request = Request::new(Role::Executor, &b.method, &b.run, &b.operation, &self.state)?;
        Ok(())
    }
    fn turn(&mut self) -> Result<Vec<u8>> {
        let input = serde_json::to_vec(&self.request)?;
        ensure!(input.len() <= MESSAGE, "continuation too large");
        let output =
            self.request
                .verify(wire::decode(&invoke(&self.engine, &self.module, &input)?)?)?;
        self.waiting = match &output {
            Output::Generate(_) => Some("inference"),
            Output::Tool(_) => Some("tool"),
            _ => None,
        };
        let seq = self.state.turns.len() + 1;
        ensure!(self.waiting.is_none() || seq <= 64, "turn limit");
        let frame = serde_json::to_vec(&serde_json::json!({"seq":seq,"output":output}))?;
        ensure!(frame.len() < MESSAGE, "oversized harness reply");
        Ok(frame)
    }
}
#[cfg(not(target_arch = "wasm32"))]
pub fn run() -> Result<()> {
    use std::io::{self, BufRead, Read, Write};
    let mut src = io::stdin().lock();
    let mut dst = io::stdout().lock();
    let mut read = || -> Result<Value> {
        let mut bytes = vec![];
        src.by_ref()
            .take(MESSAGE as u64 + 1)
            .read_until(b'\n', &mut bytes)?;
        ensure!(
            bytes.len() <= MESSAGE && bytes.pop() == Some(b'\n'),
            "invalid harness frame"
        );
        Ok(wire::decode(&bytes)?)
    };
    let mut code = vec![];
    std::fs::File::open("executor.wasm")?
        .take(super::MODULE_MAX as u64 + 1)
        .read_to_end(&mut code)?;
    let mut h = Harness::open(&code, read()?, super::now()?)?;
    loop {
        dst.write_all(&h.turn()?)?;
        dst.write_all(b"\n")?;
        dst.flush()?;
        if h.waiting.is_none() {
            return Ok(());
        }
        h.resume(read()?)?;
    }
}

// The workload host instantiates one import-free harness per assignment.
// All transfers use offsets into owned buffers, never host pointers.
#[cfg(target_arch = "wasm32")]
mod portable {
    use super::*;
    use std::cell::RefCell;
    #[derive(Default)]
    struct Instance {
        code: Vec<u8>,
        input: Vec<u8>,
        response: Vec<u8>,
        harness: Option<Harness>,
    }
    thread_local! {static INSTANCE:RefCell<Instance>=RefCell::default();}
    #[unsafe(no_mangle)]
    pub extern "C" fn reserve(size: usize, code: bool) -> *mut u8 {
        INSTANCE.with_borrow_mut(|s| {
            let buf = if code {
                assert!(size <= super::super::MODULE_MAX && s.harness.is_none());
                &mut s.code
            } else {
                assert!(size <= MESSAGE);
                &mut s.input
            };
            buf.resize(size, 0);
            buf.as_mut_ptr()
        })
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn turn() -> u64 {
        INSTANCE.with_borrow_mut(|s| {
            let input: Value = wire::decode(&s.input).expect("invalid frame");
            if let Some(h) = &mut s.harness {
                h.resume(input).expect("invalid result");
            } else {
                let admitted = input["admitted_at"]
                    .as_i64()
                    .expect("missing supervisor time");
                s.harness =
                    Some(Harness::open(&s.code, input, admitted).expect("invalid assignment"));
            }
            s.response = s.harness.as_mut().unwrap().turn().expect("executor failed");
            ((s.response.as_ptr() as u64) << 32) | s.response.len() as u64
        })
    }
}

//! The helper process. `shiki` starts it. Requests arrive on stdin and
//! replies leave on stdout, as `wire` describes.
use shiki_component_helper::{
    Call, ENGINE, Failure, Options, Runtime, process,
    wasmtime::component::Component,
    wire::{self, PROTOCOL},
};
use std::{collections::HashMap, io, sync::mpsc, time::Duration};

#[global_allocator]
static HEAP: process::Heap = process::Heap::new(process::MEMORY);

fn main() {
    if std::env::args_os().len() != 1 {
        eprintln!("shiki starts this program for Wit.call. It takes no arguments.");
        std::process::exit(2);
    }
    // Validation and code generation recurse on guest input. The guest itself
    // is held to Limits::wasm_stack.
    let server = std::thread::Builder::new().stack_size(8 << 20).spawn(serve);
    let served = server.expect("thread").join();
    std::process::exit(served.is_err().into());
}

fn protocol(what: &str) -> Failure {
    Failure::new("protocol", format!("WIT component helper: {what}"))
}

fn number(field: Option<&Vec<u8>>) -> Result<u64, Failure> {
    let bytes = field.and_then(|f| f.as_slice().try_into().ok());
    bytes
        .map(u64::from_le_bytes)
        .ok_or_else(|| protocol("expected a number"))
}

fn text(field: Option<&Vec<u8>>) -> Result<&str, Failure> {
    field
        .and_then(|f| std::str::from_utf8(f).ok())
        .ok_or_else(|| protocol("expected text"))
}

struct Loaded {
    component: Component,
    exports: Vec<String>,
}

fn serve() {
    // Where the system has a limit, there is no way to run without it. The
    // heap has one everywhere.
    match process::limit_memory(process::MEMORY) {
        Ok(Some(bytes)) => HEAP.lower(bytes),
        Ok(None) => {}
        Err(e) => {
            eprintln!("cannot limit the memory of the process: {e}");
            std::process::exit(3);
        }
    }
    let runtime = Runtime::new(Options::default()).expect("engine");
    let canceller = runtime.canceller.clone();
    let (send, requests) = mpsc::sync_channel(1);
    // A separate reader sees `cancel`, and the parent's exit, during a call.
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        loop {
            match wire::read(&mut input) {
                Ok(Some(f)) if f.first().is_some_and(|op| op == b"cancel") => {
                    if let Ok(call) = number(f.get(1)) {
                        canceller.cancel(call);
                    }
                }
                Ok(Some(f)) => {
                    if send.send(f).is_err() {
                        return;
                    }
                }
                // The parent is gone or broke the protocol.
                _ => std::process::exit(0),
            }
        }
    });
    let mut loaded = HashMap::new();
    let mut last = 0;
    let mut out = io::stdout().lock();
    for f in requests {
        let frame = match answer(&runtime, &mut loaded, &mut last, &f) {
            Ok(fields) => {
                let mut all: Vec<&[u8]> = vec![b"ok"];
                all.extend(fields.iter().map(Vec::as_slice));
                wire::frame(&all)
            }
            Err(e) => wire::frame(&[b"err", e.kind.as_bytes(), e.message.as_bytes()]),
        };
        if wire::write(&mut out, &frame).is_err() {
            return;
        }
    }
}

fn answer(
    runtime: &Runtime,
    loaded: &mut HashMap<u64, Loaded>,
    last: &mut u64,
    f: &[Vec<u8>],
) -> Result<Vec<Vec<u8>>, Failure> {
    match f.first().map(Vec::as_slice) {
        Some(b"hello") => Ok(vec![
            PROTOCOL.into(),
            ENGINE.into(),
            (HEAP.limit() as u64).to_le_bytes().into(),
        ]),
        Some(b"load") => {
            let id = number(f.get(1))?;
            let exports = text(f.get(2))?.lines().map(String::from).collect();
            let bytes = f.get(3).ok_or_else(|| protocol("missing component"))?;
            let component = runtime.compile(bytes)?;
            loaded.insert(id, Loaded { component, exports });
            Ok(vec![])
        }
        Some(b"call") => {
            let call = number(f.get(2))?;
            // Early and late cancellations are told apart by this order.
            if call <= *last {
                return Err(protocol("call numbers must increase"));
            }
            *last = call;
            let entry = loaded
                .get(&number(f.get(1))?)
                .ok_or_else(|| protocol("unknown component"))?;
            let export = text(f.get(5))?;
            if !entry.exports.iter().any(|e| e == export) {
                return Err(Failure::new("denied", "permission denied: Wit.call"));
            }
            let request = Call {
                number: call,
                export,
                args: f.get(6).ok_or_else(|| protocol("missing arguments"))?,
                fuel: number(f.get(3))?,
                timeout: Duration::from_micros(number(f.get(4))?),
            };
            Ok(vec![runtime.call(&entry.component, request).result?])
        }
        _ => Err(protocol("unknown request")),
    }
}

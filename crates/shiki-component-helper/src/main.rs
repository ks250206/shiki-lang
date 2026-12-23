//! The helper process. `shiki` starts it. Requests arrive on stdin and
//! replies leave on stdout, as `wire` describes.
use shiki_component_helper::{
    Bounds, Call, ENGINE, Failure, Options, Runtime, Session, process,
    wasmtime::component::Component,
    wire::{self, Limits, PROTOCOL},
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

/// The parent has checked the policy, and this helper does not rely on that.
fn limit(field: Option<&Vec<u8>>, max: usize) -> Result<usize, Failure> {
    within(field, max as u64, "limit").map(|n| n as usize)
}

fn within(field: Option<&Vec<u8>>, max: u64, what: &str) -> Result<u64, Failure> {
    match number(field)? {
        n if (1..=max).contains(&n) => Ok(n),
        _ => Err(protocol(&format!("{what} out of range"))),
    }
}

fn text(field: Option<&Vec<u8>>) -> Result<&str, Failure> {
    field
        .and_then(|f| std::str::from_utf8(f).ok())
        .ok_or_else(|| protocol("expected text"))
}

struct Loaded {
    /// With the limits of the policy entry.
    runtime: Runtime,
    component: Component,
    exports: Vec<String>,
}

/// With the exports that the policy grants.
struct Open {
    runtime: Runtime,
    session: Session,
    exports: Vec<String>,
}

/// The components, the session and the number of the last call.
#[derive(Default)]
struct Served {
    loaded: HashMap<u64, Loaded>,
    open: Option<Open>,
    last: u64,
}

impl Served {
    /// The fields `at..at + 3`: call, fuel and time.
    fn bounds(&mut self, f: &[Vec<u8>], at: usize) -> Result<Bounds, Failure> {
        let call = number(f.get(at))?;
        // Early and late cancellations are told apart by this order.
        if call <= self.last {
            return Err(protocol("call numbers must increase"));
        }
        self.last = call;
        Ok(Bounds {
            number: call,
            fuel: within(f.get(at + 1), wire::MAX_FUEL, "fuel")?,
            timeout: Duration::from_micros(number(f.get(at + 2))?),
        })
    }

    fn component(&self, field: Option<&Vec<u8>>) -> Result<&Loaded, Failure> {
        self.loaded
            .get(&number(field)?)
            .ok_or_else(|| protocol("unknown component"))
    }
}

fn granted(exports: &[String], export: &str) -> Result<(), Failure> {
    if exports.iter().any(|e| e == export) {
        Ok(())
    } else {
        Err(Failure::new("denied", "permission denied: Wit.call"))
    }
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
    let mut served = Served::default();
    let mut out = io::stdout().lock();
    for f in requests {
        let frame = match answer(&runtime, &mut served, &f) {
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

fn answer(runtime: &Runtime, served: &mut Served, f: &[Vec<u8>]) -> Result<Vec<Vec<u8>>, Failure> {
    match f.first().map(Vec::as_slice) {
        Some(b"hello") => Ok(vec![
            PROTOCOL.into(),
            ENGINE.into(),
            (HEAP.limit() as u64).to_le_bytes().into(),
        ]),
        Some(b"load") => {
            let id = number(f.get(1))?;
            let exports = text(f.get(2))?.lines().map(String::from).collect();
            let max = Limits::MAX;
            let limits = Limits {
                memory: limit(f.get(3), max.memory)?,
                transfer: limit(f.get(4), max.transfer)?,
                module: limit(f.get(5), max.module)?,
            };
            let bytes = f.get(6).ok_or_else(|| protocol("missing component"))?;
            let runtime = runtime.with_limits(limits);
            let component = runtime.compile(bytes)?;
            let loaded = Loaded {
                runtime,
                component,
                exports,
            };
            served.loaded.insert(id, loaded);
            Ok(vec![])
        }
        Some(b"call") => {
            let bounds = served.bounds(f, 2)?;
            let entry = served.component(f.get(1))?;
            let export = text(f.get(5))?;
            granted(&entry.exports, export)?;
            let request = Call {
                number: bounds.number,
                export,
                args: f.get(6).ok_or_else(|| protocol("missing arguments"))?,
                fuel: bounds.fuel,
                timeout: bounds.timeout,
            };
            Ok(vec![entry.runtime.call(&entry.component, request).result?])
        }
        Some(b"open") => {
            let bounds = served.bounds(f, 2)?;
            if served.open.is_some() {
                return Err(protocol("a session is open"));
            }
            let resources = limit(f.get(5), wire::MAX_RESOURCES)?;
            let entry = served.component(f.get(1))?;
            let runtime = &entry.runtime;
            let session = runtime.open(&entry.component, resources, bounds)?;
            let open = Open {
                runtime: runtime.clone(),
                session,
                exports: entry.exports.clone(),
            };
            served.open = Some(open);
            Ok(vec![])
        }
        Some(b"enter") => {
            let bounds = served.bounds(f, 1)?;
            // Only an error that says so returns it to its place.
            let mut open = served.open.take().ok_or_else(|| protocol("no session"))?;
            let export = text(f.get(4))?;
            // The owner of a resource can always drop it.
            let function = export.rsplit('#').next().unwrap_or(export);
            if !function.starts_with(wire::DROP) {
                granted(&open.exports, export)?;
            }
            let args = f.get(5).ok_or_else(|| protocol("missing arguments"))?;
            let result = open.runtime.enter(&mut open.session, export, args, bounds);
            if result
                .as_ref()
                .map_or_else(|e| e.kind == wire::REFUSED, |_| true)
            {
                served.open = Some(open);
            }
            Ok(vec![result?])
        }
        Some(b"close") => {
            let bounds = served.bounds(f, 1)?;
            let open = served.open.take().ok_or_else(|| protocol("no session"))?;
            open.runtime.close(open.session, bounds)?;
            Ok(vec![])
        }
        _ => Err(protocol("unknown request")),
    }
}

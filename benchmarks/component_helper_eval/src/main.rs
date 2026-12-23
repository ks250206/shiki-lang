//! The helper process. Everything arrives on stdin and leaves on stdout.
//!
//! hello                                -> ok, handshake
//! load, allowlist (lines), component   -> ok, id, compile time in us
//! call, id, call, timeout, export, args… -> ok, stats, [value]
//! cancel, call                         -> no reply of its own
//! Failures: err, "kind: message", stats
use component_helper_eval::{
    Failure, HANDSHAKE, Options, Runtime, wasmtime::component::Component, wire,
};
use std::{
    io,
    sync::mpsc,
    time::{Duration, Instant},
};

fn main() {
    if std::env::args().len() != 1 {
        eprintln!("this program is started by shiki and takes no arguments");
        std::process::exit(2);
    }
    // Validation and code generation recurse on guest input; the guest itself
    // is held to Limits::wasm_stack.
    std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(serve)
        .unwrap()
        .join()
        .unwrap();
}

fn number(field: Option<&Vec<u8>>) -> Result<u64, Failure> {
    let bytes = field.and_then(|f| f.as_slice().try_into().ok());
    bytes
        .map(u64::from_le_bytes)
        .ok_or_else(|| Failure::new("protocol", "expected a number"))
}

fn text(field: Option<&Vec<u8>>) -> Result<String, Failure> {
    field
        .and_then(|f| String::from_utf8(f.clone()).ok())
        .ok_or_else(|| Failure::new("protocol", "expected text"))
}

fn serve() {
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
    let mut loaded: Vec<(Component, Vec<String>)> = Vec::new();
    let mut last = 0;
    let mut out = io::stdout().lock();
    for f in requests {
        let mut stats = String::new();
        let reply = answer(&runtime, &mut loaded, &mut last, &f, &mut stats);
        let sent = match reply {
            Ok(fields) => {
                let mut all: Vec<&[u8]> = vec![b"ok"];
                all.extend(fields.iter().map(Vec::as_slice));
                wire::write(&mut out, &all)
            }
            Err(e) => wire::write(
                &mut out,
                &[b"err", e.to_string().as_bytes(), stats.as_bytes()],
            ),
        };
        if sent.is_err() {
            return;
        }
    }
}

fn answer(
    runtime: &Runtime,
    loaded: &mut Vec<(Component, Vec<String>)>,
    last: &mut u64,
    f: &[Vec<u8>],
    stats: &mut String,
) -> Result<Vec<Vec<u8>>, Failure> {
    match f.first().map(Vec::as_slice) {
        Some(b"hello") => Ok(vec![HANDSHAKE.into()]),
        Some(b"load") => {
            let allowed = text(f.get(1))?.lines().map(String::from).collect();
            let bytes = f
                .get(2)
                .ok_or_else(|| Failure::new("protocol", "missing component"))?;
            let start = Instant::now();
            let component = runtime.compile(bytes)?;
            loaded.push((component, allowed));
            let id = loaded.len() as u64 - 1;
            Ok(vec![
                id.to_le_bytes().into(),
                (start.elapsed().as_micros() as u64).to_le_bytes().into(),
            ])
        }
        Some(b"call") => {
            let call = number(f.get(2))?;
            // Early and late cancellations are told apart by this order.
            if call <= *last {
                return Err(Failure::new("protocol", "call numbers must increase"));
            }
            *last = call;
            let id = number(f.get(1))? as usize;
            let (component, allowed) = loaded
                .get(id)
                .ok_or_else(|| Failure::new("protocol", "unknown component"))?;
            let timeout = Duration::from_millis(number(f.get(3))?);
            let export = text(f.get(4))?;
            if !allowed.contains(&export) {
                return Err(Failure::new("denied", format!("`{export}` is not granted")));
            }
            let args = f[5..]
                .iter()
                .map(|a| text(Some(a)))
                .collect::<Result<Vec<_>, _>>()?;
            let done = runtime.call(component, call, &export, &args, timeout);
            let s = done.stats;
            *stats = format!(
                "instantiate_us={} call_us={} fuel={} gc_heap={} memory_total={}",
                s.instantiate_us, s.call_us, s.fuel, s.gc_heap, s.memory_total
            );
            let mut reply = vec![stats.clone().into_bytes()];
            reply.extend(done.result?.map(String::into_bytes));
            Ok(reply)
        }
        _ => Err(Failure::new("protocol", "unknown request")),
    }
}

//! The helper process by itself: its frames, its end and its memory limit.
#[path = "common/churn.rs"]
mod churn;
mod common;
use churn::{CHURN, RUN};
use common::*;
use shiki_component_helper::{
    ENGINE,
    process::{Heap, MEMORY},
    wire::{self, Limits},
};
use std::{
    io::Read,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

/// As in the helper. Only a child of these tests lowers it.
#[global_allocator]
static HEAP: Heap = Heap::new(usize::MAX);

struct Client(Child);

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

type Reply = Result<Vec<Vec<u8>>, String>;

impl Client {
    fn start() -> Self {
        let mut command = Command::new(HELPER);
        command.env_clear().stdin(Stdio::piped());
        Self(command.stdout(Stdio::piped()).spawn().unwrap())
    }

    fn send(&mut self, fields: &[&[u8]]) {
        wire::write(self.0.stdin.as_mut().unwrap(), &wire::frame(fields)).unwrap();
    }

    fn receive(&mut self) -> Reply {
        let mut reply = wire::read(self.0.stdout.as_mut().unwrap())
            .unwrap()
            .expect("the helper ended");
        match reply.remove(0).as_slice() {
            b"ok" => Ok(reply),
            _ => Err(String::from_utf8(reply.remove(1)).unwrap()),
        }
    }

    fn load(&mut self, id: u64, exports: &str, bytes: &[u8]) -> Reply {
        self.load_within(id, exports, wire::Limits::DEFAULT, bytes)
    }

    fn load_within(&mut self, id: u64, exports: &str, limits: Limits, bytes: &[u8]) -> Reply {
        let [memory, transfer, module] = limits.fields();
        let id = id.to_le_bytes();
        let exports = exports.as_bytes();
        self.send(&[b"load", &id, exports, &memory, &transfer, &module, bytes]);
        self.receive()
    }

    fn begin(&mut self, id: u64, call: u64, export: &str, args: &[u8], timeout: Duration) {
        self.send(&[
            b"call",
            &id.to_le_bytes(),
            &call.to_le_bytes(),
            &FUEL.to_le_bytes(),
            &(timeout.as_micros() as u64).to_le_bytes(),
            export.as_bytes(),
            args,
        ]);
    }

    /// Closes stdin and returns what else came out, and how long the end took.
    fn close(&mut self) -> (Vec<u8>, Duration) {
        let start = Instant::now();
        drop(self.0.stdin.take());
        let mut rest = Vec::new();
        let mut out = self.0.stdout.take().unwrap();
        out.read_to_end(&mut rest).unwrap();
        self.0.wait().unwrap();
        (rest, start.elapsed())
    }
}

#[test]
fn handshake_reports_the_memory_limit() {
    let mut h = Client::start();
    h.send(&[b"hello"]);
    let reply = h.receive().unwrap();
    assert_eq!(reply[0], wire::PROTOCOL.as_bytes());
    assert_eq!(reply[1], ENGINE.as_bytes());
    assert_eq!(reply[2], (MEMORY as u64).to_le_bytes());
    assert_eq!(reply.len(), 3);
    let version = ENGINE.strip_prefix("wasmtime/").unwrap();
    let locked = format!("wasmtime = {{ version = \"={version}\"");
    assert!(include_str!("../Cargo.toml").contains(&locked));
    let with_argument = Command::new(HELPER).arg("x").output().unwrap();
    assert_eq!(with_argument.status.code(), Some(2));
}

/// One long function costs far more memory than many short ones. With a small
/// limit the process ends, and the compiler cannot take more from the system.
fn compile_with_a_limit(test: &str, set: impl Fn(usize)) {
    const CHILD: &str = "SHIKI_TEST_MEMORY_LIMIT";
    let bytes = bulky(1, 20_000);
    if let Ok(limit) = std::env::var(CHILD) {
        set(limit.parse().unwrap());
        runtime().compile(&bytes).unwrap();
        return;
    }
    let child = |limit: usize| {
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test])
            .env(CHILD, limit.to_string())
            .output()
            .unwrap()
    };
    assert!(child(MEMORY).status.success());
    let out = child(64 << 20);
    let errors = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(errors.contains("memory allocation of"), "{errors}");
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn compilation_cannot_exceed_the_limit_of_the_system() {
    compile_with_a_limit("compilation_cannot_exceed_the_limit_of_the_system", |n| {
        let set = shiki_component_helper::process::limit_memory(n).unwrap();
        assert_eq!(set, Some(n));
    });
}

/// The only one of the two that macOS has.
#[test]
fn compilation_cannot_exceed_the_limit_of_the_heap() {
    compile_with_a_limit("compilation_cannot_exceed_the_limit_of_the_heap", |n| {
        HEAP.lower(n);
    });
}

#[test]
fn protocol_errors_do_not_end_the_session() {
    let mut h = Client::start();
    h.send(&[b"nonsense"]);
    assert!(h.receive().unwrap_err().contains("unknown request"));
    h.load(7, "sum", &shapes()).unwrap();
    let one = list(1, &1i64.to_le_bytes());
    let mut call = |id, call, export: &str, args: &[u8]| {
        h.begin(id, call, export, args, LONG);
        h.receive()
    };
    assert_eq!(call(7, 1, "sum", &one).unwrap(), [1i64.to_le_bytes()]);
    let e = call(7, 1, "sum", &one).unwrap_err();
    assert!(e.contains("call numbers must increase"), "{e}");
    let e = call(8, 2, "sum", &one).unwrap_err();
    assert!(e.contains("unknown component"), "{e}");
    // The helper checks the grant again.
    let e = call(7, 3, "scale", &[0; 24]).unwrap_err();
    assert_eq!(e, "permission denied: Wit.call");
    let e = call(7, 4, "sum", &[1]).unwrap_err();
    assert!(e.contains("malformed"), "{e}");
    assert_eq!(call(7, 5, "sum", &one).unwrap(), [1i64.to_le_bytes()]);
}

/// The parent sends the limits with each component. The helper keeps them
/// apart, and checks their range again.
#[test]
fn each_component_has_its_own_limits() {
    let mut h = Client::start();
    let bytes = shapes();
    let small = Limits {
        memory: 1 << 20,
        transfer: 24,
        module: bytes.len(),
    };
    h.load_within(0, "sum", small, &bytes).unwrap();
    h.load_within(1, "sum", Limits::MAX, &bytes).unwrap();
    h.load(2, "sum", &bytes).unwrap();
    let mut number = 0;
    let mut sum = |id, n: usize| {
        number += 1;
        h.begin(id, number, "sum", &list(n, &vec![0; 8 * n]), LONG);
        h.receive()
    };
    // The list itself needs 8 bytes.
    for (id, most, limit) in [(0, 2, 24), (2, 8191, 65_536), (0, 2, 24)] {
        assert_eq!(sum(id, most).unwrap(), [0i64.to_le_bytes()]);
        let e = sum(id, most + 1).unwrap_err();
        assert_eq!(e, wire::too_much_data(wire::Side::Input, limit));
        assert_eq!(sum(1, 9000).unwrap(), [0i64.to_le_bytes()]);
    }

    let tiny = Limits {
        module: bytes.len() - 1,
        ..small
    };
    let e = h.load_within(3, "sum", tiny, &bytes).unwrap_err();
    assert_eq!(e, wire::module_too_large(bytes.len() - 1));
    let max = Limits::MAX;
    for bad in [
        Limits { memory: 0, ..max },
        Limits { transfer: 0, ..max },
        Limits { module: 0, ..max },
        Limits {
            memory: max.memory + 1,
            ..max
        },
        Limits {
            transfer: max.transfer + 1,
            ..max
        },
        Limits {
            module: max.module + 1,
            ..max
        },
    ] {
        let e = h.load_within(4, "sum", bad, &bytes).unwrap_err();
        assert_eq!(e, "WIT component helper: limit out of range");
    }
}

/// The policy allows the same range. Every request with bounds checks them
/// before it does anything, so an open session stays as it was.
#[test]
fn fuel_and_resource_limits_have_a_range() {
    let mut h = Client::start();
    h.load(0, "sum", &shapes()).unwrap();
    let mut number = 0u64;
    let mut ask = |op: &[u8], fuel: u64, rest: &[&[u8]]| {
        number += 1;
        let (call, fuel) = (number.to_le_bytes(), fuel.to_le_bytes());
        let time = (LONG.as_micros() as u64).to_le_bytes();
        let mut fields: Vec<&[u8]> = vec![op];
        if matches!(op, b"call" | b"open") {
            fields.push(&[0; 8]);
        }
        fields.extend([&call[..], &fuel, &time]);
        fields.extend(rest);
        h.send(&fields);
        h.receive()
    };
    let one = list(1, &1i64.to_le_bytes());
    let (most, some) = (65_535u64.to_le_bytes(), 1u64.to_le_bytes());
    let sum = [1i64.to_le_bytes().to_vec()];
    let bad_fuel = |mut ask: Box<dyn FnMut(u64) -> Reply + '_>| {
        for fuel in [0, 100_000_000_001, u64::MAX] {
            let e = ask(fuel).unwrap_err();
            assert_eq!(e, "WIT component helper: fuel out of range", "{fuel}");
        }
    };
    bad_fuel(Box::new(|fuel| ask(b"call", fuel, &[b"sum", &one])));
    assert_eq!(ask(b"call", wire::MAX_FUEL, &[b"sum", &one]).unwrap(), sum);
    let e = ask(b"call", 1, &[b"sum", &one]).unwrap_err();
    assert_eq!(e, wire::out_of_fuel(1));

    bad_fuel(Box::new(|fuel| ask(b"open", fuel, &[&some])));
    for resources in [0, 65_536, 1 << 32, u64::MAX] {
        let e = ask(b"open", FUEL, &[&resources.to_le_bytes()]).unwrap_err();
        assert_eq!(e, "WIT component helper: limit out of range", "{resources}");
    }
    ask(b"open", wire::MAX_FUEL, &[&most]).unwrap();
    bad_fuel(Box::new(|fuel| ask(b"enter", fuel, &[b"sum", &one])));
    bad_fuel(Box::new(|fuel| ask(b"close", fuel, &[])));
    let again = ask(b"enter", wire::MAX_FUEL, &[b"sum", &one]);
    assert_eq!(again.unwrap(), sum);
    ask(b"close", wire::MAX_FUEL, &[]).unwrap();
    let e = ask(b"close", FUEL, &[]).unwrap_err();
    assert_eq!(e, "WIT component helper: no session");
}

/// The cancellation races with the start of its call, and mostly arrives
/// first. None may be lost, and none may hit the next call.
#[test]
fn cancellations_belong_to_one_call() {
    let mut h = Client::start();
    h.load(0, "f", &core(CHURN, RUN)).unwrap();
    h.load(1, "sum", &shapes()).unwrap();
    let mut number = 0;
    for _ in 0..100 {
        number += 1;
        h.begin(0, number, "f", &[], LONG);
        h.send(&[b"cancel", &number.to_le_bytes()]);
        assert_eq!(h.receive().unwrap_err(), wire::CANCELLED);
    }
    // One for a finished call has no effect.
    h.send(&[b"cancel", &number.to_le_bytes()]);
    h.begin(1, number + 1, "sum", &list(0, &[]), LONG);
    assert_eq!(h.receive().unwrap(), [0i64.to_le_bytes()]);
    // The helper stops at the deadline by itself.
    for (i, ms) in [0, 1, 20].into_iter().enumerate() {
        let number = number + 2 + i as u64;
        h.begin(0, number, "f", &[], Duration::from_millis(ms));
        assert_eq!(h.receive().unwrap_err(), wire::TIMEOUT);
    }
}

#[test]
fn the_helper_ends_with_its_input() {
    let (rest, took) = Client::start().close();
    assert!(rest.is_empty());
    assert!(took < Duration::from_secs(2), "{took:?}");
    // Also during a call, which alone takes much longer than this.
    let mut h = Client::start();
    h.load(0, "f", &core(CHURN, RUN)).unwrap();
    h.begin(0, 1, "f", &[], LONG);
    // The helper holds one request while it works. It reads the last frame,
    // which no pipe can hold, only after it has put the second request there,
    // and that has room only after the call left it.
    h.send(&[b"nonsense"]);
    h.send(&[b"cancel", &0u64.to_le_bytes(), &vec![0; 1 << 20]]);
    let (rest, took) = h.close();
    assert!(rest.is_empty(), "the call had already finished");
    assert!(took < Duration::from_millis(500), "{took:?}");
}

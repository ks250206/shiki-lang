//! ADR 0352, ADR 0367, Issue #647. `Channel` and `std.sync` on `wasm-gc`,
//! `wasm` (WASI preview 1) and `wasip2`. Stage 2 builds every module and
//! Wasmtime or Node runs it.
//!
//! Tasks of the interpreter run on several threads with a real clock. A
//! program whose order depends on that is compared with a recorded text; the
//! others are compared with the interpreter itself.
#![cfg(not(target_family = "wasm"))]
#[macro_use]
#[path = "selfhost/wasm.rs"]
mod wasm;
use std::fs;
use wasm::*;

const CHANNEL_FULL: &str = "Err(\"expected a capacity of 0..1024\")\n";

macro_rules! recorded {
    ($($name:literal),*) => {
        [$((
            $name,
            include_str!(concat!("fixtures/wasm_sync/", $name, ".shiki")),
            include_str!(concat!("fixtures/wasm_sync/", $name, ".stdout")),
        )),*]
    };
}

#[test]
fn programs_match_the_interpreter() {
    all(fixtures!["wasm_sync": "api", "deadlock", "graph", "limits", "numbers", "released"]);
}

/// The contention and ownership programs of Native, without two forms that
/// Wasm lowers with #643: affine records and a range as a value.
#[test]
fn programs_of_native_match_the_interpreter() {
    let ownership = include_str!("fixtures/native_sync/ownership.shiki");
    assert!(ownership.contains("affine struct"));
    same("ownership", &ownership.replace("affine ", ""));
    let mut stress = include_str!("fixtures/native_sync/stress.shiki").to_string();
    for n in [12, 16] {
        let range = format!("(0..<{n}).collect()");
        assert!(stress.contains(&range));
        stress = stress.replace(&range, &format!("{:?}", (0..n).collect::<Vec<_>>()));
    }
    same("stress", &stress);
}

/// Every function of `std.sync`, so that a new one needs an answer here.
#[test]
fn the_whole_module_is_covered() {
    let used = include_str!("fixtures/wasm_sync/api.shiki");
    let extensions = include_str!("../src/sync_extensions.shiki.in");
    let module = fs::read_to_string(root().join("crates/shiki-syntax/std/sync.shiki")).unwrap();
    let mut names = 0;
    let mut types = 0;
    for source in [module.as_str(), extensions] {
        for line in source.lines() {
            if let Some(rest) = line.strip_prefix("pub struct ") {
                let name = rest.split(['[', ' ', '{']).next().unwrap();
                assert!(used.contains(&format!("sync.{name}")), "{name}");
                types += 1;
                continue;
            }
            let Some(rest) = line.strip_prefix("pub async fn ") else {
                assert!(!line.starts_with("pub "), "{line}");
                continue;
            };
            let name = rest.split(['[', '(']).next().unwrap();
            let call = ["[", "("].map(|open| format!("sync.{name}{open}"));
            assert!(call.iter().any(|call| used.contains(call)), "{name}");
            names += 1;
        }
    }
    assert_eq!(types, 1);
    assert_eq!(names, 41);
}

/// A sender and a receiver meet, waiters are served in the order they came,
/// and nobody who lost, expired or was cancelled keeps a place, a message or
/// a permit.
#[test]
fn lines_and_handoffs_are_exact() {
    compiler();
    std::thread::scope(|scope| {
        for (name, source, stdout) in recorded![
            "rendezvous",
            "lines",
            "returned",
            "locks",
            "conserved",
            "claims",
            "closing",
            "scan",
            "afresh"
        ] {
            scope.spawn(move || prints(name, source, stdout, None));
        }
    });
}

/// The collector does not tell a module that a receiver is gone, so the count of
/// `Broadcast.send` includes every subscription so far (ADR 0367).
#[test]
fn broadcast_counts_every_subscription() {
    let [(name, source, stdout)] = recorded!["heard"];
    assert!(stdout.starts_with("Ok(0)\nOk(1)\nOk(1)\nOk(2)\n"));
    prints(name, source, stdout, None);
}

/// The programs of the other backends match the interpreter on every Wasm
/// target, including capacity-0 rendezvous channels and `0..1024` bounds.
#[test]
fn shared_programs_print_the_same() {
    let sync = include_str!("fixtures/sync-445.shiki");
    assert_eq!(
        same("sync-445", sync).stdout,
        include_str!("fixtures/sync-445.stdout")
    );
    let channels = include_str!("fixtures/channels.shiki");
    let out = same("channels", channels);
    assert_eq!(out.stdout.matches(CHANNEL_FULL).count(), 2);
    let rendezvous = include_str!("fixtures/rendezvous.shiki");
    assert_eq!(
        same("rendezvous_shared", rendezvous).stdout,
        include_str!("fixtures/rendezvous.stdout")
    );
}

/// 3,000 rounds abandon a sender with a message of 48 KB, a receiver and a
/// `select`. If a line kept them, 144 MB would not fit in the heap.
#[test]
fn abandoned_waiters_are_collected() {
    let source = include_str!("fixtures/wasm_sync/abandoned.shiki");
    let dir = project(source);
    for target in targets() {
        let module = build(dir.path(), target);
        let out = execute_within(dir.path(), target, &module, Some(64));
        assert_eq!(
            out.stdout, "3000\n(Ok(0), Ok(1))\nOk(Some([0]))\nOk(None)\nOk(true)\nOk(Some([1]))\n",
            "{target}"
        );
        assert!(out.success, "{target}");
    }
}

/// The refusal of `call` in `source`, which is the final answer: Stage 2 neither
/// asks for the Rust backend nor writes a module (`refusal`).
fn refuses(source: &str, call: &str, reason: &str, targets: &[&str]) {
    let dir = project(source);
    let start = source.find(call).unwrap();
    let prefix = &source[..start];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let col = prefix.rsplit('\n').next().unwrap().chars().count() + 1;
    let place = format!("main.shiki:{line}:{col}: error[SHK-B001]:");
    for target in targets {
        let text = refusal(dir.path(), target);
        assert!(text.contains(&place), "{target}: {text}");
        assert!(text.contains(&format!("message of {reason}")), "{text}");
    }
}

/// `wasm-gc` has no order of strings yet, which such a collection needs.
#[test]
fn collections_with_text_keys_are_messages_on_wasi() {
    let dir = project(include_str!("fixtures/wasm_sync/text_keys.shiki"));
    let expected = interpret(dir.path());
    assert_eq!(expected.stdout.matches("true, false").count(), 2);
    for target in targets().iter().filter(|target| **target != "wasm-gc") {
        let module = build(dir.path(), target);
        assert_eq!(execute(dir.path(), target, &module), expected, "{target}");
    }
    let source = include_str!("fixtures/wasm_sync/text_keys.shiki");
    let reason = "a collection with String keys";
    let call = "await Channel.try_send(ch, value)";
    refuses(source, call, reason, &["wasm-gc"]);
    let set = "async fn main() -> Result[Unit, String] effects { Async, Console } {\n  let names = await Mutex.new(Set.new[String]())?\n  println(await Mutex.with(names, fn(s: Set[String]) { (s.insert(\"a\"), s.len()) }))\n  Ok(())\n}\n";
    refuses(
        set,
        "await Mutex.new(Set.new[String]())",
        reason,
        &["wasm-gc"],
    );
}

/// An affine record moves through a channel, except on `wasm-gc`, where #643
/// adds such records.
#[test]
fn affine_messages_move_on_wasi() {
    let source = include_str!("fixtures/native_sync/ownership.shiki");
    let dir = project(source);
    let expected = interpret(dir.path());
    assert!(expected.success);
    for target in targets().iter().filter(|target| **target != "wasm-gc") {
        let module = build(dir.path(), target);
        assert_eq!(execute(dir.path(), target, &module), expected, "{target}");
    }
    let call = "await Channel.try_send(c, parcel(2))";
    refuses(source, call, "an affine record", &["wasm-gc"]);
}

/// Without a type at run time, a trait object cannot be measured. It is the
/// one kind of message that Native takes and Wasm does not.
#[test]
fn a_trait_object_is_refused_where_it_is_sent() {
    let source = "trait Named { fn name(self: Self) -> String }\nstruct A { s: String }\nimpl Named for A { fn name(self: A) -> String { self.s } }\nasync fn main() -> Result[Unit, String] effects { Async, Console } {\n  let ch = (await Channel.new[dyn Named + Send](1))?\n  let a: dyn Named + Send = A { s: \"a\" }\n  println(await Channel.send(ch, a))\n  Ok(())\n}\n";
    let dir = project(source);
    assert_eq!(interpret(dir.path()).stdout, "Ok(())\n");
    let targets = ["wasm-gc", "wasm", "wasip2"];
    refuses(
        source,
        "await Channel.send(ch, a)",
        "a trait object",
        &targets,
    );
}

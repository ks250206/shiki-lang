//! Every control of ADR 0364 section 7, with an input that trips it.
mod common;
use common::{client::*, *};
use component_helper_eval::{Limits, Options, Runtime};
use std::{
    path::Path,
    time::{Duration, Instant},
};

fn helper() -> Client {
    Client::start(Path::new(HELPER), None)
}

#[track_caller]
fn fails(h: &mut Client, bytes: &[u8], export: &str, args: &[&str], kind: &str) -> String {
    let id = h.load(bytes, &[export]).unwrap();
    let e = h
        .call(id, export, args)
        .err()
        .expect("the limit did not trigger");
    println!("{export}{:.40}: {e}", format!("{args:?}"));
    assert!(e.starts_with(&format!("{kind}: ")), "{e}");
    e
}

#[track_caller]
fn refused(bytes: &[u8], kind: &str) {
    let e = helper().load(bytes, &["f"]).err().expect("was accepted");
    println!("load: {e}");
    assert!(e.starts_with(&format!("{kind}: ")), "{e}");
}

const RUN: &str = r#"(func (export "f") (canon lift (core func $i "f")))"#;

#[test]
fn fuel() {
    let mut h = helper();
    let a = fails(&mut h, &shapes(), "spin", &["9000000000000"], "fuel");
    let b = fails(&mut h, &shapes(), "spin", &["9000000000000"], "fuel");
    assert_eq!(a, b, "deterministic");
    let id = h.load(&shapes(), SHAPES).unwrap();
    let used = |h: &mut Client| h.call(id, "spin", &["1000"]).unwrap().stat("fuel");
    assert_eq!(used(&mut h), used(&mut h));
    // Work in one instruction is charged by its size.
    fails(
        &mut h,
        &core(
            r#"(memory 256) (func (export "f")
        (loop (memory.fill (i32.const 0) (i32.const 1) (i32.const 16777216)) (br 0)))"#,
            RUN,
        ),
        "f",
        &[],
        "fuel",
    );
}

#[test]
fn fuel_covers_initialization() {
    // Data segments run before any export. 11 MB costs more than the budget.
    let segment = format!(
        "(memory 100) {}",
        "(data (i32.const 0) \"".to_string() + &"a".repeat(4_000_000) + "\")"
    );
    let bytes = core(&format!(r#"{segment} (func (export "f"))"#), RUN);
    let mut limits = Limits::default();
    limits.fuel = 1_000_000;
    let r = Runtime::new(Options {
        limits,
        ..Options::default()
    })
    .unwrap();
    let c = r.compile(&bytes).unwrap();
    let e = r
        .call(&c, 1, "f", &[], Duration::from_secs(5))
        .result
        .unwrap_err();
    assert_eq!(e.kind, "fuel", "{e}");
}

#[test]
fn linear_memory() {
    let grow = |pages: u32| {
        core(
            &format!(
                r#"(memory 1) (func (export "f")
        (if (i32.eq (memory.grow (i32.const {pages})) (i32.const -1)) (then unreachable)))"#
            ),
            RUN,
        )
    };
    let mut h = helper();
    let id = h.load(&grow(511), &["f"]).unwrap();
    assert_eq!(
        h.call(id, "f", &[]).unwrap().stat("memory_total"),
        32 << 20,
        "exactly 32 MiB is allowed"
    );
    fails(&mut h, &grow(512), "f", &[], "trap");
    fails(
        &mut h,
        &core(r#"(memory 513) (func (export "f"))"#, RUN),
        "f",
        &[],
        "memory",
    );
}

#[test]
fn store_total_table_and_counts() {
    let mut h = helper();
    // Three modules of 32 MiB each pass the limit of each memory.
    let big = |n: usize| {
        let instances: String = (0..n)
            .map(|k| format!("(core instance $x{k} (instantiate $m))"))
            .collect();
        wat(&format!(
            r#"(component (core module $m (memory 512) (func (export "f"))) {instances}
            (func (export "f") (canon lift (core func $x0 "f"))))"#
        ))
    };
    let id = h.load(&big(2), &["f"]).unwrap();
    h.call(id, "f", &[]).unwrap();
    fails(&mut h, &big(3), "f", &[], "memory");
    let small = |body: &str, n: usize| {
        let instances: String = (0..n)
            .map(|k| format!("(core instance $x{k} (instantiate $m))"))
            .collect();
        wat(&format!(
            r#"(component (core module $m {body} (func (export "f"))) {instances}
            (func (export "f") (canon lift (core func $x0 "f"))))"#
        ))
    };
    fails(&mut h, &small("", 33), "f", &[], "guest");
    fails(&mut h, &small("(memory 1)", 9), "f", &[], "guest");
    fails(&mut h, &small("(table 1 funcref)", 9), "f", &[], "guest");
    fails(&mut h, &small("(table 4097 funcref)", 1), "f", &[], "guest");
}

/// Keeps blocks of 64 KiB.
const HOARD: &str = r#"
    (type $a (array (mut i8))) (type $n (struct (field (ref $a)) (field (ref null $n))))
    (global $kept (mut (ref null $n)) (ref.null $n))
    (func (export "f") (param $n i64) (result i64) (local $i i64)
        (loop $l
            (global.set $kept (struct.new $n (array.new_default $a (i32.const 65536)) (global.get $kept)))
            (local.set $i (i64.add (local.get $i) (i64.const 1)))
            (br_if $l (i64.lt_s (local.get $i) (local.get $n))))
        (local.get $i))"#;
const NUMBER: &str =
    r#"(func (export "f") (param "n" s64) (result s64) (canon lift (core func $i "f")))"#;

#[test]
fn gc_heap() {
    let mut h = helper();
    // `array.new_default` pays for each byte and runs out of fuel first. One
    // `struct.new_default` costs 1 whatever its size.
    fails(&mut h, &core(HOARD, NUMBER), "f", &["100000"], "fuel");
    let bytes = core(
        &format!(
            r#"(rec (type $n (struct (field (mut (ref null $n))) {})))
        (global $kept (mut (ref null $n)) (ref.null $n))
        (func (export "f") (local $new (ref null $n))
            (loop $l
                (local.set $new (struct.new_default $n))
                (struct.set $n 0 (local.get $new) (global.get $kept))
                (global.set $kept (local.get $new))
                (br $l)))"#,
            "(field i64)".repeat(48)
        ),
        RUN,
    );
    let e = fails(&mut h, &bytes, "f", &[], "memory");
    assert!(e.contains("refused growth"), "{e}");
    // A Shiki program that keeps too much. Fuel is not what stops it.
    let mut limits = Limits::default();
    limits.fuel = u64::MAX / 2;
    let r = Runtime::new(Options {
        limits,
        ..Options::default()
    })
    .unwrap();
    let c = r.compile(&shapes()).unwrap();
    let done = r.call(&c, 1, "hoard", &["1000000".into()], Duration::from_secs(20));
    assert_eq!(done.result.unwrap_err().kind, "memory");
    assert!(done.stats.gc_heap <= 32 << 20, "{}", done.stats.gc_heap);
}

#[test]
fn one_memory_and_one_table_per_module() {
    refused(
        &core(r#"(memory 1) (memory 1) (func (export "f"))"#, RUN),
        "invalid",
    );
    refused(
        &core(
            r#"(table 1 funcref) (table 1 funcref) (func (export "f"))"#,
            RUN,
        ),
        "tables",
    );
    refused(
        &wat(r#"(component
        (core module $a (table (export "t") 1 funcref))
        (core instance $a (instantiate $a))
        (core module $b (import "a" "t" (table 1 funcref)) (table 1 funcref))
        (core instance (instantiate $b (with "a" (instance $a)))))"#),
        "tables",
    );
}

/// Which setting of Wasmtime limits the GC heap, tried without ours.
#[test]
fn only_the_store_limiter_caps_the_gc_heap() {
    use component_helper_eval::wasmtime::{
        Config, Engine, Store, StoreLimits, StoreLimitsBuilder,
        component::{Component, Linker},
    };
    let bytes = core(HOARD, NUMBER);
    let mut config = Config::new();
    config
        .gc_heap_reservation(32 << 20)
        .memory_reservation(32 << 20)
        .gc_heap_initial_size(1 << 20);
    let engine = Engine::new(&config).unwrap();
    let component = Component::from_binary(&engine, &bytes).unwrap();
    // 1,000 blocks of 64 KiB stay reachable: 62.5 MiB.
    let run = |limits: StoreLimits| {
        let mut store = Store::new(&engine, limits);
        store.limiter(|l| l);
        let instance = Linker::new(&engine)
            .instantiate(&mut store, &component)
            .unwrap();
        let f = instance
            .get_typed_func::<(i64,), (i64,)>(&mut store, "f")
            .unwrap();
        (
            f.call(&mut store, (1000,)).is_ok(),
            store.gc_heap_capacity() >> 20,
        )
    };
    let free = run(StoreLimits::default());
    let capped = run(StoreLimitsBuilder::new().memory_size(32 << 20).build());
    println!(
        "reservation only: ok={} heap={} MiB; StoreLimits::memory_size: ok={} heap={} MiB",
        free.0, free.1, capped.0, capped.1
    );
    assert!(free.0 && free.1 > 32);
    assert_eq!(capped, (false, 32));
}

/// Garbage does not count, only what is reachable at a collection.
#[test]
fn gc_heap_is_reclaimed() {
    let bytes = core(
        &HOARD.replace("(global.get $kept)))\n", "(ref.null $n)))\n"),
        NUMBER,
    );
    let mut h = helper();
    let id = h.load(&bytes, &["f"]).unwrap();
    // 100 * 64 KiB = 6.5 million of the 10 million fuel.
    let r = h.call(id, "f", &["100"]).unwrap();
    println!("reclaimed: {}", r.stats);
    assert!(r.stat("gc_heap") < 100 * 65536);
}

/// How much of the cap a program can use, per collector and growth policy.
#[test]
fn gc_heap_usable_share() {
    use component_helper_eval::wasmtime::Collector;
    let bytes = core(HOARD, NUMBER);
    for (collector, gc_initial) in [
        (Collector::Copying, 0),
        (Collector::Copying, 1 << 20),
        (Collector::DeferredReferenceCounting, 0),
        (Collector::DeferredReferenceCounting, 1 << 20),
    ] {
        let mut limits = Limits::default();
        limits.fuel = u64::MAX / 2;
        let r = Runtime::new(Options {
            collector,
            gc_initial,
            limits,
            ..Options::default()
        })
        .unwrap();
        let c = r.compile(&bytes).unwrap();
        let run = |n: u64| r.call(&c, 1, "f", &[n.to_string()], Duration::from_secs(20));
        let (mut lo, mut hi) = (1, 2000);
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if run(mid).result.is_ok() {
                lo = mid
            } else {
                hi = mid
            }
        }
        let stats = run(hi).stats;
        println!(
            "usable {collector:?}, initial {gc_initial}: {} KiB live, heap {} KiB at refusal",
            lo * 64,
            stats.gc_heap >> 10
        );
        assert!(stats.gc_heap <= 32 << 20);
        assert!(lo * 65536 <= 32 << 20);
    }
}

#[test]
fn data_in_and_out() {
    let mut h = helper();
    let id = h.load(&shapes(), SHAPES).unwrap();
    let text = |n: usize| format!("\"{}\"", "a".repeat(n));
    // 65,520 bytes and two string headers are exactly 64 KiB. The output has one.
    h.call(id, "caption", &[&text(65_520), "\"\""]).unwrap();
    fails(
        &mut h,
        &shapes(),
        "caption",
        &[&text(65_521), "\"\""],
        "input-size",
    );
    fails(&mut h, &shapes(), "twice", &[&text(40_000)], "output-size");
    // A guest that claims a huge list is stopped while it is being lifted.
    let bytes = core(
        r#"(memory (export "m") 512) (func (export "f") (result i32)
        (i32.store (i32.const 0) (i32.const 16)) (i32.store (i32.const 4) (i32.const 33000000)) (i32.const 0))"#,
        r#"(func (export "f") (result (list u8)) (canon lift (core func $i "f") (memory (core memory $i "m"))))"#,
    );
    let start = Instant::now();
    fails(&mut h, &bytes, "f", &[], "output-size");
    println!("oversized lift: {:?}", start.elapsed());
}

#[test]
fn stack() {
    let mut h = helper();
    fails(&mut h, &shapes(), "depth", &["1000000"], "stack");
    let id = h.load(&shapes(), SHAPES).unwrap();
    assert_eq!(h.value(id, "sum", &["[1]"]), "1", "the helper survives");
}

#[test]
fn guest_traps_do_not_end_the_session() {
    let mut h = helper();
    let e = fails(&mut h, &shapes(), "overflow", &["1"], "trap");
    println!("shiki overflow: {e}");
    let id = h.load(&shapes(), SHAPES).unwrap();
    assert_eq!(h.value(id, "sum", &["[1]"]), "1");
}

#[test]
fn start_functions() {
    refused(
        &core(r#"(func $s) (start $s) (func (export "f"))"#, RUN),
        "start",
    );
    // Nested two levels down, in a component that is only instantiated.
    refused(
        &wat(r#"(component
        (component $c (component $d (core module $m (func $s) (start $s)) (core instance (instantiate $m))) (instance (instantiate $d)))
        (instance (instantiate $c)))"#),
        "start",
    );
}

#[test]
fn capability_imports() {
    for import in [
        r#"(import "f" (func))"#,
        r#"(import "wasi:cli/environment@0.2.0" (instance (export "get-arguments" (func (result (list string))))))"#,
        r#"(import "r" (type (sub resource)))"#,
        r#"(import "i" (instance (export "r" (type (sub resource)))))"#,
        r#"(import "i" (instance (export "j" (instance (export "f" (func))))))"#,
        r#"(import "m" (core module))"#,
        r#"(import "c" (component))"#,
        // Equality does not make a resource harmless.
        r#"(import "r" (type $r (sub resource))) (import "s" (type (eq $r)))"#,
    ] {
        refused(&wat(&format!("(component {import})")), "import");
    }
    // Equality with a local resource is not even valid.
    refused(
        &wat(r#"(component (type $r (resource (rep i32))) (import "r" (type (eq $r))))"#),
        "invalid",
    );
    // `value` imports are behind a feature that stays off.
    refused(
        &wat(r#"(component (import "v" (value string)))"#),
        "invalid",
    );
    // Resource built-ins and asynchronous lifts are unknown to the check.
    refused(
        &wat(r#"(component (type $r (resource (rep i32))) (core func (canon resource.new $r)))"#),
        "builtin",
    );
    refused(
        &wat(r#"(component (core func (canon task.cancel)))"#),
        "invalid",
    );
    refused(&wat("(module)"), "invalid");
    // Types only, also nested: accepted.
    let ok = r#"(component
        (import "i" (instance (type $t (record (field "x" u8))) (export "t" (type (eq $t)))
            (export "j" (instance (type $u (enum "a")) (export "u" (type (eq $u))))))))"#;
    helper().load(&wat(ok), &[]).unwrap();
}

/// The engine's own answer, without the check in front of it.
#[test]
fn empty_linker_is_the_second_barrier() {
    use component_helper_eval::wasmtime::{
        Engine, Store,
        component::{Component, Linker},
    };
    let engine = Engine::default();
    let instantiate = |text: &str| {
        let c = Component::from_binary(&engine, &wat(text)).unwrap();
        Linker::<()>::new(&engine)
            .instantiate(&mut Store::new(&engine, ()), &c)
            .map(|_| ())
    };
    let e = instantiate(r#"(component (import "i" (instance (export "f" (func)))))"#).unwrap_err();
    println!("engine: {e:#}");
    instantiate(r#"(component (import "i" (instance (type $t (record (field "x" u8))) (export "t" (type (eq $t))))))"#).unwrap();
    // But an instance of nothing at all, or a resource equal to a local one, passes.
    instantiate(r#"(component (import "i" (instance)))"#).unwrap();
}

#[test]
fn ungranted_exports() {
    let mut h = helper();
    let id = h.load(&shapes(), &["sum"]).unwrap();
    assert_eq!(h.value(id, "sum", &["[1]"]), "1");
    let e = h.call(id, "scale", &["{x: 1, y: 2}", "3"]).err().unwrap();
    assert!(e.starts_with("denied: "), "{e}");
}

#[test]
fn module_size() {
    refused(&vec![0; (4 << 20) + 1], "module-size");
}

/// Compilation cannot be interrupted. The parent kills the process.
#[test]
fn compile_time() {
    let mut h = helper();
    let bytes = bulky(500, 400);
    let (_, us) = helper()
        .load_within(&bytes, &["f"], Duration::from_secs(60))
        .unwrap();
    println!("bulky: {} bytes, {us} us", bytes.len());
    let start = Instant::now();
    let e = h
        .load_within(&bytes, &["f"], Duration::from_millis(100))
        .err()
        .expect("compiled too quickly");
    assert_eq!(e, "killed: no reply in time");
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[cfg(windows)]
#[test]
fn compile_memory() {
    // One long function costs far more memory than many short ones. The same
    // module compiles without the cap.
    let bytes = bulky(1, 20_000);
    helper().load(&bytes, &["f"]).unwrap();
    let mut h = Client::start(Path::new(HELPER), Some(64 << 20));
    h.hello();
    let e = h.load(&bytes, &["f"]).err().expect("stayed within 64 MiB");
    println!("compile memory: {e}");
    assert!(e.starts_with("died: ") || e.starts_with("compile: "), "{e}");
}

/// Collection work costs no fuel, so only the clock bounds this.
const BUSY: &str = r#"(func (export "f") (loop (br 0)))"#;

fn unlimited() -> Runtime {
    let mut limits = Limits::default();
    limits.fuel = u64::MAX / 2;
    Runtime::new(Options {
        limits,
        ..Options::default()
    })
    .unwrap()
}

#[test]
fn timeout_and_cancel_by_epoch() {
    let r = unlimited();
    let c = r.compile(&core(BUSY, RUN)).unwrap();
    let start = Instant::now();
    let e = r
        .call(&c, 1, "f", &[], Duration::from_millis(100))
        .result
        .unwrap_err();
    println!("timeout after {:?}", start.elapsed());
    assert_eq!(e.kind, "timeout");
    assert!(start.elapsed() < Duration::from_secs(1));
    let stop = r.canceller.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        stop.cancel(6); // Another call: ignored.
        stop.cancel(7);
    });
    let e = r
        .call(&c, 7, "f", &[], Duration::from_secs(5))
        .result
        .unwrap_err();
    assert_eq!(e.kind, "cancelled");
}

#[test]
fn timeout_and_cancel_over_the_pipe() {
    // With 10 million fuel a call ends by itself within milliseconds, so use
    // a guest whose work is mostly collection.
    let bytes = core(CHURN, RUN);
    let mut h = helper();
    let id = h.load(&bytes, &["f"]).unwrap();
    h.begin(id, "f", &[], 20);
    let e = h.finish().err().unwrap();
    assert!(e.starts_with("timeout: "), "{e}");
    let call = h.begin(id, "f", &[], 10_000);
    std::thread::sleep(Duration::from_millis(20));
    h.cancel(call);
    let e = h.finish().err().unwrap();
    assert!(e.starts_with("cancelled: "), "{e}");
    // A late cancellation of a finished call does not touch the next one.
    h.cancel(call);
    let id = h.load(&shapes(), SHAPES).unwrap();
    assert_eq!(h.value(id, "sum", &["[1, 2]"]), "3");
}

/// Keeps a long list alive and then allocates garbage: every collection
/// copies the list, and none of that is charged.
const CHURN: &str = r#"
    (type $n (struct (field i64) (field (ref null $n))))
    (type $wide (struct (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64)))
    (global $kept (mut (ref null $n)) (ref.null $n))
    (func (export "f") (local $i i32)
        (loop $l
            (global.set $kept (struct.new $n (i64.const 1) (global.get $kept)))
            (local.set $i (i32.add (local.get $i) (i32.const 1)))
            (br_if $l (i32.lt_u (local.get $i) (i32.const 300000))))
        (loop $m (drop (struct.new_default $wide)) (br $m)))"#;

#[test]
fn fuel_does_not_bound_collection_time() {
    let run = |bytes: &[u8]| {
        let r = Runtime::new(Options::default()).unwrap();
        let c = r.compile(bytes).unwrap();
        let start = Instant::now();
        let e = r
            .call(&c, 1, "f", &[], Duration::from_secs(20))
            .result
            .unwrap_err();
        assert_eq!(e.kind, "fuel", "{e}");
        start.elapsed()
    };
    let (plain, churn) = (run(&core(BUSY, RUN)), run(&core(CHURN, RUN)));
    println!("10M fuel: plain loop {plain:?}, with collections {churn:?}");
}

#[test]
fn hostile_frames() {
    let mut h = helper();
    h.send(&[b"nonsense"]);
    assert!(
        h.receive(Duration::from_secs(5))
            .unwrap_err()
            .starts_with("protocol: ")
    );
    let id = h.load(&shapes(), SHAPES).unwrap();
    let e = h.call(id, "sum", &[&"[".repeat(60_000)]).err().unwrap();
    assert!(e.starts_with("argument: "), "{e}");
    assert_eq!(h.value(id, "sum", &["[1]"]), "1");
}

/// The helper ends with its parent, even during a call.
#[test]
fn end_of_input_ends_the_helper() {
    let mut child = std::process::Command::new(HELPER)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    drop(child.stdin.take());
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        assert!(start.elapsed() < Duration::from_secs(5), "still running");
        std::thread::sleep(Duration::from_millis(5));
    }
}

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

fn with_fuel(fuel: u64) -> Runtime {
    Runtime::new(Options {
        limits: Limits {
            fuel,
            ..Limits::default()
        },
        ..Options::default()
    })
    .unwrap()
}

fn unlimited() -> Runtime {
    with_fuel(u64::MAX / 2)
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
    // ADR 0365 quotes this one: fewer than a million steps fit the default.
    fails(&mut h, &shapes(), "spin", &["1000000"], "fuel");
}

/// One instruction, no loop: the bytes are what the fuel pays for.
#[test]
fn fuel_charges_each_byte_of_a_bulk_instruction() {
    let r = with_fuel(1_000_000);
    let run = |bytes: u32| {
        let c = r
            .compile(&core(
                &format!(
                    r#"(memory 256) (func (export "f")
                    (memory.fill (i32.const 0) (i32.const 1) (i32.const {bytes})))"#
                ),
                RUN,
            ))
            .unwrap();
        r.call(&c, 1, "f", &[], Duration::from_secs(5))
    };
    let used = |bytes| {
        let done = run(bytes);
        done.result.unwrap();
        done.stats.fuel
    };
    let base = used(0);
    assert!(base < 100, "{base}");
    assert_eq!(used(1_000) - base, 1_000);
    assert_eq!(used(900_000) - base, 900_000);
    assert_eq!(run(1_000_001).result.unwrap_err().kind, "fuel");
    assert_eq!(run(16 << 20).result.unwrap_err().kind, "fuel");
}

#[test]
fn fuel_covers_initialization() {
    // Data segments run before any export. 4 MB costs more than a budget of 1 million.
    let segment = format!(
        "(memory 100) {}",
        "(data (i32.const 0) \"".to_string() + &"a".repeat(4_000_000) + "\")"
    );
    let bytes = core(&format!(r#"{segment} (func (export "f"))"#), RUN);
    let r = with_fuel(1_000_000);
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
    for (body, n, reason) in [
        ("", 33, "instance count too high at 33"),
        ("(memory 1)", 9, "memory count too high at 9"),
        ("(table 1 funcref)", 9, "table count too high at 9"),
        (
            "(table 4097 funcref)",
            1,
            "table minimum size of 4097 elements exceeds table limits",
        ),
    ] {
        let e = fails(&mut h, &small(body, n), "f", &[], "guest");
        assert!(e.contains(reason), "{e}");
    }
    // One less of each is accepted.
    for (body, n) in [
        ("", 32),
        ("(memory 1)", 8),
        ("(table 1 funcref)", 8),
        ("(table 4096 funcref)", 1),
    ] {
        let id = h.load(&small(body, n), &["f"]).unwrap();
        h.call(id, "f", &[]).unwrap();
    }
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
    let r = unlimited();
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
    // The numbers of ADR 0365, in blocks of 64 KiB: what fits, and the heap in
    // MiB when one more block is refused.
    for (collector, gc_initial, fits, heap) in [
        (Collector::Copying, 0, 191, 24),
        (Collector::Copying, 1 << 20, 255, 32),
        (Collector::DeferredReferenceCounting, 0, 511, 32),
        (Collector::DeferredReferenceCounting, 1 << 20, 511, 32),
    ] {
        let r = Runtime::new(Options {
            collector,
            gc_initial,
            limits: Limits {
                fuel: u64::MAX / 2,
                ..Limits::default()
            },
            ..Options::default()
        })
        .unwrap();
        let c = r.compile(&bytes).unwrap();
        // Anything but success or a refused growth is a broken measurement.
        let run = |n: u64| {
            let done = r.call(&c, 1, "f", &[n.to_string()], Duration::from_secs(20));
            match done.result {
                Ok(v) => {
                    assert_eq!(v.unwrap(), n.to_string());
                    (true, done.stats.gc_heap)
                }
                Err(e) => {
                    assert_eq!(e.kind, "memory", "{e}");
                    assert!(e.message.contains("GC heap out of memory"), "{e}");
                    assert!(e.message.contains("refused growth"), "{e}");
                    (false, done.stats.gc_heap)
                }
            }
        };
        let (mut max_ok, mut first_fail) = (1, 2000);
        assert!(run(max_ok).0 && !run(first_fail).0);
        while first_fail - max_ok > 1 {
            let mid = (max_ok + first_fail) / 2;
            if run(mid).0 {
                max_ok = mid
            } else {
                first_fail = mid
            }
        }
        let at_refusal = run(first_fail).1;
        println!(
            "usable {collector:?}, initial {gc_initial}: {} KiB live, heap {} KiB at refusal",
            max_ok * 64,
            at_refusal >> 10
        );
        assert_eq!((max_ok, first_fail), (fits, fits + 1), "{collector:?}");
        assert_eq!(at_refusal, heap << 20, "{collector:?}");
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

/// Enums and variants with more than 256 cases have 2-byte discriminants. Each
/// "over" case here would pass if they were counted as one byte.
#[test]
fn composite_data_boundaries() {
    let cases: String = (0..257).map(|i| format!("\"c{i}\" ")).collect();
    let arms: String = (1..300).map(|i| format!("(case \"c{i}\") ")).collect();
    let bytes = core(
        r#"(memory (export "m") 64)
        (global $top (mut i32) (i32.const 65536))
        (func (export "realloc") (param i32 i32 i32 i32) (result i32) (local $p i32)
            (local.set $p (i32.and (i32.add (global.get $top) (i32.const 7)) (i32.const -8)))
            (global.set $top (i32.add (local.get $p) (local.get 3)))
            (local.get $p))
        (func (export "make") (param $n i32) (result i32)
            (i32.store (i32.const 16) (i32.const 65536))
            (i32.store (i32.const 20) (local.get $n))
            (i32.const 16))
        (func (export "take") (param i32 i32) (result i32) (local.get 1))"#,
        &format!(
            r#"(type $e' (enum {cases})) (export $e "e" (type $e'))
            (type $v' (variant (case "c0" u32) {arms})) (export $v "v" (type $v'))
            (type $r' (record (field "a" u8) (field "k" $e) (field "s" string))) (export $r "r" (type $r'))
            (func (export "make-e") (param "n" u32) (result (list $e))
                (canon lift (core func $i "make") (memory (core memory $i "m"))))
            (func (export "make-v") (param "n" u32) (result (list $v))
                (canon lift (core func $i "make") (memory (core memory $i "m"))))
            (func (export "make-r") (param "n" u32) (result (list $r))
                (canon lift (core func $i "make") (memory (core memory $i "m"))))
            (func (export "take-e") (param "xs" (list $e)) (result u32)
                (canon lift (core func $i "take") (memory (core memory $i "m")) (realloc (core func $i "realloc"))))
            (func (export "take-v") (param "xs" (list $v)) (result u32)
                (canon lift (core func $i "take") (memory (core memory $i "m")) (realloc (core func $i "realloc"))))
            (func (export "take-r") (param "xs" (list $r)) (result u32)
                (canon lift (core func $i "take") (memory (core memory $i "m")) (realloc (core func $i "realloc"))))"#
        ),
    );
    let mut h = helper();
    let names = ["make-e", "make-v", "make-r", "take-e", "take-v", "take-r"];
    let id = h.load(&bytes, &names).unwrap();
    // Each list has 8 bytes of its own.
    for (kind, item, each, fits) in [
        ("e", "c0", 2, 32_764),
        ("v", "c0(0)", 2 + 4, 10_921),
        ("r", "{a: 0, k: c0, s: \"\"}", 1 + 2 + 8, 5_957),
    ] {
        let total = |n: usize| 8 + n * each;
        assert!(total(fits) <= 65_536 && total(fits + 1) > 65_536);
        let list = |n: usize| format!("[{}]", vec![item; n].join(", "));
        let (make, take) = (format!("make-{kind}"), format!("take-{kind}"));
        let made = h.value(id, &make, &[&fits.to_string()]);
        assert_eq!(made, list(fits), "{make}");
        assert_eq!(h.value(id, &take, &[&list(fits)]), fits.to_string());
        let over = total(fits + 1);
        let e = h.call(id, &make, &[&(fits + 1).to_string()]).err().unwrap();
        assert_eq!(e, format!("output-size: {over} bytes exceed 65536"));
        let e = h.call(id, &take, &[&list(fits + 1)]).err().unwrap();
        assert_eq!(e, format!("input-size: {over} bytes exceed 65536"));
    }
    // To the byte: 5,957 records are 65,535.
    let padded = |text: &str| {
        let rest = vec!["{a: 0, k: c256, s: \"\"}"; 5_956].join(", ");
        format!("[{{a: 0, k: c0, s: \"{text}\"}}, {rest}]")
    };
    assert_eq!(h.value(id, "take-r", &[&padded("x")]), "5957");
    let e = h.call(id, "take-r", &[&padded("xy")]).err().unwrap();
    assert_eq!(e, "input-size: 65537 bytes exceed 65536");
}

#[test]
fn stack() {
    let mut h = helper();
    // Generated code counts its own stack (#641) and traps before the engine.
    fails(&mut h, &shapes(), "depth", &["1000000"], "trap");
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

/// Core start sections. A component start section needs `value` types, which
/// are off: the validator refuses it. `src/check.rs` tests that, and that our
/// own check would stop it if they were on.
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
    for (import, names) in [
        (r#"(import "f" (func))"#, "`f`"),
        (
            r#"(import "wasi:cli/environment@0.2.0" (instance (export "get-arguments" (func (result (list string))))))"#,
            "`wasi:cli/environment@0.2.0`",
        ),
        (r#"(import "r" (type (sub resource)))"#, "`r`"),
        (
            r#"(import "i" (instance (export "r" (type (sub resource)))))"#,
            "`i`",
        ),
        (
            r#"(import "i" (instance (export "j" (instance (export "f" (func))))))"#,
            "`i`",
        ),
        (r#"(import "m" (core module))"#, "`m`"),
        (r#"(import "c" (component))"#, "`c`"),
        // Equality does not make a resource harmless. It needs an earlier
        // resource, so `s` never comes alone, but it is refused by itself: the
        // record next to it, also bound by equality, is not in the list.
        (
            r#"(import "r" (type $r (sub resource))) (import "s" (type (eq $r)))
            (type $t (record (field "x" u8))) (import "t" (type (eq $t)))"#,
            "`r`, `s`",
        ),
    ] {
        let bytes = wat(&format!("(component {import})"));
        let e = helper().load(&bytes, &[]).err().expect("was accepted");
        assert_eq!(
            e,
            format!("import: runtime capabilities requested: {names}")
        );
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
    // Rust's message for a failed allocation, and the abort that follows it.
    assert!(e.starts_with("died: exit code: 0xc0000409: "), "{e}");
    assert!(e.contains("memory allocation of "), "{e}");
    // A cap that is large enough changes nothing.
    let mut h = Client::start(Path::new(HELPER), Some(256 << 20));
    h.load(&bytes, &["f"]).unwrap();
}

const BUSY: &str = r#"(func (export "f") (loop (br 0)))"#;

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

/// No sleep: the cancellation races with the start of the call, and mostly
/// arrives first. None may be lost.
#[test]
fn early_cancellation() {
    let r = unlimited();
    let c = r.compile(&core(BUSY, RUN)).unwrap();
    r.canceller.cancel(3);
    let e = r.call(&c, 3, "f", &[], Duration::from_secs(60)).result;
    assert_eq!(e.unwrap_err().kind, "cancelled");

    let mut h = helper();
    let id = h.load(&core(CHURN, RUN), &["f"]).unwrap();
    let start = Instant::now();
    for _ in 0..100 {
        let call = h.begin(id, "f", &[], 10_000);
        h.cancel(call);
        let e = h.finish().err().unwrap();
        assert_eq!(e, "cancelled: the call was interrupted");
    }
    println!("100 early cancellations: {:?}", start.elapsed());
    // The second call is cancelled while the first still runs.
    let (first, second) = (h.begin(id, "f", &[], 10_000), h.begin(id, "f", &[], 10_000));
    h.cancel(second);
    h.cancel(first);
    for _ in 0..2 {
        let e = h.finish().err().unwrap();
        assert_eq!(e, "cancelled: the call was interrupted");
    }
    let id = h.load(&shapes(), SHAPES).unwrap();
    assert_eq!(h.value(id, "sum", &["[1, 2]"]), "3");
}

/// The helper reports a deadline by itself, without the parent's kill.
#[test]
fn deadline_in_the_helper() {
    let r = unlimited();
    let c = r.compile(&shapes()).unwrap();
    // Nothing is delivered after the deadline, however fast the guest is.
    let done = r.call(&c, 1, "sum", &["[1]".into()], Duration::ZERO);
    assert_eq!(done.result.unwrap_err().kind, "timeout");
    let mut h = helper();
    let id = h.load(&core(CHURN, RUN), &["f"]).unwrap();
    for timeout in [0, 1, 20] {
        h.begin(id, "f", &[], timeout);
        let e = h.finish().err().unwrap();
        assert_eq!(e, "timeout: the call was interrupted");
    }
    assert!(h.child.try_wait().unwrap().is_none(), "was not killed");
}

/// The parent's guarantee does not depend on the helper. Here it is busy
/// compiling, which no epoch interrupts, so it cannot answer the call.
#[test]
fn deadline_and_cancellation_in_the_parent() {
    let slow = bulky(500, 400);
    for cancel in [false, true] {
        let mut h = helper();
        let id = h.load(&shapes(), SHAPES).unwrap();
        h.send(&[b"load", b"f", &slow]);
        let start = Instant::now();
        let call = h.begin(id, "sum", &["[1]"], if cancel { 60_000 } else { 50 });
        if cancel {
            h.cancel(call);
        }
        let e = h.finish().err().unwrap();
        println!("parent, cancel={cancel}: {e} after {:?}", start.elapsed());
        assert_eq!(e, "killed: no reply in time");
        assert!(start.elapsed() >= GRACE);
        assert!(start.elapsed() < Duration::from_millis(50) + GRACE * 2);
        assert!(h.child.try_wait().unwrap().is_some());
    }
}

/// A result that crosses the deadline or the cancellation is dropped.
#[test]
fn late_results_in_the_parent() {
    let now = Instant::now();
    let mut p = Pending {
        deadline: now,
        cancelled: None,
    };
    let after = now + Duration::from_micros(1);
    assert!(p.accept(now).is_ok());
    assert!(p.accept(after).unwrap_err().starts_with("timeout: "));
    assert_eq!(p.kill_at(), now + GRACE);
    p.deadline = now + Duration::from_secs(60);
    p.cancelled = Some(now);
    assert!(p.accept(now).unwrap_err().starts_with("cancelled: "));
    assert_eq!(p.kill_at(), now + GRACE);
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

/// Closes stdin and returns what else came out, and how long the end took.
fn close(h: &mut std::process::Child) -> (Vec<u8>, Duration) {
    use std::io::Read;
    let start = Instant::now();
    drop(h.stdin.take());
    let mut rest = Vec::new();
    h.stdout.take().unwrap().read_to_end(&mut rest).unwrap();
    h.wait().unwrap();
    (rest, start.elapsed())
}

fn bare() -> std::process::Child {
    use std::process::{Command, Stdio};
    Command::new(HELPER)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap()
}

#[test]
fn end_of_input_ends_an_idle_helper() {
    let mut child = bare();
    let (rest, took) = close(&mut child);
    assert!(rest.is_empty());
    assert!(took < Duration::from_secs(1), "{took:?}");
}

/// The helper ends with its parent, even during a call.
#[test]
fn end_of_input_ends_a_running_call() {
    use component_helper_eval::wire;
    let mut child = bare();
    let bytes = core(CHURN, RUN);
    // Alone, the call takes much longer than everything below.
    let (id, call, timeout) = (
        0u64.to_le_bytes(),
        1u64.to_le_bytes(),
        60_000u64.to_le_bytes(),
    );
    let input = child.stdin.as_mut().unwrap();
    wire::write(input, &[b"load", b"f", &bytes]).unwrap();
    let reply = wire::read(child.stdout.as_mut().unwrap()).unwrap().unwrap();
    assert_eq!(reply[0], b"ok");
    let input = child.stdin.as_mut().unwrap();
    wire::write(input, &[b"call", &id, &call, &timeout, b"f"]).unwrap();
    // Reading the request takes microseconds. After this the guest is running.
    std::thread::sleep(Duration::from_millis(100));
    let (rest, took) = close(&mut child);
    println!("end of input during a call: {took:?}");
    assert!(rest.is_empty(), "the call had already finished");
    assert!(took < Duration::from_millis(500), "{took:?}");
}

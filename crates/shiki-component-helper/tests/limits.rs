//! Every control of ADR 0364 section 7 inside the engine, with an input that
//! trips it. `process.rs` covers the process and `wit_call.rs` the whole path.
mod common;
use common::*;
use shiki_component_helper::{
    Call, Failure, Outcome, Runtime,
    wasmtime::component::Component,
    wire::{self, Side},
};
use std::time::{Duration, Instant};

const UNLIMITED: u64 = u64::MAX / 2;

fn run(bytes: &[u8], export: &str, args: &[u8], fuel: u64) -> Outcome {
    let r = runtime();
    let c = r.compile(bytes).unwrap();
    call(&r, &c, export, args, fuel)
}

#[track_caller]
fn fails(bytes: &[u8], export: &str, args: &[u8], fuel: u64, kind: &str) -> String {
    let e = run(bytes, export, args, fuel)
        .result
        .expect_err("the limit did not trigger");
    println!("{export}: {}: {e}", e.kind);
    assert_eq!(e.kind, kind, "{e}");
    e.message
}

fn refusal(bytes: &[u8]) -> Failure {
    let Err(e) = runtime().compile(bytes) else {
        panic!("was accepted");
    };
    e
}

#[track_caller]
fn refused(bytes: &[u8], kind: &str) {
    let e = refusal(bytes);
    println!("load: {}: {e}", e.kind);
    assert_eq!(e.kind, kind, "{e}");
}

fn int(n: i64) -> [u8; 8] {
    n.to_le_bytes()
}

const RUN: &str = r#"(func (export "f") (canon lift (core func $i "f")))"#;

#[test]
fn fuel_is_deterministic() {
    let bytes = shapes();
    let steps = int(9_000_000_000_000);
    let e = fails(&bytes, "spin", &steps, FUEL, "fuel");
    assert_eq!(e, "WIT guest used up its fuel of 10000000");
    let used = || run(&bytes, "spin", &int(1000), FUEL).stats.fuel;
    assert_eq!(used(), used());
    // ADR 0365: a million steps need more than the default.
    fails(&bytes, "spin", &int(1_000_000), FUEL, "fuel");
    let done = run(&bytes, "spin", &int(1_000_000), 10 * FUEL);
    assert_eq!(done.result.unwrap(), int(1_000_000));
}

/// One instruction, no loop: the bytes are what the fuel pays for.
#[test]
fn fuel_charges_each_byte_of_a_bulk_instruction() {
    let fill = |bytes: u32| {
        let module = format!(
            r#"(memory 256) (func (export "f")
            (memory.fill (i32.const 0) (i32.const 1) (i32.const {bytes})))"#
        );
        run(&core(&module, RUN), "f", &[], 1_000_000)
    };
    let used = |bytes| {
        let done = fill(bytes);
        done.result.unwrap();
        done.stats.fuel
    };
    let base = used(0);
    assert!(base < 100, "{base}");
    assert_eq!(used(900_000) - base, 900_000);
    assert_eq!(fill(1_000_001).result.unwrap_err().kind, "fuel");
}

/// Data segments run before any export.
#[test]
fn fuel_covers_initialization() {
    let data = "a".repeat(500_000);
    let module = format!(r#"(memory 100) (data (i32.const 0) "{data}") (func (export "f"))"#);
    let bytes = core(&module, RUN);
    fails(&bytes, "f", &[], 400_000, "fuel");
    run(&bytes, "f", &[], 600_000).result.unwrap();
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
    let done = run(&grow(511), "f", &[], FUEL);
    done.result.unwrap();
    assert_eq!(
        done.stats.memory_total,
        32 << 20,
        "exactly 32 MiB is allowed"
    );
    let e = fails(&grow(512), "f", &[], FUEL, "memory");
    let want = "WIT guest exceeded its memory limit of 33554432 bytes (refused growth to 33619968 bytes): ";
    assert!(e.starts_with(want), "{e}");
    let bytes = core(r#"(memory 513) (func (export "f"))"#, RUN);
    fails(&bytes, "f", &[], FUEL, "memory");
}

#[test]
fn store_total_table_and_counts() {
    let many = |body: &str, n: usize| {
        let instances: String = (0..n)
            .map(|k| format!("(core instance $x{k} (instantiate $m))"))
            .collect();
        wat(&format!(
            r#"(component (core module $m {body} (func (export "f"))) {instances}
            (func (export "f") (canon lift (core func $x0 "f"))))"#
        ))
    };
    // Each memory is within its own limit, but the store has 64 MiB.
    run(&many("(memory 512)", 2), "f", &[], FUEL)
        .result
        .unwrap();
    let e = fails(&many("(memory 512)", 3), "f", &[], FUEL, "memory");
    assert!(
        e.contains("all memories together may have 67108864 bytes"),
        "{e}"
    );
    for (body, n, reason) in [
        ("", 33, "instance count too high at 33"),
        ("(memory 1)", 9, "memory count too high at 9"),
        ("(table 1 funcref)", 9, "table count too high at 9"),
        (
            "(table 4097 funcref)",
            1,
            "4097 elements exceeds table limits",
        ),
    ] {
        let e = fails(&many(body, n), "f", &[], FUEL, "guest");
        assert!(e.contains(reason), "{e}");
    }
    for (body, n) in [
        ("", 32),
        ("(memory 1)", 8),
        ("(table 1 funcref)", 8),
        ("(table 4096 funcref)", 1),
    ] {
        run(&many(body, n), "f", &[], FUEL).result.unwrap();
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
    // One `struct.new_default` costs 1 whatever its size, so fuel is not
    // what stops this.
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
    let e = fails(&bytes, "f", &[], FUEL, "memory");
    assert!(e.contains("refused growth"), "{e}");
    // A Shiki program that keeps too much.
    let done = run(&shapes(), "hoard", &int(1_000_000), UNLIMITED);
    assert_eq!(done.result.unwrap_err().kind, "memory");
    assert!(done.stats.gc_heap <= 32 << 20, "{}", done.stats.gc_heap);
}

/// The initial size of 1 MiB doubles up to exactly the cap. The collector
/// then holds 255 blocks of 64 KiB.
#[test]
fn gc_heap_reaches_its_cap_and_is_reclaimed() {
    let bytes = core(HOARD, NUMBER);
    assert_eq!(
        run(&bytes, "f", &int(255), UNLIMITED).result.unwrap(),
        int(255)
    );
    let done = run(&bytes, "f", &int(256), UNLIMITED);
    assert_eq!(done.result.unwrap_err().kind, "memory");
    assert_eq!(done.stats.gc_heap, 32 << 20);
    // Garbage does not count.
    let dropped = HOARD.replace("(global.get $kept)))\n", "(ref.null $n)))\n");
    assert_ne!(dropped, HOARD);
    let done = run(&core(&dropped, NUMBER), "f", &int(2000), UNLIMITED);
    assert_eq!(done.result.unwrap(), int(2000));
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

#[test]
fn data_in_and_out() {
    let bytes = shapes();
    let args = |n: usize| [text(&"a".repeat(n)), text("")].concat();
    // 65,520 bytes and two string headers are exactly 64 KiB. The output has one.
    run(&bytes, "caption", &args(65_520), FUEL).result.unwrap();
    let e = fails(&bytes, "caption", &args(65_521), FUEL, "data");
    assert_eq!(e, wire::too_much_data(Side::Input, 65_536));
    let e = fails(&bytes, "twice", &text(&"a".repeat(40_000)), FUEL, "data");
    assert_eq!(e, wire::too_much_data(Side::Output, 65_536));
    // A guest that claims a huge list is stopped while it is being lifted.
    let bytes = core(
        r#"(memory (export "m") 512) (func (export "f") (result i32)
        (i32.store (i32.const 0) (i32.const 16)) (i32.store (i32.const 4) (i32.const 33000000)) (i32.const 0))"#,
        r#"(func (export "f") (result (list u8)) (canon lift (core func $i "f") (memory (core memory $i "m"))))"#,
    );
    fails(&bytes, "f", &[], FUEL, "data");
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
    let r = runtime();
    let c = r.compile(&bytes).unwrap();
    // Each list has 8 bytes of its own. On the wire a discriminant has 4.
    for (kind, item, each, fits) in [
        ("e", vec![0; 4], 2, 32_764),
        ("v", vec![0; 8], 2 + 4, 10_921),
        ("r", vec![0; 9], 1 + 2 + 8, 5_957),
    ] {
        let total = |n: usize| 8 + n * each;
        assert!(total(fits) <= 65_536 && total(fits + 1) > 65_536);
        let items = |n: usize| list(n, &item.repeat(n));
        let run = |name: &str, args: &[u8]| {
            let done = call(&r, &c, &format!("{name}-{kind}"), args, FUEL);
            done.result.map_err(|e| e.message)
        };
        let count = |n: usize| (n as u32).to_le_bytes();
        assert_eq!(run("make", &count(fits)), Ok(items(fits)));
        assert_eq!(run("take", &items(fits)), Ok(count(fits).to_vec()));
        let over = |side| Err(wire::too_much_data(side, 65_536));
        assert_eq!(run("make", &count(fits + 1)), over(Side::Output));
        assert_eq!(run("take", &items(fits + 1)), over(Side::Input));
    }
    // To the byte: 5,957 records are 65,535.
    let padded = |s: &str| {
        let first = [&[0; 5][..], &text(s)].concat();
        list(5_957, &[first, [0; 9].repeat(5_956)].concat())
    };
    let take = |s: &str| call(&r, &c, "take-r", &padded(s), FUEL).result;
    assert!(take("x").is_ok());
    assert_eq!(take("xy").unwrap_err().kind, "data");
}

#[test]
fn malformed_arguments_are_rejected_without_a_call() {
    let r = runtime();
    let c = r.compile(&shapes()).unwrap();
    for (export, args) in [
        ("sum", vec![]),
        ("sum", list(1, &[])),
        ("sum", list(u32::MAX as usize, &[0; 8])),
        ("sum", [list(1, &int(1)), vec![0]].concat()),
        ("twice", list(2, &[0xff, 0xff])),
        // Case 3 of a variant with 3 cases.
        ("grow", [&3u32.to_le_bytes()[..], &[0; 8]].concat()),
    ] {
        let e = call(&r, &c, export, &args, FUEL).result.unwrap_err();
        assert_eq!(e.kind, "protocol", "{export} {args:?}: {e}");
    }
}

#[test]
fn traps_and_stack() {
    let bytes = shapes();
    // Generated code counts its own stack (#641) and traps before the engine
    // would. A guest that does not count reaches the limit of the engine.
    fails(&bytes, "depth", &int(1_000_000), FUEL, "trap");
    let endless = core(r#"(func $f (export "f") (call $f))"#, RUN);
    fails(&endless, "f", &[], FUEL, "stack");
    let e = fails(&bytes, "overflow", &int(1), FUEL, "trap");
    assert!(e.starts_with("WIT guest trapped: "), "{e}");
    assert!(!e.contains("0x"), "no code offsets: {e}");
}

/// Core start sections. `src/check.rs` tests a component start section.
#[test]
fn start_functions() {
    let module = r#"(func $s) (start $s) (func (export "f"))"#;
    refused(&core(module, RUN), "start");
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
        (r#"(import "f" (func))"#, "'f'"),
        (
            r#"(import "wasi:cli/environment@0.2.0" (instance (export "get-arguments" (func (result (list string))))))"#,
            "'wasi:cli/environment@0.2.0'",
        ),
        (r#"(import "r" (type (sub resource)))"#, "'r'"),
        (
            r#"(import "i" (instance (export "r" (type (sub resource)))))"#,
            "'i'",
        ),
        (
            r#"(import "i" (instance (export "j" (instance (export "f" (func))))))"#,
            "'i'",
        ),
        (r#"(import "m" (core module))"#, "'m'"),
        (r#"(import "c" (component))"#, "'c'"),
        // Equality does not make a resource harmless. It needs an earlier
        // resource, so `s` never comes alone, but it is refused by itself: the
        // record next to it, also bound by equality, is not in the list.
        (
            r#"(import "r" (type $r (sub resource))) (import "s" (type (eq $r)))
            (type $t (record (field "x" u8))) (import "t" (type (eq $t)))"#,
            "'r', 's'",
        ),
    ] {
        let e = refusal(&wat(&format!("(component {import})")));
        assert_eq!(
            e.message,
            format!("WIT component imports capabilities that no policy grants: {names}")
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
    // A resource that the component defines itself needs nobody's permission.
    let own = r#"(component (type $r (resource (rep i32))) (core func (canon resource.new $r))
        (core func (canon resource.rep $r)) (core func (canon resource.drop $r)))"#;
    runtime().compile(&wat(own)).unwrap();
    // Asynchronous built-ins are behind a feature that stays off.
    refused(
        &wat("(component (core func (canon task.cancel)))"),
        "invalid",
    );
    refused(&wat("(module)"), "invalid");
}

/// ADR 0364: both kinds of type-only import instantiate with an empty linker.
#[test]
fn type_only_imports() {
    let scale = [1.0f64, 2.0, 3.0].map(f64::to_le_bytes).concat();
    let want = [3.0f64, 6.0].map(f64::to_le_bytes).concat();
    // Equality-bound records of the world, and an instance with a record.
    for bytes in [shapes(), used_type()] {
        let done = run(&bytes, "scale", &scale, FUEL);
        assert_eq!(done.result.unwrap(), want);
    }
    let nested = r#"(component
        (import "i" (instance (type $t (record (field "x" u8))) (export "t" (type (eq $t)))
            (export "j" (instance (type $u (enum "a")) (export "u" (type (eq $u))))))))"#;
    runtime().compile(&wat(nested)).unwrap();
}

/// A grant names one version. Wasmtime alone would accept a compatible one.
#[test]
fn exports_have_one_exact_version() {
    use shiki_component_helper::wasmtime::Engine;
    let bytes = interface_named("acme:store/kv@1.2.0");
    let raw = Component::from_binary(&Engine::default(), &bytes).unwrap();
    let args = [1.0f64, 2.0, 3.0].map(f64::to_le_bytes).concat();
    for version in ["1.0.0", "1.2.1", "1.9.0"] {
        let interface = format!("acme:store/kv@{version}");
        assert!(
            raw.get_export_index(None, interface.as_str()).is_some(),
            "Wasmtime no longer falls back from {version}"
        );
        let export = format!("{interface}#scale");
        let e = fails(&bytes, &export, &args, FUEL, "export");
        assert_eq!(e, format!("WIT component has no function '{export}'"));
    }
    for export in ["scale", "acme:store/kv#scale"] {
        fails(&bytes, export, &args, FUEL, "export");
    }
    run(&bytes, "acme:store/kv@1.2.0#scale", &args, FUEL)
        .result
        .unwrap();
}

/// The largest limits work together: `memory_limit` holds the most data that
/// `transfer_limit` allows, in both directions.
#[test]
fn the_largest_limits() {
    let grow = |pages: u32| {
        let grow = format!(
            r#"(memory 1) (func (export "f")
        (if (i32.eq (memory.grow (i32.const {pages})) (i32.const -1)) (then unreachable)))"#
        );
        core(&grow, RUN)
    };
    let default = runtime();
    let most = default.with_limits(wire::Limits::MAX);
    let run = |r: &Runtime, bytes: &[u8]| {
        let c = r.compile(bytes).unwrap();
        call(r, &c, "f", &[], FUEL).result
    };
    run(&most, &grow(4095)).unwrap();
    let e = run(&most, &grow(4096)).unwrap_err();
    assert_eq!(e.kind, "memory");
    let want = "WIT guest exceeded its memory limit of 268435456 bytes (refused growth to 268500992 bytes): ";
    assert!(e.message.starts_with(want), "{e}");
    // The other one shares the engine, but not the limits.
    assert_eq!(run(&default, &grow(512)).unwrap_err().kind, "memory");

    // Returns its argument, which is all that the 4,096 pages hold besides.
    let echo = core(
        r#"(memory (export "m") 4096)
        (func (export "r") (param i32 i32 i32 i32) (result i32) (i32.const 16))
        (func (export "f") (param i32 i32) (result i32)
        (i32.store (i32.const 0) (local.get 0)) (i32.store (i32.const 4) (local.get 1)) (i32.const 0))"#,
        r#"(func (export "f") (param "xs" (list f64)) (result (list f64))
        (canon lift (core func $i "f") (memory (core memory $i "m")) (realloc (core func $i "r"))))"#,
    );
    let c = most.compile(&echo).unwrap();
    let n = (wire::Limits::MAX.transfer - 8) / 8;
    let xs = |n: usize| {
        let items: Vec<u8> = (0..n).flat_map(|i| (i as f64).to_le_bytes()).collect();
        list(n, &items)
    };
    let out = call(&most, &c, "f", &xs(n), FUEL).result.unwrap();
    assert!(out == xs(n), "the list changed");
    let e = call(&most, &c, "f", &xs(n + 1), FUEL).result.unwrap_err();
    assert_eq!(e.message, wire::too_much_data(Side::Input, 8 << 20));
}

#[test]
fn module_size() {
    refused(&vec![0; (1 << 20) + 1], "module-size");
    refused(&vec![0; 1 << 20], "invalid");
}

const BUSY: &str = r#"(func (export "f") (loop (br 0)))"#;

fn timed(r: &Runtime, c: &Component, number: u64, timeout: Duration) -> Result<Vec<u8>, Failure> {
    let request = Call {
        number,
        export: "f",
        args: &[],
        fuel: UNLIMITED,
        timeout,
    };
    r.call(c, request).result
}

#[test]
fn timeout_and_cancellation_by_epoch() {
    let r = runtime();
    let c = r.compile(&core(BUSY, RUN)).unwrap();
    let start = Instant::now();
    let e = timed(&r, &c, 1, Duration::from_millis(100)).unwrap_err();
    assert_eq!((e.kind, &*e.message), ("timeout", wire::TIMEOUT));
    assert!(start.elapsed() < Duration::from_secs(1));
    let stop = r.canceller.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        stop.cancel(6); // Another call: ignored.
        stop.cancel(7);
    });
    let e = timed(&r, &c, 7, LONG).unwrap_err();
    assert_eq!((e.kind, &*e.message), ("cancelled", wire::CANCELLED));
    // One that arrives before its call begins is kept.
    r.canceller.cancel(9);
    let start = Instant::now();
    assert_eq!(timed(&r, &c, 9, LONG).unwrap_err().kind, "cancelled");
    assert!(start.elapsed() < Duration::from_millis(100));
    // Nothing is delivered after the deadline, however fast the guest is.
    let quick = r.compile(&core(r#"(func (export "f"))"#, RUN)).unwrap();
    let e = timed(&r, &quick, 10, Duration::ZERO).unwrap_err();
    assert_eq!(e.kind, "timeout");
    timed(&r, &quick, 11, LONG).unwrap();
}

#![cfg(not(target_family = "wasm"))]

use shiki_interpreter::{
    check,
    gc::{GcHeap, MAX_BYTES, MAX_EDGES, MAX_NODES, MAX_PAYLOAD},
};
use shiki_syntax::{Fallible, format_source, load, parse};
use std::{ffi::c_void, sync::Barrier, thread};

fn run(source: &str) -> Fallible<String> {
    let program = load(source, |_, _| Err(std::io::ErrorKind::NotFound.into()))?;
    let mut output = vec![];
    check(&program)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

#[test]
fn example_keeps_a_cycle_alive_until_detached() {
    let src = include_str!("../../../examples/gc.shiki");
    let formatted = format_source(src).unwrap();
    assert_eq!(formatted, format_source(&formatted).unwrap());
    assert_eq!(
        run(&formatted).unwrap(),
        "(\"batch\", 42)\n2\n(1, 0, 4, 2)\n"
    );
}

#[test]
fn guest_roots_follow_closures_arrays_and_early_exit() {
    let src = r#"
        async fn fail(heap: GcHeap) -> Result[Unit, String] effects { Async } {
            let node = (await Gc.alloc(heap, "dead"))?
            assert (await Gc.link(node, node))?
            return Err("stop")
        }
        async fn main() -> Result[Unit, String] effects { Async } {
            let heap = (await Gc.heap())?
            assert (await fail(heap)).is_err()
            assert (await Gc.collect(heap))? == 1
            let weak = {
                let keep = {
                    let item = (await Gc.alloc(heap, "abc"))?
                    let bag = [item]
                    fn() { bag[0] }
                }
                assert (await Gc.collect(heap))? == 0
                assert (await Gc.get(keep()))? == "abc"
                (await Gc.weak(keep()))?
            }
            assert (await Gc.upgrade(weak))?.is_some()
            assert (await Gc.collect(heap))? == 1
            assert (await Gc.upgrade(weak))?.is_none()
            assert (await Gc.stats(heap))?.0 == 0
            Ok(())
        }"#;
    assert_eq!(run(src).unwrap(), "");
}

#[test]
fn guest_operations_validate_heaps_indices_and_edges() {
    let src = r#"
        async fn main() -> Result[Unit, String] effects { Async } {
            let heap = (await Gc.heap())?
            let a = (await Gc.alloc(heap, "甲"))?
            let b = (await Gc.alloc(heap, "乙"))?
            let other = (await Gc.alloc((await Gc.heap())?, "other"))?
            assert (await Gc.link(a, other)).is_err()
            assert (await Gc.unlink(a, other)).is_err()
            assert (await Gc.link(a, b))?
            assert !(await Gc.link(a, b))?
            assert (await Gc.link(a, a))?
            assert (await Gc.id(a))? < (await Gc.id(b))?
            let first = (await Gc.child(a, 0))?.ok_or("missing child")?
            assert (await Gc.get(first))? == "甲"
            assert (await Gc.child(a, -1)).is_err()
            assert (await Gc.child(a, 2))?.is_none()
            assert (await Gc.stats(heap))? == (2, 2, 6, 0)
            assert (await Gc.unlink(a, b))?
            assert !(await Gc.unlink(a, b))?
            assert (await Gc.stats(heap))? == (2, 1, 6, 0)
            Ok(())
        }"#;
    assert_eq!(run(src).unwrap(), "");
}

#[test]
fn guest_handles_are_opaque_and_effect_checked() {
    for (src, code) in [
        ("fn bad() { let x = await Gc.heap() }", "SHK-E002"),
        ("fn bad() { let x = Gc.heap() }", "SHK-N001"),
        (
            "async fn bad() effects { Async } { let x = await Gc.get(42) }",
            "SHK-T001",
        ),
        (
            "async fn bad(x: GcWeak) effects { Async } { let y = await Gc.get(x) }",
            "SHK-T001",
        ),
        (
            "async fn bad(x: GcHeap) effects { Async } { let y = await Gc.alloc(x, 0) }",
            "SHK-T001",
        ),
        ("fn bad(x: GcRoot) -> Bool { x == x }", "SHK-T001"),
        (
            "fn bad() -> Result[GcHeap,String] { Json.decode(\"1\") }",
            "SHK-T011",
        ),
        (
            "fn bad(x: GcWeak) -> Result[String,String] { Json.encode(x) }",
            "SHK-T011",
        ),
    ] {
        let err = parse(src)
            .and_then(|p| check(&p).map(|_| ()))
            .expect_err(src);
        assert_eq!(err.code, code, "{src}: {err:?}");
    }
    assert_eq!(run("struct GcRoot { n: Int } fn main() { let x: GcRoot = GcRoot { n: 3 }; assert x.n == 3 }").unwrap(), "");
}

#[test]
fn upgrades_register_real_roots_and_ids_do_not_resurrect() {
    let heap = GcHeap::new();
    let original = heap.alloc("one").unwrap();
    let id = original.id();
    let weak = original.weak();
    let copy = original.clone();
    drop(original);
    assert_eq!(heap.stats().roots, 1);
    let promoted = weak.upgrade().unwrap();
    drop(copy);
    assert_eq!(heap.collect(), 0);
    assert_eq!(promoted.get(), "one");
    drop(promoted);
    assert_eq!(heap.collect(), 1);
    let replacement = heap.alloc("two").unwrap();
    assert!(replacement.id() > id);
    assert!(weak.upgrade().is_none());
    let witness = replacement.weak();
    drop(heap);
    assert_eq!(witness.upgrade().unwrap().get(), "two");
    drop(replacement);
    assert!(witness.upgrade().is_none());
}

#[test]
fn pinned_bytes_survive_foreign_reads_and_last_root_release() {
    unsafe extern "C" {
        fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32;
    }
    let heap = GcHeap::new();
    let text = "式\0foreign";
    let a = heap.alloc(text).unwrap();
    let b = heap.alloc("linked").unwrap();
    a.link(&b).unwrap();
    b.link(&a).unwrap();
    let child = b.weak();
    let first = a.pin();
    let second = a.pin();
    let address = first.as_ptr();
    assert_eq!(second.as_ptr(), address);
    drop((a, b));
    let stats = heap.stats();
    assert_eq!(
        (stats.roots, stats.pins, stats.pinned_bytes),
        (0, 2, text.len())
    );
    first.unpin();
    for _ in 0..4096 {
        drop(heap.alloc("temporary").unwrap());
    }
    assert!(heap.stats().collections > 0);
    heap.collect();
    assert_eq!(heap.stats().nodes, 2);
    assert_eq!(heap.stats().pins, 1);
    assert_eq!(child.upgrade().unwrap().get(), "linked");
    assert_eq!(second.as_ptr(), address);
    assert_eq!(second.len(), text.len());
    // SAFETY: the second guard roots the allocation throughout the call.
    // Both buffers contain at least text.len() initialized bytes.
    assert_eq!(
        unsafe { memcmp(address.cast(), text.as_ptr().cast(), text.len()) },
        0
    );
    second.unpin();
    assert_eq!(heap.collect(), 2);
    assert_eq!(heap.stats().bytes, 0);
    assert!(child.upgrade().is_none());
}

#[test]
fn deep_ring_and_node_limit_are_stack_safe() {
    let heap = GcHeap::new();
    let nodes: Vec<_> = (0..MAX_NODES).map(|_| heap.alloc("").unwrap()).collect();
    assert_eq!(heap.alloc("").err(), Some("GC node limit exceeded"));
    for (i, node) in nodes.iter().enumerate() {
        node.link(&nodes[(i + 1) % nodes.len()]).unwrap();
    }
    let anchor = nodes[0].clone();
    let witness = nodes[nodes.len() - 1].weak();
    drop(nodes);
    assert_eq!(heap.collect(), 0);
    assert_eq!(heap.stats().edges, MAX_NODES);
    assert!(witness.upgrade().is_some());
    drop(anchor);
    assert_eq!(heap.collect(), MAX_NODES);
    assert_eq!(heap.stats().edges, 0);
    assert!(witness.upgrade().is_none());
}

#[test]
fn edge_budget_is_recovered_by_automatic_sweep() {
    let heap = GcHeap::new();
    let nodes: Vec<_> = (0..513).map(|_| heap.alloc("v").unwrap()).collect();
    for source in &nodes[..512] {
        for target in &nodes[..512] {
            assert!(source.link(target).unwrap());
        }
    }
    assert_eq!(heap.stats().edges, MAX_EDGES);
    let survivor = nodes.last().unwrap().clone();
    assert_eq!(survivor.link(&survivor), Err("GC edge limit exceeded"));
    assert!(!nodes[0].link(&nodes[0]).unwrap());
    drop(nodes);
    assert!(survivor.link(&survivor).unwrap());
    assert_eq!(heap.stats().edges, 1);
    assert_eq!(heap.stats().nodes, 1);
}

#[test]
fn payload_limits_count_bytes_and_allow_retry_after_release() {
    let heap = GcHeap::new();
    let text = "é".repeat(MAX_PAYLOAD / 2);
    assert_eq!(
        heap.alloc(&format!("{text}x")).err(),
        Some("GC payload exceeds 64 KiB")
    );
    let mut roots: Vec<_> = (0..MAX_BYTES / MAX_PAYLOAD)
        .map(|_| heap.alloc(&text).unwrap())
        .collect();
    assert_eq!(heap.stats().bytes, MAX_BYTES);
    assert_eq!(heap.alloc("x").err(), Some("GC payload budget exceeded"));
    let dead = roots.pop().unwrap().weak();
    let replacement = heap.alloc(&text).unwrap();
    assert_eq!(heap.stats().bytes, MAX_BYTES);
    assert!(dead.upgrade().is_none());
    drop((roots, replacement));
    heap.collect();
    assert_eq!(heap.stats().bytes, 0);
}

#[test]
fn synchronized_mutation_and_collection_do_not_lose_new_edges() {
    let heap = GcHeap::new();
    let hub = heap.alloc("hub").unwrap();
    let ready = Barrier::new(4);
    thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                ready.wait();
                for _ in 0..128 {
                    let child = heap.alloc("item").unwrap();
                    let weak = child.weak();
                    assert!(hub.link(&child).unwrap());
                    drop(child);
                    heap.collect();
                    let promoted = weak.upgrade().unwrap();
                    assert_eq!(promoted.get(), "item");
                    assert!(hub.unlink(&promoted).unwrap());
                }
            });
        }
    });
    heap.collect();
    assert_eq!(heap.stats().nodes, 1);
    assert_eq!(heap.stats().edges, 0);
}

#[test]
fn guest_auto_collects_at_allocation_and_releases_cancelled_scopes() {
    let source = r#"
        async fn hold(heap: GcHeap) -> Result[Unit, String] effects { Async } {
            let item = (await Gc.alloc(heap, "waiting"))?
            (await Gc.link(item, item))?
            while true {}
            Ok(())
        }
        async fn main() -> Result[Unit, String] effects { Async } {
            let heap = (await Gc.heap())?
            let mut n = 0
            while n < 1500 {
                let current = (await Gc.alloc(heap, "x"))?
                (await Gc.link(current, current))?
                n += 1
            }
            assert (await Gc.stats(heap))? == (476, 476, 476, 1)
            assert (await Gc.collect(heap))? == 476
            assert (await Task.timeout(20, hold(heap))).is_err()
            let _ = (await Gc.collect(heap))?
            assert (await Gc.stats(heap))?.0 == 0
            Ok(())
        }"#;
    assert_eq!(run(source).unwrap(), "");
}

#[test]
fn guest_payload_limit_returns_an_error_without_inserting_a_node() {
    let source = format!(
        r#"
        async fn main() -> Result[Unit, String] effects {{ Async }} {{
            let heap = (await Gc.heap())?
            assert (await Gc.alloc(heap, "{}")).is_err()
            assert (await Gc.stats(heap))? == (0, 0, 0, 0)
            Ok(())
        }}"#,
        "é".repeat(MAX_PAYLOAD / 2 + 1)
    );
    assert_eq!(run(&source).unwrap(), "");
}

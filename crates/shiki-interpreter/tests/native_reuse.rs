//! In-place reuse of dead unique ADTs (#617). Every program runs with and
//! without the pass and must match the evaluator in result and diagnostic.
#![cfg(not(target_family = "wasm"))]

use shiki_interpreter::{
    check, ir,
    native_abi::{self as abi},
    native_codegen::{self, jit::Counts},
};
use shiki_syntax::parse;
use std::process::Command;

fn core(src: &str) -> ir::Program<ir::core::Function> {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap()
}

/// The plan of the unoptimized Core, checked by the static verifier.
fn plan(src: &str) -> abi::Plan {
    let core = core(src);
    let verified = ir::verify(&core).unwrap();
    let mut plan = abi::lower(&verified).unwrap();
    abi::plan_reuse(&verified, &mut plan);
    abi::verify_repr_plan(&verified, &plan, true).unwrap();
    plan
}

/// (acquires, consumers) in the plan.
fn sites(plan: &abi::Plan) -> (usize, usize) {
    let blocks = || plan.functions.iter().flat_map(|f| &f.blocks);
    let steps = || blocks().flat_map(|b| &b.steps);
    (
        steps().filter(|s| s.acquire.is_some()).count()
            + blocks()
                .flat_map(|b| &b.exits)
                .map(|e| e.acquire.len())
                .sum::<usize>(),
        steps().filter(|s| s.consume.is_some()).count(),
    )
}

/// `SHIKI_OPT_DISABLE` is process-wide, so each variant runs in a child.
/// Returns the counters without and with reuse.
fn run(test: &str, src: &str, error: Option<&str>) -> [Counts; 2] {
    measure(test, src, error, false, "")
}

// Keep the record materialized when testing its reuse token specifically:
// without `composite-calls`, it also crosses private boundaries in its box.
fn boxed(test: &str, src: &str, error: Option<&str>) -> [Counts; 2] {
    measure(test, src, error, false, ",escape-analysis,composite-calls")
}

fn measure(
    test: &str,
    src: &str,
    error: Option<&str>,
    compare_slots: bool,
    extra: &str,
) -> [Counts; 2] {
    const KEY: &str = "SHIKI_REUSE_CHILD";
    // The source travels in the variable: one test can run several programs.
    if let Ok(src) = std::env::var(KEY) {
        child(&src);
        std::process::exit(0);
    }
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let expected = checked.run(&mut vec![]).err();
    assert_eq!(expected.as_ref().map(|d| d.code), error, "{expected:?}");
    let expected = expected.map(|d| format!("{} {:?} {}", d.code, d.span, d.message));
    let row = |disable: &str| {
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(KEY, src)
            .env("SHIKI_OPT_DISABLE", format!("{disable}{extra}"))
            .env("SHIKI_NATIVE_COUNTS", "full")
            .output()
            .unwrap();
        assert!(out.status.success(), "{disable}: {out:?}");
        let text = String::from_utf8(out.stderr).unwrap();
        let actual = text.lines().find_map(|l| l.strip_prefix("trap "));
        assert_eq!(actual, expected.as_deref(), "{disable}");
        let line = text
            .lines()
            .find_map(|l| l.strip_prefix("native_counts "))
            .unwrap();
        let get = |key: &str| {
            line.split(' ')
                .find_map(|w| w.strip_prefix(key)?.strip_prefix('='))
                .unwrap()
                .parse()
                .unwrap()
        };
        let c = Counts {
            alloc_count: get("alloc_count"),
            free_count: get("free_count"),
            retain_count: get("retain_count"),
            release_count: get("release_count"),
            calloc_bytes: get("calloc_bytes"),
            cow_count: get("cow_count"),
            reuse_candidate_count: get("reuse_candidate_count"),
            reuse_hit_count: get("reuse_hit_count"),
            reuse_shared_count: get("reuse_shared_count"),
            reuse_incompatible_count: get("reuse_incompatible_count"),
            reuse_abandoned_count: get("reuse_abandoned_count"),
            ..Counts::default()
        };
        assert_eq!(c.alloc_count, c.free_count, "{disable}: {c:?}");
        assert_eq!(c.alloc_count + c.retain_count, c.release_count, "{c:?}");
        // Every candidate reaches exactly one final state.
        assert_eq!(
            c.reuse_candidate_count,
            c.reuse_hit_count
                + c.reuse_shared_count
                + c.reuse_incompatible_count
                + c.reuse_abandoned_count,
            "{c:?}"
        );
        c
    };
    let [off, alias, on] = ["reuse", "perceus-reuse", "none"].map(row);
    assert_eq!(off.reuse_candidate_count, 0);
    assert_eq!(
        (off.alloc_count, off.retain_count),
        (alias.alloc_count, alias.retain_count)
    );
    // An acquire after the last field read also releases the owner earlier,
    // so an array update below it can find its buffer unique. Then even
    // fewer objects are built, never more.
    let built = on.alloc_count + on.reuse_hit_count;
    if on.cow_count == off.cow_count {
        assert_eq!(built, off.alloc_count, "{on:?} {off:?}");
    } else {
        assert!(on.cow_count < off.cow_count, "{on:?} {off:?}");
        assert!(built < off.alloc_count, "{on:?} {off:?}");
    }
    // #770 can borrow an entire recursive input when reuse is off.
    // Keep the independent reference-count comparison of #617 on Slots,
    // after testing both default combinations (including aliasing) above.
    if compare_slots {
        assert_eq!(off.retain_count, 0);
        return [row("reuse,heap-calls"), row("heap-calls")];
    }
    [off, on]
}

fn child(src: &str) {
    use shiki_interpreter::native_codegen::jit;
    let mut core = core(src);
    let config = ir::opt::OptConfig::from_env().unwrap();
    let (verified, _) = ir::opt::verify_aot_counted(&mut core, &config).unwrap();
    let jit = jit::compile_verified(&verified).unwrap();
    if let Err(d) = jit.call(jit.function("main").unwrap(), None) {
        eprintln!("trap {} {:?} {}", d.code, d.span, d.message);
    }
}

const TREE: &str = r#"
enum Tree { Leaf, Node(Tree, Int, Tree) }
fn build(lo: Int, hi: Int) -> Tree {
    if lo >= hi { Leaf } else {
        let mid = (lo + hi) / 2
        Node(build(lo, mid), mid, build(mid + 1, hi))
    }
}
fn bump(t: Tree, by: Int) -> Tree {
    match t { Leaf => Leaf, Node(l, k, r) => Node(bump(l, by), k + by, bump(r, by)) }
}
fn sum(t: Tree) -> Int {
    match t { Leaf => 0, Node(l, k, r) => sum(l) + k + sum(r) }
}
"#;

#[test]
fn a_unique_tree_is_rebuilt_in_place() {
    let src = format!(
        "{TREE}\nfn main() {{ let t = bump(bump(build(0, 100), 1), 2)\n assert sum(t) == 5250 }}"
    );
    let [off, on] = measure("a_unique_tree_is_rebuilt_in_place", &src, None, true, "");
    // Rebuild 100 nodes twice. The 101 leaves have static storage.
    assert_eq!(off.alloc_count, 3 * 100);
    assert_eq!((on.alloc_count, on.reuse_hit_count), (100, 200));
    assert_eq!(on.reuse_incompatible_count, 202);
    assert_eq!(on.reuse_candidate_count, 402);
    // The children move out instead of being retained and released.
    assert!(on.retain_count < off.retain_count, "{on:?} {off:?}");
}

#[test]
fn a_shared_tree_is_never_changed() {
    let src = format!(
        "{TREE}\nfn main() {{ let t = build(0, 100)\n let u = bump(t, 1)\n assert sum(u) == 5050\n assert sum(t) == 4950\n assert t == build(0, 100) }}"
    );
    let [off, on] = measure("a_shared_tree_is_never_changed", &src, None, true, "");
    assert_eq!((on.alloc_count, on.reuse_hit_count), (off.alloc_count, 0));
    assert_eq!(on.reuse_shared_count, 100);
    assert_eq!(on.reuse_incompatible_count, 101);
    assert_eq!(on.retain_count, off.retain_count);
}

/// Only the path below the shared child may copy.
#[test]
fn sharing_is_decided_per_node() {
    let src = format!(
        r#"{TREE}
fn right(t: Tree) -> Tree {{ match t {{ Leaf => Leaf, Node(_, _, r) => r }} }}
fn main() {{
    let t = build(0, 7)
    let kept = right(t)
    let u = bump(Node(Leaf, 9, kept), 1)
    assert sum(kept) == 15 && sum(u) == 28
}}"#
    );
    let [_, on] = run("sharing_is_decided_per_node", &src, None);
    assert_eq!(
        (on.reuse_hit_count, on.reuse_shared_count),
        (1, 3),
        "{on:?}"
    );
}

const BALANCE: &str = r#"
enum Color { Red, Black }
enum Rb { E, T(Color, Rb, Int, Rb) }
fn balance(c: Color, l: Rb, k: Int, r: Rb) -> Rb {
    match (c, l, k, r) {
        (Black, T(Red, T(Red, a, x, b), y, c), z, d) => T(Red, T(Black, a, x, b), y, T(Black, c, z, d)),
        (Black, T(Red, a, x, T(Red, b, y, c)), z, d) => T(Red, T(Black, a, x, b), y, T(Black, c, z, d)),
        (Black, a, x, T(Red, T(Red, b, y, c), z, d)) => T(Red, T(Black, a, x, b), y, T(Black, c, z, d)),
        (Black, a, x, T(Red, b, y, T(Red, c, z, d))) => T(Red, T(Black, a, x, b), y, T(Black, c, z, d)),
        (c, a, x, b) => T(c, a, x, b),
    }
}
fn ins(t: Rb, k: Int) -> Rb {
    match t {
        E => T(Red, E, k, E),
        T(c, l, x, r) => if k < x { balance(c, ins(l, k), x, r) } else if k > x { balance(c, l, x, ins(r, k)) } else { T(c, l, x, r) },
    }
}
fn insert(t: Rb, k: Int) -> Rb {
    match ins(t, k) { E => E, T(_, l, x, r) => T(Black, l, x, r) }
}
fn check(t: Rb, lo: Int, hi: Int) -> Int {
    match t { E => 0, T(_, l, x, r) => {
        assert lo < x && x < hi
        check(l, lo, x) + 1 + check(r, x, hi)
    } }
}
"#;

#[test]
fn red_black_insertion_halves_allocations() {
    let src = format!(
        r#"{BALANCE}
fn main() {{
    let mut t = E
    let mut k = 1
    for i in 0..<300 {{ k = k * 131 % 1009
        t = insert(t, k) }}
    assert check(t, 0, 1009) == 300
}}"#
    );
    let [off, on] = run("red_black_insertion_halves_allocations", &src, None);
    // `balance` builds each node in its scrutinee tuple or in a matched
    // child. `ins` hands the children to that call and has no constructor on
    // the way, so those candidates are freed.
    assert_eq!(on.reuse_shared_count, 0);
    assert_eq!(on.reuse_incompatible_count, 300); // one immortal E per insertion
    assert!(on.reuse_hit_count > on.reuse_abandoned_count, "{on:?}");
    assert!(
        on.alloc_count * 100 < off.alloc_count * 55,
        "{on:?} {off:?}"
    );
}

/// One arm rebuilds the node, one has no constructor of that size, and one
/// drops it. Each unused candidate is freed on its own edge.
#[test]
fn different_shapes_abandon_the_candidate() {
    let src = r#"
enum E { Zero, One(String), Two(String, String), Three(String, String, String) }
fn step(e: E, k: Int) -> E {
    match e {
        Two(a, b) => {
            if k == 0 { Two(b, a) } else if k == 1 { Three(a, b, a) } else if k == 2 { One(b) } else { Zero }
        }
        x => x,
    }
}
fn fresh(k: Int) -> E { Two("left " + k.to_string(), "right " + k.to_string()) }
fn main() {
    assert step(fresh(0), 0) == Two("right 0", "left 0")
    assert step(fresh(1), 1) == Three("left 1", "right 1", "left 1")
    assert step(fresh(2), 2) == One("right 2")
    assert step(fresh(3), 3) == Zero
    let kept = fresh(4)
    assert step(kept, 0) == Two("right 4", "left 4")
    assert kept == Two("left 4", "right 4")
}"#;
    let [_, on] = run("different_shapes_abandon_the_candidate", src, None);
    assert_eq!(
        (on.reuse_hit_count, on.reuse_shared_count),
        (1, 1),
        "{on:?}"
    );
    assert_eq!(on.reuse_abandoned_count, 3);
}

/// The same child twice in the new node, and twice in the old one.
#[test]
fn duplicate_children_keep_one_reference_each() {
    let src = format!(
        r#"{TREE}
fn left(t: Tree) -> Tree {{ match t {{ Leaf => Leaf, Node(l, k, _) => Node(l, k, l) }} }}
fn main() {{
    let once = left(build(0, 7))
    assert sum(once) == 9 && once == left(once)
    let twice = left(left(build(0, 7)))
    assert twice == once
    let bumped = bump(twice, 1)
    assert sum(bumped) == 16 && sum(once) == 9
}}"#
    );
    let [_, on] = run("duplicate_children_keep_one_reference_each", &src, None);
    // `twice` is only partly unique: its two children are one object.
    assert!(
        on.reuse_hit_count > 0 && on.reuse_shared_count > 0,
        "{on:?}"
    );
}

#[test]
fn records_and_tuples_reuse_after_the_last_field() {
    let src = r#"
struct State { names: Array[String], count: Int, tail: Option[String] }
fn push(s: State, name: String) -> State {
    let names = s.names
    let count = s.count
    State { names: names.push(name), count: count + 1, tail: Some(name) }
}
fn swap(p: (String, String)) -> (String, String) { let (a, b) = p
    (b, a) }
fn main() {
    let mut s = State { names: [], count: 0, tail: None }
    for i in 0..<20 { s = push(s, i.to_string()) }
    assert s.count == 20 && s.names.len() == 20 && s.tail == Some("19")
    assert swap(swap(("a", "b"))) == ("a", "b")
}"#;
    let [off, on] = boxed("records_and_tuples_reuse_after_the_last_field", src, None);
    assert_eq!((on.reuse_hit_count, on.reuse_candidate_count), (22, 22));
    // The array moves out of the state with or without reuse (#659), and the
    // last field read releases the old record (#580).
    assert_eq!((off.cow_count, on.cow_count), (0, 0), "{on:?} {off:?}");
    assert_eq!(off.alloc_count - on.alloc_count, 22);
}

/// A trap between destructuring and construction, with and without cleanup
/// in between. The old node is gone, its children are released once.
#[test]
fn traps_before_construction_release_the_token() {
    for (body, code) in [
        ("Node(l, k / (k - k), r)", "SHK-R002"),
        ("{ let a = [k]\n Node(l, a[k + 1], r) }", "SHK-R007"),
        ("{ assert k < 0\n Node(l, k, r) }", "SHK-R003"),
        (
            "{ defer { assert sum(l) >= 0 }\n Node(l, k / (k - k), r) }",
            "SHK-R002",
        ),
        (
            "{ defer { assert sum(l) >= 0 }\n let s = fail(k)\n Node(l, s, r) }",
            "SHK-R002",
        ),
    ] {
        let src = format!(
            "{TREE}\nfn fail(k: Int) -> Int {{ k / 0 }}\nfn f(t: Tree) -> Tree {{ match t {{ Leaf => Leaf, Node(l, k, r) => {body} }} }}\nfn main() {{ let t = f(build(0, 7))\n assert sum(t) == 0 }}"
        );
        assert!(sites(&plan(&src)).1 > 0, "{body}");
        let [_, on] = run(
            "traps_before_construction_release_the_token",
            &src,
            Some(code),
        );
        assert_eq!(
            (on.reuse_hit_count, on.reuse_abandoned_count),
            (0, 1),
            "{body}: {on:?}"
        );
    }
}

#[test]
fn a_handler_runs_after_the_token_is_released() {
    let src = format!(
        r#"{TREE}
fn part(t: Tree, k: Int) -> Result[Tree, String] {{
    match t {{
        Leaf => Ok(Leaf),
        Node(l, x, r) => {{
            defer {{ assert sum(r) >= 0 }}
            errdefer {{ assert sum(l) >= 0 }}
            if k == x {{ return Err("found " + k.to_string()) }}
            let l = part(l, k)?
            Ok(Node(l, x + 1, r))
        }}
    }}
}}
fn main() {{
    assert part(build(0, 7), 1) == Err("found 1")
    match part(build(0, 7), 9) {{ Ok(t) => {{ assert sum(t) == 24 }}, Err(_) => {{ assert false }} }}
}}"#
    );
    let [_, on] = run("a_handler_runs_after_the_token_is_released", &src, None);
    assert!(
        on.reuse_hit_count > 0 && on.reuse_abandoned_count > 0,
        "{on:?}"
    );
}

/// The depth check runs with the storage still in the token.
#[test]
fn value_depth_overflow_keeps_the_token_until_unwind() {
    let src = r#"
enum List { Nil, Cons(Int, List) }
struct Wrap { list: List, tag: Int }
enum Deep { D(Wrap, Int) }
fn chain(n: Int) -> List { let mut l = Nil
    for i in 0..<n { l = Cons(i, l) }
    l }
fn grow(l: List) -> List { match l { Nil => Nil, Cons(x, t) => Cons(x, Cons(x, t)) } }
fn main() {
    let mut l = chain(99990)
    for i in 0..<20 { l = grow(l) }
}"#;
    let [_, on] = run(
        "value_depth_overflow_keeps_the_token_until_unwind",
        src,
        Some("SHK-R005"),
    );
    assert!(
        on.reuse_hit_count > 0 && on.reuse_shared_count == 0,
        "{on:?}"
    );
}

#[test]
fn the_failing_constructor_itself_does_not_consume() {
    // The first constructor is the only one, so the token is still held when
    // its own depth check fails.
    let src = r#"
enum List { Nil, Cons(Int, List) }
struct Pair { list: List, n: Int }
fn chain(n: Int) -> List { let mut l = Nil
    for i in 0..<n { l = Cons(i, l) }
    l }
fn wrap(p: Pair, l: List) -> Pair { let n = p.n
    Pair { list: l, n: n + 1 } }
fn main() {
    let l = chain(99999)
    let p = wrap(Pair { list: Nil, n: 0 }, l)
}"#;
    let [_, on] = boxed(
        "the_failing_constructor_itself_does_not_consume",
        src,
        Some("SHK-R005"),
    );
    assert_eq!(
        (on.reuse_hit_count, on.reuse_abandoned_count),
        (0, 1),
        "{on:?}"
    );
}

#[test]
fn list_loops_reuse_in_a_tail_jump() {
    let src = r#"
enum List { Nil, Cons(Int, List) }
fn reverse(l: List, acc: List) -> List { match l { Nil => acc, Cons(x, t) => reverse(t, Cons(x, acc)) } }
fn sum(l: List, acc: Int) -> Int { match l { Nil => acc, Cons(x, t) => sum(t, acc + x) } }
fn main() {
    let mut l = Nil
    for i in 0..<1000 { l = Cons(i, l) }
    let r = reverse(reverse(l, Nil), Nil)
    assert sum(r, 0) == 499500
}"#;
    let [_, on] = run("list_loops_reuse_in_a_tail_jump", src, None);
    assert_eq!(on.reuse_hit_count, 2000, "{on:?}");
}

/// Closures and suspensions never take part. The Stage 2 test covers cells
/// and maps, which this lowering does not support.
#[test]
fn excluded_shapes_have_no_candidates() {
    for src in [
        "struct F { f: fn(Int) -> Int, n: Int }\nfn g(x: F) -> F { let f = x.f\n F { f: f, n: 1 } }\nfn main() { let y = g(F { f: fn(a: Int) { a }, n: 0 })\n assert y.n == 1 }",
        "effect Ask(x: Int) -> Int\nenum P { P(Int, Int) }\nfn f(p: P) -> P effects { Ask } { match p { P(a, b) => { let c = Ask(a)\n P(b, c) } } }\nfn main() { let r = Ask.handle(fn() effects { Ask } { f(P(1, 2)) }, fn(x: Int) { x + 1 })\n assert r == P(2, 2) }",
    ] {
        let plan = plan(src);
        let private = core(src)
            .functions
            .iter()
            .zip(&plan.functions)
            .filter(|(f, _)| {
                let name = &f.signature.item.name;
                name.starts_with("<prelude>") || !name.contains("::")
            })
            .flat_map(|(_, f)| &f.blocks)
            .map(|b| b.steps.iter().filter(|s| s.consume.is_some()).count())
            .sum::<usize>();
        assert_eq!(private, 0, "{src}");
    }
}

/// Exhaustive replay: every branch, failure and uniqueness outcome frees or
/// reuses each storage once. Then each forged state must be rejected.
#[test]
fn replay_and_reject_forged_tokens() {
    let src = r#"
enum E { Two(String, String), One(String) }
fn f(e: E, a: Int, b: Int) -> E {
    match e {
        Two(x, y) => {
            let q = a / b
            if q > 0 { Two(y, x) } else if q < 0 { One(x) } else { Two(x, x) }
        }
        One(x) => { defer { let n = x.len() }
            let q = a / b
            One(x) }
    }
}
fn main() {}"#;
    let core = core(src);
    let verified = ir::verify(&core).unwrap();
    let fresh = || {
        let mut plan = abi::lower(&verified).unwrap();
        abi::plan_reuse(&verified, &mut plan);
        plan
    };
    let plan = fresh();
    abi::verify_repr_plan(&verified, &plan, true).unwrap();
    let f = core
        .functions
        .iter()
        .position(|f| f.signature.item.name.ends_with('f'))
        .unwrap();
    let traces = abi::verify_paths(&plan, ir::FnId(f), 4096).unwrap();
    assert!(traces.iter().any(|t| t.reused == 1 && !t.trapped));
    assert!(traces.iter().any(|t| t.abandoned == 1 && t.trapped));
    assert!(traces.iter().any(|t| t.abandoned == 1 && !t.trapped));
    assert!(traces.iter().any(|t| t.reused + t.abandoned == 0));

    let reject = |change: &dyn Fn(&mut Vec<abi::Block>) -> bool, message: &str| {
        let mut plan = fresh();
        assert!(change(&mut plan.functions[f].blocks), "{message}");
        assert_eq!(
            abi::verify_repr_plan(&verified, &plan, true),
            Err(message),
            "{message}"
        );
    };
    let consumer = |blocks: &mut Vec<abi::Block>, change: &dyn Fn(&mut abi::Step)| {
        let step = blocks
            .iter_mut()
            .flat_map(|b| &mut b.steps)
            .find(|s| s.consume.is_some());
        step.map(change).is_some()
    };
    // Forgotten consume: the token reaches the return.
    reject(
        &|b| consumer(b, &|s| s.consume = None),
        "leaked reuse token",
    );
    // Forgotten and repeated abandon.
    let abandon = |blocks: &mut Vec<abi::Block>, change: &dyn Fn(&mut Vec<ir::ValueId>)| {
        let edge = blocks
            .iter_mut()
            .flat_map(|b| &mut b.exits)
            .find(|e| !e.abandon.is_empty());
        edge.map(|e| change(&mut e.abandon)).is_some()
    };
    reject(&|b| abandon(b, &|a| a.clear()), "leaked reuse token");
    reject(
        &|b| abandon(b, &|a| a.push(a[0])),
        "duplicate reuse abandon",
    );
    // A second consume, and a release that the unwind edge would miss.
    reject(
        &|blocks| {
            let v = blocks.iter().find_map(|b| Some(b.tokens.first()?.slot));
            let step = blocks
                .iter_mut()
                .filter(|b| b.tokens.is_empty())
                .flat_map(|b| &mut b.steps)
                .find(|s| s.kind == abi::Kind::Allocate && s.consume.is_none());
            step.map(|s| s.consume = v).is_some()
        },
        "missing reuse token",
    );
    reject(
        &|blocks| {
            let block = blocks.iter_mut().find(|b| !b.abandon.is_empty());
            block.map(|b| b.abandon.clear()).is_some()
        },
        "reuse token on unwind",
    );
    // An acquire which the block below does not expect.
    reject(
        &|blocks| {
            let edge = blocks
                .iter_mut()
                .flat_map(|b| &mut b.exits)
                .find(|e| !e.acquire.is_empty());
            edge.map(|e| e.acquire.clear()).is_some()
        },
        "leaked reuse token",
    );
    // Storage of another size, consistently claimed on the whole path.
    reject(
        &|blocks| {
            for t in blocks.iter_mut().flat_map(|b| {
                b.tokens
                    .iter_mut()
                    .chain(b.exits.iter_mut().flat_map(|e| &mut e.acquire))
            }) {
                t.fields = 3 - t.fields;
            }
            true
        },
        "incompatible reuse",
    );
}

/// Plans that only a broken planner could produce. Each one is consistent
/// except for the forged part, so nothing else can reject it first.
fn forge(src: &str, change: impl Fn(&mut Vec<abi::Block>), message: &str) {
    let core = core(src);
    let verified = ir::verify(&core).unwrap();
    let mut plan = abi::lower(&verified).unwrap();
    abi::plan_reuse(&verified, &mut plan);
    abi::verify_repr_plan(&verified, &plan, true).unwrap();
    let f = core
        .functions
        .iter()
        .position(|f| f.signature.item.name.ends_with("forged"))
        .unwrap();
    change(&mut plan.functions[f].blocks);
    assert_eq!(
        abi::verify_repr_plan(&verified, &plan, true),
        Err(message),
        "{src}"
    );
}

/// The switch edge into the block of variant `case`: (block, exit, target).
fn case_edge(blocks: &[abi::Block], case: usize) -> (usize, usize, usize) {
    let b = blocks.iter().position(|b| b.selector.is_some()).unwrap();
    let abi::Destination::Block(target) = blocks[b].exits[case].target else {
        panic!("switch target")
    };
    (b, case, target.0)
}

/// Claim the selector on the edge of `case` as a token of `fields` fields,
/// and carry it to the constructor of that arm.
fn claim_case(blocks: &mut [abi::Block], case: usize, fields: usize) {
    let (b, k, mut target) = case_edge(blocks, case);
    let slot = blocks[b].selector.unwrap();
    let token = abi::Token { slot, fields };
    blocks[b].exits[k].acquire.push(token);
    loop {
        let arm = &mut blocks[target];
        arm.tokens.push(token);
        arm.abandon.push(slot);
        let mut steps = arm.steps.iter_mut();
        if let Some(s) = steps.find(|s| s.kind == abi::Kind::Allocate) {
            s.consume = Some(slot);
            break;
        }
        let abi::Destination::Block(next) = arm.exits[0].target else {
            panic!("no constructor")
        };
        target = next.0;
    }
}

/// `One` has room for one field. Claiming two, which is the size of the
/// other variant, would let `Two(x, x)` write past the end of it.
#[test]
fn a_token_has_the_size_of_the_selected_variant() {
    let src = "enum E { One(String), Two(String, String) }
fn forged(e: E) -> E { match e { One(x) => Two(x, x), Two(x, y) => One(y) } }
fn main() {}";
    // Each arm builds the size of the other variant: no reuse is planned.
    assert_eq!(sites(&plan(src)), (0, 0));
    for (case, fields) in [(0, 2), (1, 1)] {
        forge(
            src,
            |blocks| claim_case(blocks, case, fields),
            "incompatible reuse",
        );
    }
}

/// Emission pairs exits by index. An extra exit in front pairs the edge of
/// `One` with the case of `Two`, whose size would then be accepted.
#[test]
fn an_extra_trap_exit_cannot_shift_the_cases() {
    forge(
        "enum E { One(String), Two(String, String) }
fn forged(e: E) -> E { match e { One(x) => Two(x, x), Two(x, y) => One(y) } }
fn main() {}",
        |blocks| {
            claim_case(blocks, 0, 2);
            // An edge without operands, made into a trap which frees `e`.
            let mut other = plan("fn f(b: Bool) -> Int { if b { 1 } else { 2 } }\nfn main() {}");
            let branch = |b: &&mut abi::Block| b.exits.len() == 2;
            let mut trap = (other.functions[0].blocks.iter_mut())
                .find(branch)
                .unwrap()
                .exits
                .remove(0);
            let (b, ..) = case_edge(blocks, 0);
            trap.target = abi::Destination::Trap;
            trap.cleanup = vec![abi::Action::Release(blocks[b].selector.unwrap())];
            blocks[b].exits.insert(0, trap);
        },
        "reuse control flow",
    );
}

/// The switch still reads its owner when the plan does not say so.
#[test]
fn a_switch_cannot_hide_its_selector() {
    let src = "enum E { One(String), Two(String, String) }
fn forged(e: E) -> E { match e { One(x) => One(x), Two(x, y) => Two(y, x) } }
fn main() {}";
    assert_eq!(sites(&plan(src)), (2, 2));
    forge(
        src,
        |blocks| {
            let (b, ..) = case_edge(blocks, 0);
            blocks[b].selector = None;
        },
        "reuse control flow",
    );
}

/// The payload of `x` would be read from storage which the same edge frees.
#[test]
fn one_edge_cannot_acquire_and_abandon_a_token() {
    forge(
        "enum E { One(String), Two(String, String) }
fn forged(e: E) -> String { match e { One(x) => x, Two(x, _) => x } }
fn main() {}",
        |blocks| {
            let (b, k, _) = case_edge(blocks, 0);
            let slot = blocks[b].selector.unwrap();
            let edge = &mut blocks[b].exits[k];
            edge.acquire.push(abi::Token { slot, fields: 1 });
            edge.abandon.push(slot);
        },
        "reuse token acquired and abandoned",
    );
}

/// `[a, a]` has the length of `{a, b}` and only valid members, but leaks `b`.
#[test]
fn the_unwind_list_is_an_exact_set() {
    let src = "enum T { L, N(T, T) }
fn forged(t: T) -> T { match t { N(N(a, b), c) => N(a, N(b, c)), x => x } }
fn main() {}";
    for third in [false, true] {
        forge(
            src,
            |blocks| {
                let b = blocks.iter_mut().find(|b| b.abandon.len() == 2).unwrap();
                if third {
                    b.abandon.push(b.abandon[0]);
                } else {
                    b.abandon[1] = b.abandon[0];
                }
            },
            "reuse token on unwind",
        );
    }
}

/// The AOT bridge follows the switches of the producer. Without RC elision no
/// owner is known to be dead, so `rc-elision` also stops reuse. The compiler
/// itself has a fixed policy.
#[test]
fn the_bridge_disables_reuse_with_rc_elision() {
    const KEY: &str = "SHIKI_REUSE_BRIDGE";
    if let Ok(path) = std::env::var(KEY) {
        let mut core = core(
            "enum L { E, C(Int, L) }
fn step(l: L) -> L { match l { C(x, t) => C(x + 1, step(t)), E => E } }
fn main() {
  let n = match step(step(C(1, C(2, E)))) { C(x, _) => x, E => 0 }
  assert n == 3
}",
        );
        // One Core for every variant: only emission may differ.
        let config = ir::opt::OptConfig::all();
        let (verified, _) = ir::opt::verify_aot_counted(&mut core, &config).unwrap();
        for bootstrap in [false, true] {
            let mut clif = String::new();
            let data = |_: &[_], _: &[_]| Ok(vec![0; 16]);
            native_codegen::bridge_object(&verified, data, Some(&mut clif), bootstrap, false)
                .unwrap();
            std::fs::write(format!("{path}-{bootstrap}"), clif).unwrap();
        }
        return;
    }
    let dir = std::env::temp_dir().join(format!("shiki-reuse-bridge-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let [none, reuse, rc, both] =
        ["none", "reuse", "rc-elision", "rc-elision,reuse"].map(|disable| {
            let path = dir.join(disable);
            let out = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "the_bridge_disables_reuse_with_rc_elision"])
                .env(KEY, &path)
                .env("SHIKI_OPT_DISABLE", disable)
                .output()
                .unwrap();
            assert!(out.status.success(), "{disable}: {out:?}");
            ["false", "true"]
                .map(|b| std::fs::read_to_string(format!("{}-{b}", path.display())).unwrap())
        });
    std::fs::remove_dir_all(&dir).unwrap();
    assert_ne!(none[0], reuse[0]);
    assert_ne!(reuse[0], rc[0]);
    assert!(rc[0] == both[0], "reuse ran without RC elision");
    assert!([&reuse, &rc, &both].iter().all(|v| v[1] == none[1]));
}

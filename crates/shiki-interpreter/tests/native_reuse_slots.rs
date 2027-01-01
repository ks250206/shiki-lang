//! Issues #580, #609, #610, #611 and #617 together. A reuse token occupies
//! the physical Slot of a dead owner between its last read and the next
//! constructor. Meanwhile other values share Slots (`slot-compression`),
//! options cross calls without a frame (`composite-calls`), `slot-sync`
//! relies on earlier stores, `value-ops` writes Slots from CLIF, and owners
//! may die before their block ends. No value may take the Slot of a token,
//! and no fast path may skip an acquire, a consume or an abandon. Every
//! program runs in the evaluator and natively under each combination of the
//! switches, for optimized and for unoptimized Core.
#![cfg(not(target_family = "wasm"))]

use shiki_interpreter::{
    Checked, check, ir,
    ir::opt::{OptConfig, verify_aot},
    native_codegen::{
        NativeOptConfig, NativeOptPass, SlotStats,
        jit::{self, Counts},
    },
};
use shiki_syntax::{Diagnostic, parse};

const ALL: NativeOptConfig = NativeOptConfig::all();
const OFF: NativeOptConfig = ALL
    .disable(NativeOptPass::ValueOps)
    .disable(NativeOptPass::SlotSync);
const PASSES: [NativeOptConfig; 6] = [
    ALL,
    // Array loops are versioned (#612) while `slot-sync` carries stores.
    ALL.disable(NativeOptPass::Simd),
    ALL.disable(NativeOptPass::ValueOps),
    ALL.disable(NativeOptPass::SlotSync),
    OFF,
    OFF.disable(NativeOptPass::Simd),
];
const SWITCHES: [&str; 3] = ["slot-compression", "composite-calls", "reuse"];

struct Run {
    output: String,
    error: Option<String>,
    counts: Counts,
    frames: Vec<SlotStats>,
}

fn key(d: &Diagnostic) -> String {
    format!("{} {:?} {} {:?}", d.code, d.span, d.message, d.backtrace)
}

fn native(checked: &Checked<'_>, raw: bool, disable: &str, passes: NativeOptConfig) -> Run {
    let mut core = ir::lower_checked_to_core_with(checked, ir::Extensions::NATIVE).unwrap();
    let opt = OptConfig::from_disable_list(disable).unwrap();
    let verified = if raw {
        ir::verify(&core).unwrap()
    } else {
        verify_aot(&mut core, &opt).unwrap()
    };
    let jit = jit::compile_verified_with_opt(&verified, passes, &opt).unwrap();
    let (mut counts, mut output) = (Counts::default(), vec![]);
    let main = jit.function("main").unwrap();
    let error = jit
        .call_with_output(main, None, &mut counts, Some(&mut output))
        .err();
    Run {
        output: String::from_utf8(output).unwrap(),
        error: error.as_ref().map(key),
        counts,
        frames: jit.slot_frames().to_vec(),
    }
}

/// (candidates, hits, shared, incompatible, abandoned)
fn tokens(c: &Counts) -> [usize; 5] {
    [
        c.reuse_candidate_count,
        c.reuse_hit_count,
        c.reuse_shared_count,
        c.reuse_incompatible_count,
        c.reuse_abandoned_count,
    ]
}

/// Returns the run of unoptimized Core with everything enabled: there, no
/// Core pass has removed the operations under test.
fn agree(src: &str) -> Run {
    agree_in(src, &PASSES)[0].take().unwrap()
}

/// The same without `composite-calls`. With it, records which cross calls and
/// loops have no storage to reuse at all (#1254).
fn agree_boxed(src: &str) -> Run {
    agree_in(src, &PASSES)[1].take().unwrap()
}

fn agree_in(src: &str, passes: &[NativeOptConfig]) -> [Option<Run>; 2] {
    let ast = parse(src).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
    let checked = check(&ast).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
    let mut output = vec![];
    let error = checked.run(&mut output).err().as_ref().map(key);
    let output = String::from_utf8(output).unwrap();
    let mut all = [None, None];
    for raw in [false, true] {
        // What only the switches of the Slot layout may not change.
        let mut fates = None;
        let mut built = [None; 4];
        for set in 0..1 << SWITCHES.len() {
            let off = |i: usize| set & (1 << i) != 0;
            let names: Vec<_> = (0..3).filter(|&i| off(i)).map(|i| SWITCHES[i]).collect();
            let disable = if set == 0 {
                "none".into()
            } else {
                names.join(",")
            };
            let mut refs = None;
            for &passes in passes {
                let run = native(&checked, raw, &disable, passes);
                let at = format!("raw={raw} disable={disable} {passes:?}\n{src}");
                assert_eq!(run.output, output, "{at}");
                assert_eq!(run.error, error, "{at}");
                let c = &run.counts;
                assert_eq!(c.alloc_count, c.free_count, "{at}");
                assert_eq!(c.alloc_count + c.retain_count, c.release_count, "{at}");
                // Each token reaches exactly one final state.
                let [candidates, fate @ ..] = tokens(c);
                assert_eq!(candidates, fate.iter().sum::<usize>(), "{at}");
                // The passes of #611 change no reference operation.
                let now = (c.alloc_count, c.retain_count, c.cow_count, tokens(c));
                assert_eq!(*refs.get_or_insert(now), now, "{at}");
                // Sharing Slots changes none either (#609). Frameless calls
                // may save the retain of an inspected option (#610).
                let id = (set >> 1) as usize;
                assert_eq!(*built[id].get_or_insert(now), now, "{at}");
                if off(2) {
                    assert_eq!(candidates, 0, "{at}");
                } else {
                    let now = (tokens(c), c.alloc_count, c.cow_count);
                    let first = *fates.get_or_insert(now);
                    // A record without a box has nothing to reuse, and may not
                    // allocate or copy in its stead.
                    let boxless = off(1) && first.0[0] < candidates;
                    let boxless = boxless && first.1 <= now.1 && first.2 <= now.2;
                    assert!(first.0 == now.0 || boxless, "{first:?} {now:?} {at}");
                }
                // The verifier of the layout never has to fall back.
                let expected = off(0).then_some("disabled");
                assert!(run.frames.iter().all(|f| f.identity == expected), "{at}");
                if raw && !off(0) && !off(2) {
                    all[usize::from(off(1))].get_or_insert(run);
                }
            }
        }
    }
    all
}

const TYPES: &str = r#"
enum Tree { Leaf, One(Int), Node(Tree, Int, Tree) }
struct Pack { names: Array[String], count: Int, tail: Option[String], last: Int }
struct Span { file: Int, at: Int, name: String }
struct Mark { file: Int, at: Int, name: String, on: Bool, far: Bool }
fn half(n: Int) -> Option[Int] { if n % 2 == 0 { Some(n / 2) } else { None } }
fn pick(o: Option[Int], d: Int) -> Int { match o { Some(v) => v, None => d } }
fn build(lo: Int, hi: Int) -> Tree {
  if lo >= hi { Leaf } else { let mid = (lo + hi) / 2
    Node(build(lo, mid), mid, build(mid + 1, hi)) }
}
fn sum(t: Tree) -> Int { match t { Leaf => 0, One(n) => n, Node(l, k, r) => sum(l) + k + sum(r) } }
"#;

fn slots_are_shared(run: &Run, name: &str) {
    let f = run.frames.iter().find(|f| f.function == name).unwrap();
    assert!(f.physical < f.logical, "{f:?}");
}

/// The token waits in its Slot while calls, frameless options and records of
/// another size (which cannot take it) use every other Slot of the frame.
#[test]
fn a_token_keeps_its_slot_across_calls() {
    let run = agree(&format!(
        "{TYPES}fn bump(t: Tree, by: Int, s: String) -> Tree {{
  match t {{
    Leaf => Leaf,
    One(n) => One(n + by),
    Node(l, k, r) => {{
      let a = Mark {{ file: k, at: by, name: s, on: true, far: false }}
      let o = half(k + by)
      let n = pick(o, a.file) + a.at
      let left = bump(l, by, s)
      let b = Mark {{ file: n, at: k, name: s + \"x\", on: true, far: false }}
      let right = bump(r, pick(half(b.file), by), b.name)
      let c = Mark {{ file: b.at, at: n, name: b.name, on: true, far: false }}
      Node(left, c.file + c.at % 7, right)
    }}
  }}
}}
fn main() effects {{ Console }} {{
  let mut t = build(0, 15)
  for i in 0..<3 {{ t = bump(t, i, \"s\"); println(sum(t)) }}
  let kept = t
  t = bump(t, 1, \"k\")
  println(sum(kept)); println(sum(t))
}}\n"
    ));
    let [_, hits, shared, _, _] = tokens(&run.counts);
    // Every node, 45 of them unique. The marks reuse each other as well.
    assert!(hits >= 45 && shared >= 15, "{:?}", run.counts);
    slots_are_shared(&run, "bump");
}

/// The last field is a scalar, which `value-ops` would read from CLIF. The
/// acquire still has to take the record and release its array, so the push
/// below never copies (#580).
#[test]
fn a_scalar_last_field_acquires_the_record() {
    let run = agree_boxed(&format!(
        "{TYPES}fn push(p: Pack, k: Int) -> Pack {{
  let names = p.names
  let tail = p.tail
  let count = p.count
  let last = p.last
  let a = Mark {{ file: count, at: last, name: \"a\", on: true, far: false }}
  let grown = names.push(k.to_string())
  let b = Mark {{ file: a.at + k, at: a.file, name: \"b\", on: true, far: false }}
  let text = match tail {{ Some(t) => t + b.name, None => a.name }}
  Pack {{ names: grown, count: b.at + 1, tail: Some(text), last: b.file }}
}}
fn main() effects {{ Console }} {{
  let mut p = Pack {{ names: [\"z\"], count: 1, tail: None, last: 0 }}
  for i in 0..<9 {{ p = push(p, i) }}
  println(p)
  let q = push(p, 100)
  println(p.count + q.count * 100)
  println(q)
}}\n"
    ));
    assert_eq!(tokens(&run.counts), [10, 9, 1, 0, 0]);
    // The initial append copies the static "a". The last push shares p
    // and copies both the array and the text.
    assert_eq!(run.counts.cow_count, 3);
    slots_are_shared(&run, "push");
}

/// Edges acquire, pass and abandon tokens. The jump with one owner has no
/// staging without a token, and needs it with one.
#[test]
fn edges_acquire_and_abandon_tokens() {
    let run = agree(&format!(
        "{TYPES}fn prune(t: Tree, limit: Int) -> Tree {{
  match t {{
    Leaf => Leaf,
    One(n) => if n > limit {{ Leaf }} else {{ One(n + 1) }},
    Node(l, k, r) => {{
      if k == limit {{ return r }}
      let first = Mark {{ file: k, at: limit, name: \"p\", on: true, far: false }}
      if k > limit {{ return One(first.file) }}
      let x = if first.at % 2 == 0 {{ prune(l, limit) }} else {{ l }}
      let n = pick(half(first.file), first.at)
      if n > 50 {{ x }} else {{ Node(x, n, prune(r, limit)) }}
    }}
  }}
}}
fn spine(n: Int, start: Tree) -> Tree {{
  let mut t = start
  let mut i = 0
  while i < n {{
    t = match t {{
      Leaf => One(i),
      One(k) => Node(Leaf, k + i, Leaf),
      Node(l, k, r) => if (k + i) % 3 == 0 {{ l }} else {{ Node(r, k + 1, l) }},
    }}
    i += 1
  }}
  t
}}
fn main() effects {{ Console }} {{
  for limit in 0..<12 {{ println(sum(prune(build(0, 11), limit))) }}
  let shared = build(0, 11)
  println(sum(prune(shared, 6)) * 1000 + sum(shared))
  for n in 0..<9 {{ println(sum(spine(n, build(0, n)))) }}
}}\n"
    ));
    let [_, hits, shared, _, abandoned] = tokens(&run.counts);
    assert!(hits > 0 && shared > 0 && abandoned > 0, "{:?}", run.counts);
    slots_are_shared(&run, "prune");
}

/// A trap here, in a callee and in a callee which also holds a token. The
/// handlers read the children after the unwind edge released the storage.
#[test]
fn unwinding_releases_every_held_token() {
    for (k, fails) in [(0, true), (5, true), (9, true), (77, false)] {
        let run = agree(&format!(
            "{TYPES}fn check(k: Int, bad: Int) -> Int {{ 100 / (k - bad) }}
fn walk(t: Tree, bad: Int, s: String) -> Tree effects {{ Console }} {{
  match t {{
    Leaf => Leaf,
    One(n) => One(n),
    Node(l, k, r) => {{
      let a = Mark {{ file: k, at: bad, name: s, on: true, far: false }}
      defer {{ println(a.file * 100 + sum(l) + sum(r)) }}
      let o = half(k)
      let left = walk(l, bad, s)
      let n = check(k, bad)
      let b = Mark {{ file: n, at: pick(o, k), name: s, on: true, far: false }}
      Node(left, b.file + b.at, walk(r, bad, s))
    }}
  }}
}}
fn main() effects {{ Console }} {{ println(sum(walk(build(0, 10), {k}, \"w\"))) }}\n"
        ));
        let [_, _, _, _, abandoned] = tokens(&run.counts);
        assert_eq!(run.error.is_some(), fails);
        assert_eq!(abandoned > 0, fails, "{:?}", run.counts);
    }
}

/// A versioned loop (#612) is emitted twice, so a store made in one copy does
/// not count after it. No token enters a loop: one is acquired behind the
/// loop, and one lives within an iteration.
#[test]
fn tokens_around_a_versioned_loop() {
    let run = agree_boxed(&format!(
        "{TYPES}struct Work {{ xs: Array[Int], sum: Int, name: String }}
fn advance(w: Work, by: Int) -> Work {{
  let xs = w.xs
  let a = Mark {{ file: by, at: xs.len(), name: \"a\", on: true, far: false }}
  let mut total = a.file
  for i in 0..<xs.len() {{ total += xs[i] * by }}
  let name = w.name
  let old = w.sum
  let b = Mark {{ file: total, at: old, name, on: true, far: false }}
  let n = pick(half(b.file), b.at)
  Work {{ xs: xs.push(n), sum: b.file + b.at + a.at, name: b.name }}
}}
fn fold(start: Work, xs: Array[Int]) -> Work {{
  let mut w = start
  for i in 0..<xs.len() {{
    let ys = w.xs
    let name = w.name
    let sum = w.sum
    let a = Mark {{ file: sum, at: xs[i], name, on: true, far: false }}
    w = Work {{ xs: ys, sum: a.file * 3 + a.at, name: a.name }}
  }}
  w
}}
fn main() effects {{ Console }} {{
  let mut w = Work {{ xs: [1, 2, 3, 4, 5, 6, 7], sum: 0, name: \"w\" }}
  for i in 0..<5 {{ w = advance(w, i) }}
  println(w)
  let v = advance(w, 2)
  println(v.sum - w.sum)
  println(fold(v, [3, 1, 4, 1, 5]))
}}\n"
    ));
    let [_, hits, shared, _, _] = tokens(&run.counts);
    assert!(hits >= 10 && shared == 1, "{:?}", run.counts);
    slots_are_shared(&run, "advance");
}

/// Random bodies between the match on a tree or the last field of a record
/// and the constructors which may take their storage.
struct Gen {
    seed: u64,
    src: String,
    fresh: usize,
    depth: usize,
    ints: Vec<String>,
    trees: Vec<String>,
}

impl Gen {
    fn below(&mut self, n: usize) -> usize {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed >> 8) as usize % n
    }
    fn one(&mut self, trees: bool) -> String {
        let len = [self.ints.len(), self.trees.len()][usize::from(trees)];
        let n = self.below(len);
        let names = if trees { &self.trees } else { &self.ints };
        names[n].clone()
    }
    fn int(&mut self) -> String {
        let a = self.one(false);
        match self.below(5) {
            0 => format!("({a} + {})", self.one(false)),
            1 => format!("pick(half({a}), {})", self.one(false)),
            2 => format!("pick(o, {a})"),
            3 => "n".into(),
            _ => a,
        }
    }
    fn tree(&mut self) -> String {
        let (a, k) = (self.one(true), self.int());
        match self.below(7) {
            0 => format!("One({k} % 100)"),
            1 | 2 => a,
            3 => format!("again({a}, d - 1)"),
            _ => format!("Node({a}, {k} % 100, {})", self.one(true)),
        }
    }
    fn body(&mut self, result: bool) {
        let scope = (self.ints.len(), self.trees.len());
        self.depth += 1;
        for _ in 0..self.below(3) {
            self.statement();
        }
        self.depth -= 1;
        if result {
            let t = self.tree();
            self.src += &format!("{t}\n");
        }
        self.ints.truncate(scope.0);
        self.trees.truncate(scope.1);
    }
    /// `match` on a tree. Its value is a tree when `result` is set.
    fn split(&mut self, result: bool) {
        let (t, k) = (self.one(true), self.fresh);
        self.fresh += 1;
        // Mostly dead in the arms, or it would never become a token.
        let (scope, ints) = (self.trees.clone(), self.ints.len());
        if self.below(5) > 0 && scope.iter().any(|x| *x != t) {
            self.trees.retain(|x| *x != t);
        }
        self.src += &format!("match {t} {{\nLeaf => {{\n");
        self.body(result);
        self.src += &format!("}},\nOne(x{k}) => {{\n");
        self.ints.push(format!("x{k}"));
        self.body(result);
        self.src += &format!("}},\nNode(l{k}, x{k}, r{k}) => {{\n");
        self.trees.extend([format!("l{k}"), format!("r{k}")]);
        if result {
            // The token waits here for the node below, which some paths miss.
            for _ in 0..1 + self.below(2) {
                self.statement();
                if self.below(3) > 0 {
                    let (v, w) = (self.int(), self.int());
                    let r = [format!("One({w} % 100)"), self.one(true)][self.below(2)].clone();
                    let m = self.below(3);
                    self.src += &format!("if ({v} + sum(r{k})) % 3 == {m} {{ return {r} }}\n");
                }
            }
            let (a, n, b) = (self.one(true), self.int(), self.one(true));
            self.src += &format!("Node({a}, {n} % 100, {b})\n");
        } else {
            self.body(false);
        }
        self.ints.truncate(ints);
        self.src += "},\n}\n";
        self.trees = scope;
    }
    fn statement(&mut self) {
        let k = self.fresh;
        self.fresh += 1;
        let (v, w, t) = (self.int(), self.int(), self.tree());
        let line = match self.below(if self.depth < 3 { 17 } else { 11 }) {
            0 | 1 => {
                self.ints.push(format!("k{k}"));
                format!("let k{k} = {v} % 997")
            }
            2 => format!("n = {v} % 1000"),
            3 => {
                self.ints.push(format!("s{k}.at"));
                format!("let s{k} = Span {{ file: {v}, at: {w}, name: s }}")
            }
            4 => {
                self.trees.push(format!("t{k}"));
                format!("let t{k} = {t}")
            }
            5 => format!("t = {t}"),
            6 => format!("o = half({v})"),
            7 => format!("println({v} + sum({t}))"),
            8 => {
                self.ints.push(format!("c{k}"));
                format!(
                    "let names{k} = p.names\nlet c{k} = p.count\np = Pack {{ names: names{k}.push(s), count: c{k} + 1, tail: Some(s), last: {v} }}"
                )
            }
            9 => format!("if {v} % 3 == {} {{ return {t} }}", self.below(3)),
            10 => format!("n = 1000 / ({v} % 29 + {})", self.below(2)),
            11 | 12 => {
                self.src += &format!("let m{k} = ");
                self.split(true);
                self.src += &format!("t = m{k}\n");
                return;
            }
            13 => {
                self.split(false);
                return;
            }
            14 | 15 => {
                let times = 1 + self.below(3);
                self.src += &format!("for i{k} in 0..<{times} {{\n");
                self.body(false);
                self.src += "}\n";
                return;
            }
            _ => format!("defer {{ println({v} + sum({t})) }}"),
        };
        self.src += &line;
        self.src.push('\n');
    }
}

fn random_program(seed: u64) -> String {
    let mut g = Gen {
        seed: seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1,
        src: format!(
            "{TYPES}fn again(t: Tree, d: Int) -> Tree effects {{ Console }} {{ if d < 0 {{ t }} else {{ work(t, d) }} }}
fn work(t0: Tree, d: Int) -> Tree effects {{ Console }} {{
let mut t = t0
let u = build(d, 4)
let mut n = d * 17 + 3
let mut o = half(n)
let s = \"s\"
let mut p = Pack {{ names: [], count: d, tail: None, last: n }}\n"
        ),
        fresh: 1,
        depth: 0,
        ints: vec!["d".into()],
        trees: vec!["t".into(), "u".into()],
    };
    for _ in 0..4 {
        g.statement();
    }
    g.src += "println(p)\nprintln(n)\n";
    g.trees.retain(|t| t != "u");
    g.split(true);
    g.src += "}
fn main() effects { Console } {
  for d in 0..<2 { for n in 0..<8 { println(sum(work(build(n / 3, n), d))) } }
  let kept = build(0, 6)
  println(sum(work(kept, 1)) * 1000 + sum(kept))
}\n";
    g.src
}

/// Shards keep one test short. Debug builds of the evaluator need more than
/// the default stack for the nesting here.
fn random_shard(shard: u64) {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || random_programs(shard))
        .unwrap()
        .join()
        .unwrap();
}

fn random_programs(shard: u64) {
    let mut total = [0; 5];
    let mut traps = 0;
    for seed in (1..=24).filter(|s| s % 4 == shard) {
        let [run, _] = agree_in(&random_program(seed), &[ALL, OFF]);
        let run = run.unwrap();
        traps += usize::from(run.error.is_some());
        for (sum, n) in total.iter_mut().zip(tokens(&run.counts)) {
            *sum += n;
        }
    }
    println!("{traps} of 6 programs trap, tokens {total:?}");
    // The tests above fix the shared and abandoned tokens.
    assert!(total[1] > 0, "{total:?}");
}

#[test]
fn random_programs_0() {
    random_shard(0);
}

#[test]
fn random_programs_1() {
    random_shard(1);
}

#[test]
fn random_programs_2() {
    random_shard(2);
}

#[test]
fn random_programs_3() {
    random_shard(3);
}

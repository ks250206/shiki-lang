//! Issue #894: interval facts and dominated index facts on verified Core.
//! A check disappears only when its whole mathematical range is safe. Every
//! counterexample keeps the evaluator's code, span and message.
#![cfg(not(target_family = "wasm"))]

use shiki_interpreter::{
    check,
    ir::{
        self, BlockId, Effects, IrTy, Literal, ModuleId, Named, Param, Program, Signature, ValueId,
        core::{self, Edge, Exit, Op},
        opt::{
            OptConfig,
            range::{RangeFacts, analyze},
        },
    },
    native_abi::NativeOptConfig,
    native_codegen::jit::{self, Jit},
};
use shiki_syntax::{Diagnostic, Span, parse};

fn jit_of(src: &str, disable: &str) -> Jit {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let mut core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let cfg = OptConfig::from_disable_list(disable).unwrap();
    let verified = ir::opt::verify_native(&mut core, &cfg).unwrap();
    jit::compile_verified_with_opt(&verified, NativeOptConfig::default(), &cfg)
        .unwrap_or_else(|e| panic!("{e:?}"))
}

/// Overflow checks left in the CLIF.
fn overflow(clif: &str) -> usize {
    ["sadd_overflow", "ssub_overflow", "smul_overflow"]
        .iter()
        .map(|op| clif.matches(op).count())
        .sum()
}

struct Run {
    error: Option<Diagnostic>,
    /// Overflow checks with and without the proofs.
    checks: (usize, usize),
    /// Omitted (bounds, overflow) checks.
    elided: (usize, usize),
}

/// Run `main` on the evaluator, and on the JIT with and without the proofs.
fn parity(src: &str) -> Run {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let error = checked.run(&mut vec![]).err();
    let [on, off] = ["none", "bce"].map(|disable| {
        let jit = jit_of(src, disable);
        let native = jit.call(jit.function("main").unwrap(), None).err();
        assert_eq!(
            native.as_ref().map(|d| (d.code, d.span, &d.message)),
            error.as_ref().map(|d| (d.code, d.span, &d.message)),
            "{disable}: {src}"
        );
        jit
    });
    assert_eq!(off.elided_checks(), (0, 0));
    Run {
        error,
        checks: (overflow(on.clif()), overflow(off.clif())),
        elided: on.elided_checks(),
    }
}

/// `main` must trap in the text `at` of `src`.
fn traps(src: &str, code: &str, at: &str) -> Run {
    let run = parity(src);
    let d = run.error.as_ref().unwrap_or_else(|| panic!("{src}"));
    assert_eq!(
        (d.code, &src[d.span.start..d.span.end]),
        (code, at),
        "{src}"
    );
    run
}

fn passes(src: &str) -> Run {
    let run = parity(src);
    assert!(run.error.is_none(), "{:?}\n{src}", run.error);
    run
}

#[test]
fn masked_words_add_without_an_overflow_branch() {
    // Negative inputs and inputs with high bits: the mask bounds them all.
    let run = passes(
        "fn sum(a: Int, b: Int) -> Int { ((a & 4294967295) + (b & 4294967295)) & 4294967295 }
fn main() {
  assert sum(-1, -1) == 4294967294
  assert sum(Int.MIN, Int.MAX) == 4294967295
  assert sum(4294967296, 7) == 7
}
",
    );
    assert_eq!(run.checks, (0, 1));
    // A round function carries masked words around a loop. Only the
    // unmasked input of the first iteration can overflow.
    let rounds = "fn mix(n: Int, seed: Int) -> Int {
  let mut x = INPUT
  let mut y = 2036477234
  for _ in 0..<n {
    x = (x + y) & 4294967295
    y = (y ^ x) | 1
    x = (x + y) & 4294967295
  }
  (x + y) & 4294967295
}
fn main() { assert mix(9, SEED) != 0 }
";
    let masked = rounds.replace("INPUT", "seed & 4294967295");
    assert_eq!(passes(&masked.replace("SEED", "-5")).checks.0, 0);
    let open = rounds.replace("INPUT", "seed");
    assert!(passes(&open.replace("SEED", "5")).checks.0 > 0);
    let run = traps(&open.replace("SEED", "Int.MAX"), "SHK-R001", "(x + y)");
    assert!(run.checks.0 > 0);
}

#[test]
fn a_mask_after_the_operation_proves_nothing() {
    for (op, a, b) in [
        ("+", "Int.MAX", "1"),
        ("+", "Int.MIN", "-1"),
        ("-", "Int.MIN", "1"),
        ("*", "Int.MAX", "2"),
    ] {
        let src = format!(
            "fn low(a: Int, b: Int) -> Int {{ (a {op} b) & 4294967295 }}\nfn main() {{ let x = low({a}, {b}) }}\n"
        );
        let run = traps(&src, "SHK-R001", &format!("(a {op} b)"));
        assert_eq!(run.checks, (1, 1), "{src}");
    }
}

#[test]
fn the_whole_result_interval_decides() {
    const HALF: i64 = 1 << 62;
    const WORD: i64 = 0xffff_ffff;
    // (left mask, operation, right mask, proven). A mask M bounds its result
    // to [0, M], and -1 selects M itself.
    for (l, op, r, proven) in [
        (HALF - 1, "+", HALF - 1, true),
        // 2^62 + 2^62 - 1 is Int.MAX.
        (HALF, "+", HALF - 1, true),
        (HALF, "+", HALF, false),
        (i64::MAX, "+", 0, true),
        (i64::MAX, "+", 1, false),
        (i64::MAX, "-", i64::MAX, true),
        (WORD, "*", 1 << 31, true),
        (WORD, "*", WORD, false),
    ] {
        let src = format!(
            "fn f(a: Int, b: Int) -> Int {{ (a & {l}) {op} (b & {r}) }}\nfn main() {{ let x = f(-1, -1) }}\n"
        );
        let run = parity(&src);
        // Constant folding removes the addition of zero by itself.
        assert_eq!(
            run.checks,
            (usize::from(!proven), usize::from(r != 0)),
            "{src}"
        );
        match run.error {
            None => assert!(proven, "{src}"),
            Some(d) => {
                assert!(!proven, "{src}");
                let at = format!("(a & {l}) {op} (b & {r})");
                assert_eq!((d.code, &src[d.span.start..d.span.end]), ("SHK-R001", &*at));
            }
        }
    }
    // The lower end: -1 - Int.MAX is Int.MIN, one less traps.
    for (n, proven) in [(-1, true), (-2, false)] {
        let src = format!(
            "fn f(a: Int) -> Int {{ {n} - (a & {}) }}\nfn main() {{ let x = f(-1) }}\n",
            i64::MAX
        );
        let run = parity(&src);
        assert_eq!(run.checks.0, usize::from(!proven), "{src}");
        assert_eq!(run.error.map(|d| d.code), (!proven).then_some("SHK-R001"));
    }
}

#[test]
fn growing_loops_and_joins_keep_their_checks() {
    // Every step fits the interval of its first iterations.
    let double = "fn main() {
  let mut x = 1
  for _ in 0..<70 { x = x + x }
}
";
    traps(double, "SHK-R001", "x + x");
    let down = "fn main() {
  let mut x = -1
  for _ in 0..<70 { x = x * 2 }
}
";
    traps(down, "SHK-R001", "x * 2");
    // One arm of a join is unbounded.
    let join = "fn f(a: Int, wide: Bool) -> Int {
  let mut x = a & 255
  if wide { x = a }
  x + 1
}
fn main() { assert f(-1, false) == 256; let y = f(Int.MAX, true) }
";
    traps(join, "SHK-R001", "x + 1");
    assert_eq!(passes(&join.replace("x = a }", "x = a & 7 }")).checks.0, 0);
}

#[test]
fn cleanup_sees_no_fact_of_the_interrupted_block() {
    // The trap in a[i] enters the handler, where i + 1 overflows as well.
    // The first trap stays in flight.
    let src = "fn read(a: Array[Int], i: Int) -> Int effects { Console } {
  defer { println((i + 1) & 255) }
  a[i] + (i + 1)
}
fn main() effects { Console } { let x = read([1, 2], INDEX) }
";
    let run = traps(&src.replace("INDEX", "Int.MAX"), "SHK-R007", "i");
    assert!(run.checks.0 > 0);
    traps(&src.replace("INDEX", "-1"), "SHK-R007", "i");
    passes(&src.replace("INDEX", "1"));
}

#[test]
fn an_access_proves_later_steps_and_reads() {
    let step = "fn f(a: Array[Int], i: Int) -> Int {
  let x = a[i]
  let up = i + 1
  let down = i - 1
  let y = a[i]
  (x ^ y) | (up ^ down)
}
fn main() { assert f([4, 5, 6], INDEX) >= 0 }
";
    let run = passes(&step.replace("INDEX", "1"));
    assert_eq!(run.checks, (0, 2));
    // The second read is the first one (ADR 0477), so no check of it is left.
    assert_eq!(run.elided, (0, 2));
    for i in ["3", "-1", "Int.MAX", "Int.MIN"] {
        traps(&step.replace("INDEX", i), "SHK-R007", "i");
    }
    // A step before the access has no proof.
    let early = "fn f(a: Array[Int], i: Int) -> Int { let n = i + 1; a[i] + (n & 1) }
fn main() { let x = f([1], INDEX) }
";
    traps(&early.replace("INDEX", "Int.MAX"), "SHK-R001", "i + 1");
    traps(&early.replace("INDEX", "1"), "SHK-R007", "i");
}

#[test]
fn replaced_and_grown_arrays_are_checked_again() {
    // An exchange keeps the length.
    let swap = "fn swap(mut a: Array[Int], i: Int, j: Int) -> Array[Int] {
  let t = a[i]
  a[i] = a[j]
  a[j] = t
  a
}
fn main() { let r = swap([1, 2, 3], 0, INDEX); assert r[0] == 3 }
";
    let run = passes(&swap.replace("INDEX", "2"));
    assert!(run.elided.0 >= 2, "{:?}", run.elided);
    traps(&swap.replace("INDEX", "3"), "SHK-R007", "j");
    let replace = "fn f(mut a: Array[Int], i: Int) -> Int {
  let x = a[i]
  a = [7]
  a[i]
}
fn main() { let x = f([1, 2], 1) }
";
    let run = traps(replace, "SHK-R007", "i");
    assert_eq!(run.elided.0, 0);
    // A shorter array arrives around the loop.
    let around = "fn main() {
  let mut a = [1, 2, 3]
  let mut s = 0
  for _ in 0..<2 {
    s = s ^ a[2]
    a = [9]
  }
}
";
    traps(around, "SHK-R007", "2");
}

// ---------------------------------------------------------------------------
// Exact facts on small Core functions `f(a, b: Array[Int], i, j: Int)`.

fn span() -> Span {
    Span {
        file: 0,
        start: 0,
        end: 1,
    }
}

fn array() -> IrTy {
    IrTy::Array(Box::new(IrTy::Int))
}

/// The entry block, its parameters and an emitter of `Int` results.
struct Build {
    f: core::Function,
}

impl Build {
    fn new() -> (Self, BlockId, [ValueId; 4]) {
        let s = span();
        let named = |name: &str| Named {
            name: name.into(),
            span: s,
        };
        let types = [array(), array(), IrTy::Int, IrTy::Int];
        let params = types.iter().zip(["a", "b", "i", "j"]);
        let mut f = core::Function::new(Signature {
            module: ModuleId(0),
            item: named("f"),
            params: params
                .map(|(ty, name)| Param {
                    item: named(name),
                    ty: ty.clone(),
                    local: false,
                })
                .collect(),
            result: IrTy::Int,
            effects: Effects::default(),
        });
        let entry = f.block(s, types.map(|t| (s, t)));
        let ids = [0, 1, 2, 3].map(|n| f.param(entry, n));
        (Self { f }, entry, ids)
    }

    fn block(&mut self, params: &[IrTy]) -> BlockId {
        self.f
            .block(span(), params.iter().map(|t| (span(), t.clone())))
    }

    fn int(&mut self, b: BlockId, op: Op) -> ValueId {
        self.f.emit(b, span(), IrTy::Int, op)
    }

    fn array(&mut self, b: BlockId, op: Op) -> ValueId {
        self.f.emit(b, span(), array(), op)
    }

    /// `v + 1` and `v - 1`.
    fn steps(&mut self, b: BlockId, v: ValueId) -> [ValueId; 2] {
        let one = self.int(b, Op::Literal(Literal::Int(1)));
        [
            self.int(b, Op::CheckedAdd(v, one)),
            self.int(b, Op::CheckedSub(v, one)),
        ]
    }

    fn jump(&mut self, b: BlockId, target: BlockId, args: &[ValueId]) {
        let args = args.to_vec();
        self.f.finish(b, span(), Exit::Jump(Edge { target, args }));
    }

    /// Branch on `x < y` without arguments.
    fn branch(&mut self, b: BlockId, x: ValueId, y: ValueId, yes: BlockId, no: BlockId) {
        let op = Op::Compare(core::Compare::Lt, x, y);
        let condition = self.f.emit(b, span(), IrTy::Bool, op);
        let edge = |target| Edge {
            target,
            args: vec![],
        };
        self.f.finish(
            b,
            span(),
            Exit::Branch {
                condition,
                then_: edge(yes),
                else_: edge(no),
            },
        );
    }

    fn facts(self) -> RangeFacts {
        let p = Program {
            source_file_count: 1,
            modules: vec![Named {
                name: "@".into(),
                span: span(),
            }],
            traits: vec![],
            operations: vec![],
            adts: vec![],
            functions: vec![self.f],
            groups: vec![],
        };
        ir::verify(&p).expect("fixture verifies");
        analyze(&p.functions[0])
    }
}

fn facts(in_bounds: &[ValueId], no_overflow: &[ValueId]) -> RangeFacts {
    RangeFacts {
        in_bounds: in_bounds.iter().copied().collect(),
        no_overflow: no_overflow.iter().copied().collect(),
    }
}

#[test]
fn index_facts_start_after_the_instruction() {
    let (mut c, b, [a, other, i, j]) = Build::new();
    c.steps(b, i);
    c.int(b, Op::Index(a, i));
    let proven = c.steps(b, i);
    // Another index and another array stay checked.
    c.steps(b, j);
    c.int(b, Op::Index(other, i));
    c.int(b, Op::Index(a, j));
    let again = c.int(b, Op::Index(a, i));
    c.f.finish(b, span(), Exit::Return(again));
    assert_eq!(c.facts(), facts(&[again], &proven));
}

#[test]
fn an_unwind_edge_leaves_before_the_fact() {
    let (mut c, entry, [a, other, i, _]) = Build::new();
    let body = c.block(&[]);
    let next = c.block(&[]);
    let handler = c.block(&[]);
    c.jump(entry, body, &[]);
    c.f.set_unwind(body, Some(handler));
    // The second access can trap after the first one succeeded.
    c.int(body, Op::Index(a, i));
    c.int(body, Op::Index(other, i));
    let inside = c.steps(body, i);
    c.jump(body, next, &[]);
    let after = c.steps(next, i);
    let again = c.int(next, Op::Index(a, i));
    c.f.finish(next, span(), Exit::Return(again));
    c.steps(handler, i);
    c.int(handler, Op::Index(a, i));
    c.f.finish(handler, span(), Exit::Resume);
    assert_eq!(
        c.facts(),
        facts(&[again], &[inside, after].concat()),
        "nothing holds in the handler"
    );
}

#[test]
fn one_arm_does_not_cover_the_join() {
    let (mut c, entry, [a, _, i, j]) = Build::new();
    let yes = c.block(&[]);
    let no = c.block(&[]);
    let join = c.block(&[]);
    c.branch(entry, i, j, yes, no);
    c.int(yes, Op::Index(a, i));
    let arm = c.steps(yes, i);
    c.jump(yes, join, &[]);
    c.steps(no, i);
    c.jump(no, join, &[]);
    c.steps(join, i);
    let last = c.int(join, Op::Index(a, i));
    c.f.finish(join, span(), Exit::Return(last));
    assert_eq!(c.facts(), facts(&[], &arm));
}

#[test]
fn only_updates_carry_the_length() {
    let (mut c, b, [a, _, i, _]) = Build::new();
    let x = c.int(b, Op::Index(a, i));
    let updated = c.array(
        b,
        Op::Update {
            source: a,
            index: i,
            value: x,
        },
    );
    let kept = c.int(b, Op::Index(updated, i));
    let pushed = c.array(b, Op::Push(updated, x));
    c.int(b, Op::Index(pushed, i));
    let fresh = c.array(b, Op::Array(vec![x]));
    let last = c.int(b, Op::Index(fresh, i));
    c.f.finish(b, span(), Exit::Return(last));
    assert_eq!(c.facts(), facts(&[updated, kept], &[]));
}

/// A loop over `h(p: Array[Int])` that reads `a[i]` before it and `p[i]`
/// inside, and passes `p` with an element replaced, or another array.
fn carried(rebind: bool) -> (RangeFacts, ValueId, ValueId) {
    let (mut c, entry, [a, other, i, j]) = Build::new();
    let h = c.block(&[array()]);
    let body = c.block(&[]);
    let done = c.block(&[]);
    let x = c.int(entry, Op::Index(a, i));
    c.jump(entry, h, &[a]);
    let p = c.f.param(h, 0);
    let read = c.int(h, Op::Index(p, i));
    c.branch(h, read, j, body, done);
    let updated = c.array(
        body,
        Op::Update {
            source: p,
            index: i,
            value: x,
        },
    );
    c.jump(body, h, &[if rebind { other } else { updated }]);
    c.f.finish(done, span(), Exit::Return(read));
    (c.facts(), read, updated)
}

#[test]
fn a_loop_carries_the_length_only_through_updates() {
    let (got, read, updated) = carried(false);
    assert_eq!(got, facts(&[read, updated], &[]));
    // The update still follows the read of the same parameter.
    let (got, _, updated) = carried(true);
    assert_eq!(got, facts(&[updated], &[]));
}

#[test]
fn a_changed_counter_is_another_index() {
    // h(k): a[k]; h(k + 1). The access of the last iteration proves the
    // step, never the next access.
    let (mut c, entry, [a, _, i, j]) = Build::new();
    let h = c.block(&[IrTy::Int]);
    let done = c.block(&[]);
    c.jump(entry, h, &[i]);
    let k = c.f.param(h, 0);
    let read = c.int(h, Op::Index(a, k));
    let one = c.int(h, Op::Literal(Literal::Int(1)));
    let next = c.int(h, Op::CheckedAdd(k, one));
    let condition = c.f.emit(
        h,
        span(),
        IrTy::Bool,
        Op::Compare(core::Compare::Lt, read, j),
    );
    c.f.finish(
        h,
        span(),
        Exit::Branch {
            condition,
            then_: Edge {
                target: h,
                args: vec![next],
            },
            else_: Edge {
                target: done,
                args: vec![],
            },
        },
    );
    c.f.finish(done, span(), Exit::Return(next));
    assert_eq!(c.facts(), facts(&[], &[next]));
}

// ---------------------------------------------------------------------------
// Random word programs against a reference evaluation.

/// One node of the loop body. Operands index the pool of earlier values.
#[derive(Clone, Copy, Debug)]
enum Node {
    Literal(i64),
    Mask(usize, i64),
    /// One of `& | ^ << >>`. The backends reduce shift counts modulo 64.
    Bits(ir::intrinsic::Intrinsic, usize, usize),
    /// 0 is `+`, 1 is `-` and 2 is `*`.
    Checked(u64, usize, usize),
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) % n
    }

    /// Recent values more often than old ones.
    fn operand(&mut self, len: usize) -> usize {
        let back = self.below(len as u64).min(self.below(len as u64));
        len - 1 - back as usize
    }
}

const INPUTS: usize = 6;
const NODES: usize = 14;
const ROUNDS: i64 = 3;

/// The pool after the inputs: `NODES` nodes, then the three values carried to
/// the next round, then the three returned as `x ^ y ^ z`.
struct Case {
    inputs: [i64; INPUTS],
    nodes: Vec<Node>,
    carried: [usize; 3],
    returned: [usize; 3],
}

fn case(seed: u64) -> Case {
    use ir::intrinsic::Intrinsic::{IntBitAnd, IntBitOr, IntBitXor, IntShl, IntShr};
    const WORD: i64 = 0xffff_ffff;
    let mut r = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let points = [
        i64::MIN,
        i64::MAX,
        -1,
        0,
        1,
        WORD,
        WORD + 1,
        1 << 62,
        (1 << 62) - 1,
        0x1234_5678_9abc_def0,
    ];
    let inputs = std::array::from_fn(|_| points[r.below(10) as usize]);
    let mut nodes = Vec::new();
    for n in 0..NODES {
        let len = INPUTS + n;
        let (x, y) = (r.operand(len), r.operand(len));
        nodes.push(match r.below(12) {
            0 => Node::Literal([0, 1, 13, 19, 32, 63, 64, -1][r.below(8) as usize]),
            1..=3 => Node::Mask(x, WORD),
            4 => Node::Mask(
                x,
                [255, (1 << 62) - 1, i64::MAX, 1 << 62][r.below(4) as usize],
            ),
            5 => Node::Bits([IntShl, IntShr][r.below(2) as usize], x, y),
            6..=7 => Node::Bits([IntBitAnd, IntBitOr, IntBitXor][r.below(3) as usize], x, y),
            k => Node::Checked((k - 8).saturating_sub(1), x, y),
        });
    }
    let len = INPUTS + NODES;
    Case {
        inputs,
        nodes,
        carried: std::array::from_fn(|_| r.operand(len)),
        returned: std::array::from_fn(|_| r.operand(len)),
    }
}

impl Case {
    /// The result, or the node that traps.
    fn expected(&self) -> Result<i64, usize> {
        use ir::intrinsic::Intrinsic::{IntBitAnd, IntBitOr, IntShl, IntShr};
        let mut inputs = self.inputs;
        let mut round = 0;
        loop {
            let mut pool = inputs.to_vec();
            for (n, node) in self.nodes.iter().enumerate() {
                pool.push(match *node {
                    Node::Literal(k) => k,
                    Node::Mask(x, m) => pool[x] & m,
                    Node::Bits(op, x, y) => match op {
                        IntBitAnd => pool[x] & pool[y],
                        IntBitOr => pool[x] | pool[y],
                        IntShl => pool[x].wrapping_shl(pool[y] as u32),
                        IntShr => pool[x].wrapping_shr(pool[y] as u32),
                        _ => pool[x] ^ pool[y],
                    },
                    Node::Checked(op, x, y) => match op {
                        0 => pool[x].checked_add(pool[y]),
                        1 => pool[x].checked_sub(pool[y]),
                        _ => pool[x].checked_mul(pool[y]),
                    }
                    .ok_or(n)?,
                });
            }
            round += 1;
            if round == ROUNDS {
                return Ok(self.returned.iter().fold(0, |x, &v| x ^ pool[v]));
            }
            for (k, &v) in self.carried.iter().enumerate() {
                inputs[k] = pool[v];
            }
        }
    }

    /// `main` of the same computation. Node `n` has the span `n + 1..n + 2`.
    /// The inputs are array reads, so no interval bounds them.
    fn core(&self) -> Program<core::Function> {
        use ir::intrinsic::Intrinsic::{IntBitAnd, IntBitXor};
        let int = |f: &mut core::Function, b, op| f.emit(b, span(), IrTy::Int, op);
        let literal = |n| Op::Literal(Literal::Int(n));
        let name = |name: &str| Named {
            name: name.into(),
            span: span(),
        };
        let mut f = core::Function::new(Signature {
            module: ModuleId(0),
            item: name("main"),
            params: vec![],
            result: IrTy::Int,
            effects: Effects::default(),
        });
        let entry = f.block(span(), []);
        let body = f.block(span(), [0; 4].map(|_| (span(), IrTy::Int)));
        let done = f.block(span(), []);
        let values = self.inputs.map(|n| int(&mut f, entry, literal(n)));
        let array = f.emit(entry, span(), array(), Op::Array(values.to_vec()));
        let mut pool: Vec<_> = (0..INPUTS)
            .map(|n| {
                let at = int(&mut f, entry, literal(n as i64));
                int(&mut f, entry, Op::Index(array, at))
            })
            .collect();
        let zero = int(&mut f, entry, literal(0));
        let edge = |target, args| Edge { target, args };
        let args = vec![zero, pool[0], pool[1], pool[2]];
        f.finish(entry, span(), Exit::Jump(edge(body, args)));
        let round = f.param(body, 0);
        for (k, v) in pool.iter_mut().take(3).enumerate() {
            *v = f.param(body, k + 1);
        }
        for (n, node) in self.nodes.iter().enumerate() {
            let op = match *node {
                Node::Literal(k) => literal(k),
                Node::Mask(x, m) => {
                    let m = int(&mut f, body, literal(m));
                    Op::Intrinsic(IntBitAnd, vec![pool[x], m])
                }
                Node::Bits(op, x, y) => Op::Intrinsic(op, vec![pool[x], pool[y]]),
                Node::Checked(0, x, y) => Op::CheckedAdd(pool[x], pool[y]),
                Node::Checked(1, x, y) => Op::CheckedSub(pool[x], pool[y]),
                Node::Checked(_, x, y) => Op::CheckedMul(pool[x], pool[y]),
            };
            let at = Span {
                file: 0,
                start: n + 1,
                end: n + 2,
            };
            pool.push(f.emit(body, at, IrTy::Int, op));
        }
        let one = int(&mut f, body, literal(1));
        let last = int(&mut f, body, literal(ROUNDS));
        let next = int(&mut f, body, Op::CheckedAdd(round, one));
        let more = Op::Compare(core::Compare::Lt, next, last);
        let condition = f.emit(body, span(), IrTy::Bool, more);
        let mut args = vec![next];
        args.extend(self.carried.map(|v| pool[v]));
        f.finish(
            body,
            span(),
            Exit::Branch {
                condition,
                then_: edge(body, args),
                else_: edge(done, vec![]),
            },
        );
        let [x, y, z] = self.returned.map(|v| pool[v]);
        let xor = |x, y| Op::Intrinsic(IntBitXor, vec![x, y]);
        let x = int(&mut f, done, xor(x, y));
        let x = int(&mut f, done, xor(x, z));
        f.finish(done, span(), Exit::Return(x));
        Program {
            source_file_count: 1,
            modules: vec![name("@")],
            traits: vec![],
            operations: vec![],
            adts: vec![],
            functions: vec![f],
            groups: vec![],
        }
    }
}

/// Compare one seed in both modes. Returns whether it passed and its proofs.
fn agree(seed: u64) -> (bool, usize) {
    let case = case(seed);
    let expected = case.expected();
    let p = case.core();
    let verified = ir::verify(&p).unwrap();
    for disable in ["none", "bce"] {
        let cfg = OptConfig::from_disable_list(disable).unwrap();
        let jit =
            jit::compile_verified_with_opt(&verified, NativeOptConfig::default(), &cfg).unwrap();
        let got = jit.call(jit.function("main").unwrap(), None);
        match (expected, got) {
            (Ok(n), Ok(got)) => assert_eq!(got, Literal::Int(n), "{seed} {disable}"),
            (Err(n), Err(d)) => {
                assert_eq!(
                    (d.code, d.span.start),
                    ("SHK-R001", n + 1),
                    "{seed} {disable}"
                )
            }
            (expected, got) => panic!("{seed} {disable}: {expected:?} {got:?}"),
        }
    }
    (expected.is_ok(), analyze(&p.functions[0]).no_overflow.len())
}

#[test]
fn random_word_loops_match_the_reference() {
    let results: Vec<_> = std::thread::scope(|s| {
        let workers: Vec<_> = (0..4)
            .map(|k| s.spawn(move || (0..100).map(|n| agree(4 * n + k)).collect::<Vec<_>>()))
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap())
            .collect()
    });
    // The sample exercises both outcomes and the proofs.
    let passed = results.iter().filter(|r| r.0).count();
    let proven: usize = results.iter().map(|r| r.1).sum();
    assert!(
        passed > 100 && passed < 300 && proven > 200,
        "{passed} {proven}"
    );
}

/// Issue #1148: the arm of a comparison bounds what it reads.
#[test]
fn a_branch_bounds_its_own_arm_only() {
    // (condition, then, else, checks left)
    for (test, then_, else_, checks) in [
        ("x < n", "x + 1", "x", 0),
        ("n > x", "x + 1", "x", 0),
        ("!(x >= n)", "x + 1", "x", 0),
        ("x >= n", "x", "x + 1", 0),
        ("x > n", "x - 1", "x", 0),
        ("x == 7", "x * x", "x", 0),
        ("x <= n", "x + 1", "x", 1),
        ("x < n", "x", "x + 1", 1),
        ("x != 7", "x * x", "x", 1),
    ] {
        let src = format!(
            "fn f(x: Int, n: Int) -> Int {{ if {test} {{ {then_} }} else {{ {else_} }} }}\n\
             fn main() {{\n  assert f(3, 5) > -99\n  assert f(7, 5) > -99\n  assert f(5, 5) > -99\n}}\n"
        );
        assert_eq!(passes(&src).checks, (checks, 1), "{src}");
    }
    // After the join both arms count again.
    let join = "fn f(x: Int, n: Int) -> Int {
  let y = if x < n { x } else { n }
  x + 1 + y - y
}
fn main() { let x = f(Int.MAX, 0) }
";
    assert!(traps(join, "SHK-R001", "x + 1").checks.0 > 0);
    // A block with a second entry learns nothing.
    let shared = "fn f(x: Int, n: Int, b: Bool) -> Int {
  if b || x < n { x + 1 } else { x }
}
fn main() { let x = f(Int.MAX, 0, true) }
";
    assert_eq!(traps(shared, "SHK-R001", "x + 1").checks.0, 1);
    // A guard on the old value says nothing about the next one.
    let carried = "fn f(mut x: Int, n: Int) -> Int {
  while x < n {
    x = x + 1
    x = x + 1
  }
  x
}
fn main() {
  assert f(0, 7) == 8
  let x = f(Int.MAX - 1, Int.MAX)
}
";
    assert_eq!(traps(carried, "SHK-R001", "x + 1").checks.0, 1);
}

#[test]
fn division_and_negation_drop_checks_that_cannot_fire() {
    for (body, proven) in [
        ("if d > 0 { x / d } else { 0 }", true),
        ("if d > 0 { x % d } else { 0 }", true),
        ("if d < -1 { x / d } else { 0 }", true),
        ("if d < 0 { (x & 255) / d } else { 0 }", true),
        ("(x & 255) / (d | 1)", false),
        ("(x & 255) % ((d & 15) + 1)", true),
        ("if x > 0 { -x } else { x }", true),
        ("-(x & 1023)", true),
        ("if d >= 0 { x / d } else { 0 }", false),
        ("if d < 0 { x / d } else { 0 }", false),
        ("if d != 0 { x / d } else { 0 }", false),
        ("-x", false),
    ] {
        let src = format!(
            "fn f(x: Int, d: Int) -> Int {{ {body} }}\nfn main() {{\n  {}\n}}\n",
            [(-7, 5), (0, -3), (9, 2), (9, -3)]
                .map(|(x, d)| format!("assert f({x}, {d}) > -9999"))
                .join("\n  ")
        );
        let run = passes(&src);
        assert_eq!(run.elided.1 > 0, proven, "{src}");
    }
    // The unproven ones still trap like the evaluator.
    for (body, x, d, code, at) in [
        (
            "if d >= 0 { x / d } else { 0 }",
            "1",
            "0",
            "SHK-R002",
            "x / d",
        ),
        (
            "if d >= 0 { x % d } else { 0 }",
            "1",
            "0",
            "SHK-R002",
            "x % d",
        ),
        (
            "if d < 0 { x / d } else { 0 }",
            "Int.MIN",
            "-1",
            "SHK-R001",
            "x / d",
        ),
        (
            "if d != 0 { x / d } else { 0 }",
            "Int.MIN",
            "-1",
            "SHK-R001",
            "x / d",
        ),
        (
            "if x < 5 { -x } else { x }",
            "Int.MIN",
            "0",
            "SHK-R001",
            "-x",
        ),
    ] {
        traps(
            &format!(
                "fn f(x: Int, d: Int) -> Int {{ {body} }}\nfn main() {{ let y = f({x}, {d}) }}\n"
            ),
            code,
            at,
        );
    }
}

/// A repeated operation shares the first check. The first trap stays first.
#[test]
fn repeated_scalars_keep_the_first_trap() {
    let twice = "fn f(a: Int, b: Int) -> Int { (a * b) ^ (a * b) ^ (a * b) }
fn main() { assert f(6, 7) == 42 }
";
    assert_eq!(passes(twice).checks, (1, 1));
    let order = |a: &str, b: &str| {
        format!(
            "fn f(a: Int, b: Int) -> Int {{\n  let x = a + 1\n  let y = a / b\n  let z = a + 1\n  \
             x ^ y ^ z ^ (a / b)\n}}\nfn main() {{ let x = f({a}, {b}) }}\n"
        )
    };
    traps(&order("Int.MAX", "0"), "SHK-R001", "a + 1");
    traps(&order("1", "0"), "SHK-R002", "a / b");
    // Neither arm runs before the other one.
    let arms = "fn f(a: Int, b: Bool) -> Int {
  let x = if b { a + 1 } else { 0 }
  let y = a + 1
  x ^ y
}
fn main() {
  assert f(1, true) == 0
  let x = f(Int.MAX, false)
}
";
    assert_eq!(traps(arms, "SHK-R001", "a + 1").checks.1, 2);
}

#[test]
fn a_known_length_or_a_remainder_bounds_an_index() {
    let run = passes(
        "fn f(xs: Array[Int], n: Int) -> Int {
  let mut s = 0
  for i in 0..<n {
    s += xs[i % xs.len()]
    s += [3, 5, 7, 11][i & 3]
  }
  s
}
fn main() { assert f([1, 2, 4], 4) == 34 }
",
    );
    assert!(run.elided.0 >= 2, "{:?}", run.elided);
    traps(
        "fn f(i: Int) -> Int { [3, 5, 7][i & 3] }\nfn main() { let x = f(3) }\n",
        "SHK-R007",
        "i & 3",
    );
    traps(
        "fn f(xs: Array[Int], i: Int) -> Int { xs[i % xs.len()] }\nfn main() { let x = f([1, 2], -1) }\n",
        "SHK-R007",
        "i % xs.len()",
    );
}

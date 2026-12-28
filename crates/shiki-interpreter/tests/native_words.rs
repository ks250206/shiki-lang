//! Issue #895: masked 32-bit `Int` operations run on 32-bit CLIF values. The
//! structural tests count conversions, and every value matches a 64-bit
//! reference, above all where a use reads bits 32 and up.
#![cfg(not(target_family = "wasm"))]

use shiki_interpreter::{
    check,
    ir::{
        self, BlockId, Effects, IrTy, Literal, ModuleId, Named, Param, Program, Signature, ValueId,
        core::{self, Compare, Edge, Exit, Op},
        intrinsic::Intrinsic::{self, IntBitAnd, IntBitOr, IntBitXor, IntShl, IntShr},
        opt::OptConfig,
    },
    native_abi::NativeOptConfig,
    native_codegen::jit::{self, Jit},
};
use shiki_syntax::{Span, parse};

const WORD: i64 = 0xffff_ffff;
const SAMPLES: [i64; 10] = [
    i64::MIN,
    i64::MAX,
    -1,
    0,
    1,
    0x8000_0000,
    WORD,
    WORD + 1,
    -WORD,
    0x1234_5678_9abc_def0,
];

fn span() -> Span {
    Span {
        file: 0,
        start: 0,
        end: 1,
    }
}

/// `f(x, y: Int) -> Int` in one block, and a caller for each pair of inputs.
struct Build {
    f: core::Function,
    entry: BlockId,
    x: ValueId,
    y: ValueId,
}

fn signature(name: String, params: &[&str]) -> Signature {
    let named = |name: String| Named { name, span: span() };
    Signature {
        module: ModuleId(0),
        item: named(name),
        params: params
            .iter()
            .map(|&p| Param {
                item: named(p.into()),
                ty: IrTy::Int,
                local: false,
            })
            .collect(),
        result: IrTy::Int,
        effects: Effects::default(),
    }
}

impl Build {
    fn new() -> Self {
        let mut f = core::Function::new(signature("f".into(), &["x", "y"]));
        let entry = f.block(span(), [(span(), IrTy::Int), (span(), IrTy::Int)]);
        let (x, y) = (f.param(entry, 0), f.param(entry, 1));
        Self { f, entry, x, y }
    }

    fn op(&mut self, op: Op) -> ValueId {
        self.f.emit(self.entry, span(), IrTy::Int, op)
    }

    fn int(&mut self, n: i64) -> ValueId {
        self.op(Op::Literal(Literal::Int(n)))
    }

    fn bits(&mut self, op: Intrinsic, x: ValueId, y: ValueId) -> ValueId {
        self.op(Op::Intrinsic(op, vec![x, y]))
    }

    fn mask(&mut self, x: ValueId) -> ValueId {
        let m = self.int(WORD);
        self.bits(IntBitAnd, x, m)
    }

    fn add(&mut self, x: ValueId, y: ValueId) -> ValueId {
        self.op(Op::CheckedAdd(x, y))
    }

    /// Compile `f` returning `result`, and check it on all pairs of samples.
    /// Returns the CLIF of `f`.
    fn check(mut self, result: ValueId, expected: impl Fn(i64, i64) -> i64) -> String {
        self.f.finish(self.entry, span(), Exit::Return(result));
        let mut functions = vec![self.f];
        let pairs: Vec<_> = SAMPLES
            .iter()
            .flat_map(|&x| SAMPLES.map(|y| (x, y)))
            .collect();
        for (n, &(x, y)) in pairs.iter().enumerate() {
            let mut main = core::Function::new(signature(format!("main{n}"), &[]));
            let b = main.block(span(), []);
            let args = [x, y].map(|v| {
                let op = Op::Literal(Literal::Int(v));
                main.emit(b, span(), IrTy::Int, op)
            });
            let call = Op::Call {
                target: core::Callee::Direct(ir::FnId(0)),
                args: args.to_vec(),
                effects: Effects::default(),
            };
            let r = main.emit(b, span(), IrTy::Int, call);
            main.finish(b, span(), Exit::Return(r));
            functions.push(main);
        }
        let p = Program {
            source_file_count: 1,
            modules: vec![Named {
                name: "@".into(),
                span: span(),
            }],
            traits: vec![],
            operations: vec![],
            adts: vec![],
            functions,
            groups: vec![],
        };
        let mut clif = String::new();
        for disable in ["bce", "none"] {
            let cfg = OptConfig::from_disable_list(disable).unwrap();
            let verified = ir::verify(&p).unwrap();
            let jit = jit::compile_verified_with_opt(&verified, NativeOptConfig::default(), &cfg)
                .unwrap();
            for (n, &(x, y)) in pairs.iter().enumerate() {
                let main = jit.function(&format!("main{n}")).unwrap();
                assert_eq!(
                    jit.call(main, None).unwrap(),
                    Literal::Int(expected(x, y)),
                    "{x} {y} {disable}"
                );
            }
            clif = body(&jit);
        }
        clif
    }
}

/// The first function of the module.
fn body(jit: &Jit) -> String {
    let start = jit.clif().find("function ").unwrap();
    let text = &jit.clif()[start..];
    text[..text.find("\n}").unwrap()].to_owned()
}

/// (words taken from an `i64`, words extended to `i64`).
fn conversions(clif: &str) -> (usize, usize) {
    (
        clif.matches("ireduce.i32").count(),
        clif.matches("uextend.i64").count(),
    )
}

fn rotl(clif: &str) -> usize {
    clif.matches("= rotl").count()
}

#[test]
fn a_word_mask_is_a_reduction_and_an_extension() {
    let mut b = Build::new();
    let (x, y) = (b.x, b.y);
    let plain = b.bits(IntBitOr, x, y);
    let clif = b.check(plain, |x, y| x | y);
    let (reduced, extended) = conversions(&clif);
    let bands = clif.matches("= band").count();
    for swap in [false, true] {
        let mut b = Build::new();
        let m = b.int(WORD);
        let (x, y) = if swap { (m, b.x) } else { (b.x, m) };
        let r = b.bits(IntBitAnd, x, y);
        let clif = b.check(r, |x, _| x & WORD);
        assert_eq!(conversions(&clif), (reduced + 1, extended + 1), "{clif}");
        assert_eq!(clif.matches("= band").count(), bands, "{clif}");
    }
    // Any other mask keeps the 64-bit operation.
    for m in [WORD - 1, WORD >> 1, WORD << 1, -1] {
        let mut b = Build::new();
        let (x, k) = (b.x, b.int(m));
        let r = b.bits(IntBitAnd, x, k);
        let clif = b.check(r, |x, _| x & m);
        assert_eq!(conversions(&clif), (reduced, extended), "{clif}");
    }
}

/// `((x & M) + (y & M)) ^ (x & M)`, masked, rotated by 7.
fn chain(b: &mut Build) -> (ValueId, ValueId, ValueId) {
    let (x, y) = (b.x, b.y);
    let (x, y) = (b.mask(x), b.mask(y));
    let sum = b.add(x, y);
    let mixed = b.bits(IntBitXor, sum, x);
    let v = b.mask(mixed);
    let (seven, rest) = (b.int(7), b.int(25));
    let left = b.bits(IntShl, v, seven);
    let right = b.bits(IntShr, v, rest);
    let both = b.bits(IntBitOr, left, right);
    (sum, mixed, b.mask(both))
}

fn mixed(x: i64, y: i64) -> i64 {
    ((x & WORD) + (y & WORD)) ^ (x & WORD)
}

fn rotated(x: i64, y: i64) -> i64 {
    i64::from((mixed(x, y) as u32).rotate_left(7))
}

#[test]
fn a_chain_reduces_only_its_inputs() {
    let mut b = Build::new();
    let (_, _, r) = chain(&mut b);
    let clif = b.check(r, rotated);
    // x and y once each. The sum, the XOR and both masks of the chain take
    // the words at hand.
    assert_eq!((conversions(&clif).0, rotl(&clif)), (2, 1), "{clif}");
    assert!(!clif.contains("sadd_overflow"), "{clif}");
}

#[test]
fn a_full_width_use_keeps_the_carry() {
    type Use = (
        &'static str,
        fn(&mut Build, ValueId) -> ValueId,
        fn(i64) -> i64,
    );
    let uses: [Use; 6] = [
        (
            "shift",
            |b, v| {
                let k = b.int(32);
                b.bits(IntShr, v, k)
            },
            |v| v >> 32,
        ),
        ("return", |_, v| v, |v| v),
        (
            "wide mask",
            |b, v| {
                let k = b.int(1 << 32);
                b.bits(IntBitAnd, v, k)
            },
            |v| v & (1 << 32),
        ),
        (
            "division",
            |b, v| {
                let k = b.int(1 << 32);
                b.op(Op::CheckedDiv(v, k))
            },
            |v| v / (1 << 32),
        ),
        (
            "sum",
            |b, v| {
                let k = b.int(5);
                b.add(v, k)
            },
            |v| v + 5,
        ),
        (
            "left shift",
            |b, v| {
                let k = b.int(3);
                b.bits(IntShl, v, k)
            },
            |v| v << 3,
        ),
    ];
    for (name, make, eval) in uses {
        for wide_sum in [true, false] {
            let mut b = Build::new();
            let (sum, mix, r) = chain(&mut b);
            let extra = make(&mut b, if wide_sum { sum } else { mix });
            let both = b.bits(IntBitXor, extra, r);
            let clif = b.check(both, |x, y| {
                let v = if wide_sum {
                    (x & WORD) + (y & WORD)
                } else {
                    mixed(x, y)
                };
                eval(v) ^ rotated(x, y)
            });
            // The shared value is computed in full, then reduced once more.
            assert_eq!(
                (conversions(&clif).0, rotl(&clif)),
                (3, 1),
                "{name}: {clif}"
            );
        }
    }
}

#[test]
fn an_edge_argument_keeps_the_carry() {
    let mut b = Build::new();
    let (sum, _, r) = chain(&mut b);
    let next = b.f.block(span(), [(span(), IrTy::Int)]);
    let edge = Edge {
        target: next,
        args: vec![sum],
    };
    b.f.finish(b.entry, span(), Exit::Jump(edge));
    // Both the parameter and the word of the other block are read here.
    b.entry = next;
    let p = b.f.param(next, 0);
    let k = b.int(32);
    let high = b.bits(IntShr, p, k);
    let low = b.mask(r);
    let result = b.bits(IntBitXor, high, low);
    b.check(result, |x, y| {
        (((x & WORD) + (y & WORD)) >> 32) ^ rotated(x, y)
    });
}

#[test]
fn an_unproven_sum_keeps_its_trap() {
    // x + y has no proof, so the masked XOR reads the checked i64 result.
    let source = "fn f(x: Int, y: Int) -> Int { ((x + y) ^ (x & 4294967295)) & 4294967295 }
fn main() { assert f(-1, 1) == 4294967295; let r = f(Int.MAX, 1) }
";
    let ast = parse(source).unwrap();
    let checked = check(&ast).unwrap();
    let expected = checked.run(&mut vec![]).unwrap_err();
    assert_eq!(expected.code, "SHK-R001");
    let mut core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let cfg = OptConfig::default();
    let verified = ir::opt::verify_native(&mut core, &cfg).unwrap();
    let jit = jit::compile_verified_with_opt(&verified, NativeOptConfig::default(), &cfg).unwrap();
    let got = jit.call(jit.function("main").unwrap(), None).unwrap_err();
    assert_eq!((got.code, got.span), (expected.code, expected.span));
    assert!(jit.clif().contains("sadd_overflow"));
}

#[test]
fn only_complementary_shifts_rotate() {
    // The raw operations reduce a count modulo 64, as the backends do.
    let pairs = [
        (-1, 33),
        (0, 32),
        (1, 31),
        (7, 25),
        (31, 1),
        (32, 0),
        (33, -1),
        (64, -32),
        // Not complementary.
        (5, 26),
        (7, 24),
        (1, 1),
        (16, 48),
    ];
    for (k, j) in pairs {
        let mut b = Build::new();
        let x = b.x;
        let v = b.mask(x);
        let (left, right) = (b.int(k), b.int(j));
        let left = b.bits(IntShl, v, left);
        let right = b.bits(IntShr, v, right);
        let both = b.bits(IntBitOr, left, right);
        let r = b.mask(both);
        let clif = b.check(r, |x, _| {
            let v = x & WORD;
            (v.wrapping_shl(k as u32) | v.wrapping_shr(j as u32)) & WORD
        });
        assert_eq!(
            rotl(&clif),
            usize::from((1..=31).contains(&k) && k + j == 32),
            "{k} {j}"
        );
    }
}

const ROTL32: &str = "fn rotl32(x: Int, r: Int) -> Int {
  let v = x & 4294967295
  ((v << r) | (v >> (32 - r))) & 4294967295
}
";

/// The guarded Core of [`ROTL32`] as the shipped frontend emits it. The Rust
/// frontend has no native lowering of `<<`.
fn guarded_rotation(signature: Signature) -> core::Function {
    let mut f = core::Function::new(signature);
    let entry = f.block(span(), [(span(), IrTy::Int), (span(), IrTy::Int)]);
    let mut b = Build {
        x: f.param(entry, 0),
        y: f.param(entry, 1),
        f,
        entry,
    };
    let (x, k) = (b.x, b.y);
    let v = b.mask(x);
    let guard = |b: &mut Build, count| {
        let (next, trap) = (b.f.block(span(), []), b.f.block(span(), []));
        let high = b.int(-64);
        let bits = b.bits(IntBitAnd, count, high);
        let zero = b.int(0);
        let valid = Op::Compare(Compare::Eq, bits, zero);
        let condition = b.f.emit(b.entry, span(), IrTy::Bool, valid);
        let edge = |target| Edge {
            target,
            args: vec![],
        };
        let exit = Exit::Branch {
            condition,
            then_: edge(next),
            else_: edge(trap),
        };
        b.f.finish(b.entry, span(), exit);
        let exit = Exit::Trap {
            code: "SHK-R001".into(),
            message: "integer overflow".into(),
        };
        b.f.finish(trap, span(), exit);
        b.entry = next;
    };
    guard(&mut b, k);
    let left = b.bits(IntShl, v, k);
    let width = b.int(32);
    let rest = b.op(Op::CheckedSub(width, k));
    guard(&mut b, rest);
    let right = b.bits(IntShr, v, rest);
    let both = b.bits(IntBitOr, left, right);
    let r = b.mask(both);
    b.f.finish(b.entry, span(), Exit::Return(r));
    b.f
}

/// Run `main` on the evaluator, and on the JIT with and without the proofs.
/// Returns the common error code and the CLIF with the proofs.
fn agree(source: &str) -> (Option<String>, String) {
    let ast = parse(source).unwrap();
    let error = |d: shiki_syntax::Diagnostic| d.code.to_owned();
    let expected = check(&ast).unwrap().run(&mut vec![]).err().map(error);
    let stub = "fn rotl32(x: Int, r: Int) -> Int { x }\n";
    let ast = parse(&source.replace(ROTL32, stub)).unwrap();
    let checked = check(&ast).unwrap();
    let mut clif = String::new();
    for disable in ["bce", "none"] {
        let cfg = OptConfig::from_disable_list(disable).unwrap();
        let mut core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
        for f in &mut core.functions {
            if f.signature.item.name == "rotl32" {
                *f = guarded_rotation(f.signature.clone());
            }
        }
        let verified = ir::opt::verify_aot(&mut core, &cfg).unwrap();
        let jit =
            jit::compile_verified_with_opt(&verified, NativeOptConfig::default(), &cfg).unwrap();
        let got = jit
            .call(jit.function("main").unwrap(), None)
            .err()
            .map(error);
        assert_eq!(got, expected, "{disable}: {source}");
        clif = jit.clif().to_owned();
    }
    (expected, clif)
}

#[test]
fn shift_guards_survive() {
    for r in [-1, 0, 1, 31, 32, 33, 64] {
        for x in ["-1", "2147483649", "Int.MIN"] {
            let source = format!("{ROTL32}fn main() {{ let r = rotl32({x}, {r}) }}\n");
            let error = agree(&source).0;
            let valid = (0..=32).contains(&r);
            assert_eq!(error.as_deref(), (!valid).then_some("SHK-R001"), "{x} {r}");
        }
    }
}

#[test]
fn chacha20_and_array_loops_match_the_evaluator() {
    // RFC 8439, 2.1.1: the quarter round test vector.
    let source = format!(
        "{ROTL32}fn quarter(mut a: Int, mut b: Int, mut c: Int, mut d: Int) -> Array[Int] {{
  a = (a + b) & 4294967295; d = rotl32(d ^ a, 16)
  c = (c + d) & 4294967295; b = rotl32(b ^ c, 12)
  a = (a + b) & 4294967295; d = rotl32(d ^ a, 8)
  c = (c + d) & 4294967295; b = rotl32(b ^ c, 7)
  [a, b, c, d]
}}
fn main() {{
  let r = quarter(286331153, 16909060, 2609737539, 19088743)
  assert r[0] == 3928658676
  assert r[1] == 3407673550
  assert r[2] == 1166100270
  assert r[3] == 1484899515
}}
"
    );
    let (error, clif) = agree(&source);
    assert_eq!(error, None);
    assert_eq!(rotl(&clif), 4);
    // Array words in both loop versions, with a checksum of full sums.
    let source = "fn mix(mut a: Array[Int], n: Int) -> Int {
  let mut h = 2166136261
  let mut high = 0
  for i in 0..<n {
    let s = (a[i] & 4294967295) + h
    high = high + s / 4294967296
    h = ((s ^ a[i]) * 1) & 4294967295
    a[i] = (h ^ (s & 255)) & 4294967295
  }
  for i in 0..<a.len() { h = ((h ^ a[i]) + (a[i] & 65535)) & 4294967295 }
  h ^ (high * 4294967296)
}
fn main() {
  let a = [Int.MAX, -1, 4294967295, 0, 1, Int.MIN, 77, 4294967296]
  assert mix(a, 8) == EXPECTED
}
";
    let mut a = [i64::MAX, -1, WORD, 0, 1, i64::MIN, 77, WORD + 1];
    let (mut h, mut high) = (2166136261i64, 0);
    for v in &mut a {
        let s = (*v & WORD) + h;
        high += s / (WORD + 1);
        h = (s ^ *v) & WORD;
        *v = (h ^ (s & 255)) & WORD;
    }
    for v in a {
        h = ((h ^ v) + (v & 65535)) & WORD;
    }
    assert!(high > 0);
    let expected = (h ^ (high << 32)).to_string();
    assert_eq!(agree(&source.replace("EXPECTED", &expected)).0, None);
    let short = source.replace("mix(a, 8) == EXPECTED", "mix(a, 9) == 0");
    assert_eq!(agree(&short).0.as_deref(), Some("SHK-R007"));
}

#[test]
fn a_comparison_reads_the_full_sum() {
    let mut b = Build::new();
    let (x, y) = (b.x, b.y);
    let (x, y) = (b.mask(x), b.mask(y));
    let sum = b.add(x, y);
    let low = b.mask(sum);
    let limit = b.int(WORD);
    let carry = b.f.emit(
        b.entry,
        span(),
        IrTy::Bool,
        Op::Compare(Compare::Gt, sum, limit),
    );
    let wrapped = b.f.block(span(), []);
    let fits = b.f.block(span(), []);
    let edge = |target| Edge {
        target,
        args: vec![],
    };
    b.f.finish(
        b.entry,
        span(),
        Exit::Branch {
            condition: carry,
            then_: edge(wrapped),
            else_: edge(fits),
        },
    );
    b.f.finish(fits, span(), Exit::Return(low));
    b.entry = wrapped;
    let minus = b.int(-1);
    b.check(minus, |x, y| {
        let sum = (x & WORD) + (y & WORD);
        if sum > WORD { -1 } else { sum }
    });
}

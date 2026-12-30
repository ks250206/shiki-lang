//! The work of the Stage 2 frontend grows linearly with its input (ADR 0366,
//! issue #655).
//!
//! The gate reads the counters of the native runtime, never a clock: the
//! same compiler and source always give the same numbers on every machine.
//! No counter covers all work. They count
//!
//! - `opcode_count`: calls from native code into `shiki_rt_value`, the generic
//!   entry of the runtime. Arithmetic, comparisons, branches and projections
//!   that the code generator inlines are not counted, nor are the other entry
//!   points of the runtime.
//! - `alloc_count`: heap objects.
//! - `copy_bytes`: bytes that the runtime moves with `memcpy` or `memmove`,
//!   which includes every copy-on-write.
//! - `retain_count`: new references to heap objects. A loop that reads
//!   records or strings out of an array takes one or more per element, even
//!   when nothing else in it leaves inlined code. This is what shows a linear
//!   search such as the former search for a local variable.
//!
//! A search over plain integers would escape all four.
//!
//! SHIKI_TEST_STAGE2 selects a finished native Stage 2, as in CI. Without
//! it, the seed compiles the same sources to Stage 1.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

const N: usize = 250;
/// Fewer calls per repeated line than this mean that a shape is not measured.
const FLOOR: f64 = 20.0;
/// The counters and how much the increment of each may grow when N doubles.
/// Linear work gives 2 and quadratic work gives 4. Arrays and tables grow by
/// doubling, so `copy_bytes` needs more room. When these limits were set, no
/// shape was above 2.25 there or above 2.1 elsewhere.
const COUNTERS: [(&str, f64); 4] = [
    ("opcode_count", 2.15),
    ("alloc_count", 2.15),
    ("copy_bytes", 2.4),
    ("retain_count", 2.15),
];
type Counts = [f64; COUNTERS.len()];

fn compiler() -> &'static Path {
    static STAGE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &STAGE
        .get_or_init(|| {
            let tmp = tempfile::tempdir().unwrap();
            let stage = if let Some(exe) = std::env::var_os("SHIKI_TEST_STAGE2") {
                fs::canonicalize(exe).unwrap()
            } else {
                let path = tmp.path().join("stage1.exe");
                stage1::build(&path);
                path
            };
            (tmp, stage)
        })
        .1
}

fn counts(command: &mut Command) -> Counts {
    let output = command
        .env("SHIKI_NATIVE_COUNTS", "full")
        .env("SHIKI_NO_CACHE", "1")
        .env_remove("SHIKI_STAGE2_HANDOFF")
        .env_remove("SHIKI_PIPELINE")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let line = stderr
        .lines()
        .find_map(|l| l.strip_prefix("native_counts "))
        .unwrap_or_else(|| panic!("no counters in {stderr}"));
    COUNTERS.map(|(name, _)| {
        line.split_whitespace()
            .find_map(|field| field.strip_prefix(name)?.strip_prefix('='))
            .unwrap_or_else(|| panic!("no {name} in {line}"))
            .parse()
            .unwrap()
    })
}

/// What is wrong with the growth of one counter at N, 2N and 4N.
///
/// The total may grow by at most `limit` in each interval, N to 2N and 2N to
/// 4N, which dominant quadratic work breaks at once. The second increment may
/// be at most `limit` times the first. That cancels the fixed cost of starting
/// the compiler and finds a quadratic part from about 3% of the linear work
/// at N, or 8% for `copy_bytes`.
fn excess([a, b, c]: [f64; 3], limit: f64) -> Option<String> {
    let (first, second) = (b - a, c - b);
    let ratios = [
        ("N -> 2N", b / a.max(1.0)),
        ("2N -> 4N", c / b.max(1.0)),
        ("the increment", second / first.max(1.0)),
    ];
    let (part, ratio) = ratios.into_iter().find(|(_, ratio)| *ratio > limit)?;
    Some(format!("{part} grows x{ratio:.2} ({a} -> {b} -> {c})"))
}

/// Whether the work follows N in both intervals. A shape that the compiler
/// skips or folds would pass every upper bound.
fn measured([a, b, c]: [f64; 3], n: usize) -> bool {
    let n = n as f64;
    b - a >= FLOOR * n && c - b >= FLOOR * 2.0 * n
}

/// One line per counter that grows faster than its limit.
fn superlinear(name: &str, floor: bool, measure: impl Fn(usize) -> Counts) -> Vec<String> {
    let runs = [N, 2 * N, 4 * N].map(measure);
    let mut found = Vec::new();
    let mut report = format!("{name}:");
    for (i, (counter, limit)) in COUNTERS.iter().enumerate() {
        let values = runs.map(|run| run[i]);
        let [a, b, c] = values;
        write!(report, " {counter} x{:.2}", (c - b) / (b - a).max(1.0)).unwrap();
        if i == 0 && floor {
            assert!(measured(values, N), "{name}: too little work {values:?}");
        }
        if let Some(problem) = excess(values, *limit) {
            found.push(format!("{name}: {counter}: {problem}"));
        }
    }
    println!("{report}");
    found
}

#[test]
fn the_bounds_cover_both_intervals() {
    let at = |f: fn(f64) -> f64| [1.0, 2.0, 4.0].map(f);
    let excess = |values| excess(values, 2.15);
    // A fixed cost and linear work, with and without a small amortized part.
    assert_eq!(excess(at(|n| 1000.0 + 50.0 * n)), None);
    assert_eq!(excess(at(|n| 50.0 * n * (1.0 + 0.01 * n))), None);
    assert_eq!(excess([700.0; 3]), None);
    // Quadratic work: alone, beside linear work and behind a fixed cost.
    assert!(excess(at(|n| 9.0 * n * n)).unwrap().contains("N -> 2N"));
    assert!(excess(at(|n| 100.0 * n + 10.0 * n * n)).is_some());
    assert!(excess(at(|n| 1e6 + 100.0 * n + 10.0 * n * n)).is_some());
    // Growth that only one interval shows.
    assert!(excess([100.0, 300.0, 500.0]).unwrap().contains("N -> 2N"));
    assert!(excess([100.0, 100.0, 900.0]).unwrap().contains("2N -> 4N"));
    let n = 100;
    assert!(measured([0.0, 2000.0, 6000.0], n));
    assert!(!measured([0.0, 2000.0, 2000.0], n));
    assert!(!measured([0.0, 0.0, 6000.0], n));
}

const HEADER: &str = "struct P { a: Int, b: Int }
enum E { A(Int), B }
trait Base { fn base(self: Self) -> Int }
fn add(a: Int, b: Int = 2) -> Int { a + b }
fn may(a: Int) -> Result[Int, String] { Ok(a) }
impl P {
  fn sum(self: Self) -> Int { self.a + self.b }
  fn mix(self: Self, a: Int, b: Int = 3) -> P { P { a, b } }
}
impl Add for P { type Output = P\n fn add(self: Self, rhs: Self) -> Self { P { a: self.a + rhs.a, b: self.b } } }
impl Base for P { fn base(self: Self) -> Int { 0 } }
fn main() {}
";

/// A module with `item` as N declarations and `line` as N statements of one
/// function. `#` is the number of each, and "" leaves a part out.
fn source(item: &str, line: &str, n: usize) -> String {
    let mut out = HEADER.to_owned();
    let repeat = |out: &mut String, text: &str| {
        for i in 0..n {
            writeln!(out, "{}", text.replace('#', &i.to_string())).unwrap();
        }
    };
    if !item.is_empty() {
        repeat(&mut out, item);
    }
    if !line.is_empty() {
        out.push_str(
            "fn f(a: Int, p: P, xs: Array[Int], e: E) -> Result[Int, String] {
  let mut q = p
  let mut m: Map[Int, Array[Int]] = Map.new()
  m[0] = []
",
        );
        repeat(&mut out, line);
        out.push_str("  Ok(0)\n}\n");
    }
    out
}

/// A name, the repeated declaration and the repeated statement.
type Shape = (&'static str, &'static str, &'static str);

fn check(shapes: &[Shape]) {
    let dir = tempfile::tempdir().unwrap();
    let mut found = Vec::new();
    for (name, item, line) in shapes {
        found.extend(superlinear(name, true, |n| {
            let path = dir.path().join(format!("{name}_{n}.shiki"));
            fs::write(&path, source(item, line, n)).unwrap();
            counts(Command::new(compiler()).arg("check").arg(&path))
        }));
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// The shapes of issue #655.
#[test]
fn module_shapes_scale_linearly() {
    check(&[
        ("call", "fn f#(a: Int) -> Int { add(a, #) }", ""),
        ("struct", "struct S# { a: Int, b: String }", ""),
        ("arith", "fn f#(a: Int) -> Int { (a + #) * 3 - a / 2 }", ""),
        (
            "ifelse",
            "fn f#(a: Int) -> Int { if a > # { a } else if a < 0 { 0 } else { # } }",
            "",
        ),
        (
            "loop",
            "fn f#(a: Int) -> Int { let mut s = 0\n  for i in 0..<a { s += i }\n  s }",
            "",
        ),
        ("lets", "", "let x# = a + #"),
    ]);
}

#[test]
fn declarations_scale_linearly() {
    check(&[
        ("consts", "const C#: Int = #", ""),
        ("defaults", "fn f#(a: Int) -> Int { add(a) }", ""),
        (
            "impls",
            "impl P { fn m#(self: Self) -> Int { self.a + # } }",
            "",
        ),
        ("tests", "@test\nfn t#() { assert add(#, 1) > # }", ""),
        (
            "tests_grouped",
            "@describe(\"g#\") {
@before_each\nfn b#() -> Int { # }
@test(cases = [(1, 2), (3, 4)])\nfn t#(n: Int, a: Int, b: Int) { assert a < b + n }
}",
            "",
        ),
        (
            "traits",
            "struct T# { a: Int }\nimpl Add for T# { type Output = T#\n fn add(self: Self, rhs: Self) -> Self { T# { a: self.a + rhs.a } } }",
            "",
        ),
    ]);
}

/// Every statement binds a name or extends the state of one function.
#[test]
fn long_functions_scale_linearly() {
    check(&[
        ("field", "", "let x# = p.a"),
        ("record", "", "let x# = P { a: #, b: a }"),
        ("match", "", "let x# = match e { E.A(v) => v, E.B => # }"),
        ("if_let", "", "if let Some(v) = Some(#) { let y = v }"),
        ("for", "", "let x# = a\n  for v in xs { let y = v }"),
        ("tuple", "", "let (x#, y#) = (a, #)"),
        ("nested_calls", "", "let x# = add(#, add(a, add(#, a)))"),
        ("named", "", "let x# = add(b: a, a: #)"),
        (
            "generic",
            "",
            "let x# = Some(a).map(fn(v) { v + # }).unwrap_or(0)",
        ),
        ("method", "", "let x# = p.sum()"),
        ("index", "", "let x# = xs[#]"),
        ("question", "", "let x# = may(#)?"),
    ]);
}

/// Lookups by name inside one function: an early name below many others, and
/// names that shadow, that a block hides again or that a closure captures.
#[test]
fn scopes_scale_linearly() {
    check(&[
        ("lets_early", "", "let x# = p.a + xs[0] + a"),
        ("lets_shadow", "", "let a = a + #"),
        (
            "lets_block",
            "",
            "let x# = { let y = a\n let z = y\n z + # }",
        ),
        (
            "lets_closure",
            "",
            "let x# = fn(v: Int) { let w = v + a\n w }",
        ),
        ("lets_nested", "", "let mut x# = None\n x# = Some(a)"),
    ]);
}

/// Declarations and statements that have nothing to do with each other. A
/// search through all declarations at each use multiplies the two.
#[test]
fn combined_shapes_scale_linearly() {
    const ADDS: &str = "struct T# { a: Int }
impl Add for T# { type Output = T#\n fn add(self: Self, rhs: Self) -> Self { T# { a: self.a + rhs.a } } }";
    const TRAITS: &str = "trait T# { fn t#(self: Self) -> Int }
impl T# for P { fn t#(self: Self) -> Int { self.a } }";
    check(&[
        (
            "defaults_impls",
            "fn d#(a: Int = #) -> Int { a }
struct T# { a: Int }
impl T# { fn g(self: Self, o: Option[Self] = None) -> Int { self.a } }",
            "",
        ),
        ("map_push", "", "m[0] .= push(#)"),
        ("map_named", "", "m[add(b: 0, a: 0)] .= concat([may(#)?])"),
        ("reassign_named", "", "q .= mix(b: a, a: may(#)?)"),
        ("compound_impls", ADDS, "q += p"),
        ("compound_int", ADDS, "let mut y# = a\n y# += #"),
        (
            "traits_types",
            "struct S# { a: Int }
trait T# { fn t#(self: Self) -> Int }
impl T# for S# { fn t#(self: Self) -> Int { self.a } }
fn u#(s: S#) -> Int { s.t#() }",
            "",
        ),
        (
            "traits_super",
            "trait T#: Base { fn t#(self: Self) -> Int }
impl T# for P { fn t#(self: Self) -> Int { self.a } }",
            "",
        ),
        ("traits_calls", TRAITS, "let x# = T#.t#(p) + p.t#()"),
        ("traits_operator", TRAITS, "q += p + p"),
        (
            "traits_bounded_calls",
            "trait T#[A] { type Out\n fn t#(self: Self, a: A) -> Self.Out }
impl T#[Int] for P { type Out = Int\n fn t#(self: Self, a: Int) -> Int { a } }
fn u#[X: T#[Int, Out = Int]](x: X) -> Int { x.t#(1) }
fn v#[X: T#[Int]](x: X) -> X.Out { x.t#(1) }",
            "let x# = u#(p) + v#(p) + p.t#(#)",
        ),
        (
            "traits_generic",
            "trait T#[A] { fn t#(self: Self, a: A) -> A { a } }
impl T#[Int] for P {}
fn u#(p: P) -> Int { p.t#(1) }",
            "",
        ),
        (
            "effects",
            "effect Q#() -> Int\nfn u#() -> Int effects { Q# } { Q#() }",
            "",
        ),
        (
            "traits_bound",
            "trait T# { fn t#(self: Self) -> Int }
fn u#[X: T#](x: X, y: dyn T#) -> Int { x.t#() + y.t#() }",
            "",
        ),
    ]);
}

/// #842: reading each local used to retain every root signature in the
/// package. Lower through Core so we measure the lookup after type checking.
#[test]
fn local_reads_do_not_scan_all_functions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("locals.shiki");
    let found = superlinear("local reads", true, |n| {
        let mut src = String::new();
        for i in 0..n {
            writeln!(src, "fn f{i}(x: Int) -> Int {{ x }}").unwrap();
        }
        let values = vec!["a"; 2 * n].join(", ");
        writeln!(src, "fn main() {{\n  let a = 1\n  let _ = [{values}]\n}}").unwrap();
        fs::write(&path, src).unwrap();
        counts(
            Command::new(compiler())
                .args(["build", "--target", "native", "--emit", "core"])
                .arg(&path),
        )
    });
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// The gate must reject the defect it exists for: a state that is kept while
/// its successor is built makes every append copy the whole array.
#[test]
fn the_gate_rejects_a_kept_state() {
    const PROGRAM: &str = r#"struct St { items: Array[Int], strict: Bool }
fn step(st: St, i: Int) -> Result[St, String] {
  if i < 0 { return Err("negative") }
  Ok(St { items: st.items.push(i), ..st })
}
fn recover(st: St) -> St { St { strict: false, ..st } }
fn moved(st: St, i: Int) -> Result[St, String] { Ok(step(st, i)?) }
fn kept(st: St, i: Int) -> Result[St, String] {
  match step(st, i) {
    Ok(next) => if st.items.len() == next.items.len() { Ok(recover(st)) } else { Ok(next) },
    Err(_) => Ok(recover(st)),
  }
}
fn main() -> Result[Unit, String] effects { Console } {
  let mut st = St { items: [], strict: true }
  for i in 0..<COUNT { st = STEP(st, i)? }
  println(st.items.len())
  Ok(())
}
"#;
    let dir = tempfile::tempdir().unwrap();
    let measure = |step: &str, n: usize| {
        let source = dir.path().join(format!("{step}_{n}.shiki"));
        let exe = dir.path().join(format!("{step}_{n}.exe"));
        let text = PROGRAM
            .replace("COUNT", &n.to_string())
            .replace("STEP", step);
        fs::write(&source, text).unwrap();
        let output = Command::new(compiler())
            .args(["build", "--target", "native"])
            .arg(&source)
            .arg("-o")
            .arg(&exe)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        counts(&mut Command::new(&exe))
    };
    assert_eq!(
        superlinear("moved", false, |n| measure("moved", n)),
        Vec::<String>::new()
    );
    let found = superlinear("kept", false, |n| measure("kept", n));
    assert!(
        found.iter().any(|line| line.contains("copy_bytes")),
        "{found:?}"
    );
}

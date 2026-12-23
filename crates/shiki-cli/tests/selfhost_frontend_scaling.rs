//! The work of the Stage 2 frontend grows linearly with its input (ADR 0366,
//! issue #655).
//!
//! The gate reads the counters of the native runtime, never a clock: the
//! same compiler and source always give the same numbers on every machine.
//! For sizes N, 2N and 4N it compares the two increments
//! `(c(4N) - c(2N)) / (c(2N) - c(N))`, which cancels the fixed cost of
//! starting the compiler. Linear work gives 2 and quadratic work gives 4.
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
/// Every shape stayed at or below 2.2 when the gate was added. Each shape
/// that was quadratic before had a counter at 3.1 or above.
const LIMIT: f64 = 2.5;
/// Instructions, allocations and copied bytes, including copy-on-write.
const COUNTERS: [&str; 3] = ["opcode_count", "alloc_count", "copy_bytes"];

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

fn counts(command: &mut Command) -> [f64; 3] {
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
    COUNTERS.map(|name| {
        line.split_whitespace()
            .find_map(|field| field.strip_prefix(name)?.strip_prefix('='))
            .unwrap_or_else(|| panic!("no {name} in {line}"))
            .parse()
            .unwrap()
    })
}

/// One line per counter that grows faster than `LIMIT`.
fn superlinear(name: &str, measure: impl Fn(usize) -> [f64; 3]) -> Vec<String> {
    let [a, b, c] = [N, 2 * N, 4 * N].map(measure);
    let mut found = Vec::new();
    // A counter may stay constant, but then the instructions show the size.
    assert!(b[0] > a[0], "{name}: the work does not depend on N");
    let mut report = format!("{name}:");
    for (i, counter) in COUNTERS.iter().enumerate() {
        let ratio = (c[i] - b[i]) / (b[i] - a[i]).max(1.0);
        write!(report, " {counter} x{ratio:.2}").unwrap();
        if ratio > LIMIT {
            found.push(format!(
                "{name}: {counter} grows x{ratio:.2} when N doubles ({} -> {} -> {})",
                a[i], b[i], c[i]
            ));
        }
    }
    println!("{report}");
    found
}

const HEADER: &str = "struct P { a: Int, b: Int }
enum E { A(Int), B }
fn add(a: Int, b: Int = 2) -> Int { a + b }
fn may(a: Int) -> Result[Int, String] { Ok(a) }
impl P { fn sum(self: Self) -> Int { self.a + self.b } }
fn main() {}
";

/// `line` once per declaration of a module; `#` is its number.
fn items(line: &str, n: usize) -> String {
    let mut out = HEADER.to_owned();
    for i in 0..n {
        out.push_str(&line.replace('#', &i.to_string()));
        out.push('\n');
    }
    out
}

/// `line` once per statement of one function.
fn body(line: &str, n: usize) -> String {
    let mut out = HEADER.to_owned();
    out.push_str("fn f(a: Int, p: P, xs: Array[Int], e: E) -> Result[Int, String] {\n");
    for i in 0..n {
        writeln!(out, "  {}", line.replace('#', &i.to_string())).unwrap();
    }
    out.push_str("  Ok(0)\n}\n");
    out
}

/// A name, `items` or `body`, and the repeated line.
type Shape = (&'static str, fn(&str, usize) -> String, &'static str);

fn check(shapes: &[Shape]) {
    let dir = tempfile::tempdir().unwrap();
    let mut found = Vec::new();
    for (name, build, line) in shapes {
        found.extend(superlinear(name, |n| {
            let path = dir.path().join(format!("{name}_{n}.shiki"));
            fs::write(&path, build(line, n)).unwrap();
            counts(Command::new(compiler()).arg("check").arg(&path))
        }));
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// The shapes of issue #655.
#[test]
fn module_shapes_scale_linearly() {
    check(&[
        ("call", items, "fn f#(a: Int) -> Int { add(a, #) }"),
        ("struct", items, "struct S# { a: Int, b: String }"),
        (
            "arith",
            items,
            "fn f#(a: Int) -> Int { (a + #) * 3 - a / 2 }",
        ),
        (
            "ifelse",
            items,
            "fn f#(a: Int) -> Int { if a > # { a } else if a < 0 { 0 } else { # } }",
        ),
        (
            "loop",
            items,
            "fn f#(a: Int) -> Int { let mut s = 0\n  for i in 0..<a { s += i }\n  s }",
        ),
        ("lets", body, "let x# = a + #"),
    ]);
}

#[test]
fn declarations_scale_linearly() {
    check(&[
        ("consts", items, "const C#: Int = #"),
        ("defaults", items, "fn f#(a: Int) -> Int { add(a) }"),
        (
            "impls",
            items,
            "impl P { fn m#(self: Self) -> Int { self.a + # } }",
        ),
        ("tests", items, "@test\nfn t#() { assert add(#, 1) > # }"),
        (
            "traits",
            items,
            "struct T# { a: Int }\nimpl Add for T# { fn add(self: Self, rhs: Self) -> Self { T# { a: self.a + rhs.a } } }",
        ),
    ]);
}

/// Every statement binds a name or extends the state of one function.
#[test]
fn long_functions_scale_linearly() {
    check(&[
        ("field", body, "let x# = p.a"),
        ("record", body, "let x# = P { a: #, b: a }"),
        ("match", body, "let x# = match e { E.A(v) => v, E.B => # }"),
        ("if_let", body, "if let Some(v) = Some(#) { let y = v }"),
        ("for", body, "let x# = a\n  for v in xs { let y = v }"),
        ("tuple", body, "let (x#, y#) = (a, #)"),
        ("nested_calls", body, "let x# = add(#, add(a, add(#, a)))"),
        ("named", body, "let x# = add(b: a, a: #)"),
        (
            "generic",
            body,
            "let x# = Some(a).map(fn(v) { v + # }).unwrap_or(0)",
        ),
        ("method", body, "let x# = p.sum()"),
        ("index", body, "let x# = xs[#]"),
        ("question", body, "let x# = may(#)?"),
    ]);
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
    Ok(next) => Ok(next),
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
        superlinear("moved", |n| measure("moved", n)),
        Vec::<String>::new()
    );
    let found = superlinear("kept", |n| measure("kept", n));
    assert!(
        found.iter().any(|line| line.contains("copy_bytes")),
        "{found:?}"
    );
}

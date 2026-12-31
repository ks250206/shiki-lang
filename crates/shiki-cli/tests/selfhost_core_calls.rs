//! Calls of the standard library that Stage 2 lowered on some targets only
//! (Issues #1112, #1113, #1152 and #1153). A program with syntax that only
//! Stage 2 reads has no evaluator to fall back to, so each target must run it.
#![cfg(not(target_family = "wasm"))]

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// `""` is `shiki run` without a target.
const TARGETS: [&str; 7] = ["", "interpreter", "jit", "native", "js", "wasm-gc", "wasm"];

/// Only Stage 2 reads this declaration of an effect.
const EFFECT: &str = "effect E { fn ping() -> Int }\n";

/// The Stage 2 binary beside a host that embeds none.
fn stage2() -> Option<Option<PathBuf>> {
    if cfg!(shiki_embedded_stage2) {
        return Some(None);
    }
    let found = std::env::var_os("SHIKI_TEST_STAGE2")
        .or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"))
        .map(|s| Some(fs::canonicalize(s).expect("Stage 2 binary path")));
    assert!(
        found.is_some() || std::env::var_os("SHIKI_REQUIRE_STAGE2_TESTS").is_none(),
        "SHIKI_REQUIRE_STAGE2_TESTS is set but no Stage 2 binary is configured"
    );
    found
}

fn shiki(dir: &Path, stage: Option<&Path>, args: &[&str]) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_shiki"));
    c.current_dir(dir).args(args);
    for key in ["SHIKI_PIPELINE", "SHIKI_FRONTEND", "SHIKI_TEST_EMITTER"] {
        c.env_remove(key);
    }
    if let Some(stage) = stage {
        c.env("SHIKI_STAGE2_BIN", stage);
    }
    c.output().unwrap()
}

/// Run `source` on each of `targets` at once and compare the standard output.
fn check(source: &str, expected: &str, targets: &[&str]) {
    let Some(stage) = stage2() else { return };
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    let wasmtime = Command::new("wasmtime").arg("--version").output().is_ok();
    std::thread::scope(|scope| {
        for &target in targets {
            if target == "wasm" && !wasmtime {
                assert!(std::env::var_os("SHIKI_REQUIRE_WASI").is_none());
                continue;
            }
            let (dir, stage) = (dir.path(), stage.as_deref());
            scope.spawn(move || {
                let mut args = vec!["run", "main.shiki"];
                if !target.is_empty() {
                    args.extend(["--target", target]);
                }
                let out = shiki(dir, stage, &args);
                let stderr = String::from_utf8_lossy(&out.stderr);
                assert!(out.status.success(), "{target:?}: {stderr}");
                assert_eq!(
                    String::from_utf8_lossy(&out.stdout),
                    expected,
                    "{target:?}: {stderr}"
                );
            });
        }
    });
}

/// Issue #1112. `EnumSet` and `EnumMap` keep the order of the declaration,
/// but the keys of a `Map` have the order of their names.
#[test]
fn enum_collections_beside_an_effect() {
    let source = format!(
        "{EFFECT}{}",
        r#"
@derive(Eq, Hash)
enum Color { Red, Green, Blue }

fn main() effects { Console } {
  let v = E.handle(fn() effects { E } { E.ping() }, { ping: fn() { 1 } })
  let s = EnumSet.empty().insert(Color.Blue).insert(Color.Red)
  let m = EnumMap.filled(0).set(Color.Green, 9)
  println(v.to_string() + ":" + s.len().to_string() + ":" + m.get(Color.Green).to_string())
  println(s)
  println((Some(s.remove(Color.Red)), m))
  for c in s { println(c) }
  println(s == EnumSet.empty().insert(Color.Red).insert(Color.Blue))
  println(s == EnumSet.empty().insert(Color.Red))
  println((s.contains(Color.Green), s.contains(Color.Blue), s.is_empty()))
  let ordered = Set.new().insert(1).insert(2)
  println(ordered == Set.new().insert(2).insert(1))
  println(Map.from([(Color.Red, 1), (Color.Green, 2), (Color.Blue, 3)]))
}
"#
    );
    let expected = concat!(
        "1:2:9\n",
        "EnumSet{Red, Blue}\n",
        "(Some(EnumSet{Blue}), EnumMap{Red: 0, Green: 9, Blue: 0})\n",
        "Red\nBlue\ntrue\nfalse\n(false, true, false)\ntrue\n",
        "Map{Blue: 3, Green: 2, Red: 1}\n",
    );
    check(&source, expected, &TARGETS);
}

/// Issue #1112. The interpreter reads the shelf of native providers.
#[test]
fn standard_modules_beside_an_effect() {
    let program = |import: &str, body: &str| {
        format!(
            "import {import}\n{EFFECT}fn main() effects {{ Console }} {{\n  println(E.handle(fn() effects {{ E }} {{ E.ping() }}, {{ ping: fn() {{ 1 }} }}))\n  {body}\n}}\n"
        )
    };
    check(
        &program(
            "std.markdown",
            r##"println(markdown.to_html("# Hi\n\n*there* <b>"))"##,
        ),
        "1\nOk(\"<h1>Hi</h1>\\n<p><em>there</em> &lt;b&gt;</p>\")\n",
        &TARGETS,
    );
    check(
        &program(
            "std.xml",
            r#"println(xml.parse("<a b=\"1\"><c>é</c></a>").is_ok())"#,
        ),
        "1\ntrue\n",
        &TARGETS,
    );
}

/// Issue #1113. The unqualified byte conversions and all of their errors.
#[test]
fn builtin_bytes_beside_an_effect() {
    let source = format!(
        "{EFFECT}{}",
        r#"
fn main() effects { Console } {
  let v = E.handle(fn() effects { E } { E.ping() }, { ping: fn() { 7 } })
  let bs = Bytes.utf8("aé雪🎉").unwrap()
  println(v.to_string() + ":" + bs.len().to_string())
  println(Bytes.from_utf8(bs))
  println(Bytes.from_utf8([255, 1]))
  println(Bytes.from_utf8([256]))
  println(Bytes.from_latin1([255, 65]))
  println(Bytes.from_latin1([-1]))
}
"#
    );
    let expected = concat!(
        "7:10\nOk(\"aé雪🎉\")\nErr(\"invalid UTF-8\")\nErr(\"byte outside 0..255\")\n",
        "Ok(\"ÿA\")\nErr(\"byte outside 0..255\")\n",
    );
    check(&source, expected, &TARGETS);
}

/// Issue #1113. Nested handlers, a clause that prints, a value that holds a
/// function, and a mutable local across `defer`.
#[test]
fn console_handlers_beside_an_effect() {
    let source = format!(
        "{EFFECT}{}",
        r#"
struct P { x: F32, f: fn(Int) -> Int, xs: Array[Int] }

fn noisy(n: Int) -> Int effects { Console } {
  let mut k = n
  defer { println("bye") }
  k = k + 1
  print(k)
  eprintln("e")
  k
}

fn pure() -> String { Console.capture(fn() effects { Console } { noisy(3) }).1 }

fn main() effects { Console } {
  let (_, out) = Console.capture(fn() effects { Console } {
    let v = E.handle(fn() effects { E } { E.ping() }, { ping: fn() { 7 } })
    print(v.to_string())
  })
  println("cap=" + out)
  let (n, all) = Console.capture(fn() effects { Console } {
    let (m, inner) = Console.capture(fn() effects { Console } { noisy(1) })
    println(inner.len())
    Console.handle(fn() effects { Console } {
      print(1.5f32)
      println([1.0, 2.0])
      println(P { x: 0.1f32, f: fn(i: Int) { i }, xs: [1] })
    }, fn(t: String) effects { Console } { print("<" + t + ">") })
    m
  })
  println((n, all))
  println(pure().len())
}
"#
    );
    let expected = concat!(
        "cap=7\n",
        r#"(2, "7\n<1.5><[1, 2]\n><P { f: <function>, x: 0.1, xs: [1] }\n>")"#,
        "\n7\n",
    );
    check(&source, expected, &TARGETS);
}

/// Spaces around the dot of a path change nothing.
#[test]
fn console_handlers_with_spaces_in_their_path() {
    let source = format!(
        "{EFFECT}{}",
        r#"
fn main() effects { Console } {
  let (n, text) = Console . capture(fn() effects { Console } { print("a"); 3 })
  println((n, text))
  Console .handle(fn() effects { Console } { print("b") }, fn(t: String) effects { Console } { println("<" + t + ">") })
}
"#
    );
    check(&source, "(3, \"a\")\n<b>\n", &TARGETS);
}

/// A program with console handlers keeps the empty effect rows of its other
/// functions, which differentiation requires. Core JS has no `grad`.
#[test]
fn gradients_beside_a_console_handler() {
    let source = r#"
fn square(x: F64) -> F64 { x * x }

fn main() effects { Console } {
  println(Console.capture(fn() effects { Console } { println(3.0.grad(square)) }))
  println(3.0.grad(square))
}
"#;
    let source = format!("{EFFECT}{source}");
    let targets = TARGETS.map(|t| if t == "js" { "" } else { t });
    check(&source, "((), \"Ok(6)\\n\")\nOk(6)\n", &targets);
}

/// Issue #1152. `Tensor` with a numeric import runs in the Core VM. Its shelf
/// needs the modules whose calls no evaluator of Core has.
#[test]
fn linear_solvers_beside_a_tensor() {
    let source = r#"
import std.linalg
import std.numpy as np

fn main() -> Result[Unit, String] effects { Console } {
  let a = np.array([4.0, 1.0, 1.0, 3.0], [2, 2])?
  let b = np.array([1.0, 2.0], [2])?
  let x = np.solve(a, b)?.to_values()
  println(x.len())
  println((x[0] * 11.0 - 1.0).abs() < 1e-9 && (x[1] * 11.0 - 7.0).abs() < 1e-9)
  let singular = np.array([1.0, 2.0, 2.0, 4.0], [2, 2])?
  println(np.solve(singular, b))
  println(np.least_squares(np.array([1.0, 0.0, 0.0, 2.0], [2, 2])?, b)?.to_values())
  println(linalg.det(linalg.from_rows([[4.0, 1.0], [1.0, 3.0]])?)?)
  let t = Tensor[F64, 2, 2]([1.0, 2.0, 3.0, 4.0])
  println(t.sum().to_string())
  println(Console.capture(fn() effects { Console } { print(t.sum()) }).1.len())
  Ok(())
}
"#;
    let expected = "2\ntrue\nErr(\"rank-deficient linear system\")\n[1, 1]\n11\n10\n2\n";
    // WASI links a provider module that only a release build has.
    check(source, expected, &TARGETS[..6]);
    // Only Stage 2 reads this one, so JS has no other compiler to try either.
    let ping = "  println(E.handle(fn() effects { E } { E.ping() }, { ping: fn() { 1 } }))\n";
    let main = "fn main() -> Result[Unit, String] effects { Console } {\n";
    let source = source.replace(main, &format!("{EFFECT}{main}{ping}"));
    check(&source, &format!("1\n{expected}"), &TARGETS[..6]);
}

/// Issue #1152. Core JS runs the rest of the linear algebra too, with the
/// results and the errors of the interpreter.
#[test]
fn linear_algebra_beside_an_effect() {
    let source = format!(
        "import std.linalg\nimport std.sparse\n{EFFECT}{}",
        r#"
fn close(xs: Array[F64], ys: Array[F64]) -> Bool {
  xs.len() == ys.len() && xs.zip(ys).iter().all(fn(p: (F64, F64)) { (p.0 - p.1).abs() < 1e-9 })
}

fn main() -> Result[Unit, String] effects { Console } {
  println(E.handle(fn() effects { E } { E.ping() }, { ping: fn() { 1 } }))
  let x = [1.0 / 11.0, 7.0 / 11.0]
  let b = [1.0, 2.0]
  let s = sparse.coo(2, 2, [0, 0, 1, 1], [0, 1, 0, 1], [4.0, 1.0, 1.0, 3.0])?
  println(sparse.mul(s, b)?)
  println((close(sparse.solve(s, b)?, x), close(sparse.solve_spd(s, b)?, x)))
  println(close(sparse.cg(s, b, 1e-12, 50, sparse.Preconditioner.Jacobi)?.x, x))
  println(close(sparse.tridiagonal([1.0], [4.0, 3.0], [1.0], b)?, x))
  println(sparse.tridiagonal([1.0], [4.0], [1.0], [1.0]))
  println(sparse.coo(2, 2, [0, 5], [0, 1], b).map(fn(a: sparse.CSR) { sparse.parts(a).0 }))
  let a = linalg.from_rows([[2.0, 1.0], [1.0, 2.0]])?
  println(close(linalg.svd(a)?.s, [3.0, 1.0]))
  println(linalg.eigvals(a)?.len())
  Ok(())
}
"#
    );
    let expected = concat!(
        "1\n[6, 7]\n(true, true)\ntrue\ntrue\n",
        "Err(\"expected tridiagonal lengths n-1,n,n-1 and n\")\n",
        "Err(\"row outside sparse matrix\")\ntrue\n2\n",
    );
    check(&source, expected, &TARGETS[..6]);
}

/// Issue #1153. Every lossless source of `F64.from`, `F32.from` and
/// `String.from`.
#[test]
fn lossless_conversions_of_narrow_values() {
    let source = r#"
fn main() effects { Console } {
  let x = 1.5f32
  let y: F64 = F64.from(x)
  println(y.to_string())
  println(F64.from(0.1.to_f32()))
  println((F64.from(0.1.to_f16()), F64.from(0.1.to_bf16())))
  println((F32.from(0.1.to_f16()), F32.from(0.1.to_bf16())))
  println((F64.from(-0.0.to_f32()), F64.from((1.0 / 0.0).to_f32()), F64.from((0.0 / 0.0).to_f32())))
  println(String.from('é'))
  let i: I8 = -5
  println((Int.from(i), F64.from(i), F64.from(U32.MAX)))
}
"#;
    let expected = concat!(
        "1.5\n0.10000000149011612\n(0.0999755859375, 0.10009765625)\n",
        "(0.099975586, 0.100097656)\n(-0, inf, NaN)\né\n(-5, -5, 4294967295)\n",
    );
    check(source, expected, &TARGETS);
}

/// Issue #1113. A native build recommends `shiki run` only when that route
/// has not refused the same program.
#[test]
fn native_recommends_run_only_where_it_can_help() {
    let Some(stage) = stage2() else { return };
    let source = r#"
async fn speak() -> Int effects { Async, Console } {
  println("hello")
  3
}

async fn main() effects { Async, Console } {
  println(await Console.capture(speak()))
}
"#;
    let dir = tempfile::tempdir().unwrap();
    let advice = "`shiki run` can still run this program";
    for (source, helps) in [
        (source.to_owned(), true),
        (format!("{EFFECT}{source}"), false),
    ] {
        fs::write(dir.path().join("main.shiki"), source).unwrap();
        let native = ["build", "main.shiki", "--target", "native", "-o", "app"];
        let built = shiki(dir.path(), stage.as_deref(), &native);
        let stderr = String::from_utf8_lossy(&built.stderr);
        assert_eq!(built.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains("SHK-B001"), "{stderr}");
        assert_eq!(stderr.contains(advice), helps, "{stderr}");
        assert!(!dir.path().join("app").exists());
        let ran = shiki(dir.path(), stage.as_deref(), &["run", "main.shiki"]);
        assert_eq!(ran.status.success(), helps, "{ran:?}");
    }
}

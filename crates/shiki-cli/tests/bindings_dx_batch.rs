//! Issues #1139 and #1124: compact bindings, diagnostics that name the fix
//! and small standard library additions. Each frontend this build can run
//! must give the same result.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use tempfile::TempDir;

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

struct Case {
    dir: TempDir,
    stage0: bool,
}

impl Case {
    fn each(source: &str, check: impl Fn(&Self)) {
        for stage0 in [true, false] {
            if stage0 || stage2().is_some() {
                let case = Self {
                    dir: tempfile::tempdir().unwrap(),
                    stage0,
                };
                fs::write(case.dir.path().join("case.shiki"), source).unwrap();
                check(&case);
            }
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.current_dir(self.dir.path())
            .env("SHIKI_CACHE_DIR", self.dir.path().join("cache"))
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_STAGE2_BIN");
        // JS has one frontend since ADR 0464. Keep the seed pass for
        // every other target, including both capacity trap cases.
        if self.stage0 && !args.windows(2).any(|a| a == ["--target", "js"]) {
            cmd.env("SHIKI_FRONTEND", "stage0");
        } else if let Some(Some(bin)) = stage2() {
            cmd.env("SHIKI_STAGE2_BIN", bin);
        }
        cmd.args(args).output().unwrap()
    }

    fn succeed(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "stage0={} {args:?} {out:?}",
            self.stage0
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn fail(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            !out.status.success(),
            "stage0={} {args:?} {out:?}",
            self.stage0
        );
        String::from_utf8(out.stderr).unwrap()
    }
}

/// `expected` ends a line of the report, or `...` stands for the rest of it.
fn diagnoses(source: &str, expected: &str) {
    Case::each(source, |c| {
        for args in [
            &["check", "case.shiki"][..],
            &["check", "--all", "case.shiki"],
        ] {
            let err = c.fail(args);
            assert!(
                err.lines().any(|l| match expected.strip_suffix("...") {
                    Some(start) => l.contains(start),
                    None => l.ends_with(expected),
                }),
                "stage0={} {args:?}\nexpected: {expected}\n{err}",
                c.stage0
            );
        }
    });
}

#[test]
fn complex_parts_are_methods() {
    for (body, expected) in [
        (
            "z.re",
            "[SHK-T001]: Complex[F64] has no field 're'; call .real()",
        ),
        (
            "z.im",
            "[SHK-T001]: Complex[F64] has no field 'im'; call .imag()",
        ),
        (
            "z.foo",
            "[SHK-T001]: Complex[F64] has no field 'foo'; its parts are .real() and .imag()",
        ),
        (
            "z.re()",
            "[SHK-T001]: no method 're' on Complex[F64]; did you mean 'real'?",
        ),
        (
            "z.im()",
            "[SHK-T001]: no method 'im' on Complex[F64]; did you mean 'imag'?",
        ),
    ] {
        diagnoses(
            &format!("fn f(z: Complex[F64]) -> F64 {{ {body} }}\nfn main() {{}}\n"),
            expected,
        );
    }
}

#[test]
fn a_call_does_not_mean_a_private_field() {
    for (body, expected) in [
        (
            "iv.low()",
            "[SHK-N001]: no method 'low' on Interval; did you mean 'lower'?",
        ),
        (
            "iv.high()",
            "[SHK-N001]: no method 'high' on Interval; did you mean 'upper'?",
        ),
        ("iv.low", "[SHK-N004]: field 'low' is private"),
    ] {
        diagnoses(
            &format!(
                "import std.exact\nfn f(iv: exact.Interval) -> F64 {{ {body} }}\nfn main() {{}}\n"
            ),
            expected,
        );
    }
}

#[test]
fn private_fields_of_a_user_module() {
    let library = "module gauge\npub struct Gauge { width: Int, action: fn(Int) -> Int }\nimpl Gauge {\n  pub fn widths(self: Self) -> Int { self.width }\n  fn widthy(self: Self) -> Int { self.width }\n}\n";
    for (body, expected) in [
        (
            "g.width()",
            "[SHK-N001]: no method 'width' on Gauge; did you mean 'widths'?",
        ),
        ("g.width", "[SHK-N004]: field 'width' is private"),
        // The field holds a function, so the call does mean it.
        ("g.action(1)", "[SHK-N004]: field 'action' is private"),
    ] {
        let source =
            format!("import gauge\nfn f(g: gauge.Gauge) -> Int {{ {body} }}\nfn main() {{}}\n");
        Case::each(&source, |c| {
            fs::write(c.dir.path().join("gauge.shiki"), library).unwrap();
            let err = c.fail(&["check", "case.shiki"]);
            assert!(
                err.lines().any(|l| l.ends_with(expected)),
                "stage0={}\nexpected: {expected}\n{err}",
                c.stage0
            );
        });
    }
}

#[test]
fn derive_errors_name_a_struct_variant_as_written() {
    for (source, expected) in [
        (
            "@derive(Eq, Ord)\npub enum Payload { Empty, Metric { tags: Array[String] } }\nfn main() {}\n",
            "cannot derive Ord for Payload.Metric: 'tags' has type Array[String], which does not implement Ord",
        ),
        (
            "@derive(Eq, Hash)\npub enum Payload { Empty, Metric { w: F64 } }\nfn main() {}\n",
            "cannot derive Hash for Payload.Metric: 'w' has type F64...",
        ),
        (
            "@derive(Ord)\npub enum Payload { Empty, Metric { n: Int } }\nfn main() {}\n",
            "Ord requires Eq; add @derive(Eq) to Payload",
        ),
    ] {
        diagnoses(source, expected);
    }
}

/// `left` is a complete expression, so the next line cannot start with `+`.
fn a_line_after_a_literal_cannot_add(left: &str) {
    diagnoses(
        &format!("fn f(n: Int) {{\n  let s = {left}\n    + \"x\"\n}}\nfn main() {{}}\n"),
        "[SHK-P001]: expected expression; '+' cannot start a line, put it at the end of the previous line",
    );
}

// Stage 0 takes seconds for a file with an f-string, so each has its own test.
#[test]
fn a_leading_operator_after_an_interpolated_string_names_its_place() {
    a_line_after_a_literal_cannot_add("f\"v={n}\"");
}

#[test]
fn a_leading_operator_after_an_f_string_without_fields_names_its_place() {
    a_line_after_a_literal_cannot_add("f\"v\"");
}

#[test]
fn a_leading_binary_operator_names_its_place() {
    for operator in [
        "+", "*", "/", "%", "&&", "||", "==", "!=", "<", ">", "<=", ">=", "|>",
    ] {
        diagnoses(
            &format!(
                "fn f(a: Int, b: Int) -> Int {{\n  let s = a // first\n\n    {operator} b\n  s\n}}\nfn main() {{}}\n"
            ),
            &format!(
                "[SHK-P001]: expected expression; '{operator}' cannot start a line, put it at the end of the previous line"
            ),
        );
    }
    for left in ["\"v\"", "'v'", "1", "1.5", "true", "[n]"] {
        a_line_after_a_literal_cannot_add(left);
    }
    // Nothing stands before the operator.
    diagnoses(
        "fn f(a: Int) -> Int {\n  + a\n}\nfn main() {}\n",
        "[SHK-P001]: expected expression",
    );
    // `-` and `!` start an expression of their own.
    Case::each(
        "fn f(a: Int) -> Int {\n  let s = a\n  -s\n}\nfn g(a: Bool) -> Bool {\n  let s = a\n  !s\n}\nfn main() effects { Console } { println((f(2), g(true))) }\n",
        |c| assert_eq!(c.succeed(&["run", "case.shiki"]), "(-2, false)\n"),
    );
}

#[test]
fn array_with_capacity_is_an_empty_array_on_every_target() {
    let source = r#"fn fill[T](n: Int, x: T) -> Array[T] {
  let mut xs: Array[T] = Array.with_capacity(n)
  for _ in 0..<n + 1 { xs = xs.push(x) }
  xs
}
fn main() effects { Console } {
  let empty = Array.with_capacity[F64](8)
  println((empty.len(), empty == [], Array.with_capacity[Int](0).is_empty()))
  println((fill(2, 7), fill(1, "a"), fill(1, 0.5), fill(1, true)))
  let base: Array[Int] = Array.with_capacity(4)
  let a = base.push(1)
  let b = base.push(2)
  println((base, a, b))
}
"#;
    let failing = "fn main() effects { Console } {\n  let n = {n}\n  println(Array.with_capacity[Int](n).len())\n}\n";
    let targets = ["interpreter", "native", "js", "wasm", "wasm-gc"];
    Case::each(source, |c| {
        std::thread::scope(|s| {
            for target in targets {
                s.spawn(move || {
                    let out = c.succeed(&["run", "case.shiki", "--target", target]);
                    assert_eq!(
                        out,
                        "(0, true, true)\n([7, 7, 7], [\"a\", \"a\"], [0.5, 0.5], [true, true])\n([], [1], [2])\n",
                        "stage0={} {target}",
                        c.stage0
                    );
                });
            }
        });
        for (name, n) in [("low.shiki", "-1"), ("high.shiki", "16777217")] {
            fs::write(c.dir.path().join(name), failing.replace("{n}", n)).unwrap();
            std::thread::scope(|s| {
                for target in targets {
                    s.spawn(move || {
                        let err = c.fail(&["run", name, "--target", target]);
                        assert!(
                            err.contains("[SHK-R007]: invalid array length: expected 0..=16777216"),
                            "stage0={} {target} {n}\n{err}",
                            c.stage0
                        );
                    });
                }
            });
        }
    });
}

#[test]
fn integer_bytes_and_the_spatial_grid_alias() {
    let source = r#"import std.bytes as bytes
import std.geometry as geo
fn main() effects { Console } {
  for n in [-32768, -2, 0, 32767] {
    let le = bytes.i16_to_le(n).unwrap()
    let be = bytes.i16_to_be(n).unwrap()
    println((le, be == le.reverse(), bytes.i16_from_le(le) == Ok(n), bytes.i16_from_be(be) == Ok(n)))
  }
  println((bytes.i16_to_le(32768), bytes.i16_to_be(-32769), bytes.i16_from_le([1])))
  for n in [0, 258, 9223372036854775807] {
    let le = bytes.u64_to_le(n).unwrap()
    let be = bytes.u64_to_be(n).unwrap()
    println((le, be == le.reverse(), bytes.u64_from_le(le) == Ok(n), bytes.u64_from_be(be) == Ok(n)))
  }
  println((bytes.u64_to_le(-1), bytes.u64_to_be(-1)))
  let high = [0, 0, 0, 0, 0, 0, 0, 128]
  println((bytes.u64_from_le(high), bytes.u64_from_be(high.reverse()), bytes.u64_from_be([1, 2]), bytes.u64_from_le([256, 0, 0, 0, 0, 0, 0, 0])))
  let points = [geo.vec3(0.0, 0.0, 0.0), geo.vec3(5.0, 5.0, 5.0)]
  println(geo.spatial_grid_3d(points, 1.0) == geo.spatial_grid3d(points, 1.0))
}
"#;
    let expected = "([0, 128], true, true, true)
([254, 255], true, true, true)
([0, 0], true, true, true)
([255, 127], true, true, true)
(Err(\"i16 out of range\"), Err(\"i16 out of range\"), Err(\"expected 2 bytes for i16\"))
([0, 0, 0, 0, 0, 0, 0, 0], true, true, true)
([2, 1, 0, 0, 0, 0, 0, 0], true, true, true)
([255, 255, 255, 255, 255, 255, 255, 127], true, true, true)
(Err(\"u64 out of range\"), Err(\"u64 out of range\"))
(Err(\"u64 does not fit in Int\"), Err(\"u64 does not fit in Int\"), Err(\"expected 8 bytes for u64\"), Err(\"byte outside 0..255\"))
true
";
    Case::each(source, |c| {
        std::thread::scope(|s| {
            for target in ["interpreter", "native", "js"] {
                s.spawn(move || {
                    let out = c.succeed(&["run", "case.shiki", "--target", target]);
                    assert_eq!(out, expected, "stage0={} {target}", c.stage0);
                });
            }
        });
    });
}

const LIBRARY: &str = r#"pub struct Point { pub x: F64, pub y: F64 }
pub enum Shape { Dot, Round { radius: F64 }, Many(Array[Point]) }
/// Adds.
pub fn add(a: Int, b: Int) -> Int { a + b }
pub fn norm(p: Point) -> F64 { (p.x * p.x + p.y * p.y).sqrt() }
pub fn greet(name: String) -> String { "hi " + name }
pub fn count(words: Array[String]) -> Map[String, Int] {
  let mut out: Map[String, Int] = Map.new()
  for w in words { out = out.insert(w, out.get(w).unwrap_or(0) + 1) }
  out
}
pub fn grow(s: Shape) -> Option[Shape] {
  match s {
    Shape.Dot => None,
    Shape.Round { radius } => Some(Shape.Round { radius: radius * 2.0 }),
    Shape.Many(ps) => Some(Shape.Many(ps.push(Point { x: 0.0, y: 0.0 }))),
  }
}
pub fn half(n: Int) -> Result[Int, String] { if n % 2 == 0 { Ok(n / 2) } else { Err("odd") } }
"#;

#[test]
fn typescript_packages_hold_only_the_runtime_they_reach() {
    let small = "pub fn add(a: Int, b: Int) -> Int { a + b }\npub fn norm(x: F64, y: F64) -> F64 { (x * x + y * y).sqrt() }\n";
    let build = |c: &Case| {
        c.succeed(&[
            "build",
            "case.shiki",
            "--target",
            "js",
            "--bindings",
            "typescript",
            "-o",
            "out",
        ]);
        fs::read_to_string(c.dir.path().join("out/index.js")).unwrap()
    };
    Case::each(small, |c| {
        let index = build(c);
        assert!(
            index.len() < 40_000,
            "stage0={} {} bytes",
            c.stage0,
            index.len()
        );
    });
    Case::each(LIBRARY, |c| {
        build(c);
        fs::write(
            c.dir.path().join("use.mjs"),
            r#"import * as lib from "./out/index.js";
const show = v => JSON.stringify(v, (_, x) => typeof x === "bigint" ? x + "n" : x instanceof Map ? [...x] : x);
console.log(show([lib.add(2n, 3), lib.norm({ x: 3, y: 4 }), lib.greet("a"), lib.count(["a", "b", "a"])]));
console.log(show([lib.half(4n), lib.half(3n)]));
const round = lib.grow({ tag: "Round", value: { radius: 1.5 } });
console.log(show([lib.grow({ tag: "Dot" }).tag, round.tag, round.value]));
for (const f of [() => lib.add(2n ** 63n - 1n, 1n), () => lib.add("1", 2n), () => lib.greet(3)]) {
  try { f(); console.log("no error"); } catch (e) { console.log(e.code ?? e.constructor.name); }
}
"#,
        )
        .unwrap();
        let out = Command::new("node")
            .arg("use.mjs")
            .current_dir(c.dir.path())
            .output()
            .expect("node");
        assert!(out.status.success(), "stage0={} {out:?}", c.stage0);
        let text = String::from_utf8(out.stdout).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines[0], r#"["5n",5,"hi a",[["a","2n"],["b","1n"]]]"#);
        assert_eq!(
            lines[1],
            r#"[{"tag":"Ok","value":"2n"},{"tag":"Err","error":"odd"}]"#
        );
        assert_eq!(
            lines[2],
            r#"["None","Some",{"tag":"Round","value":{"radius":3}}]"#
        );
        assert_eq!(lines[3], "SHK-R001");
        assert!(!text.contains("no error"), "{text}");
    });
}

#[test]
fn rust_bindings_do_not_rename_their_own_crate() {
    Case::each(LIBRARY, |c| {
        c.succeed(&["build", "case.shiki", "--bindings", "rust", "-o", "lib.rs"]);
        let source = fs::read_to_string(c.dir.path().join("lib.rs")).unwrap();
        assert!(!source.contains("shiki_syntax"), "stage0={}", c.stage0);
        let out = Command::new("rustc")
            .args([
                "--edition=2024",
                "--crate-type=rlib",
                "--emit=metadata",
                "lib.rs",
            ])
            .current_dir(c.dir.path())
            .output()
            .expect("rustc");
        assert!(
            out.status.success(),
            "stage0={} {}",
            c.stage0,
            String::from_utf8_lossy(&out.stderr)
        );
    });
}

#[test]
fn csharp_class_names_are_pascal_case() {
    Case::each(LIBRARY, |c| {
        c.succeed(&[
            "build",
            "case.shiki",
            "--bindings",
            "csharp",
            "-o",
            "api_bind.cs",
        ]);
        let source = fs::read_to_string(c.dir.path().join("api_bind.cs")).unwrap();
        assert!(
            source.contains("public static class ShikiApiBind"),
            "stage0={}",
            c.stage0
        );
    });
}

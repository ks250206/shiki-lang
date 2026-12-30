//! ADR 0469: `e.await` in every expression, through the default Stage 2
//! frontend and the Stage 0 host adapter.
#![cfg(not(target_family = "wasm"))]

use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

const DECLARATIONS: &str = r#"struct W { n: Int }

impl W {
  async fn go(self: Self) -> Result[Int, String] effects { Async } { Ok(self.n) }

  async fn next(self: Self) -> Result[W, String] effects { Async } { Ok(W { n: self.n + 1 }) }

  async fn plain(self: Self) -> W effects { Async } { W { n: self.n * 10 } }

  fn get(self: Self) -> Int { self.n }
}

fn make(n: Int) -> Result[W, String] { Ok(W { n }) }

async fn fetch(n: Int) -> Result[W, String] effects { Async } { Ok(W { n }) }

async fn num(n: Int) -> Int effects { Async } { n }

async fn flag(b: Bool) -> Bool effects { Async } { b }

async fn items() -> Array[Int] effects { Async } { [7, 8, 9] }
"#;

const EXPRESSIONS: &str = r#"
async fn main() -> Result[Unit, String] effects { Async, Console } {
  println(make(1)?.go().await?)
  println(fetch(2).await?.go().await?)
  println(-num(3).await)
  println(!flag(true).await)
  let led = fetch(4)
    .await?
    // The chain goes on.
    .next()
    .await?
    .get()
  println(led)
  println(W { n: 6 }.plain().await.n)
  println(fetch(7).await?.next().await?.get())
  println(items().await[1] + items().await[0])
  let mut w = W { n: 1 }
  w .= next().await?.next().await?
  println(w.n)
  println(await fetch(1)?.get())
  println(await fetch(11)?.next().await?.n)
  println(1 + 2 |> num.await)
  println(if flag(true).await { num(1).await } else { num(2).await })
  match num(3).await {
    3 => println("three"),
    _ => println("other"),
  }
  let f = async fn(x: Int) -> Int effects { Async } { num(x + 1).await }
  println(f(20).await)
  println("num(1).await " + num(1).await.to_string()) // f().await
  for x in items().await { println(x) }
  println([(num(5)).await, (await num(6))])
  println(W { n: num(3).await + 1 }.plain().await.n)
  return Ok(())
}
"#;

const OUTPUT: &str = "1\n2\n-3\nfalse\n5\n60\n8\n15\n3\n1\n12\n3\n1\nthree\n21\nnum(1).await 1\n7\n8\n9\n[5, 6]\n40\n";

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
    /// The case for each frontend that this build can run.
    fn each(source: &str, check: impl Fn(&Self)) {
        for stage0 in [true, false] {
            if stage0 || stage2().is_some() {
                let case = Self {
                    dir: tempfile::tempdir().unwrap(),
                    stage0,
                };
                case.write(source);
                check(&case);
            }
        }
    }

    fn write(&self, source: &str) {
        fs::write(self.dir.path().join("case.shiki"), source).unwrap();
    }

    fn read(&self) -> String {
        fs::read_to_string(self.dir.path().join("case.shiki")).unwrap()
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.current_dir(self.dir.path())
            .env("SHIKI_CACHE_DIR", self.dir.path().join("cache"))
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_STAGE2_BIN");
        if self.stage0 {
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

#[test]
fn every_position_runs_on_every_target() {
    Case::each(&format!("{DECLARATIONS}{EXPRESSIONS}"), |c| {
        c.succeed(&["check", "case.shiki"]);
        c.succeed(&["fmt", "--check", "case.shiki"]);
        let targets = ["interpreter", "native", "js", "wasm-gc"];
        // The seed backend for wasm-gc takes few async bodies in either form.
        let targets = &targets[..if c.stage0 { 3 } else { 4 }];
        std::thread::scope(|s| {
            for target in targets {
                s.spawn(move || {
                    let out = c.succeed(&["run", "case.shiki", "--target", target]);
                    assert_eq!(out, OUTPUT, "stage0={} {target}", c.stage0);
                });
            }
        });
    });
}

#[test]
fn named_arguments_and_interpolation_keep_the_await() {
    if stage2().is_none() {
        return;
    }
    let source = format!(
        r#"{DECLARATIONS}
async fn pair(a: Int, b: Int = 5) -> Int effects {{ Async, Console }} {{
  println((a, b))
  a * 10 + b
}}

async fn main() -> Result[Unit, String] effects {{ Async, Console }} {{
  println(pair(b: num(2).await, a: num(1).await).await)
  println(pair(3).await + (pair(b: 1, a: 4)).await)
  println(await pair(b: 6, a: 5))
  println(f"{{num(8).await}} {{fetch(9).await?.go().await? + 1}}")
  Ok(())
}}
"#
    );
    Case::each(&source, |c| {
        if c.stage0 {
            return;
        }
        for target in ["interpreter", "native", "js", "wasm-gc"] {
            assert_eq!(
                c.succeed(&["run", "case.shiki", "--target", target]),
                "(1, 2)\n12\n(3, 5)\n(4, 1)\n76\n(5, 6)\n56\n8 10\n",
                "{target}"
            );
        }
    });
}

/// A block earlier on the line does not take the await of a later operand.
#[test]
fn blocks_before_an_operator_stay_outside_the_await() {
    let source = format!(
        r#"{DECLARATIONS}
struct P[T] {{ v: T }}

impl[T] P[T] {{
  async fn go(self: Self) -> Int effects {{ Async }} {{ 4 }}
}}

struct Q {{ n: Int }}

impl Q {{
  async fn go(self: Self) -> Int effects {{ Async }} {{ self.n }}
}}

enum E {{ Default }}

impl E {{
  async fn go(self: Self) -> Int effects {{ Async }} {{ 9 }}
}}

async fn main() effects {{ Async, Console }} {{
  println(if true {{ 1 }} else {{ 2 }} + Q {{ n: 3 }}.go().await)
  println(match 1 {{ _ => 2 }} + Q {{ n: 3 }}.go().await)
  println(fn(x: Int) -> Int {{ x }}(1) + Q {{ n: 3 }}.go().await)
  println(if true {{ 1 }} else {{ 2 }} + P[Int] {{ v: 3 }}.go().await)
  println(if flag(true).await {{ Q {{ n: 5 }} }} else {{ Q {{ n: 6 }} }}.go().await)
  println(if false {{ 1 }} else if flag(false).await {{ Q {{ n: 5 }} }} else {{ Q {{ n: 6 }} }}.go().await + 1)
  let e: Option[E] = None
  println((e ?? .Default).go().await)
  let k: Option[Int] = None
  println(k ?? (num(7)).await)
  println(num(8)./*c*/await)
}}
"#
    );
    Case::each(&source, |c| {
        c.succeed(&["check", "case.shiki"]);
        assert_eq!(
            c.succeed(&["run", "case.shiki"]),
            "4\n5\n4\n5\n5\n7\n9\n7\n8\n",
            "stage0={}",
            c.stage0
        );
    });
}

/// The await that ends a statement is no prefix of the call after it.
#[test]
fn reordered_calls_follow_an_awaited_statement() {
    if stage2().is_none() {
        return;
    }
    let source = r#"async fn unit_fn() -> Unit effects { Async } { () }

fn sync_pair(a: Int, b: Int) -> Int { a * 10 + b }

fn show(a: Int, b: Int) effects { Console } { println((a, b)) }

async fn pair(a: Int, b: Int) -> Int effects { Async } { a * 10 + b }

async fn main() effects { Async, Console } {
  unit_fn().await
  show(b: 2, a: 1)
  unit_fn(). /* c */ await

  // A comment.
  println(sync_pair(b: 4, a: 3))
  let x = num(1).await
  let y = await pair(b: 6, a: 5)
  num(1).await
  pair(b: 8, a: 7).await
  println((x, y))
  println("done")
}

async fn num(n: Int) -> Int effects { Async } { n }
"#;
    Case::each(source, |c| {
        if c.stage0 {
            return;
        }
        std::thread::scope(|s| {
            for target in ["interpreter", "native", "js", "wasm-gc"] {
                s.spawn(move || {
                    let out = c.succeed(&["run", "case.shiki", "--target", target]);
                    assert_eq!(out, "(1, 2)\n34\n(1, 56)\ndone\n", "{target}");
                });
            }
        });
    });
}

/// A comment may stand between the dot and the word, with no other await.
#[test]
fn a_comment_may_split_the_await() {
    let program = |body: &str| {
        format!(
            "async fn num(n: Int) -> Int effects {{ Async }} {{ n }}\n\nasync fn main() effects {{ Async, Console }} {{\n  let a = {body}\n  println(a)\n}}\n"
        )
    };
    Case::each(&program("num(1)./*c*/await"), |c| {
        assert_eq!(c.succeed(&["run", "case.shiki"]), "1\n");
        c.succeed(&["fmt", "case.shiki"]);
        let once = c.read();
        assert!(once.contains("/*c*/"), "{once}");
        c.succeed(&["fmt", "--check", "case.shiki"]);
        assert_eq!(c.succeed(&["run", "case.shiki"]), "1\n");
    });
    Case::each(&program("await num(1)./*c*/await"), |c| {
        let text = c.fail(&["check", "case.shiki"]);
        assert!(
            text.contains("case.shiki:4:17: error[SHK-E002]: cannot combine prefix 'await'"),
            "{text}"
        );
    });
}

/// The `guide` test of shiki-interpreter has only the parser of Stage 0, which
/// does not know the postfix form, so it skips these fences.
#[test]
fn the_guide_example_prints_what_the_guide_says() {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/src/content/docs");
    for page in ["guide/async.md", "en/guide/async.md"] {
        // Git may check the page out with CRLF on Windows.
        let text = fs::read_to_string(docs.join(page))
            .unwrap()
            .replace("\r\n", "\n");
        let fences: Vec<_> = text.split("\n```shiki stage2\n").skip(1).collect();
        assert_eq!(fences.len(), 1, "{page}");
        let (source, rest) = fences[0].split_once("```").unwrap();
        let output = rest.split("```").nth(1).unwrap();
        let output = output.split_once('\n').unwrap().1;
        Case::each(source, |c| {
            c.succeed(&["fmt", "--check", "case.shiki"]);
            assert_eq!(c.succeed(&["run", "case.shiki"]), output, "{page}");
        });
    }
}

#[test]
fn streams_take_both_forms() {
    let source = "async generator fn nums() -> AsyncStream[Int] effects { Async } {\n  yield 1\n  yield 2\n}\n\nasync fn main() effects { Async, Console } {\n  let s = nums()\n  println(s.next().await)\n  println(await s.next())\n  println(s.next().await)\n}\n";
    Case::each(source, |c| {
        c.succeed(&["fmt", "--check", "case.shiki"]);
        assert_eq!(
            c.succeed(&["run", "case.shiki"]),
            "Some(1)\nSome(2)\nNone\n"
        );
    });
}

#[test]
fn errors_point_at_the_written_operand() {
    const MIXED: &str =
        "cannot combine prefix 'await' with postfix '.await'; use either 'await e' or 'e.await'";
    let line = DECLARATIONS.lines().count() + 3;
    for (body, column, code, message) in [
        ("let a = await num(1).await", 17, "SHK-E002", MIXED),
        ("let a = (await num(1)).await", 11, "SHK-E002", MIXED),
        ("let a = await (num(1).await)", 17, "SHK-E002", MIXED),
        (
            "let a = num(1).await.await",
            11,
            "SHK-E002",
            "expected a direct async call",
        ),
        (
            "let a = make(1).await",
            11,
            "SHK-E002",
            "expected a direct async call",
        ),
        ("let a = -flag(true).await", 11, "SHK-T001", ""),
        (
            "let a = num(1).await.gone()",
            24,
            "SHK-T001",
            "no method 'gone' on Int",
        ),
        (
            "let a = num(1).await + num(true).await",
            30,
            "SHK-T001",
            "expected Int, found Bool",
        ),
        ("let a = num(1).await()", 0, "SHK-P001", ""),
    ] {
        let source =
            format!("{DECLARATIONS}\nasync fn main() effects {{ Async }} {{\n  {body}\n}}\n");
        Case::each(&source, |c| {
            let text = c.fail(&["check", "case.shiki"]);
            assert!(
                text.contains(&format!("error[{code}]: ")) && text.contains(message),
                "stage0={} {body}: {text}",
                c.stage0
            );
            if column > 0 {
                assert!(
                    text.contains(&format!("case.shiki:{line}:{column}: ")),
                    "stage0={} {body}: {text}",
                    c.stage0
                );
            }
        });
    }
    Case::each(
        "async fn num(n: Int) -> Int effects { Async } { n }\nfn f() -> Int { num(1).await }\n",
        |c| {
            let text = c.fail(&["check", "case.shiki"]);
            assert!(
                text.contains("case.shiki:2:17: error[SHK-E002]: await requires an async fn"),
                "{text}"
            );
        },
    );
}

#[test]
fn the_formatter_keeps_both_forms() {
    let written = "async fn f() -> Int effects { Async } {\nlet a=make( 1 )?.go() . await ?\nlet b=(await fetch(1))?.go()\n.await?\n// f().await\nlet c=items().await[0]+-num( 1 ).await\nawait num(a+b+c)\n}\n";
    let formatted = "async fn f() -> Int effects { Async } {\n  let a = make(1)?.go().await?\n  let b = await fetch(1)?.go()\n    .await?\n  // f().await\n  let c = items().await[0] + -num(1).await\n  await num(a + b + c)\n}\n";
    Case::each(written, |c| {
        c.succeed(&["fmt", "case.shiki"]);
        assert_eq!(c.read(), formatted, "stage0={}", c.stage0);
        c.succeed(&["fmt", "case.shiki"]);
        assert_eq!(c.read(), formatted, "stage0={}", c.stage0);
    });
}

#[test]
fn seed_wasm_gc_treats_both_forms_alike() {
    let program = |body: &str| {
        format!(
            "async fn num(n: Int) -> Int effects {{ Async }} {{ n }}\nasync fn main() effects {{ Async, Console }} {{ {body} }}\n"
        )
    };
    for body in [
        "println(num(1).await)",
        "println(await num(1))",
        "let a = num(1).await\n println(a)",
        "let a = await num(1)\n println(a)",
    ] {
        Case::each(&program(body), |c| {
            let out = c.succeed(&["run", "case.shiki", "--target", "wasm-gc"]);
            assert_eq!(out, "1\n", "stage0={} {body}", c.stage0);
        });
    }
    for body in ["println(-num(1).await)", "println(-(await num(1)))"] {
        Case::each(&program(body), |c| {
            if c.stage0 {
                let text = c.fail(&["run", "case.shiki", "--target", "wasm-gc"]);
                assert!(text.contains("case.shiki:2:10: error[SHK-B001]"), "{text}");
            }
        });
    }
}

#[test]
fn lint_rewrites_nested_prefix_awaits() {
    let source = format!(
        r#"{DECLARATIONS}
async fn main() -> Result[Unit, String] effects {{ Async, Console }} {{
  println(await (make(1)?).go()?)
  println(await (await (await fetch(2)?).next()?).go()?)
  // shiki-allow SHK-W013 the prefix form reads better here
  println(await (await fetch(3)?).go()?)
  println(await fetch(4)?.get())
  println(fetch(5).await?.go().await?)
  println((flag(true).await, await num(6), await (num(7)), items().await))
  Ok(())
}}
"#
    );
    Case::each(&source, |c| {
        if c.stage0 {
            return;
        }
        let before = c.succeed(&["run", "case.shiki"]);
        let out = c.run(&["lint", "case.shiki", "--format", "json"]);
        assert!(!out.status.success(), "{out:?}");
        let report: Value = serde_json::from_slice(&out.stdout)
            .or_else(|_| serde_json::from_slice(&out.stderr))
            .unwrap();
        let found: Vec<_> = report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| (w["code"].as_str().unwrap(), w["message"].as_str().unwrap()))
            .collect();
        assert_eq!(
            found,
            [
                (
                    "SHK-W013",
                    "nested prefix await needs parentheses; write make(1)?.go().await instead"
                ),
                (
                    "SHK-W013",
                    "nested prefix await needs parentheses; write fetch(2).await?.next().await?.go().await instead"
                ),
            ]
        );
        assert_eq!(report["suppressed"][0]["code"], "SHK-W013", "{report}");
        c.succeed(&["lint", "case.shiki", "--fix"]);
        let fixed = c.read();
        assert!(fixed.contains("println(make(1)?.go().await?)"), "{fixed}");
        assert!(
            fixed.contains("println(fetch(2).await?.next().await?.go().await?)"),
            "{fixed}"
        );
        assert!(
            fixed.contains("println(await (await fetch(3)?).go()?)"),
            "{fixed}"
        );
        assert_eq!(c.succeed(&["run", "case.shiki"]), before);

        // `[lint]` takes the code and the name.
        fs::create_dir(c.dir.path().join("src")).unwrap();
        fs::write(c.dir.path().join("src/main.shiki"), &source).unwrap();
        for rule in ["SHK-W013", "nested_await"] {
            fs::write(
                c.dir.path().join("shiki.toml"),
                format!("[package]\nname = \"case\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[lint]\n{rule} = \"allow\"\n"),
            )
            .unwrap();
            c.succeed(&["lint", "."]);
        }
    });
}

#[test]
fn lint_reads_coalescing_and_spaced_calls() {
    // The declarations that a case leaves out are unused.
    let lint = |c: &Case| {
        let out = c.run(&["lint", "case.shiki"]);
        String::from_utf8([out.stdout, out.stderr].concat()).unwrap()
    };
    let program = |line: &str| {
        format!(
            r#"{DECLARATIONS}
enum E {{ Default }}

impl E {{
  async fn go(self: Self) -> Int effects {{ Async }} {{ 9 }}
}}

async fn main() -> Result[Unit, String] effects {{ Async, Console }} {{
  let a: Option[E] = None
  println(a is None)
  println({line})
  Ok(())
}}
"#
        )
    };
    Case::each(&program("await (a ?? .Default).go()"), |c| {
        if !c.stage0 {
            assert!(!lint(c).contains("SHK-W013"), "{}", lint(c));
            assert_eq!(c.succeed(&["run", "case.shiki"]), "true\n9\n");
        }
    });
    // `--fix` formats the call as well.
    for (line, form, fixed) in [
        (
            "await (make(1)?).go ()?",
            "make(1)?.go ().await",
            "make(1)?.go().await?",
        ),
        (
            "await (make(1)?).go /* c */ ()?",
            "make(1)?.go /* c */ ().await",
            "make(1)?.go /* c */ ().await?",
        ),
    ] {
        Case::each(&program(line), |c| {
            if c.stage0 {
                return;
            }
            let text = lint(c);
            assert!(
                text.contains(&format!(
                    "SHK-W013]: nested prefix await needs parentheses; write {form} instead"
                )),
                "{text}"
            );
            c.run(&["lint", "case.shiki", "--fix"]);
            assert!(
                c.read().contains(&format!("println({fixed})")),
                "{}",
                c.read()
            );
            assert!(!lint(c).contains("SHK-W013"), "{}", lint(c));
            assert_eq!(c.succeed(&["run", "case.shiki"]), "true\n1\n");
        });
    }
}

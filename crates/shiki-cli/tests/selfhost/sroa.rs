//! Exercise the same user bridge as the shipped compiler. The default CI
//! seed is Stage 1. SHIKI_TEST_STAGE2 selects the native self-build instead.
use std::{fs, path::Path, process::Command};

const PROJECT: &str = r#"
struct Pair { a: Int, b: Int }
enum Token { Number(Int, Int), End }
fn mark(x: Int) -> Int effects { Console } { println(x); x }
fn read(n: Int) -> Int {
  let p = if n > 0 { (n, 2) } else { (3, n) }
  let x = p.0
  let y = p.1
  let t = if n > 0 { Token.Number(x, y) } else { Token.Number(y, x) }
  match t { Token.Number(a, b) => a - b, Token.End => 0 }
}
fn capture(n: Int) -> fn(Int) -> Int {
  let p = Pair { a: n, b: 7 }
  fn(x: Int) { p.a + x }
}
fn main() effects { Console } {
  let p = Pair { b: mark(1), a: mark(2) }
  println(p.b)
  println(read(5))
  println(read(-1))
  let a = [7, 8, 9]
  let v = a.view(1, 3)
  let both = (v, v)
  println(both.0[0] + both.1[1])
  println(a[1])
  let s = "same" + " child"
  let texts = (s, s)
  println(texts.0 + texts.1)
  let f = capture(4)
  println(f(6))
}
"#;

const TRAP: &str = r#"
fn mark(n: Int) -> Int effects { Console } { println(n); n }
fn main() effects { Console } {
  defer { println(4) }
  defer { println(3) }
  let p = (mark(1), mark(2) / 0)
  println(p.0)
}
"#;

pub fn compare(dir: &Path, seed: &Path) {
    let stage = std::env::var_os("SHIKI_TEST_STAGE2").unwrap_or_else(|| seed.into());
    let depth = |n| {
        format!(
            "enum L {{ Nil, Cons(L) }}
fn main() effects {{ Console }} {{
  defer {{ println(9) }}
  let mut l = L.Nil
  for i in 0..<{n} {{ l = L.Cons(l) }}
  let p = (42, l)
  println(p.0)
}}"
        )
    };
    for (src, stdout, error) in [
        (
            PROJECT,
            "1\n2\n1\n3\n-4\n17\n8\nsame childsame child\n10\n",
            "",
        ),
        (TRAP, "1\n2\n3\n4\n", "SHK-R002"),
        (&depth(99_998), "42\n9\n", ""),
        (&depth(99_999), "9\n", "SHK-R005"),
    ] {
        fs::write(dir.join("sroa.shiki"), src).unwrap();
        let run = |cmd: &mut Command| {
            cmd.current_dir(dir)
                .arg("--format=json")
                .env("SHIKI_BACKTRACE", "full")
                .env_remove("SHIKI_NATIVE_COUNTS")
                .output()
                .unwrap()
        };
        let reference = run(Command::new(env!("CARGO_BIN_EXE_shiki"))
            .env("SHIKI_FRONTEND", "stage0")
            .env_remove("SHIKI_STAGE2_BIN")
            .args([
                "run",
                "sroa.shiki",
                "--target",
                "interpreter",
                "--pipeline",
                "legacy",
            ]));
        assert_eq!(reference.stdout, stdout.as_bytes(), "{reference:?}");
        assert_eq!(
            reference.status.success(),
            error.is_empty(),
            "{reference:?}"
        );
        assert!(String::from_utf8_lossy(&reference.stderr).contains(error));
        let mut allocations = Vec::new();
        for disable in ["none", "escape-analysis"] {
            let trace = dir.join(format!("sroa-{disable}.json"));
            let _ = fs::remove_file(&trace);
            super::ok(
                Command::new(env!("CARGO_BIN_EXE_shiki"))
                    .current_dir(dir)
                    .env_remove("SHIKI_FRONTEND")
                    .env("SHIKI_STAGE2_BIN", &stage)
                    .env("SHIKI_PIPELINE_TRACE", &trace)
                    .env("SHIKI_OPT_DISABLE", disable)
                    .args([
                        "build",
                        "sroa.shiki",
                        "--target",
                        "native",
                        "--pipeline",
                        "core",
                        "-o",
                        "sroa.exe",
                    ]),
            );
            let route: serde_json::Value =
                serde_json::from_slice(&fs::read(trace).unwrap()).unwrap();
            assert_eq!(route["actualRoute"], "core", "{route}");
            assert_eq!(route["frontend"], "stage2", "{route}");
            let exe = dir.join("sroa.exe");
            let out = run(&mut Command::new(&exe));
            assert_eq!(out, reference, "{disable}: {src}");
            let counted = Command::new(&exe)
                .current_dir(dir)
                .env("SHIKI_NATIVE_COUNTS", "1")
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&counted.stderr);
            let count = |key: &str| {
                text.split_once(key)
                    .unwrap()
                    .1
                    .split_whitespace()
                    .next()
                    .unwrap()
                    .parse::<u64>()
                    .unwrap()
            };
            let alloc = count("alloc_count=");
            assert_eq!(alloc, count("free_count="), "{text}");
            allocations.push(alloc);
        }
        if src == PROJECT {
            assert!(allocations[0] < allocations[1], "{allocations:?}");
        }
    }
}

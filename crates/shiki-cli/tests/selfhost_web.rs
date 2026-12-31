//! Self-hosted Core JS, Source Map v3 and WasmGC generators (ADR 0298).
//!
//! Every case goes through the Rust backends (`shiki build --target js
//! --pipeline core` and `SHIKI_WASMGC_JS_STRING=off shiki build --target
//! wasm-gc`) and through `compiler/core_js.shiki` / `compiler/wasmgc.shiki`.
//! Check the JS source maps and compare stdout, stderr, exit status and
//! trap reports on Node. Compare Wasm bytes where both emitters use the same lowering.
#[path = "selfhost/wasm.rs"]
mod selfhost_wasm;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Case {
    name: &'static str,
    /// The entry file first; every other file is a module named by its stem.
    files: &'static [(&'static str, &'static str)],
    /// The stdout of the program, or the code of the expected failure.
    expect: &'static str,
}

const VALUES: &str = "\u{feff}// 値と表示 🌍 (BOM, CRLF)\r
struct P { x: Int, y: Int }\r
enum Shape { Dot, Box(Int, Int) }\r
trait Area { fn area(self: Self) -> Int }\r
impl Area for P { fn area(self: Self) -> Int { self.x * self.y } }\r
fn id[T](x: T) -> T { x }\r
fn size(s: Shape) -> Int { match s { Dot => 0, Box(w, h) if w > 0 => w * h, Box(_, _) => -1 } }\r
fn total(d: dyn Area) -> Int { d.area() }\r
pub fn twice(x: Int) -> Int { x * 2 }\r
fn main() effects { Console } {\r
  defer { println(\"bye\") }\r
  let p = P { x: 3, y: 4 }\r
  let k = 5\r
  let add = fn(v: Int) { v + k }\r
  println(add(id(p.x)))\r
  println(size(Box(2, 3)) + size(Dot))\r
  println(total(p))\r
  println(\"雪\" + \"🌍\")\r
  println(Some(twice(1)))\r
  println([1, 2, 3])\r
  println((1, \"a\"))\r
  let mut a = 0\r
  let mut b = 10\r
  while a < 3 { a += 1 }\r
  b += a\r
  println(b)\r
}\r
";

const FLOATS: &str = "fn main() effects { Console } {
  let a = 1.5
  let b = a * 2.0 - 0.25 / 4.0 + (-a)
  println(b)
  println(b.sqrt().floor())
  println(b.is_nan())
  println(b.is_finite())
  println(7.to_f64())
}
";

const MAIN: &str = "import math
// 日本語のコメント 𝄞 before the call
fn main() effects { Console } {
  if math.inc(1) == 2 { println(\"two\") }
  let xs = [1]
  println(xs[math.inc(2)])
}
";

const MATH: &str = "module math\r\n// 数学 🌍\r\npub fn inc(x: Int) -> Int { x + 1 }\r\n";

const OVERFLOW: &str = "fn add(a: Int, b: Int) -> Int { a + b }
fn main() effects { Console } {
  // 桁あふれ 🌍
  println(add(9223372036854775807, 1))
}
";

const DIVISION: &str = "fn div(a: Int, b: Int) -> Int { a / b }
fn main() effects { Console } {
  defer { println(\"cleanup\") }
  println(div(7, 0))
}
";

const CONTRACT: &str = "fn positive(x: Int) -> Int requires x > 0 { x }
fn main() effects { Console } {
  println(positive(1))
  println(positive(0))
}
";

const ASSERTION: &str = "fn check(x: Int) -> Int {
  assert x < 2
  x
}
fn main() effects { Console } {
  println(check(1))
  println(check(5))
}
";

const INVARIANT: &str = "struct R { x: Int, invariant x > 0 }
fn make(v: Int) -> Int { R { x: v }.x }
fn main() effects { Console } {
  println(make(1))
  println(make(0))
}
";

const DEPTH: &str = "fn down(n: Int) -> Int { if n == 0 { 0 } else { 1 + down(n - 1) } }
fn main() effects { Console } {
  println(down(10))
  println(down(20000))
}
";

const INDEX: &str = "\u{feff}fn main() effects { Console } {\r
  // 雪 🌍 then an index trap\r
  let xs = [1, 2]\r
  println(xs[0])\r
  println(xs[\"雪🌍\".len() + 5])\r
}\r
";

const JOIN: &str = "async fn work(n: Int) -> Int effects { Async, Console, Clock } {
  defer { println(\"done\") }
  await Task.sleep(5)
  n * 2
}
async fn main() -> Result[Unit, String] effects { Async, Console, Clock } {
  let ch = await Channel.new(2)?
  let xs = await Task.join(work(1), work(2))
  println(xs[0] + xs[1])
  Ok(())
}
";

const REVOKED: &str = "async fn reader(q: Channel) -> Int effects { Async, Console } {
  defer { println(1) }
  errdefer { println(2) }
  defer { println(3) }
  println(await Channel.recv(q))
  42
}
async fn done() -> Int effects { Async } { 7 }
async fn main() -> Result[Unit,String] effects { Async, Console } {
  let q = (await Channel.new(1))?
  println(await Task.select(reader(q),done()))
  println(await Task.timeout(10,reader(q)))
  (await Channel.send(q,\"A\"))?
  println(await Channel.recv(q))
  Ok(())
}
";

const SELECT: &str = "async fn main() -> Result[Unit,String] effects { Async, Console } {
  let q = (await Channel.new[Int](2))?
  (await Channel.send(q,11))?
  (await Channel.send(q,22))?
  println(await Task.select(Channel.recv(q),Channel.recv(q)))
  println(await Task.timeout(1000,Channel.recv(q)))
  println(await Task.timeout(1,Channel.recv(q)))
  Ok(())
}
";

const HANDOFF: &str = "async fn read(q: Channel[String]) -> Int effects { Async, Console } {
  defer { println(10) }
  errdefer { println(11) }
  println(await Channel.recv(q))
  1
}
async fn write(q: Channel[String]) -> Int effects { Async, Console } {
  defer { println(20) }
  errdefer { println(21) }
  println(await Channel.send(q,\"one\"))
  println(await Channel.send(q,\"two\"))
  2
}
async fn main() -> Result[Unit,String] effects { Async, Console } {
  let q = (await Channel.new(1))?
  println(await Task.select(read(q),write(q)))
  (await Channel.close(q))?
  println(await Channel.recv(q))
  Ok(())
}
";

const CASES: &[Case] = &[
    Case {
        name: "xid",
        files: &[(
            "main.shiki",
            "fn main() effects { Console } { println('λ'.is_xid_start()); println('_'.is_xid_continue()); println('🍎'.is_xid_start()) }",
        )],
        expect: "true\ntrue\nfalse\n",
    },
    Case {
        name: "array",
        files: &[(
            "main.shiki",
            "fn main() effects { Console } { let mut a = [1]; a[0] += 5; println(a[0]) }",
        )],
        expect: "6\n",
    },
    // Optimized output keeps one byte for each `Bool`, raw output an `i32`.
    Case {
        name: "bools",
        files: &[(
            "main.shiki",
            "fn main() effects { Console } { let mut a = [true, false]; a[1] = a[0]; println(a[1]) }",
        )],
        expect: "true\n",
    },
    Case {
        name: "variant",
        files: &[
            (
                "main.shiki",
                "import math\nfn main() effects { Console } { println(math.make()); println(math.E.A(3)) }",
            ),
            (
                "math.shiki",
                "module math\npub enum E { A(Int), B }\npub fn make()->E { E.A(3) }",
            ),
        ],
        expect: "A(3)\nA(3)\n",
    },
    Case {
        name: "dynamic",
        files: &[(
            "main.shiki",
            r#"trait Val { fn val(self: Self) -> Int }
struct Item { n: Int }
impl Val for Item { fn val(self: Self) -> Int { self.n } }
impl Val for Int { fn val(self: Self) -> Int { self } }
fn sum(xs: Array[dyn Val]) -> Int { xs[0].val() + xs[1].val() }
fn main() effects { Console } { println(sum([Item { n: 2 }, 5])) }"#,
        )],
        expect: "7\n",
    },
    Case {
        name: "strings",
        files: &[(
            "main.shiki",
            "fn classify(s: String) -> Int { match s { \"a\" => 1, _ => 0 } }\nfn main() effects { Console } { println(classify(\"a\")) }",
        )],
        expect: "1\n",
    },
    Case {
        name: "chain",
        files: &[
            (
                "main.shiki",
                "import a\nfn main() effects { Console } { println(a.g()) }",
            ),
            ("a.shiki", "module a\nimport b\npub fn g()->Int { b.f()+1 }"),
            ("b.shiki", "module b\npub fn f()->Int { 2 }"),
        ],
        expect: "3\n",
    },
    Case {
        name: "chain_dyn",
        files: &[
            (
                "main.shiki",
                "import a\nfn main() effects { Console } { println(a.g()) }",
            ),
            (
                "a.shiki",
                "module a
import b
trait TA { fn fa(self: Self) -> Int }
impl TA for Int { fn fa(self: Self) -> Int { self + 1 } }
fn call_a(x: dyn TA) -> Int { x.fa() }
pub fn g() -> Int { call_a(7) + b.f() }",
            ),
            (
                "b.shiki",
                "module b
trait TB { fn fb(self: Self) -> Int }
impl TB for Int { fn fb(self: Self) -> Int { self * 2 } }
fn call_b(x: dyn TB) -> Int { x.fb() }
pub fn f() -> Int { call_b(5) }",
            ),
        ],
        expect: "18\n",
    },
    Case {
        name: "diamond",
        files: &[
            (
                "main.shiki",
                "import a\nimport b\nfn main() effects { Console } { println(a.g()+b.h()) }",
            ),
            (
                "a.shiki",
                "module a\nimport common\npub fn g()->Int { common.f()+1 }",
            ),
            ("common.shiki", "module common\npub fn f()->Int { 2 }"),
            (
                "b.shiki",
                "module b\nimport common\npub fn h()->Int { common.f()+2 }",
            ),
        ],
        expect: "7\n",
    },
    Case {
        name: "separators",
        files: &[(
            "main.shiki",
            "// \u{2028}\u{2029}\rfn main() effects { Console } { println(1) }",
        )],
        expect: "1\n",
    },
    Case {
        name: "plain",
        files: &[("main.shiki", "fn main() {\r  assert false\r}")],
        expect: "SHK-R003",
    },
    Case {
        name: "sleep_loop",
        files: &[(
            "main.shiki",
            "async fn main() effects { Async, Clock } { let mut i = 0; while i < 2 { i += 1; let r = await Task.sleep(1) } }",
        )],
        expect: "",
    },
    Case {
        name: "values",
        files: &[("values.shiki", VALUES)],
        expect: "8\n6\n12\n雪🌍\nSome(2)\n[1, 2, 3]\n(1, \"a\")\n13\nbye\n",
    },
    Case {
        name: "floats",
        files: &[("floats.shiki", FLOATS)],
        expect: "1.4375\n1\nfalse\ntrue\n7\n",
    },
    Case {
        name: "modules",
        files: &[("main.shiki", MAIN), ("math.shiki", MATH)],
        expect: "SHK-R007",
    },
    Case {
        name: "overflow",
        files: &[("overflow.shiki", OVERFLOW)],
        expect: "SHK-R001",
    },
    Case {
        name: "division",
        files: &[("division.shiki", DIVISION)],
        expect: "SHK-R002",
    },
    Case {
        name: "assertion",
        files: &[("assertion.shiki", ASSERTION)],
        expect: "SHK-R003",
    },
    Case {
        name: "contract",
        files: &[("contract.shiki", CONTRACT)],
        expect: "SHK-R004",
    },
    Case {
        name: "invariant",
        files: &[("invariant.shiki", INVARIANT)],
        expect: "SHK-R004",
    },
    Case {
        name: "invariant_assert",
        files: &[(
            "main.shiki",
            "struct Box { x: Int, invariant x > 0 }\nfn main() { let b = Box { x: 2 }; assert b.x == 1 }",
        )],
        expect: "SHK-R003",
    },
    Case {
        name: "depth",
        files: &[("depth.shiki", DEPTH)],
        expect: "SHK-R005",
    },
    Case {
        name: "index",
        files: &[("index.shiki", INDEX)],
        expect: "SHK-R007",
    },
    Case {
        name: "join",
        files: &[("join.shiki", JOIN)],
        expect: "done\ndone\n6\n",
    },
    Case {
        name: "revoked",
        files: &[("revoked.shiki", REVOKED)],
        expect: "3\n2\n1\n(1, 7)\n3\n2\n1\nErr(\"timeout\")\nOk(Some(\"A\"))\n",
    },
    Case {
        name: "select",
        files: &[("select.shiki", SELECT)],
        expect: "(0, Ok(Some(11)))\nOk(Ok(Some(22)))\nErr(\"timeout\")\n",
    },
    Case {
        name: "handoff",
        files: &[("handoff.shiki", HANDOFF)],
        expect: "Ok(Some(\"one\"))\n10\nOk(())\n21\n20\n(0, 1)\nOk(None)\n",
    },
];

const SEPARATOR: &str = "\u{1}\n";

fn shiki() -> Command {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
}

// A distribution binary defaults to its embedded Stage 2. Keep the Rust
// reference independent of the frontend used to run the Shiki drivers.
fn rust_backend() -> Command {
    let mut command = shiki();
    // The two describe entry points emit unoptimized bodies.
    command
        .env("SHIKI_FRONTEND", "stage0")
        .env("SHIKI_OPT_DISABLE", "all");
    command
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn module_name(path: &str) -> &str {
    path.strip_suffix(".shiki").unwrap()
}

fn decode_wasm(ours: &str) -> Vec<u8> {
    (0..ours.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&ours[i..i + 2], 16).unwrap())
        .collect::<Vec<_>>()
}

fn copy_compiler(dir: &Path) {
    let compiler = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../compiler");
    for file in fs::read_dir(compiler).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_some_and(|e| e == "shiki") && !path.ends_with("main.shiki") {
            fs::copy(&path, dir.join(path.file_name().unwrap())).unwrap();
        }
    }
}

// In tree_shared the two record wrappers (Map and Set) must both refer to
// the same WgTree base type, with one recursive WgNode subtype.
fn check_shared_tree(bytes: &[u8]) {
    use wasmparser::{CompositeInnerType, Parser, Payload, ValType::*};

    let mut roots = Vec::new();
    let mut nodes = Vec::new();
    for payload in Parser::new(0).parse_all(bytes) {
        let Payload::TypeSection(section) = payload.unwrap() else {
            continue;
        };
        for group in section {
            for ty in group.unwrap().into_types() {
                let CompositeInnerType::Struct(record) = ty.composite_type.inner else {
                    continue;
                };
                let fields: Vec<_> = record
                    .fields
                    .iter()
                    .map(|f| f.element_type.unpack())
                    .collect();
                match fields.as_slice() {
                    // Depth followed by the single root field.
                    [I32, Ref(root)] => roots.push(root.type_index().unwrap()),
                    // Depth, tag, height, count, key, value and two children.
                    [I32, I32, I64, I64, I64, I32, Ref(left), Ref(right)] => {
                        let base = ty.supertype_idx.unwrap();
                        assert_eq!(left.type_index(), Some(base));
                        assert_eq!(right.type_index(), Some(base));
                        nodes.push(base);
                    }
                    _ => {}
                }
            }
        }
    }
    assert_eq!(nodes.len(), 1, "WgNode specializations");
    assert_eq!(roots, [nodes[0]; 2], "Map and Set roots");
}

// Use the bootstrap job's compiler directly when available. Otherwise
// interpret the same describe entry points in the local compiler sources.
fn stage(dir: &Path, entry: &str, args: &[&str]) -> Option<String> {
    let compiler = std::env::var_os("SHIKI_TEST_STAGE2")?;
    let out = Command::new(fs::canonicalize(compiler).unwrap())
        .current_dir(dir)
        .args(args)
        .stdin(fs::File::open(dir.join(entry)).unwrap())
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    Some(text(&out.stdout))
}

const PRELUDE: &str = include_str!("../../shiki-interpreter/src/ir/prelude.shiki");

// Supply the full prelude just as the standalone compiler does. Map[Int, Bool]
// and Set[Int] share one WgTree specialization, even across different printers.
#[test]
fn persistent_tree_wasm_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    use sha2::{Digest, Sha256};

    let runner = runner(dir);
    let runner = runner.to_str().unwrap();
    fs::write(dir.join("prelude.shiki"), PRELUDE).unwrap();
    // Since 8a00ecfb Shiki lowers map wrappers before specialization.
    // Pin both byte streams independently and compare their behavior.
    for (name, shiki_digest, rust_digest) in [
        (
            "tree_shared",
            "828c2fa3e1f4f0fd0ece648bdbb9a90ad0ff7d8b7e253dbb365951fe66a61e00",
            "5b806679a012b2ad799d48b5c0651d6d219206769ee71438112e63268958d6c1",
        ),
        (
            "tree_keys",
            "3aa9ef9bc5995db16dc0fd0c71101afc3cf148f7eeb1350d0a90929a1c53a6dd",
            "4afad17b07438bcd97a1832f6b57eb0b1a7f4743df51981a78bfb390ef903d6f",
        ),
        (
            "tree_map_values",
            "f1e2fe7db92b5ef303a31a88feba71ba426161c665244d54cf910b245f4cf15c",
            "45cb1b86ccbd47d970e386df54619dd591ca331d1c80e3ab23051b8c34d54e74",
        ),
    ] {
        let entry =
            Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/wasmgc/{name}.shiki"));
        let compile = || {
            let out = Command::new(selfhost_wasm::compiler())
                .current_dir(dir)
                .args(["emit-wasmgc", "<prelude>=prelude.shiki"])
                .stdin(fs::File::open(&entry).unwrap())
                .output()
                .unwrap();
            assert!(out.status.success(), "{name}: {out:?}");
            let hex = text(&out.stdout);
            assert!(!hex.starts_with('!'), "{name}: {hex}");
            decode_wasm(hex.trim_end())
        };
        let bytes = compile();
        assert!(bytes == compile(), "{name}: nondeterministic WasmGC bytes");
        if name == "tree_shared" {
            check_shared_tree(&bytes);
        }
        let wasm = dir.join("out.wasm");
        let rust = rust_backend()
            .arg("build")
            .arg(entry)
            .args(["--target", "wasm-gc", "-o"])
            .arg(&wasm)
            .env("SHIKI_WASMGC_JS_STRING", "off")
            .output()
            .unwrap();
        assert!(rust.status.success(), "{name}: {rust:?}");
        let original = fs::read(wasm).unwrap();
        assert_eq!(
            format!("{:x}", Sha256::digest(&bytes)),
            shiki_digest,
            "{name}"
        );
        assert_eq!(
            format!("{:x}", Sha256::digest(&original)),
            rust_digest,
            "{name}"
        );
        fs::write(dir.join("stage2.wasm"), bytes).unwrap();
        let reference = run_node(dir, &[runner, "out.wasm"]);
        let actual = run_node(dir, &[runner, "stage2.wasm"]);
        assert!(reference.status.success(), "{name}: {reference:?}");
        assert!(actual.status.success(), "{name}: {actual:?}");
        assert_eq!(text(&actual.stdout), text(&reference.stdout), "{name}");
        assert_eq!(text(&actual.stderr), text(&reference.stderr), "{name}");
        let report = text(&actual.stderr);
        if name == "tree_map_values" {
            assert!(
                report.starts_with("valid true\nTRAP ") && report.contains("SHK-R005"),
                "{report}"
            );
        } else {
            assert_eq!(report, "valid true\n", "{name}");
        }
    }
}

/// The `compiler/*.shiki` modules (without the `main` driver) beside a
/// driver that prints the self-hosted JS (code, NUL line, map) and WasmGC hex.
fn self_hosted(dir: &Path, runtime_lines: usize) -> Vec<(String, String)> {
    if std::env::var_os("SHIKI_TEST_STAGE2").is_some() {
        fs::write(dir.join("prelude.shiki"), PRELUDE).unwrap();
        return CASES
            .iter()
            .map(|case| {
                let entry = case.files[0].0;
                let mut modules = Vec::new();
                for (path, source) in case.files {
                    fs::write(dir.join(path), source).unwrap();
                    if *path != entry {
                        modules.push(format!("{}={path}", module_name(path)));
                    }
                }
                let lines = runtime_lines.to_string();
                let mut js = vec!["emit-js", entry, "out.mjs", &lines];
                let mut wasm = vec!["emit-wasmgc"];
                js.extend(modules.iter().map(String::as_str));
                wasm.extend(modules.iter().map(String::as_str));
                if matches!(case.name, "assertion" | "invariant_assert") {
                    js.push("<prelude>=prelude.shiki");
                }
                (
                    stage(dir, entry, &js).unwrap(),
                    stage(dir, entry, &wasm).unwrap(),
                )
            })
            .collect();
    }
    copy_compiler(dir);
    let mut driver = String::from(
        "module driver\nimport core_js\nimport wasmgc\nfn main() effects { Console } {\n",
    );
    for case in CASES {
        let sources = case
            .files
            .iter()
            .enumerate()
            .map(|(i, (path, src))| {
                let name = if i == 0 { "@" } else { module_name(path) };
                format!("({name:?}, {src:?})")
            })
            .collect::<Vec<_>>()
            .join(", ");
        let files = case
            .files
            .iter()
            .map(|(path, src)| format!("({path:?}, {src:?})"))
            .collect::<Vec<_>>()
            .join(", ");
        let js_sources = if matches!(case.name, "assertion" | "invariant_assert") {
            format!("{sources}, (\"<prelude>\", {PRELUDE:?})")
        } else {
            sources.clone()
        };
        driver.push_str(&format!(
            "  print(core_js.describe([{js_sources}], [{files}], \"out.mjs\", {runtime_lines}))\n  print({SEPARATOR:?})\n  print(wasmgc.describe([{sources}]))\n  print({SEPARATOR:?})\n"
        ));
    }
    driver.push_str("}\n");
    let path = dir.join("driver.shiki");
    fs::write(&path, driver).unwrap();
    let out = shiki().arg("run").arg(&path).output().unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    let parts = stdout.split_terminator(SEPARATOR).collect::<Vec<_>>();
    assert_eq!(parts.len(), CASES.len() * 2, "{stdout}");
    parts
        .chunks(2)
        .map(|p| (p[0].to_owned(), p[1].to_owned()))
        .collect()
}

/// A `! CODE file:start:end message` rejection must name the code and the
/// `path:line:column` (1-based, in characters) of the Rust diagnostic.
fn position(case: &Case, file: usize, start: usize) -> Option<String> {
    if start >= 1 << 31 {
        return None;
    }
    let (path, source) = case.files[file];
    let before = source[..start].replace("\r\n", "\n").replace('\r', "\n");
    let row = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().unwrap().chars().count() + 1;
    Some(format!("{path}:{row}:{column}:"))
}

#[test]
fn diagnostic_positions() {
    let case = Case {
        name: "lines",
        files: &[("test.shiki", "a\r\nβ\rc\n")],
        expect: "",
    };
    assert_eq!(position(&case, 0, 5).as_deref(), Some("test.shiki:2:2:"));
    assert_eq!(position(&case, 0, 6).as_deref(), Some("test.shiki:3:1:"));
    assert_eq!(position(&case, 0, 8).as_deref(), Some("test.shiki:4:1:"));
    assert_eq!(position(&case, usize::MAX, 1 << 31), None);
}

fn same_rejection(case: &Case, ours: &str, rust: &Output, target: &str) {
    assert!(
        !rust.status.success(),
        "{}/{target}: self-hosted rejected but Rust accepted: {ours}",
        case.name
    );
    let stderr = text(&rust.stderr);
    let line = ours.trim_end();
    let mut words = line.splitn(4, ' ');
    assert_eq!(words.next(), Some("!"), "{}/{target}: {ours}", case.name);
    let code = words.next().unwrap();
    let at = words
        .next()
        .unwrap()
        .split(':')
        .map(|n| n.parse::<usize>().unwrap())
        .collect::<Vec<_>>();
    let message = words.next().unwrap_or("");
    let location = position(case, at[0], at[1]).unwrap_or_default();
    let place = format!("{location} error[{code}]").trim_start().to_owned();
    assert!(
        stderr.contains(&place),
        "{}/{target}: want {place} ({message}) in {stderr}",
        case.name
    );
    let feature = message
        .rsplit(": ")
        .next()
        .unwrap()
        .trim_end_matches(" (core_unsupported)");
    let feature = feature
        .strip_prefix("wasm-gc does not support ")
        .unwrap_or(feature);
    assert!(
        stderr.contains(feature),
        "{}/{target}: want {feature} in {stderr}",
        case.name
    );
}

fn run_node(dir: &Path, args: &[&str]) -> Output {
    Command::new("node")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

/// The expected stdout, or the trap code in the failure report.
fn expected(case: &Case, out: &Output, report: &str, target: &str) {
    if case.expect.starts_with("SHK-") {
        assert!(
            report.contains(case.expect),
            "{}/{target}: want {} in {report}",
            case.name,
            case.expect
        );
    } else {
        assert_eq!(text(&out.stdout), case.expect, "{}/{target}", case.name);
    }
}

#[path = "selfhost/js_map.rs"]
mod js_map;
use js_map::vlq;

/// Every mapped position must be inside its source, with columns in UTF-16
/// code units and lines split at LF, CRLF and lone CR.
fn positions_in_bounds(case: &Case, map: &str) {
    let map: serde_json::Value = serde_json::from_str(map).unwrap();
    assert_eq!(map["version"], 3);
    assert_eq!(map["file"], "out.mjs");
    let mut files = case.files.to_vec();
    if matches!(case.name, "assertion" | "invariant_assert")
        && map["sources"].as_array().unwrap().len() > files.len()
    {
        files.push(("prelude.shiki", PRELUDE));
    }
    assert_eq!(map["sources"].as_array().unwrap().len(), files.len());
    for (i, (path, text)) in files.iter().enumerate() {
        assert_eq!(map["sources"][i], format!("shiki/{i}/{path}"));
        assert_eq!(map["sourcesContent"][i], *text);
    }
    let mappings = map["mappings"].as_str().unwrap();
    let (mut source, mut row, mut column) = (0i64, 0i64, 0i64);
    let mut mapped = 0;
    for s in vlq(mappings) {
        if s.len() < 4 {
            continue;
        }
        source += s[1];
        row += s[2];
        column += s[3];
        let text = files[source as usize]
            .1
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        let line = text.split('\n').nth(row as usize).unwrap();
        assert!(
            column as usize <= line.encode_utf16().count(),
            "{}: column {column} past line {row}",
            case.name
        );
        mapped += 1;
    }
    assert!(mapped > 0, "{}: no mappings", case.name);
}

fn js(case: &Case, dir: &Path, ours: &str, prefix: &str) -> &'static str {
    let rust = dir.join("rust");
    let entry = case.files[0].0;
    let build = |pipeline: &str| {
        rust_backend()
            .args([
                "build",
                entry,
                "--target",
                "js",
                "--pipeline",
                pipeline,
                "-o",
            ])
            .arg("out.mjs")
            .current_dir(&rust)
            .output()
            .unwrap()
    };
    let built = build("core");
    if case.name == "floats" {
        // The raw Shiki emitter gets as far as sqrt(). The seed emitter
        // rejects the first arithmetic intrinsic, before emitting a module.
        assert_eq!(
            ours.trim_end(),
            "! SHK-B001 0:107:123 unsupported on the js target: bootstrap numeric intrinsic"
        );
        assert!(!built.status.success());
        assert!(text(&built.stderr).starts_with("floats.shiki:3:11: error[SHK-B001]: unsupported on the js target: bootstrap numeric intrinsic"));
        return "rejected";
    }
    if ours.starts_with('!') {
        same_rejection(case, ours, &built, "js");
        return "rejected";
    }
    assert!(built.status.success(), "{}/js: {built:?}", case.name);
    let (code, map) = ours.split_once("\u{0}\n").unwrap();
    let map = map.trim_end_matches('\n');
    assert!(code.ends_with("//# sourceMappingURL=out.mjs.map\n"));
    positions_in_bounds(case, &fs::read_to_string(rust.join("out.mjs.map")).unwrap());
    positions_in_bounds(case, map);
    let shiki_dir = dir.join("shiki");
    // Async functions also need the host, clock and channel declarations.
    // Use the same reachable runtime and adjust the prefix in the map.
    use shiki_compiler::compiler_host::js_output;
    let assembled = js_output::assemble(prefix, code, false);
    let map = js_output::remap(map, assembled.runtime_lines()).unwrap();
    positions_in_bounds(case, &map);
    fs::write(
        shiki_dir.join("out.mjs"),
        assembled.runtime + &assembled.program,
    )
    .unwrap();
    fs::write(shiki_dir.join("out.mjs.map"), map).unwrap();
    let a = run_node(&rust, &["out.mjs"]);
    let b = run_node(&shiki_dir, &["out.mjs"]);
    assert_eq!(a.status.code(), b.status.code(), "{}/js", case.name);
    assert_eq!(text(&a.stdout), text(&b.stdout), "{}/js", case.name);
    assert_eq!(text(&a.stderr), text(&b.stderr), "{}/js", case.name);
    if case.name == "handoff" {
        // ADR 0462 leaves communication after the first wait to the
        // executor. Both JS schedulers enqueue the second send before
        // cancellation. Wasm cancels the sender while it is suspended.
        assert!(b.status.success() && b.stderr.is_empty());
        assert_eq!(
            text(&b.stdout),
            "Ok(Some(\"one\"))\n10\nOk(())\nOk(())\n20\n(0, 1)\nOk(Some(\"two\"))\n"
        );
    } else {
        expected(case, &b, &text(&b.stderr), "js");
    }
    "identical"
}

fn wasm_imports(bytes: &[u8]) -> Vec<(&str, &str)> {
    let mut imports = Vec::new();
    for payload in wasmparser::Parser::new(0).parse_all(bytes) {
        if let wasmparser::Payload::ImportSection(section) = payload.unwrap() {
            for import in section.into_imports() {
                let import = import.unwrap();
                imports.push((import.module, import.name));
            }
        }
    }
    imports
}

fn wasm(case: &Case, dir: &Path, runner: &Path, ours: &str) -> &'static str {
    let rust = dir.join("rust");
    let entry = case.files[0].0;
    let built = rust_backend()
        .args(["build", entry, "--target", "wasm-gc", "-o", "out.wasm"])
        .env("SHIKI_WASMGC_JS_STRING", "off")
        .current_dir(&rust)
        .output()
        .unwrap();
    let ours = ours.trim_end();
    if ours.starts_with('!') {
        same_rejection(case, ours, &built, "wasm-gc");
        return "rejected";
    }
    let bytes = decode_wasm(ours);
    let shiki_dir = dir.join("shiki");
    fs::write(shiki_dir.join("out.wasm"), &bytes).unwrap();
    let runner = runner.to_str().unwrap();
    assert!(built.status.success(), "{}/wasm-gc: {built:?}", case.name);
    let original = fs::read(rust.join("out.wasm")).unwrap();
    if matches!(case.name, "assertion" | "invariant_assert") {
        // #863 formats the two integer operands in WasmGC. Only the
        // reference needs to read the formatted text back from the host.
        let mut imports = wasm_imports(&original);
        assert_eq!(imports.pop(), Some(("shiki:host", "take")));
        assert_eq!(wasm_imports(&bytes), imports);
    } else if !case.files[0].1.contains("async fn main") {
        // Async programs use different state machines and executors.
        assert!(bytes == original, "{}/wasm-gc: bytes differ", case.name);
    }
    let a = run_node(&rust, &[runner, "out.wasm"]);
    let b = run_node(&shiki_dir, &[runner, "out.wasm"]);
    assert!(a.status.success(), "{}/wasm-gc: {a:?}", case.name);
    assert_eq!(text(&a.stdout), text(&b.stdout), "{}/wasm-gc", case.name);
    assert_eq!(text(&a.stderr), text(&b.stderr), "{}/wasm-gc", case.name);
    let stderr = text(&b.stderr);
    assert!(
        stderr.starts_with("valid true\n"),
        "{}: {stderr}",
        case.name
    );
    expected(case, &b, &stderr, "wasm-gc");
    if case.name == "sleep_loop" {
        assert_eq!(stderr, "valid true\n");
    }
    if case.name == "assertion" {
        assert!(
            stderr.contains("assertion failed: left < right; left: 5, right: 2"),
            "{stderr}"
        );
    }
    // The old pipeline end to end: `shiki run --target wasm-gc` renders the
    // same trap report as a file:line:column diagnostic.
    let old = rust_backend()
        .args(["run", entry, "--target", "wasm-gc"])
        .env("SHIKI_WASMGC_JS_STRING", "off")
        .current_dir(&rust)
        .output()
        .unwrap();
    assert_eq!(
        text(&old.stdout),
        text(&b.stdout),
        "{}/wasm-gc run",
        case.name
    );
    if let Some(trap) = stderr.lines().find_map(|l| l.strip_prefix("TRAP ")) {
        // [[function, file, start, end, code, message], ...] innermost first.
        let first = trap.trim_start_matches("[[").split(',').collect::<Vec<_>>();
        let file: usize = first[1].parse().unwrap();
        let start: usize = first[2].parse().unwrap();
        let place = position(case, file, start).unwrap_or_default();
        let code = first[4].trim_matches('"');
        let report = text(&old.stderr);
        assert!(
            report.contains(&place) && report.contains(code),
            "{}/wasm-gc: want {place} {code} in {report}",
            case.name
        );
    }
    "identical"
}

fn runner(dir: &Path) -> PathBuf {
    let host = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/backend/wasmgc/host.mjs")
        .canonicalize()
        .unwrap();
    let path = dir.join("runner.mjs");
    fs::write(
        &path,
        format!(
            r#"import fs from "node:fs";
import {{ pathToFileURL }} from "node:url";
import {{ Worker, isMainThread, workerData }} from "node:worker_threads";
// The CLI host's worker and stack (`backend/wasmgc.js`).
if (isMainThread) {{
  new Worker(new URL(import.meta.url), {{ workerData: process.argv[2], resourceLimits: {{ stackSizeMb: 256 }} }});
}} else {{
  const writeAll = (fd, text) => {{
    const buf = Buffer.from(String(text));
    const wait = new Int32Array(new SharedArrayBuffer(4));
    for (let i = 0; i < buf.length; ) {{
      try {{
        i += fs.writeSync(fd, buf, i, buf.length - i);
      }} catch (e) {{
        if (e && (e.code === "EAGAIN" || e.code === "EWOULDBLOCK")) {{
          Atomics.wait(wait, 0, 0, 1);
          continue;
        }}
        throw e;
      }}
    }}
  }};
  const {{ run }} = await import(pathToFileURL({host:?}).href);
  const bytes = fs.readFileSync(workerData);
  writeAll(2, "valid " + WebAssembly.validate(bytes) + "\n");
  const r = await run(bytes, {{ permissions: {{ async: true }}, jsStringBuiltins: "off", stackSize: 255 << 20, stdout: t => writeAll(1, t), stderr: t => writeAll(2, t) }});
  if (!r.ok) writeAll(2, "TRAP " + JSON.stringify(r.trap) + "\n");
}}
"#,
            host = host.to_str().unwrap()
        ),
    )
    .unwrap();
    path
}

#[test]
fn assertion_prelude_matches_utf8_offsets() {
    let prelude = include_str!("../../shiki-interpreter/src/ir/prelude.shiki");
    let (_, body) = include_str!("../../../compiler/wasmgc.shiki")
        .split_once("fn assertion_prelude() -> String {")
        .unwrap();
    let (body, _) = body.split_once("\n}").unwrap();
    let mut count = 0;
    let mut end = 0;
    for line in body
        .lines()
        .map(str::trim)
        .filter(|s| s.starts_with("source +="))
    {
        let (offset, literal) = line
            .strip_prefix("source += \" \".repeat(")
            .unwrap()
            .split_once(" - source.byte_len()) + ")
            .unwrap();
        let offset = offset.parse::<usize>().unwrap();
        let snippet: String = serde_json::from_str(literal).unwrap();
        assert!(offset >= end, "overlapping prelude snippets at {offset}");
        assert_eq!(prelude.find(&snippet), Some(offset), "{snippet}");
        end = offset + snippet.len();
        count += 1;
    }
    assert_eq!(count, 10);
}

#[test]
fn differential() {
    let dir = tempfile::tempdir().unwrap();
    let compiler = dir.path().join("compiler");
    fs::create_dir(&compiler).unwrap();
    let prefix = shiki_compiler::compiler_host::js_runtime();
    let outputs = self_hosted(&compiler, prefix.lines().count());
    let runner = runner(dir.path());
    let mut report = vec![];
    for (case, (js_out, wasm_out)) in CASES.iter().zip(outputs) {
        let root = dir.path().join(case.name);
        for side in ["rust", "shiki"] {
            fs::create_dir_all(root.join(side)).unwrap();
            for (path, src) in case.files {
                fs::write(root.join(side).join(path), src).unwrap();
            }
        }
        let js = js(case, &root, &js_out, &prefix);
        let wasm = wasm(case, &root, &runner, &wasm_out);
        if case.name == "sleep_loop" {
            assert_eq!(js, "identical");
            assert_eq!(wasm, "identical");
        }
        if case.name == "chain_dyn" {
            assert_eq!(js, "identical");
        }
        if matches!(case.name, "chain_dyn" | "invariant_assert") {
            assert_eq!(wasm, "identical", "{}", case.name);
        }
        report.push(format!("{}: js {js}, wasm-gc {wasm}", case.name));
    }
    eprintln!("{}", report.join("\n"));
}

/// The `emit-js` and `emit-wasmgc` stages of `compiler/main.shiki` on a
/// two-module package, against the Rust backends.
#[test]
fn driver_stages() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("main.shiki"), MAIN).unwrap();
    fs::write(root.join("math.shiki"), MATH).unwrap();
    fs::write(root.join("policy.json"), r#"{"read_root": "."}"#).unwrap();
    let driver = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../compiler/main.shiki");
    let stage = |args: &[&str]| {
        if let Some(result) = stage(root, "main.shiki", args) {
            return result;
        }
        let out = shiki()
            .arg("run")
            .arg(&driver)
            .args(["--stdin", "--policy", "policy.json", "--"])
            .args(args)
            .current_dir(root)
            .stdin(fs::File::open(root.join("main.shiki")).unwrap())
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        text(&out.stdout)
    };
    let built = rust_backend()
        .args([
            "build",
            "main.shiki",
            "--target",
            "js",
            "--pipeline",
            "core",
        ])
        .args(["-o", "out.mjs"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    let module = fs::read_to_string(root.join("out.mjs")).unwrap();
    let probe = stage(&["emit-js", "main.shiki", "out.mjs", "0", "math=math.shiki"]);
    let code = probe.split_once("\u{0}\n").unwrap().0;
    let runtime = (module.lines().count() - code.lines().count()).to_string();
    let js = stage(&[
        "emit-js",
        "main.shiki",
        "out.mjs",
        &runtime,
        "math=math.shiki",
    ]);
    let (code, map) = js.split_once("\u{0}\n").unwrap();
    assert!(module.ends_with(code));
    assert_eq!(
        map.trim_end_matches('\n'),
        fs::read_to_string(root.join("out.mjs.map")).unwrap()
    );
    let built = rust_backend()
        .args([
            "build",
            "main.shiki",
            "--target",
            "wasm-gc",
            "-o",
            "out.wasm",
        ])
        .env("SHIKI_WASMGC_JS_STRING", "off")
        .current_dir(root)
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    let hex = stage(&["emit-wasmgc", "math=math.shiki"]);
    let expected = fs::read(root.join("out.wasm"))
        .unwrap()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    assert_eq!(hex.trim_end(), expected);
}

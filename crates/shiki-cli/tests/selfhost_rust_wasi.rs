//! ADR 0299. Exercise the same standalone source on both rustc targets.
use std::{
    fs,
    path::Path,
    process::{Command, Output, Stdio},
};
const CLI: &str = env!("CARGO_BIN_EXE_shiki");
const DEP: &str = "module math\npub fn twice(x: Int) -> Int { x * 2 }";
const CASES: &[(&str, &str)] = &[
    (include_str!("../../../examples/hello.shiki"), ""),
    (
        r#"import math
trait Val { fn val(self: Self) -> Int }
impl Val for Int { fn val(self: Self) -> Int { self } }
fn get[T: Val](x: T) -> Int { x.val() }
fn dynval(x: dyn Val) -> Int { x.val() }
fn inc(x: Int) -> Int { x + 1 }
fn main() effects { Console } {
  let a = math.twice(2)
  let f = fn(x: Int) { x + a }
  let g = inc
  println(g(f(get(1) + dynval(3))))
}"#,
        "",
    ),
    (
        r#"struct Pair { b: Int, a: Int }
enum Tree { Leaf(Int), Branch(Tree, Tree) }
fn main() effects { Console } {
  let t = Branch(Leaf(2), Leaf(3))
  println(t)
  println(match t { Branch(x, _) => x, _ => Leaf(0) })
  println((Pair { a: 2, b: 1 }, Some(4)))
  let mut a = [1, 2]
  let old = a
  a[0] = 3
  println(old)
  println(a.push(4).view(1, 3).len())
  println("式a".as_view().len())
}"#,
        "",
    ),
    (
        "fn main() effects { Console } { println(\"式\"); println(9223372036854775807 + 1) }",
        "SHK-R001",
    ),
    (
        "fn div(x: Int) -> Int { 42 / x }\nfn main() effects { Console } { defer { println(1) }; defer { let v = 1 / 0 }; println(div(0)) }",
        "SHK-R002",
    ),
    ("fn main() { assert false }", "SHK-R003"),
    (
        "fn f(x: Int) -> Int requires x > 0 ensures result > 0 { x }\nfn main() effects { Console } { println(f(0)) }",
        "SHK-R004",
    ),
    (
        "struct R { x: Int, invariant x > 0 }\nfn make(v: Int) -> Int { R { x: v }.x }\nfn main() effects { Console } { println(make(0)) }",
        "SHK-R004",
    ),
    (
        "fn down(n: Int) -> Int { 1 + down(n + 1) }\nfn main() effects { Console } { println(down(0)) }",
        "SHK-R005",
    ),
    (
        "fn main() effects { Console } { let a = [1]; println(a[2]) }",
        "SHK-R007",
    ),
    (
        r#"fn main() -> Result[Unit, String] effects { Console } {
  defer { println(1) }
  errdefer { println(2) }
  let r: Result[Int, String] = Err("bad")
  let x = r?
  println(x)
  Ok(())
}"#,
        "SHK-R011",
    ),
    ("fn main() -> Option[Unit] { None }", "SHK-R011"),
    (
        "import math\nfn main() effects { Console } { println(math.twice(9223372036854775807)) }",
        "SHK-R001",
    ),
    (
        r#"enum List { Nil, Cons(Int, List) }
fn main() effects { Console } {
  let mut list = Nil
  for i in 0..<100001 {
    list = Cons(i, list)
    if i == 10000 { println(i) }
  }
}"#,
        "SHK-R005",
    ),
];

fn checked(cmd: &mut Command) -> Vec<u8> {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

fn compiler() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../compiler"))
}

#[test]
fn stages_share_abi() {
    let emit = |stage: &str| {
        checked(
            Command::new(CLI)
                .arg("run")
                .arg(compiler().join("main.shiki"))
                .args(["--stdin", "--", stage])
                .stdin(Stdio::from(
                    fs::File::open(compiler().join("../examples/hello.shiki")).unwrap(),
                )),
        )
    };
    let code = emit("emit-rust");
    assert_eq!(code, emit("emit-wasi"));
    let text = String::from_utf8(code).unwrap();
    assert!(text.starts_with(concat!(
        include_str!("../../shiki-interpreter/src/backend/direct.rs.in"),
        include_str!("../../shiki-interpreter/src/backend/core_rust.rs.in")
    )));
    assert!(text.ends_with(include_str!("../../../compiler/rust_diagnostic.rs.in")));
}

// Batch lowering so the bootstrap compiler is loaded only once.
fn generate(dir: &Path) -> Vec<String> {
    for file in fs::read_dir(compiler()).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_some_and(|e| e == "shiki") && !path.ends_with("main.shiki") {
            fs::copy(&path, dir.join(path.file_name().unwrap())).unwrap();
        }
    }
    let mut driver =
        String::from("module driver\nimport core_rust\nfn main() effects { Console } {\n");
    for (source, _) in CASES {
        driver.push_str(&format!("  print(core_rust.emit([(\"@\", \"main.shiki\", {source:?}), (\"math\", \"math.shiki\", {DEP:?})]).unwrap())\n  println(\"--END--\")\n"));
    }
    for source in [
        "fn main() { let x = 'λ' }",
        "fn main() { let x = 1.0 }",
        "fn main() { let x = 1 << 2 }",
        "effect Ask(x: Int) -> Int\nfn body() -> Int effects { Ask } { Ask(3) }\nfn main() { let x = Ask.handle(body, fn(x: Int) { x + 1 }) }",
    ] {
        driver.push_str(&format!("  match core_rust.emit([(\"@\", \"main.shiki\", {source:?})]) {{ Err(s) => {{ assert s.starts_with(\"SHK-B001\") }}, Ok(_) => {{ assert false }} }}\n"));
    }
    driver.push_str("}\n");
    fs::write(dir.join("driver.shiki"), driver).unwrap();
    let out = checked(
        Command::new(CLI)
            .current_dir(dir)
            .args(["run", "driver.shiki"]),
    );
    let programs = String::from_utf8(out)
        .unwrap()
        .split_terminator("--END--\n")
        .map(str::to_owned)
        .collect::<Vec<_>>();
    assert_eq!(programs.len(), CASES.len());
    programs
}

const RUNNER: &str = r#"
const {Worker}=require('node:worker_threads');
new Worker(`const {workerData}=require('node:worker_threads');
const {WASI}=require('node:wasi'), fs=require('node:fs');
const w=new WASI({version:'preview1',args:workerData,env:{SHIKI_BACKTRACE:'1'},returnOnExit:true});
const m=new WebAssembly.Module(fs.readFileSync(workerData[0]));
process.exitCode=w.start(new WebAssembly.Instance(m,{wasi_snapshot_preview1:w.wasiImport}));`, {eval:true,workerData:process.argv.slice(1),resourceLimits:{stackSizeMb:64}}).on("exit",c=>{process.exitCode=c});
"#;
fn run(dir: &Path, file: &Path, wasm: bool, json: bool) -> Output {
    let mut cmd = if wasm {
        let mut cmd = Command::new("node");
        cmd.args(["--no-warnings", "-e", RUNNER]).arg(file);
        cmd
    } else {
        Command::new(file)
    };
    if json {
        cmd.arg("--format=json");
    }
    cmd.current_dir(dir)
        .env("SHIKI_BACKTRACE", "1")
        .output()
        .unwrap()
}
fn same(a: Output, b: &Output, source: &str) {
    assert_eq!(
        (
            a.status.code(),
            String::from_utf8_lossy(&a.stdout),
            String::from_utf8_lossy(&a.stderr)
        ),
        (
            b.status.code(),
            String::from_utf8_lossy(&b.stdout),
            String::from_utf8_lossy(&b.stderr)
        ),
        "{source}"
    );
}

#[test]
fn differential() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let programs = generate(dir);
    let lib = checked(Command::new("rustc").args([
        "--print",
        "target-libdir",
        "--target",
        "wasm32-wasip1",
    ]));
    let wasi = Path::new(String::from_utf8_lossy(&lib).trim()).is_dir()
        && Command::new("node").arg("--version").output().is_ok();
    assert!(wasi || std::env::var_os("SHIKI_REQUIRE_WASI").is_none());
    fs::write(dir.join("math.shiki"), DEP).unwrap();
    for ((source, code), program) in CASES.iter().zip(programs) {
        fs::write(dir.join("main.shiki"), source).unwrap();
        fs::write(dir.join("guest.rs"), program).unwrap();
        for wasm in [false, true] {
            if wasm && !wasi {
                continue;
            }
            let target = if wasm { "wasm" } else { "native" };
            let reference = Command::new(CLI)
                .current_dir(dir)
                .env("SHIKI_BACKTRACE", "1")
                .args(["run", "main.shiki", "--target", target, "--format=json"])
                .output()
                .unwrap();
            assert_eq!(
                reference.status.success(),
                code.is_empty(),
                "{source}: {}",
                String::from_utf8_lossy(&reference.stderr)
            );
            assert!(
                String::from_utf8_lossy(&reference.stderr).contains(code),
                "{source}: {}",
                String::from_utf8_lossy(&reference.stderr)
            );
            let ext = if wasm {
                "wasm"
            } else {
                std::env::consts::EXE_EXTENSION
            };
            let old = dir.join("old").with_extension(ext);
            let new = dir.join("new").with_extension(ext);
            checked(
                Command::new(CLI)
                    .current_dir(dir)
                    .args(["build", "main.shiki", "--target", target, "-o"])
                    .arg(&old),
            );
            let mut rustc = Command::new("rustc");
            rustc
                .current_dir(dir)
                .args([
                    "--edition=2024",
                    "-Cpanic=abort",
                    "-Copt-level=2",
                    "-Cstrip=symbols",
                    "guest.rs",
                    "-o",
                ])
                .arg(&new);
            if wasm {
                rustc.args([
                    "--target",
                    "wasm32-wasip1",
                    "-Clink-arg=-zstack-size=33554432",
                    "-Clink-arg=--export=__stack_pointer",
                ]);
            }
            checked(&mut rustc);
            eprintln!(
                "wasm={wasm} {code} old={} new={}",
                old.metadata().unwrap().len(),
                new.metadata().unwrap().len()
            );
            same(
                run(dir, &new, wasm, false),
                &run(dir, &old, wasm, false),
                source,
            );
            same(run(dir, &new, wasm, true), &reference, source);
        }
    }
}

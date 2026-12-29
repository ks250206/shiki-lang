//! Stage 0 -> independently executable compiler -> standalone native user program.
#![cfg(not(target_family = "wasm"))]
use object::{Object, ObjectSymbol};
use shiki_interpreter::{ir, native_abi, native_codegen};
#[path = "selfhost/assertions.rs"]
mod assertions;
#[path = "selfhost/math_bits.rs"]
mod math_bits;
#[path = "selfhost/moves.rs"]
mod moves;
#[path = "selfhost/reuse.rs"]
mod reuse;
#[path = "selfhost/sanitizer.rs"]
mod sanitizer;
#[path = "selfhost/sroa.rs"]
mod sroa;
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

fn ok(cmd: &mut Command) -> Output {
    let o = cmd.output().unwrap();
    assert!(o.status.success(), "{cmd:?}: {o:?}");
    o
}

fn compare(dir: &Path, stage: &Path, entry: &str, expected: &str) {
    let app = dir.join("app.exe");
    ok(Command::new(stage)
        .current_dir(dir)
        .args(["build", entry, "--target", "native", "-o", "app.exe"]));
    let bytes = fs::read(&app).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    for sym in file.symbols().chain(file.dynamic_symbols()) {
        let name = sym.name().unwrap_or("").to_lowercase();
        assert!(
            ![
                "cranelift",
                "regalloc2",
                "shiki_emit",
                "shiki_compiler",
                "shiki_jit"
            ]
            .iter()
            .any(|s| name.contains(s)),
            "{name}"
        );
    }
    ok(Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .args([
            "build",
            entry,
            "--target",
            "native",
            "--pipeline",
            "core",
            "-o",
            "reference.exe",
        ])
        .env_remove("CC"));
    let run = |p: &Path| {
        Command::new(p)
            .arg("--format=json")
            .env("SHIKI_BACKTRACE", "full")
            .output()
            .unwrap()
    };
    let actual = run(&app);
    let reference = run(&dir.join("reference.exe"));
    assert_eq!(actual.status.code(), reference.status.code());
    assert_eq!(actual.stdout, reference.stdout);
    assert_eq!(actual.stderr, reference.stderr);
    assert_eq!(actual.stdout, expected.as_bytes());
    if !actual.status.success() {
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&actual.stderr).unwrap()["code"],
            "SHK-R002"
        );
    }
}

fn actions(list: &[native_abi::Action]) -> String {
    use native_abi::Action::*;
    list.iter()
        .map(|action| {
            let (name, id) = match action {
                Borrow(id) => ("Borrow", id),
                Move(id) => ("Move", id),
                Release(id) => ("Release", id),
                Retain(id) => ("Retain", id),
                EnsureUnique(id) => ("EnsureUnique", id),
            };
            format!(" {name}(v{})", id.0)
        })
        .collect()
}

fn numeric_builtins(dir: &Path, stage: &Path) {
    let build = |src: &str| {
        fs::write(dir.join("numeric.shiki"), src).unwrap();
        ok(Command::new(stage).current_dir(dir).args([
            "build",
            "numeric.shiki",
            "--pipeline",
            "core",
            "--target",
            "native",
            "-o",
            "numeric.exe",
        ]));
        Command::new(dir.join("numeric.exe"))
            .arg("--format=json")
            .output()
            .unwrap()
    };
    for src in [
        include_str!("../../../tests/conformance/transcendental-bits.shiki"),
        include_str!("selfhost/native_math.shiki"),
        &math_bits::source(),
        include_str!("selfhost/native_order.shiki"),
        include_str!("selfhost/native_ad.shiki"),
        include_str!("selfhost/native_ad_parity.shiki"),
        // Map lookup and nullable columns must preserve the F64 tape index.
        include_str!("selfhost/native_ad_collections.shiki"),
        include_str!("selfhost/native_dot.shiki"),
    ] {
        let native = build(src);
        assert!(native.status.success(), "{native:?}");
        let reference = ok(Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir)
            .env("SHIKI_FRONTEND", "stage0")
            .args(["run", "numeric.shiki", "--target", "interpreter"]));
        assert_eq!(
            String::from_utf8(native.stdout).unwrap(),
            String::from_utf8(reference.stdout).unwrap(),
            "{src}"
        );
    }
    let dot =
        ok(Command::new(stage)
            .current_dir(dir)
            .args(["build", "numeric.shiki", "--emit", "clif"]));
    assert!(String::from_utf8(dot.stdout).unwrap().contains("f64x2"));
    for src in [
        include_str!("selfhost/native_dot.shiki").replace("4.0],3", "4.0],4"),
        "fn main() effects { Console } { println([1.0].grad(fn(p: Array[F64]) { p[1] })) }".into(),
    ] {
        let trapped = build(&src);
        assert_eq!(trapped.status.code(), Some(1), "{trapped:?}");
        let d: serde_json::Value = serde_json::from_slice(&trapped.stderr).unwrap();
        assert_eq!(d["code"], "SHK-R007");
    }
    let carried = build(
        "fn fill(mut xs: Array[Int]) -> Array[Int] { for i in 0..<3 { xs[i] = i + 1 }; xs }
         fn main() effects { Console } { println(fill([0, 0, 0])) }",
    );
    assert!(carried.status.success(), "{carried:?}");
    assert_eq!(carried.stdout, b"[1, 2, 3]\n");
    let out = build(
        r#"
fn shift(x: Int, n: Int) -> Int { (x << n) >> n }
fn main() effects { Console } {
  println(shift(-3, 1))
  println(Int.MIN >> 0)
  println(1 << 63)
  println(Int.MIN >> 63)
  println(Int.MIN << 1)
  println(-9 >> 1)
  let mut xs = Array.filled(3, 1.125)
  let original = xs
  xs[1] = 1.375
  println(original[1].to_fixed(2).unwrap() + " " + xs[1].to_fixed(2).unwrap())
  println(f"{xs[1]:.3f}")
  println(Array.filled(2, true)[1])
  println(Array.filled(2, -42)[0].to_string())
  println(Array.filled(0, 7).len().to_string())
  println(Int.MIN.to_string() + " " + Int.MAX.to_string())
}
"#,
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "-3\n-9223372036854775808\n-9223372036854775808\n-1\n0\n-5\n1.12 1.38\n1.375\ntrue\n-42\n0\n-9223372036854775808 9223372036854775807\n"
    );
    let clif =
        ok(Command::new(stage)
            .current_dir(dir)
            .args(["build", "numeric.shiki", "--emit", "clif"]));
    let clif = String::from_utf8(clif.stdout).unwrap();
    assert!(clif.contains(" = ishl") && clif.contains(" = sshr"));
    assert!(!clif.contains("int_shl_checked") && !clif.contains("int_shr_checked"));

    for (op, count) in [("<<", "-1"), (">>", "64"), ("<<", "64"), (">>", "Int.MIN")] {
        let src = format!(
            "fn shift(n: Int) -> Int {{ 1 {op} n }}\nfn main() {{ let x = shift({count}) }}"
        );
        let out = build(&src);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let d: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(d["code"], "SHK-R001");
        assert_eq!(d["message"], "integer overflow");
        assert_eq!(d["span"]["startByte"], src.find("1 ").unwrap());
    }
}

fn persistent_trees(dir: &Path, stage: &Path) {
    for (name, error) in [("tree_keys", ""), ("tree_map_values", "SHK-R005")] {
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/wasmgc/{name}.shiki"));
        let exe = dir.join("tree.exe");
        ok(Command::new(stage)
            .args(["build", "--target", "native"])
            .arg(&source)
            .arg("-o")
            .arg(&exe));
        let out = Command::new(exe).output().unwrap();
        assert_eq!(out.status.success(), error.is_empty(), "{out:?}");
        if error.is_empty() {
            let reference = ok(Command::new(env!("CARGO_BIN_EXE_shiki"))
                .arg("run")
                .arg(&source));
            assert_eq!(out.stdout, reference.stdout);
            let output = String::from_utf8(out.stdout).unwrap();
            let lines = output.lines().collect::<Vec<_>>();
            assert_eq!(lines.len(), 8);
            for pair in lines.as_chunks::<2>().0 {
                assert_eq!(pair[0], pair[1]);
            }
        } else {
            assert_eq!(out.stdout, b"1\n");
            assert!(
                String::from_utf8_lossy(&out.stderr)
                    .contains("tree_map_values.shiki:9:13: error[SHK-R005]"),
                "{out:?}"
            );
        }
    }
}

// Also run by itself while working on updates in place (#659).
fn run_updates_in_place(f: impl FnOnce(&Path, &Path)) {
    let tmp = tempfile::tempdir().unwrap();
    let stage = tmp.path().join("stage1.exe");
    stage1::build(&stage);
    f(tmp.path(), &stage);
}

#[test]
fn updates_in_place_core_and_diagnostics() {
    run_updates_in_place(moves::compare_core_and_diagnostics);
}

#[test]
fn updates_in_place_order_1_of_3() {
    run_updates_in_place(|dir, stage| moves::compare_order(dir, stage, 0));
}

#[test]
fn updates_in_place_order_2_of_3() {
    run_updates_in_place(|dir, stage| moves::compare_order(dir, stage, 1));
}

#[test]
fn updates_in_place_order_3_of_3() {
    run_updates_in_place(|dir, stage| moves::compare_order(dir, stage, 2));
}

#[test]
fn updates_in_place_failures() {
    run_updates_in_place(moves::compare_failures);
}

#[test]
fn updates_in_place_handlers_and_async() {
    run_updates_in_place(moves::compare_handlers_and_async);
}

#[test]
fn updates_in_place_linear_structs_arrays() {
    run_updates_in_place(moves::compare_linear_first_half);
}

#[test]
fn updates_in_place_linear_maps_cells() {
    run_updates_in_place(moves::compare_linear_second_half);
}

// #954 and #972. Compare the observable bits (including signed zero)
// against the evaluator, and bound dispatch separately from printing.
#[test]
fn scalar_cells_and_float_intrinsics() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = dir.join("stage1.exe");
    stage1::build(&stage);
    let edges = r#"fn main() effects { State, Console } {
  let xs = [0.0, -0.0, 5.0e-324, -5.0e-324, 1.0 / 0.0, -1.0 / 0.0, 0.0 / 0.0,
    0.49999999999999994, -0.49999999999999994, 0.5, -0.5, 1.5, -1.5, 2.5, -2.5,
    4503599627370495.0, 4503599627370495.5, 4503599627370496.0, 4503599627370497.0,
    -4503599627370495.0, -4503599627370495.5, -4503599627370496.0, -4503599627370497.0]
  let f = Cell.new(0.0)
  for x in xs {
    f.set(x)
    let y = f.get()
    println((y.to_bits(), y.is_finite(), y.is_infinite(), y.floor().to_bits(), y.ceil().to_bits(), y.trunc().to_bits(), y.round().to_bits()))
    for z in [0.0, -0.0, 1.0, 0.0 / 0.0] {
      println((y.min(z).to_bits(), y.max(z).to_bits(), z.min(y).to_bits(), z.max(y).to_bits()))
    }
  }
  f.set(F64.from_bits(9221120237041090561u64))
  println(f.get().to_bits())
  f.set(f.get() + 1.0)
  println(f.get().to_bits())
  let flag = Cell.new(false)
  let ch = Cell.new('a')
  let text = Cell.new("abc")
  let list = Cell.new([1, 2])
  flag.set(!flag.get())
  ch.set('式')
  text.set(text.get() + "!")
  list.set(list.get().push(3))
  println((flag.get(), ch.get(), text.get(), list.get()))
}
"#;
    let hot = r#"fn main() effects { State, Console } {
  let acc = Cell.new(0)
  let f = Cell.new(0.0)
  let flag = Cell.new(false)
  let ch = Cell.new('a')
  for i in 0..<1024 {
    let x = i.to_f64() + 0.5
    f.set(x.floor().min(x.ceil()) + x.trunc().max(x.round()))
    flag.set(f.get().is_finite() && !x.is_infinite())
    ch.set(if flag.get() { 'a' } else { 'b' })
    if ch.get() == 'a' { acc.set(acc.get() + 1) }
  }
  println(acc.get())
}
"#;
    for (source, check_ops) in [(edges, false), (hot, true)] {
        fs::write(dir.join("case.shiki"), source).unwrap();
        let expected = ok(Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir)
            .env("SHIKI_FRONTEND", "stage0")
            .args(["run", "case.shiki", "--pipeline", "legacy"]));
        ok(Command::new(&stage).current_dir(dir).args([
            "build",
            "case.shiki",
            "--target",
            "native",
            "--release",
            "-o",
            "case.exe",
        ]));
        let actual = ok(Command::new(dir.join("case.exe")).env("SHIKI_NATIVE_COUNTS", "full"));
        assert_eq!(actual.stdout, expected.stdout);
        let log = String::from_utf8(actual.stderr).unwrap();
        let count = |key: &str| {
            log.split_whitespace()
                .find_map(|s| s.strip_prefix(key))
                .unwrap()
                .parse::<u64>()
                .unwrap()
        };
        assert_eq!(count("alloc_count="), count("free_count="), "{log}");
        if check_ops {
            assert!(count("opcode_count=") < 32, "{log}");
        }
        let jit = ok(Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir)
            .env("SHIKI_STAGE2_BIN", &stage)
            .env_remove("SHIKI_FRONTEND")
            .args(["run", "case.shiki", "--target", "jit", "--pipeline", "core"]));
        assert_eq!(jit.stdout, expected.stdout);
    }
}

#[test]
fn bootstrap() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = dir.join("stage1.exe");
    stage1::build(&stage);
    numeric_builtins(dir, &stage);
    assertions::compare(dir, &stage, false);
    sroa::compare(dir, &stage);
    reuse::compare(dir, &stage);
    persistent_trees(dir, &stage);
    let fails = |args: &[&str], expected: &str| {
        let output = Command::new(&stage)
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(stderr.trim_end(), expected, "{args:?}");
    };
    fs::write(dir.join("b.shiki"), "module b\nimport a\n").unwrap();
    for (entry, dependency, expected) in [
        (
            "import a",
            "import b",
            "b.shiki:2:8: error[SHK-I003]: cyclic import of 'a'",
        ),
        (
            "import a",
            "import a",
            "a.shiki:2:8: error[SHK-I003]: cyclic import of 'a'",
        ),
        (
            "module main\nimport a",
            "import main",
            "a.shiki:2:8: error[SHK-I003]: cyclic import of 'main'",
        ),
        (
            "import missing",
            "",
            "main.shiki:1:8: error[SHK-I002]: cannot import 'missing': not found",
        ),
    ] {
        fs::write(dir.join("main.shiki"), format!("{entry}\nfn main() {{}}\n")).unwrap();
        fs::write(dir.join("a.shiki"), format!("module a\n{dependency}\n")).unwrap();
        fails(&["check", "main.shiki"], expected);
    }
    fs::create_dir(dir.join("math")).unwrap();
    fs::write(
        dir.join("main.shiki"),
        include_str!("../../../examples/modules/main.shiki"),
    )
    .unwrap();
    fs::write(
        dir.join("math/geometry.shiki"),
        include_str!("../../../examples/modules/math/geometry.shiki"),
    )
    .unwrap();
    let invoke = |args: &[&str]| ok(Command::new(&stage).current_dir(dir).args(args)).stdout;
    invoke(&["check", "main.shiki"]);
    for (emit, path) in [("core", "out."), ("core-json", "out ")] {
        fails(
            &["build", "main.shiki", "--emit", emit, "-o", path],
            "SHK-B002 refusing source or ambiguous output path",
        );
    }
    compare(dir, &stage, "main.shiki", "25\n");
    assert_eq!(invoke(&["run", "main.shiki"]), b"25\n");
    fs::create_dir(dir.join("helper")).unwrap();
    fs::write(
        dir.join("helper/mod.shiki"),
        "module helper\npub fn id[T](x:T) -> T { x }",
    )
    .unwrap();
    fs::write(
        dir.join("main.shiki"),
        r#"import helper
trait Val { fn val(self: Self) -> Int }
struct V { x: Int }
impl Val for V { fn val(self: Self) -> Int { self.x } }
fn work() -> Result[Int, String] effects { Console } {
  defer { println(1) }
  errdefer { println(2) }
  let r: Result[Int, String] = Err("bad")
  let x = r?
  Ok(x)
}
fn answer(x: Int) -> Int requires x > 0 ensures result > 0 { x + 1 }
fn main() effects { Console } {
  let a = [41,2]
  let add = fn(x:Int) { answer(x) }
  let v = V { x: add(helper.id(a[0])) }
  println(v.val())
  let r = work()
}"#,
    )
    .unwrap();
    // The Rust CLI uses the flat module spelling. Confirm the directory
    // fallback separately before comparing the two pipelines.
    assert_eq!(invoke(&["run", "main.shiki"]), b"42\n2\n1\n");
    fs::rename(dir.join("helper/mod.shiki"), dir.join("helper.shiki")).unwrap();
    compare(dir, &stage, "main.shiki", "42\n2\n1\n");
    let request: serde_json::Value =
        serde_json::from_slice(&invoke(&["build", "main.shiki", "--emit", "core-json"])).unwrap();
    assert_eq!(request["abi"], shiki_rt::SHIKI_RT_ABI_VERSION);
    assert_eq!(request["sources"][1][0], "helper.shiki");
    let mut core: ir::Program<ir::core::Function> =
        serde_json::from_value(request["core"].clone()).unwrap();
    let verified = ir::verify(&core).unwrap();
    let plan = native_abi::lower_staged(&verified).unwrap();
    let text = String::from_utf8(invoke(&["build", "main.shiki", "--emit", "clif"])).unwrap();
    // User objects take the AOT path in the bridge, including logical inline frames.
    let verified = ir::opt::verify_aot(&mut core, &ir::opt::OptConfig::default()).unwrap();
    let mut clif = String::new();
    native_codegen::verified_object_with_clif(&verified, |_, _| Ok(vec![0]), Some(&mut clif))
        .unwrap();
    assert!(!clif.is_empty());
    let symbolic = text.strip_suffix(&clif).expect("final optimized CLIF");
    assert!(
        symbolic.starts_with("; shiki ABI 4 slots 4 (before Core optimization and RC elision)\n")
    );
    assert!(symbolic.lines().all(|line| line.starts_with("; ")));
    assert!(symbolic.contains(" = call %shiki_rt_value("));
    for op in [
        "; ssa.i64",
        " = sadd_overflow cold R001",
        " = load.index cold bounds",
        "; sync v",
        "; reload.i64",
        "; brif v",
    ] {
        assert!(symbolic.contains(op), "missing hybrid plan operation {op}");
    }
    assert_eq!(
        text.as_bytes(),
        invoke(&["build", "main.shiki", "--emit", "clif"])
    );
    for (i, frame) in plan.functions.iter().enumerate() {
        let section = symbolic.split("; f").nth(i + 1).unwrap();
        let mut blocks = section.split("; block").skip(1);
        for b in &frame.blocks {
            let listing = blocks.next().unwrap();
            let mut lines = listing.lines().filter(|line| line.starts_with("; v"));
            for step in &b.steps {
                let line = lines.next().unwrap();
                assert!(line.starts_with(&format!("; v{} = ", step.result.0)));
                let suffix = format!("{} failure{}", actions(&step.args), actions(&step.failure));
                assert!(line.ends_with(&suffix), "{line} expected {suffix}");
            }
            assert!(lines.next().is_none());
            let mut exits = listing.lines().filter(|line| line.starts_with("; edge "));
            for edge in &b.exits {
                let line = exits.next().unwrap();
                let suffix = format!("{} cleanup{}", actions(&edge.args), actions(&edge.cleanup));
                assert!(line.ends_with(&suffix), "{line} expected {suffix}");
            }
            assert!(exits.next().is_none());
        }
        for (id, repr) in &frame.values {
            let words = repr
                .words()
                .iter()
                .map(|s| match s {
                    native_abi::Scalar::U8 => "i8",
                    native_abi::Scalar::U32 => "i32",
                    native_abi::Scalar::I64 => "i64",
                    native_abi::Scalar::Ptr => "ptr",
                    _ => panic!("unexpected native word {s:?}"),
                })
                .collect::<Vec<_>>()
                .join(",");
            let kind = format!("{repr:?}");
            let name = kind.split('(').next().unwrap();
            assert!(
                section.contains(&format!("; slot v{} {name}({words})", id.0)),
                "{section}"
            );
        }
    }
    invoke(&["build", "main.shiki", "--emit", "obj", "-o", "program.o"]);
    assert_eq!(
        object::File::parse(fs::read(dir.join("program.o")).unwrap().as_slice())
            .unwrap()
            .kind(),
        object::ObjectKind::Relocatable
    );
    fs::write(
        dir.join("helper.shiki"),
        "module helper\npub fn bad(n:Int) -> Int { 42 / n }",
    )
    .unwrap();
    fs::write(
        dir.join("main.shiki"),
        "import helper\nfn main() { let x = helper.bad(0) }",
    )
    .unwrap();
    compare(dir, &stage, "main.shiki", "");
    fs::write(dir.join("format.shiki"), "fn main(){ }").unwrap();
    invoke(&["fmt", "format.shiki"]);
    invoke(&["fmt", "--check", "format.shiki"]);
    assert_eq!(
        fs::read_to_string(dir.join("format.shiki")).unwrap(),
        "fn main() {}\n"
    );
    let stdin = |source: &str| {
        let mut child = Command::new(&stage)
            .current_dir(dir)
            .args(["build", "--stdin", "--target", "native", "-o", "stdin.exe"])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(source.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    let result = stdin("fn main() effects { Console } { println(42) }");
    assert!(result.status.success(), "{result:?}");
    assert_eq!(ok(&mut Command::new(dir.join("stdin.exe"))).stdout, b"42\n");
    let float = stdin("fn main() effects { Console } { println(1.5) }");
    assert!(float.status.success(), "{float:?}");
    assert_eq!(
        ok(&mut Command::new(dir.join("stdin.exe"))).stdout,
        b"1.5\n"
    );
    let original = fs::read(dir.join("stdin.exe")).unwrap();
    let bad = stdin(
        "enum Color { Red, Green } fn main() effects { Console } { println(Json.encode(EnumSet.single(Color.Red))) }",
    );
    assert!(!bad.status.success() && String::from_utf8_lossy(&bad.stderr).contains("SHK-B001"));
    assert_eq!(fs::read(dir.join("stdin.exe")).unwrap(), original);
}

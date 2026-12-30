//! ADR 0327. Exercise actual command routes, including the embedded frontend.
use std::process::{Command, Output};

fn command(stage0: bool) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.env("RUSTC", "/nonexistent/rustc")
        .env("CARGO", "/nonexistent/cargo")
        .env("SHIKI_EXCERPT", "1");
    if stage0 {
        cmd.env("SHIKI_FRONTEND", "stage0");
    } else {
        cmd.env_remove("SHIKI_FRONTEND");
    }
    cmd
}

fn invoke(source: &str, args: &[&str]) -> Output {
    frontend(source, args, false)
}

fn frontend(source: &str, args: &[&str], stage0: bool) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("main.shiki");
    std::fs::write(&path, source).unwrap();
    command(stage0).args(args).arg(path).output().unwrap()
}

const SHADOW: &str = r#"struct Parallel { n: Int }
impl Parallel { fn map(xs: Array[Int], f: fn(Int) -> Int) -> Int { f(xs.len()) } }
fn main() effects { Console } { println(Parallel.map([1, 2, 3], fn(x) { x * 10 })) }
"#;

#[test]
fn namespace_respects_types_imports_and_bindings() {
    let enumeration = r#"enum Parallel { One, Two }
impl Parallel {
  fn filter(x: Int) -> Int { x + 1 }
  fn reduce() -> Int { 4 }
}
fn main() effects { Console } { println(Parallel.filter(Parallel.reduce())) }
"#;
    let local = r#"struct Receiver { n: Int }
impl Receiver { fn map(self: Receiver, x: Int) -> Int { x + self.n } }
fn main() effects { Console } {
  let Parallel = Receiver { n: Parallel.map([12], fn(x) { x * 2 })[0] }
  println(Parallel.map(6))
}
"#;
    let dir = tempfile::tempdir().unwrap();
    let entry = dir.path().join("main.shiki");
    std::fs::write(
        dir.path().join("helper.shiki"),
        "module helper\npub struct Parallel { n: Int }\nimpl Parallel { pub fn map(x: Int) -> Int { x + 1 } }\npub fn map(x: Int) -> Int { x + 2 }\n",
    ).unwrap();
    for stage0 in [true, false] {
        assert_eq!(success(frontend(SHADOW, &["run"], stage0)), b"30\n");
        let missing = SHADOW
            .lines()
            .filter(|line| !line.starts_with("impl "))
            .collect::<Vec<_>>()
            .join("\n");
        let out = frontend(&missing, &["check"], stage0);
        assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("Parallel"));
        assert_eq!(success(frontend(enumeration, &["run"], stage0)), b"5\n");
        assert_eq!(success(frontend(local, &["run"], stage0)), b"30\n");
        for (import, expected) in [("helper.{Parallel}", "6\n"), ("helper as Parallel", "7\n")] {
            std::fs::write(&entry, format!("import {import}\nfn main() effects {{ Console }} {{ println(Parallel.map(5)) }}\n")).unwrap();
            let out = command(stage0).arg("run").arg(&entry).output().unwrap();
            assert_eq!(success(out), expected.as_bytes());
        }
    }
}

#[test]
#[ignore = "wall-clock regression check for a release build on a multi-CPU host"]
fn interpreter_worker_stack_headroom() {
    if cfg!(debug_assertions) || std::thread::available_parallelism().map_or(1, usize::from) < 2 {
        return;
    }
    // The array allocation keeps this callback on the general evaluator path.
    let source = r#"fn main() effects { Console } {
  let mut xs: Array[Int] = []
  for i in 0..<65536 { xs = xs.push(i) }
  let ys = xs.par_map(fn(i) {
    let pair = [i, i + 1]
    pair[1]
  })
  println(ys[65535])
}
"#;
    let start = std::time::Instant::now();
    assert_eq!(
        success(invoke(source, &["run", "--target", "interpreter"])),
        b"65536\n"
    );
    let elapsed = start.elapsed();
    assert!(elapsed < std::time::Duration::from_secs(1), "{elapsed:?}");
}

const PROGRAM: &str = r#"
fn compute(xs: Array[Int]) -> Int {
  let bias = 1
  let ys = xs.par_map(fn(x) { x + bias }).par_filter(fn(x) { x % 2 == 0 })
  ys.par_reduce(7, fn(a, b) { a - b })
}
fn main() effects { Console } {
  let mut xs: Array[Int] = []
  println(compute(xs))
  for i in 0..<10001 {
    xs = xs.push(i)
    if i == 0 || i == 16 { println(compute(xs)) }
  }
  println(compute(xs))
  let mut words: Array[String] = []
  for i in 0..<513 { words = words.push("x") }
  println(words.par_reduce("!", fn(a, b) { a + "(" + b + ")" }))
  println(Parallel.reduce(Parallel.filter(Parallel.map([2, 5, 4], fn(x) { x * 2 }), fn(x) { x > 5 }), 0, fn(a, b) { a * 10 + b }))
}
"#;

fn verify(target: &[&str]) {
    let output = invoke(PROGRAM, target);
    assert!(
        output.status.success(),
        "{target:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let leaf = format!("x{}", "(x)".repeat(255));
    let expected = format!("7\n7\n75\n1214527\n!({leaf}({leaf})(x))\n108\n");
    assert_eq!(output.stdout, expected.as_bytes());
}

#[test]
fn ordered_and_fixed_tree() {
    verify(&["run"]);
}

#[test]
fn host_test_and_named_callback() {
    let out = invoke(
        r#"
fn twice(x: Int) -> Int { x * 2 }

@test
fn array_test() {
  assert [3, 2, 1].par_map(twice) == [6, 4, 2]
}
"#,
        &["test"],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn parallel_diagnostics() {
    for (body, code) in [
        ("xs.par_map(fn(x) { println(x)\nx })", "SHK-E001"),
        ("xs.par_map(fn(x) { let v = cell\nx })", "SHK-T007"),
        ("xs.par_map(fn(x) { cell })", "SHK-T007"),
    ] {
        let source = format!(
            "fn f(xs: Array[Int]) effects {{ State, Console }} {{\nlet cell = Cell.new(1)\nlet result = {body}\n}}"
        );
        let out = invoke(&source, &["check"]);
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && error.contains(code),
            "{body}: {error}"
        );
    }
}

// Both sites trap with SHK-R002. The source location distinguishes
// element 2 from element 4 and all the later, independently failing leaves.
const TRAP: &str = r#"fn main() effects { Console } {
  let mut xs = [10, 20, 0, 30, 0]
  let mut indices: Array[Int] = []
  for i in 0..<4096 {
    indices = indices.push(i)
    if i >= 5 { xs = xs.push(0) }
  }
  let ys = indices.par_map(fn(i) {
    if i >= 4 { return 200 / xs[i] }
    100 / xs[i]
  })
  println(ys.len())
}
"#;

fn trap(target: &[&str]) {
    let output = invoke(TRAP, target);
    let error = String::from_utf8_lossy(&output.stderr);
    let line = TRAP.lines().position(|s| s.contains("100 / xs")).unwrap() + 1;
    assert!(
        !output.status.success()
            && error.contains("SHK-R002")
            && error.contains(&format!(":{line}:5:")),
        "{target:?}: {error}"
    );
}

#[test]
fn earliest_trap() {
    for _ in 0..3 {
        trap(&["run"]);
    }
}

const CAPTURED_ARRAYS: &str = r#"fn main() effects { Console } {
  let mut xs: Array[Int] = []
  for i in 0..<4097 { xs = xs.push(i) }
  let shared = [10, 20]
  let rows = [[1, 2, 3], [4, 5]]
  let ys = xs.par_map(fn(i) {
    let mut local = shared
    local = local.push(i)
    let row = rows[i % 2].par_map(fn(x) { x + i })
    local[2] + row[0]
  })
  println(ys[0])
  println(ys[4096])
  println(shared.len())
}
"#;

#[test]
#[ignore = "requires Node and the WASI and native toolchains"]
fn cross_target() {
    verify(&["run", "--target", "js", "--pipeline", "legacy"]);
    for name in ["interpreter", "native", "jit", "js", "wasm", "wasm-gc"] {
        let args = ["run", "--target", name];
        verify(&args);
        trap(&args);
        assert_eq!(success(invoke(BOXED, &args)), b"42\n8\n");
        assert_eq!(success(invoke(CAPTURED_ARRAYS, &args)), b"1\n8193\n2\n");
        assert_eq!(success(invoke(SIMD_CALLBACK, &args)), b"28\n");
        let out = invoke(RACE, &args);
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && error.contains("SHK-R002") && error.contains(":9:14:"),
            "{name}: {error}"
        );
    }
}

#[test]
fn wasi_simd_callback_keeps_its_generated_module() {
    for target in ["wasm", "wasip2"] {
        assert_eq!(
            success(invoke(SIMD_CALLBACK, &["run", "--target", target])),
            b"28\n"
        );
    }
}

const SIMD_CALLBACK: &str = r#"fn main() effects { Console } {
  let xs = Parallel.map([2, 3, 4], fn(x) { Simd.splat[Int, 4](x).reduce_add() })
  println(xs.par_filter(fn(x) { x > 8 }).par_reduce(0, fn(a, b) { a + b }))
}
"#;

const GENERIC: &str = r#"fn par_id[T: Send](xs: Array[T]) -> Array[T] { xs.par_map(fn(x) { x }) }
fn main() effects { Console } { println(par_id([3, 7])[1]) }
"#;

const BOXED: &str = r#"struct Boxed { v: Int }
impl Boxed {
  fn par_map(self: Boxed, f: fn(Int) -> Int) -> Int { f(self.v) }
}
fn main() effects { Console } {
  let b = Boxed { v: 41 }
  println(b.par_map(fn(x) { x + 1 }))
  println([4].par_map(fn(x) { x * 2 })[0])
}
"#;

const MULTILINE: &str = r#"fn main() effects { Console } {
  let xs = [1, 2, 3]
  let ys = xs
    .par_map(fn(x) { x + 1 })
    .par_filter(fn(x) { x > 0 })
  let z = 1 / 0
  println(z + ys.len())
}
"#;

const AFFINE_CAPTURE: &str = r#"affine struct Tok { id: Int }
fn consume(t: Tok) -> Int { t.id }
fn f(xs: Array[Int]) -> Array[Int] {
  let t = Tok { id: 1 }
  xs.par_map(fn(x) { consume(t) + x })
}
"#;

const AFFINE_RESULT: &str = r#"affine struct Tok { id: Int }
fn f(xs: Array[Int]) -> Array[Tok] {
  xs.par_map(fn(x) { Tok { id: x } })
}
"#;

const BAD_CAPTURES: &str = r#"fn f(xs: Array[Int]) effects { State } {
  let cell = Cell.new(1)
  let a = xs.par_map(fn(x) { let c = cell
    x })
  let b = xs.par_filter(fn(x) { let d = cell
    x > 0 })
}
"#;

const RACE: &str = r#"fn main() effects { Console } {
  let mut xs: Array[Int] = []
  for i in 0..<512 { xs = xs.push(i) }
  let ys = xs.par_map(fn(i) {
    if i == 256 { return 200 / (i - 256) }
    if i == 0 {
      let mut k = 0
      while k < 200000 { k += 1 }
      return 100 / (k - 200000)
    }
    i
  })
  println(ys.len())
}
"#;

fn success(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[test]
fn transfer_bounds_and_affinity() {
    for stage0 in [true, false] {
        for source in [AFFINE_CAPTURE, AFFINE_RESULT] {
            let out = frontend(source, &["check"], stage0);
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success() && error.contains("SHK-T013"),
                "{error}"
            );
        }
        success(frontend(GENERIC, &["check"], stage0));
        assert_eq!(success(frontend(GENERIC, &["run"], stage0)), b"7\n");
    }
}

#[test]
fn all_reports_each_non_send_capture() {
    let out = invoke(BAD_CAPTURES, &["check", "--all"]);
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert_eq!(error.matches("SHK-T007").count(), 2, "{error}");
}

#[test]
fn all_checks_parallel_captures_alongside_simd_lane_counts() {
    for lanes in [3, 4] {
        let source = format!("{BAD_CAPTURES}fn lanes() {{ let v = Simd.splat[Int, {lanes}](42) }}");
        let out = invoke(&source, &["check", "--all"]);
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success());
        assert_eq!(error.matches("SHK-T007").count(), 2, "{error}");
        assert_eq!(error.contains("power of two"), lanes == 3, "{error}");
    }
}

#[test]
fn all_combines_effect_and_transfer_diagnostics() {
    let source = r#"async fn later(x: Int) -> Int effects { Async } { x }
affine struct Tok { id: Int }
fn f(xs: Array[Int]) effects { State, Console } {
  let cell = Cell.new(1)
  let a = xs.par_map(fn(x) { let c = cell
    x })
  let b = xs.par_filter(fn(x) { println(x)
    x > 0 })
  let c = xs.par_map(fn(x) { Tok { id: x } })
}
fn bad_tail(xs: Array[Int]) -> Array[Int] {
  xs.par_map(fn(x) { later(x) })
}
"#;
    let out = invoke(source, &["check", "--all"]);
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    for code in ["SHK-T007", "SHK-E001", "SHK-T013", "SHK-E002"] {
        assert_eq!(error.matches(code).count(), 1, "{error}");
    }
}

#[test]
fn shadowed_item_does_not_hide_captures() {
    let source = r#"fn run(x: Int) -> Int { x }
fn f(xs: Array[Int]) effects { State } {
  let cell = Cell.new(1)
  let run = fn(x: Int) { let captured = cell
    x }
  let ys = xs.par_map(run)
}
"#;
    for stage0 in [true, false] {
        let out = frontend(source, &["check"], stage0);
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && error.contains("SHK-T007"),
            "{error}"
        );
    }
}

#[test]
fn namespace_in_generic_defaults_and_impls() {
    let source = r#"const PRIMES: Array[Int] = [2, 3, 5, 7]
struct Picker {}
trait Pick[T] {
  fn pick(self: Self, i: Int, d: T) -> (Int, T) { (Parallel.map(PRIMES, fn(x) { x + 1 })[i], d) }
}
impl Pick[Int] for Picker {}
impl Pick[String] for Picker {}
impl Picker {
  fn total(self: Picker) -> Int { Parallel.reduce(PRIMES, 0, fn(a, b) { a + b }) }
}
fn main() effects { Console } {
  let p = Picker {}
  println(Pick[Int].pick(p, 1, 10))
  println(Pick[String].pick(p, 2, "ok"))
  println(p.total())
}
"#;
    for stage0 in [true, false] {
        assert_eq!(
            success(frontend(source, &["run"], stage0)),
            b"(4, 10)\n(6, \"ok\")\n17\n"
        );
    }
}

#[test]
fn receiver_resolution_and_user_spans() {
    for stage0 in [true, false] {
        assert_eq!(success(frontend(BOXED, &["run"], stage0)), b"42\n8\n");
        let text = frontend(MULTILINE, &["run"], stage0);
        let message = String::from_utf8_lossy(&text.stderr);
        assert!(
            message.contains("let z = 1 / 0") && !message.contains("__shiki_par_"),
            "{message}"
        );
        let out = frontend(MULTILINE, &["run", "--format=json"], stage0);
        let d: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
        assert!(!out.status.success());
        assert_eq!(d["code"], "SHK-R002");
        assert_eq!(d["line"], 6);
        assert_eq!(d["column"], 11);
        assert_eq!(d["span"]["startByte"], MULTILINE.find("1 / 0").unwrap());
        assert!(!d.to_string().contains("__shiki_par_"));
    }
}

#[test]
fn native_workers_join_before_propagating_the_first_trap() {
    use object::Object;
    #[cfg(unix)]
    use object::ObjectSymbol;
    let dir = tempfile::tempdir().unwrap();
    let entry = dir.path().join("race.shiki");
    let app = dir.path().join("race.exe");
    std::fs::write(&entry, RACE).unwrap();
    success(
        command(false)
            .arg("build")
            .arg(&entry)
            .args(["--target", "native", "-o"])
            .arg(&app)
            .output()
            .unwrap(),
    );
    let bytes = std::fs::read(&app).unwrap();
    let file = object::File::parse(&*bytes).unwrap();
    #[cfg(unix)]
    assert!(
        file.symbols()
            .chain(file.dynamic_symbols())
            .any(|s| s.name().is_ok_and(|n| n.contains("pthread_create")))
    );
    let has_windows_thread_import = || {
        file.imports().unwrap().any(|s| {
            matches!(
                s.unwrap().name(),
                object::NameOrOrdinal::Name(
                    b"_beginthreadex" | b"WaitForMultipleObjects" | b"WaitForSingleObject"
                )
            )
        })
    };
    #[cfg(windows)]
    assert!(has_windows_thread_import());
    #[cfg(not(windows))]
    let _ = has_windows_thread_import;
    for _ in 0..5 {
        // Issue #614. Half of the input would otherwise end before a thread pays.
        let out = Command::new(&app)
            .env("SHIKI_NATIVE_COUNTS", "1")
            .env("SHIKI_BACKTRACE", "full")
            .env("SHIKI_DATA_GRAIN_NS", "0")
            .env("SHIKI_DATA_THREADS", "4")
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success()
                && error.contains("race.shiki:9:14: error[SHK-R002]")
                && error.contains("stack backtrace:"),
            "{error}"
        );
        let (allocated, freed) = error
            .lines()
            .find_map(|line| line.strip_prefix("alloc_count="))
            .and_then(|line| line.split_once(" free_count="))
            .unwrap_or_else(|| panic!("{error}"));
        assert_ne!(allocated, "0", "{error}");
        assert_eq!(allocated, freed, "{error}");
        if std::thread::available_parallelism().is_ok_and(|n| n.get() >= 2) {
            assert!(error.contains("parallel_workers=2"), "{error}");
            // Issue #608. Both trapping ranges read windows of the Int lanes.
            assert!(
                error.contains("parallel_input=window input_allocs=0 input_bytes=0"),
                "{error}"
            );
        }
    }
}

// Issue #608. Every dense representation reaches the native kernels as an
// owned window of the caller's array, including Slot elements shared by
// several positions. Updating a captured copy of the input copies it.
const WINDOWS: &str = r#"fn sum(xs: Array[Int]) -> Int {
  let mut t = 0
  for x in xs { t += x }
  t
}

fn main() effects { Console } {
  let mut ints: Array[Int] = []
  let mut flags: Array[Bool] = []
  let mut reals: Array[F64] = []
  let mut zs: Array[Complex[F64]] = []
  let mut words: Array[String] = []
  let mut rows: Array[Array[Int]] = []
  let shared = [7, 8, 9]
  for i in 0..<4097 {
    ints = ints.push(i)
    flags = flags.push(i % 3 == 0)
    reals = reals.push(i.to_f64() * 0.5)
    zs = zs.push(Complex(i.to_f64(), -1.0))
    words = words.push(if i % 3 == 0 { "fizz" } else { "w" })
    rows = rows.push(if i % 2 == 0 { shared } else { [i, i] })
  }
  for n in [511, 512, 4096, 4097] {
    let mut xs: Array[Int] = []
    for i in 0..<n { xs = xs.push(i) }
    println(sum(xs.par_map(fn(x) { x * 3 + 1 })))
  }
  println(sum(flags.par_map(fn(b) { if b { 1 } else { 0 } })))
  println(sum(reals.par_map(fn(r) { if r * 2.0 >= 1000.0 { 2 } else { 1 } })))
  println(sum(zs.par_map(fn(z) { if z.real() > 100.0 && z.imag() < 0.0 { 3 } else { 1 } })))
  println(sum(words.par_map(fn(w) { w.len() })))
  println(sum(rows.par_map(fn(r) { r[0] + r.len() })))
  // Identity and element-returning callbacks share the input elements.
  let same = rows.par_map(fn(r) { r })
  println(same[0] == shared && same[4096] == shared && same.len() == 4097)
  let back = words.par_filter(fn(w) { w.len() > 0 })
  println(back == words)
  // A captured copy of the input is updated in every callback. Each update
  // must copy, and the caller's array must stay intact.
  let changed = ints.par_map(fn(i) {
    let mut local = ints
    local = local.set(i, -1)
    local[i] + local[(i + 1) % 4097]
  })
  println(sum(changed))
  println(sum(ints) == 4097 * 4096 / 2)
  println(ints[0] == 0 && ints[4096] == 4096)
}
"#;

#[test]
fn native_kernels_read_owned_input_windows() {
    let dir = tempfile::tempdir().unwrap();
    let entry = dir.path().join("windows.shiki");
    let app = dir.path().join("windows.exe");
    std::fs::write(&entry, WINDOWS).unwrap();
    success(
        command(false)
            .arg("build")
            .arg(&entry)
            .args(["--target", "native", "--pipeline", "core", "-o"])
            .arg(&app)
            .output()
            .unwrap(),
    );
    let expected = "391426\n392960\n25163776\n25176065\n1366\n7194\n12089\n8195\n4218890\ntrue\ntrue\n8386559\ntrue\ntrue\n";
    assert_eq!(
        success(invoke(WINDOWS, &["run", "--target", "interpreter"])),
        expected.as_bytes()
    );
    // The callbacks are too light to split unless the grain is zero (#614).
    let out = Command::new(&app)
        .env("SHIKI_NATIVE_COUNTS", "1")
        .env("SHIKI_DATA_GRAIN_NS", "0")
        .env("SHIKI_DATA_THREADS", "4")
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{error}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
    let (alloc, free) = error
        .lines()
        .find_map(|line| line.strip_prefix("alloc_count="))
        .and_then(|line| line.split_once(" free_count="))
        .unwrap_or_else(|| panic!("{error}"));
    assert_eq!(alloc, free, "{error}");
    let (retain, release) = error
        .lines()
        .find_map(|line| line.strip_prefix("retain_count="))
        .and_then(|line| line.split_once(" release_count="))
        .unwrap_or_else(|| panic!("{error}"));
    assert_eq!(
        alloc.parse::<usize>().unwrap() + retain.parse::<usize>().unwrap(),
        release.parse::<usize>().unwrap(),
        "{error}"
    );
    if std::thread::available_parallelism().is_ok_and(|n| n.get() >= 2) {
        // Every map and filter splits its input.
        let inputs: Vec<_> = error
            .lines()
            .filter(|l| l.starts_with("parallel_input="))
            .collect();
        assert_eq!(inputs.len(), 12, "{error}");
        assert!(
            inputs
                .iter()
                .all(|l| *l == "parallel_input=window input_allocs=0 input_bytes=0"),
            "{error}"
        );
    }
}

// Issues #613 and #614. Tensor kernels and SIMD stores produce contiguous F64
// and F32 lanes. Each such array is the input of a map, a filter and a
// reduction, and one map joins ranges of both widths. A reduction associates
// by its fixed tree, so it only has to agree between the targets.
const DENSE: &str = r#"
fn reals(n: Int, scale: F64) -> Array[F64] {
  let mut xs: Array[F64] = []
  for i in 0..<n { xs = xs.push((i % 97).to_f64() * scale - 3.0) }
  xs
}
fn show(name: String, xs: Array[F64]) effects { Console } {
  let ys = xs.par_map(fn(x) { x * 2.0 + 1.0 })
  let limit = xs[17]
  let zs = xs.par_filter(fn(x) { x > limit })
  let mut mapped = ys.len() == xs.len()
  let mut n = 0
  let mut kept = true
  for i in 0..<xs.len() {
    if ys[i] != xs[i] * 2.0 + 1.0 { mapped = false }
    if xs[i] > limit {
      if zs[n] != xs[i] { kept = false }
      n += 1
    }
  }
  println(name)
  println(mapped && kept && n == zs.len() && n > 0 && n < xs.len())
  println(xs.par_reduce(0.0, fn(a, b) { a + b }))
  println(ys.par_reduce(0.0, fn(a, b) { if a > b { a } else { b } }))
}
fn main() effects { Console } {
  let a = Tensor[F64, 64, 64](reals(4096, 0.5))
  let b = Tensor[F64, 64, 64](reals(4096, 0.125))
  let f = Tensor[F32, 64, 64](reals(4096, 0.1))
  let wide = (a + b).data()
  let narrow = (f * f).data()
  show("add", wide)
  show("matmul", a.matmul(b).data())
  show("transpose", a.transpose().data())
  show("narrow", narrow)
  show("narrow matmul", f.matmul(f).data())
  let lanes: Simd[F64, 4] = Simd.splat(7.25)
  show("stored", Simd.store(wide, 1022, lanes))
  let mut indices: Array[Int] = []
  for i in 0..<4096 { indices = indices.push(i) }
  show("mixed", indices.par_map(fn(i) { if i / 512 % 2 == 0 { narrow[i] } else { wide[i] } }))
  // A callback which reads the array that its own section splits.
  println(wide.par_map(fn(x) { x + wide[7] }) == wide.iter().map(fn(x) { x + wide[7] }).collect())
  println(wide == (a + b).data() && narrow == (f * f).data())
}
"#;

#[test]
fn native_sections_split_dense_kernel_results() {
    let dir = tempfile::tempdir().unwrap();
    let entry = dir.path().join("dense.shiki");
    let app = dir.path().join("dense.exe");
    std::fs::write(&entry, DENSE).unwrap();
    success(
        command(false)
            .arg("build")
            .arg(&entry)
            .args(["--target", "native", "--pipeline", "core", "-o"])
            .arg(&app)
            .output()
            .unwrap(),
    );
    let expected = success(invoke(DENSE, &["run", "--target", "interpreter"]));
    let text = String::from_utf8_lossy(&expected);
    assert_eq!(text.matches("\ntrue").count(), 9, "{text}");
    assert!(!text.contains("false"), "{text}");
    for (threads, grain) in [("1", "0"), ("4", "0"), ("4", ""), ("64", "0")] {
        let mut run = Command::new(&app);
        run.env("SHIKI_NATIVE_COUNTS", "1")
            .env("SHIKI_DATA_THREADS", threads)
            .env_remove("SHIKI_DATA_GRAIN_NS");
        if !grain.is_empty() {
            run.env("SHIKI_DATA_GRAIN_NS", grain);
        }
        let out = run.output().unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{threads} {grain}: {error}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            text,
            "{threads} {grain}"
        );
        let (alloc, free) = error
            .lines()
            .find_map(|line| line.strip_prefix("alloc_count="))
            .and_then(|line| line.split_once(" free_count="))
            .unwrap_or_else(|| panic!("{error}"));
        assert_eq!(alloc, free, "{threads} {grain}: {error}");
        let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
        if threads != "1" && grain == "0" && cpus >= 2 {
            // No kernel result falls back to a copy per range.
            let inputs: Vec<_> = error
                .lines()
                .filter(|l| l.starts_with("parallel_input="))
                .collect();
            assert!(inputs.len() >= 16, "{error}");
            assert!(
                inputs
                    .iter()
                    .all(|l| *l == "parallel_input=window input_allocs=0 input_bytes=0"),
                "{error}"
            );
        }
    }
}

// Issue #614. A section over eight elements, each with a section of its own
// and one of them failing. Results, the failure and the budget must not
// depend on how many threads run or on how the input was split.
const NESTED: &str = r#"fn work(x: Int) -> Int {
  let mut v = x
  for i in 0..<300 { v = (v * 1103515 + i) % 2147483647 }
  v
}
fn upto(n: Int) -> Array[Int] {
  let mut xs: Array[Int] = []
  for i in 0..<n { xs = xs.push(i) }
  xs
}
fn row(r: Int, bad: Int) -> Int {
  let ys = upto(2048).par_map(fn(c: Int) { 100 / (r * 2048 + c - bad) + work(r + c) })
  ys.par_filter(fn(v: Int) { v % 2 == 0 }).par_reduce(r, fn(a: Int, b: Int) { (a * 31 + b) % 1000003 })
}
fn main() effects { Console } {
  for k in 0..<3 {
    println(upto(8).par_map(fn(r: Int) { row(r, 0 - 1 - k) }).par_reduce(0, fn(a: Int, b: Int) { a * 7 + b }))
  }
  let light = upto(100000).par_map(fn(x: Int) { x + 1 })
  println(light[99999])
  println(upto(8).par_map(fn(r: Int) { row(r, 9000) }).len())
}
"#;

#[test]
fn native_sections_nest_within_the_thread_budget() {
    let dir = tempfile::tempdir().unwrap();
    let entry = dir.path().join("nested.shiki");
    let app = dir.path().join("nested.exe");
    std::fs::write(&entry, NESTED).unwrap();
    success(
        command(false)
            .arg("build")
            .arg(&entry)
            .args(["--target", "native", "--pipeline", "core", "-o"])
            .arg(&app)
            .output()
            .unwrap(),
    );
    let mut expected = None;
    for threads in ["1", "2", "4", "64"] {
        for grain in ["", "0", "1"] {
            let mut run = Command::new(&app);
            run.env("SHIKI_NATIVE_COUNTS", "1")
                .env("SHIKI_DATA_THREADS", threads)
                .env_remove("SHIKI_DATA_GRAIN_NS");
            if !grain.is_empty() {
                run.env("SHIKI_DATA_GRAIN_NS", grain);
            }
            let out = run.output().unwrap();
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success() && error.contains("nested.shiki:12:44: error[SHK-R002]"),
                "{threads} {grain}: {error}"
            );
            let first = expected.get_or_insert_with(|| out.stdout.clone());
            assert_eq!(&out.stdout, first, "{threads} {grain}");
            assert_eq!(first.iter().filter(|&&b| b == b'\n').count(), 4);
            let (alloc, free) = error
                .lines()
                .find_map(|line| line.strip_prefix("alloc_count="))
                .and_then(|line| line.split_once(" free_count="))
                .unwrap_or_else(|| panic!("{error}"));
            assert_eq!(alloc, free, "{threads} {grain}: {error}");
            let widest = error
                .lines()
                .filter_map(|l| l.strip_prefix("parallel_workers="))
                .filter_map(|l| l.split(' ').next()?.parse::<usize>().ok())
                .max();
            // The caller counts as one of the threads.
            assert!(widest.unwrap_or(1) <= threads.parse().unwrap(), "{error}");
        }
    }
}

#[test]
#[ignore = "requires Wasmtime, Node and a native C compiler"]
fn generic_cross_target() {
    for stage0 in [true, false] {
        for target in ["interpreter", "native", "jit", "js", "wasm", "wasm-gc"] {
            let args = ["run", "--target", target];
            assert_eq!(success(frontend(SHADOW, &args, stage0)), b"30\n");
            assert_eq!(success(frontend(GENERIC, &args, stage0)), b"7\n");
            let out = frontend(MULTILINE, &args, stage0);
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success() && error.contains("SHK-R002") && error.contains(":6:11:"),
                "{target} {stage0}: {error}"
            );
        }
    }
}

#[test]
#[ignore = "requires an embedded compiler or SHIKI_STAGE2_BIN"]
fn stage2_direct_builds() {
    if !cfg!(shiki_embedded_stage2) && std::env::var_os("SHIKI_STAGE2_BIN").is_none() {
        eprintln!("skipping direct builds because Stage 2 is unavailable");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let entry = dir.path().join("main.shiki");
    std::fs::write(&entry, PROGRAM).unwrap();
    let request = |source: &str| -> serde_json::Value {
        let bytes = success(invoke(
            source,
            &["build", "--target", "native", "--emit", "core-json"],
        ));
        serde_json::from_slice(&bytes).unwrap()
    };
    let small = request(GENERIC);
    assert_eq!(
        small["sources"][1][1],
        shiki_interpreter::ir::prelude::PARALLEL
    );
    let mixed = request(
        "fn main() effects { Console } { println([1, 2].par_map(fn(x) { x + 1 }).reverse()) }",
    );
    assert_eq!(mixed["sources"].as_array().unwrap().len(), 2);
    // The full user prelude includes the interpolation helpers (ADR 0318).
    // A retry must replace the small kernels with the ordinary full source.
    let collections = request("fn main() effects { Console } { println([1, 2].reverse()) }");
    assert_eq!(mixed["sources"][1], collections["sources"][1]);
    let format = mixed["sources"][1][1]
        .as_str()
        .unwrap()
        .strip_prefix(shiki_interpreter::ir::prelude::SOURCE)
        .expect("full collection and parallel prelude");
    assert!(format.starts_with("\n  pub fn recursive_text["));
    assert!(format.contains("\n  pub fn collect_buffer["));
    assert!(format.contains("\n  pub fn exact_unwrap["));
    assert!(format.contains("\n  pub fn format_zero("));
    let core = String::from_utf8(success(
        command(false)
            .arg("build")
            .arg(&entry)
            .args(["--target", "native", "--emit", "core"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    for method in ["map", "filter", "reduce", "partials"] {
        assert!(
            core.contains(&format!("<prelude>::array_par_{method}")),
            "{method}"
        );
    }
    for (target, name) in [
        ("native", "app.exe"),
        ("wasm", "app.wasm"),
        ("wasm-gc", "gc.wasm"),
        ("js", "app.mjs"),
    ] {
        let output = dir.path().join(name);
        success(
            command(false)
                .arg("build")
                .arg(&entry)
                .args(["--target", target, "-o"])
                .arg(&output)
                .output()
                .unwrap(),
        );
        let bytes = std::fs::read(&output).unwrap();
        assert!(!bytes.is_empty());
        if target.starts_with("wasm") {
            assert!(bytes.starts_with(b"\0asm"));
            assert!(!bytes.windows(12).any(|s| s == b"SHIKI_BUNDLE"));
        }
    }
    verify(&["run", "--target", "jit"]);
}

#[test]
fn native_simd_callback_reloads_scalars_and_releases_frames() {
    let dir = tempfile::tempdir().unwrap();
    let entry = dir.path().join("main.shiki");
    let app = dir.path().join("app.exe");
    std::fs::write(&entry, SIMD_CALLBACK).unwrap();
    success(
        command(false)
            .arg("build")
            .arg(&entry)
            .args(["--target", "native", "-o"])
            .arg(&app)
            .output()
            .unwrap(),
    );
    let out = Command::new(app)
        .env("SHIKI_NATIVE_COUNTS", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"28\n");
    let error = String::from_utf8_lossy(&out.stderr);
    let (alloc, free) = error
        .lines()
        .find_map(|line| line.strip_prefix("alloc_count="))
        .and_then(|line| line.split_once(" free_count="))
        .unwrap_or_else(|| panic!("{error}"));
    assert_ne!(alloc, "0");
    assert_eq!(alloc, free, "{error}");
}

#[test]
fn flat_chunks_use_absolute_bounds_and_keep_short_tails() {
    let src = r#"import std.collections
fn main() effects { Console } {
  let xs = [10, 20, 30, 40, 50, 60, 70, 80, 90]
  let out = collections.par_flat_map_chunks(xs.len(), 4, fn(start, end) {
    if end - start == 4 {
      let a: Simd[Int, 4] = Simd.load(xs, start)
      (a + Simd.iota()).to_array()
    } else { [xs[start]] }
  })
  println(out)
  println(collections.par_flat_map_chunks(5, 2, fn(i, j) { [i, j] }))
  println(collections.par_flat_map_chunks(0, 1, fn(i, j) { [1 / i] }))
  println(collections.par_flat_map_chunks(5, 0, fn(i, j) { [1 / i] }))
}
"#;
    for target in ["interpreter", "native", "js", "wasm-gc", "wasm", "wasip2"] {
        let out = frontend(src, &["run", "--target", target], true);
        assert_eq!(
            success(out),
            b"[10, 21, 32, 43, 50, 61, 72, 83, 90]\n[0, 2, 2, 4, 4, 5]\n[]\n[]\n",
            "{target}"
        );
    }
}

#[test]
fn flat_chunks_check_callback_effects_and_captures() {
    for (body, code) in [
        ("fn(i, j) { println(i)\n [j] }", "SHK-E001"),
        ("fn(i, j) { let v = c\n [j] }", "SHK-T007"),
        ("callback", "SHK-T007"),
    ] {
        let src = format!(
            r#"import std.collections
fn bad(callback: fn(Int, Int) -> Array[Int]) effects {{ State, Console }} {{
  let c = Cell.new(1)
  let result = collections.par_flat_map_chunks(512, 2, {body})
}}
"#
        );
        let out = frontend(&src, &["check"], true);
        assert!(
            !out.status.success() && String::from_utf8_lossy(&out.stderr).contains(code),
            "{body}: {out:?}"
        );
    }
}

#[test]
fn flat_chunks_join_worker_ranges_and_keep_the_first_error() {
    let source = r#"import std.collections
fn main() effects { Console } {
  let out = collections.par_flat_map_chunks(2051, 2, fn(start, end) {
    if start == 2 { [1 / (start - 2)] }
    else if start == 1024 { [1 / (start - 1024)] }
    else { [start, end] }
  })
  println(out.len())
}
"#;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rows.shiki");
    std::fs::write(&path, source).unwrap();
    for threads in ["1", "4"] {
        let out = command(true)
            .args(["run", "--target", "native", "--pipeline", "core"])
            .arg(&path)
            .env("SHIKI_NATIVE_COUNTS", "full")
            .env("SHIKI_DATA_THREADS", threads)
            .env("SHIKI_DATA_GRAIN_NS", "0")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && text.contains("rows.shiki:4:") && text.contains("SHK-R002"),
            "{out:?}"
        );
        let (allocated, freed) = text
            .lines()
            .find_map(|l| l.strip_prefix("alloc_count=")?.split_once(" free_count="))
            .unwrap_or_else(|| panic!("{text}"));
        assert_eq!(allocated, freed);
        if threads == "4" && std::thread::available_parallelism().is_ok_and(|n| n.get() >= 2) {
            assert!(text.contains("parallel_workers="), "{text}");
        }
    }
}

#[test]
fn flat_chunks_preserve_order_across_empty_worker_results() {
    let source = r#"import std.collections
fn main() effects { Console } {
  let xs = [10, 20]
  let out = collections.par_flat_map_chunks(2049, 1, fn(i, end) {
    if i % 2 == 0 { [xs[0] + i, xs[1] + end] } else { [] }
  })
  let mut valid = out.len() == 2050
  for i in 0..<1025 {
    valid = valid && out[i*2] == 10 + i*2 && out[i*2+1] == 21 + i*2
  }
  println(valid)
}
"#;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("variable.shiki");
    std::fs::write(&path, source).unwrap();
    for target in ["interpreter", "native"] {
        let out = command(true)
            .args(["run", "--target", target])
            .arg(&path)
            .env("SHIKI_DATA_THREADS", "4")
            .env("SHIKI_DATA_GRAIN_NS", "0")
            .output()
            .unwrap();
        assert_eq!(success(out), b"true\n", "{target}");
    }
}

#[test]
fn default_frontend_checks_flat_chunks_before_direct_execution() {
    for body in [
        "let xs = collections.par_flat_map_chunks(2000, 1, fn(i, j) { let v = c; [j] })",
        "let xs = collections.par_flat_map_chunks(2000, 1, fn(i, j) { [c] })",
        "let f = fn(i: Int, j: Int) { [i, j] }\n  let xs = collections.par_flat_map_chunks(2000, 1, f)",
        "let g = collections.par_flat_map_chunks\n  let xs = g(2000, 1, fn(i: Int, j: Int) { [j] })",
    ] {
        let source = format!(
            r#"import std.collections
fn main() effects {{ State, Console }} {{
  let c = Cell.new(1)
  {body}
  println(xs.len())
}}
"#
        );
        for args in [
            &["check"][..],
            &["run", "--target", "native"],
            &["run", "--target", "js"],
        ] {
            let out = invoke(&source, args);
            assert!(
                !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("SHK-T007"),
                "{args:?} {body}: {out:?}"
            );
        }
    }
}

#[test]
fn default_native_build_partitions_flat_chunks_without_simd() {
    let dir = tempfile::tempdir().unwrap();
    let entry = dir.path().join("main.shiki");
    let app = dir.path().join("chunks.exe");
    std::fs::write(
        &entry,
        r#"import std.collections as rows
fn main() effects { Console } {
  let xs = rows.par_flat_map_chunks(4096, 1, fn(i, end) { [i, end] })
  println(xs.len())
  println(xs[8191])
}
"#,
    )
    .unwrap();
    success(
        command(false)
            .arg("build")
            .arg(&entry)
            .args(["--target", "native", "-o"])
            .arg(&app)
            .output()
            .unwrap(),
    );
    for threads in ["1", "8"] {
        let out = Command::new(&app)
            .env("SHIKI_NATIVE_COUNTS", "full")
            .env("SHIKI_DATA_THREADS", threads)
            .env("SHIKI_DATA_GRAIN_NS", "0")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, b"8192\n4096\n");
        let text = String::from_utf8_lossy(&out.stderr);
        let workers = text
            .split_whitespace()
            .find_map(|s| s.strip_prefix("parallel_workers=")?.parse::<usize>().ok())
            .unwrap_or(1);
        if threads == "1" {
            assert_eq!(workers, 1, "{text}");
        } else if std::thread::available_parallelism().is_ok_and(|n| n.get() > 1) {
            assert!(workers > 1, "{text}");
        }
    }
}

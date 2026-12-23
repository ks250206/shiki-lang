//! Cross-target regression tests for Batch 5 fixes:
//! #274, #291, #293, #294, #296, #297, #298, #310, #317, #323, #327, #418, #419.

// The CLI of these tests has no Stage 2, so their native builds ask for the
// deprecated bundle of the interpreter (ADR 0368). Machine code is compared
// with the interpreter by scripts/native_aot.py and the selfhost_* suites.
use std::{
    fs,
    process::{Command, Output},
};

fn shiki(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .output()
        .unwrap()
}

fn has_node() -> bool {
    Command::new("node")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn run_interpreter(src: &std::path::Path) -> String {
    let out = shiki(&["run", src.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "interpreter failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn run_native(dir: &std::path::Path, src: &std::path::Path, name: &str) -> String {
    let bin = dir.join(name);
    let build = shiki(&[
        "build",
        src.to_str().unwrap(),
        "--target",
        "native",
        "--pipeline",
        "legacy",
        "-o",
        bin.to_str().unwrap(),
    ]);
    assert!(
        build.status.success(),
        "native build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let out = Command::new(&bin).output().unwrap();
    assert!(
        out.status.success(),
        "native run failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn run_js(dir: &std::path::Path, src: &std::path::Path, name: &str) -> String {
    let js = dir.join(format!("{name}.mjs"));
    let build = shiki(&[
        "build",
        src.to_str().unwrap(),
        "--target",
        "js",
        "-o",
        js.to_str().unwrap(),
    ]);
    assert!(
        build.status.success(),
        "js build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let out = Command::new("node").arg(&js).output().unwrap();
    assert!(
        out.status.success(),
        "node run failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn native_user_effect_handler_with_parallel_tasks_274() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("effect_parallel.shiki");
    fs::write(
        &src,
        r#"
effect Offset() -> Int

async fn work(x: Int) -> Int effects { Async, Offset } {
    x + Offset()
}

async fn main() effects { Async, Console } {
    let j = await Offset.handle(Task.join(work(1), work(2)), fn() { 10 })
    let z = await Offset.handle(Task.zip(work(3), work(4)), fn() { 100 })
    let a = await Offset.handle(Task.all([5, 6, 7], 3, work), fn() { 1000 })
    let c = await Offset.handle(Task.all([8, 9], 2, fn(x: Int) { work(x) }), fn() { 20 })
    println(format("{} {} {} {}", j, z, a, c))
}
"#,
    )
    .unwrap();
    let expected = "[11, 12] (103, 104) [1005, 1006, 1007] [28, 29]\n";
    assert_eq!(run_interpreter(&src), expected);
    assert_eq!(
        run_native(dir.path(), &src, "effect_parallel_bin"),
        expected
    );
}

#[test]
fn native_parallel_cancellation_grants_defer_grace_310() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("parallel_defer.shiki");
    fs::write(
        &src,
        r#"
async fn slow_worker(ready: Atomic[Int]) -> Int effects { Async, Console } {
    defer {
        let mut acc = 0
        for i in 0..<2000 { acc = acc + i }
        println(format("cleaned={}", acc))
    }
    (await Atomic.store(ready, 1)).unwrap()
    let mut s = 0
    while true {
        s = s + 1
    }
    s
}

async fn fail_fast(ready: Atomic[Int]) -> Int effects { Async } {
    let mut s = 0
    while s == 0 { s = (await Atomic.load(ready)).unwrap() }
    1 / (s - s)
}

async fn main() effects { Async, Console } {
    let ready = (await Atomic.new(0)).unwrap()
    let _ = await Task.join(slow_worker(ready), fail_fast(ready))
}
"#,
    )
    .unwrap();
    let bin = dir.path().join("parallel_defer_bin");
    let build = shiki(&[
        "build",
        src.to_str().unwrap(),
        "--target",
        "native",
        "--pipeline",
        "legacy",
        "-o",
        bin.to_str().unwrap(),
    ]);
    assert!(
        build.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let out = Command::new(&bin).output().unwrap();
    assert!(!out.status.success(), "expected division-by-zero exit");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("SHK-R002"),
        "expected SHK-R002 from fail_fast, got stderr: {stderr}"
    );
    assert!(
        stdout.contains("cleaned=1999000"),
        "expected defer cleanup to finish within grace period, got stdout: {stdout}"
    );
}

#[test]
fn native_http_handle_with_helper_functions_317() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("http_helper.shiki");
    fs::write(
        &src,
        r#"
async fn fetch(path: String) -> Result[String, String] effects { Async, Network } {
    await Http.get("https://example.com", path)
}

async fn fetch_req(path: String) -> Result[(Int, Array[(String, String)], Array[Int]), String] effects { Async, Network } {
    await Http.request("https://example.com", "GET", path, [], [])
}

async fn main() effects { Async, Network, Console } {
    let a = await Http.handle(
        fetch("/a"),
        fn(origin: String, path: String) { Ok("mock:" + origin + path) }
    )
    let b = await Http.handle_request(
        fetch_req("/b"),
        fn(origin: String, method: String, path: String, _h: Array[(String, String)], _b: Array[Int]) {
            Ok((200, [("x-url", method + ":" + origin + path)], [65, 66]))
        }
    )
    println(format("{} {}", a, b))
}
"#,
    )
    .unwrap();
    let expected = "Ok(\"mock:https://example.com/a\") Ok((200, [(\"x-url\", \"GET:https://example.com/b\")], [65, 66]))\n";
    assert_eq!(run_interpreter(&src), expected);
    assert_eq!(run_native(dir.path(), &src, "http_helper_bin"), expected);

    // Unhandled Http.get without any Http.handle still fails native build with SHK-B001.
    let raw = dir.path().join("http_raw.shiki");
    fs::write(
        &raw,
        r#"
async fn fetch() -> Result[String, String] effects { Async, Network } {
    await Http.get("https://example.com", "/a")
}
async fn main() effects { Async, Network, Console } {
    println(await fetch())
}
"#,
    )
    .unwrap();
    let bin = dir.path().join("http_raw_bin");
    let build = shiki(&[
        "build",
        raw.to_str().unwrap(),
        "--target",
        "native",
        "--pipeline",
        "legacy",
        "-o",
        bin.to_str().unwrap(),
    ]);
    assert!(!build.status.success(), "expected SHK-B001");
    assert!(
        String::from_utf8_lossy(&build.stderr).contains("SHK-B001"),
        "stderr: {}",
        String::from_utf8_lossy(&build.stderr)
    );

    // A helper called BOTH inside Http.handle and directly without Http.handle
    // must still fail native build at compile time with SHK-B001.
    let mixed = dir.path().join("http_mixed.shiki");
    fs::write(
        &mixed,
        r#"
async fn fetch(path: String) -> Result[String, String] effects { Async, Network } {
    await Http.get("https://example.com", path)
}
async fn mocked() -> Result[String, String] effects { Async, Network } {
    await Http.handle(fetch("/a"), fn(o: String, p: String) { Ok("mock:" + o + p) })
}
async fn main() effects { Async, Network, Console } {
    println(await mocked())
    println(await fetch("/b"))
}
"#,
    )
    .unwrap();
    let mixed_bin = dir.path().join("http_mixed_bin");
    let mixed_build = shiki(&[
        "build",
        mixed.to_str().unwrap(),
        "--target",
        "native",
        "--pipeline",
        "legacy",
        "-o",
        mixed_bin.to_str().unwrap(),
    ]);
    assert!(
        !mixed_build.status.success(),
        "expected compile-time SHK-B001"
    );
    assert!(
        String::from_utf8_lossy(&mixed_build.stderr).contains("SHK-B001"),
        "stderr: {}",
        String::from_utf8_lossy(&mixed_build.stderr)
    );
}

#[test]
fn narrow_float_formatting_containers_generics_and_ties_parity_418_419() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("narrow_floats.shiki");
    fs::write(
        &src,
        r#"
fn show[T](x: T) -> String { x.to_string() }
fn fmt_show[T](x: T) -> String { format("{}", x) }
struct Wrap { a: F32, b: F16, c: BF16 }
enum Boxed { One(F32), Pair(F16, BF16) }

fn main() effects { Console } {
    let f32v = (0.1).to_f32()
    let f16v = (50000.0).to_f16()
    let bf16v = (0.1).to_bf16()
    println("arr_f32=" + [f32v].to_string())
    println("opt=" + Some(f32v).to_string())
    println("struct=" + Wrap { a: f32v, b: f16v, c: bf16v }.to_string())
    println("enum=" + Boxed.One(f32v).to_string())
    println("gen_f32=" + show(f32v))
    println("gen_arr=" + show([f32v]))
    println("gen_struct=" + show(Wrap { a: f32v, b: f16v, c: bf16v }))
    println("fmt_gen=" + fmt_show(f32v))
    println("f16_pow2=" + (0.015625).to_f16().to_string())
    println("f16_27=" + (27.625).to_f16().to_string())
    println("f16_151=" + (151.25).to_f16().to_string())
    println("f16_neg=" + (-27.625).to_f16().to_string())
}
"#,
    )
    .unwrap();
    let interp = run_interpreter(&src);
    let native = run_native(dir.path(), &src, "narrow_floats_bin");
    assert_eq!(interp, native, "interpreter vs native mismatch");
    assert!(interp.contains("arr_f32=[0.1]\n"), "{interp}");
    assert!(interp.contains("opt=Some(0.1)\n"), "{interp}");
    assert!(
        interp.contains("struct=Wrap { a: 0.1, b: 50000, c: 0.1 }\n"),
        "{interp}"
    );
    assert!(interp.contains("gen_f32=0.1\n"), "{interp}");
    assert!(interp.contains("f16_pow2=0.015625\n"), "{interp}");
    assert!(interp.contains("f16_27=27.62\n"), "{interp}");
    assert!(interp.contains("f16_151=151.2\n"), "{interp}");
    assert!(interp.contains("f16_neg=-27.62\n"), "{interp}");
    if has_node() {
        let js = run_js(dir.path(), &src, "narrow_floats");
        assert_eq!(js, interp, "js vs interpreter mismatch");
    }
}

#[test]
fn cross_target_parity_wave1_and_task_all_method_291_293_294_296_297_298_323_327() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("wave1_parity.shiki");
    fs::write(
        &src,
        r##"
effect Base() -> Int
trait Label: Display {
    fn tag(self: Self) -> String
}
struct Tag { s: String }
impl Display for Tag {
    fn to_string(self: Self) -> String { "Tag(" + self.s + ")" }
}
impl Label for Tag {
    fn tag(self: Self) -> String { "#" + self.s }
}
struct Factory {}
impl Factory {
    fn make[T: Default](self: Factory) -> T { T.default() }
}
@derive(Eq)
struct Rev { v: Int }
impl Ord for Rev {
    fn cmp(self: Self, other: Rev) -> Int {
        if self.v > other.v { -1 } else if self.v < other.v { 1 } else { 0 }
    }
}
struct Pipe { f: fn(Int) -> Int }
struct Worker { v: Int }
impl Worker {
    async fn dbl(self: Self) -> Int effects { Async } { self.v * 2 }
}
fn id[T](x: T) -> T { x }
fn mk[T: Default]() -> T { T.default() }
fn make_adder(k: Int) -> (fn(Int) -> Int effects { Base }) {
    fn(x: Int) effects { Base } { x + k + Base() }
}

async fn main() effects { Async, Console } {
    let f291 = mk[Int]
    let d293: dyn Label = Tag { s: "hi" }
    let m294: Int = Factory {}.make[Int]()
    let o296 = (false < true, (Rev { v: 2 }, 0) < (Rev { v: 1 }, 0))
    let f297 = id[(Int, String)]
    let p = Pipe { f: fn(x: Int) { x * 3 } }
    let p298 = (5 |> id[Int], 5 |> fn(x: Int) { x + 1 }, 5 |> p.f)
    let t323 = await Task.all([Worker { v: 2 }, Worker { v: 5 }], 2, fn(w: Worker) { w.dbl() })
    let add = make_adder(10)
    let r327 = Base.handle(fn() effects { Base } { add(5) }, fn() { 100 })
    println(format("{} {} {} {} {} {} {} {}", f291(), d293, m294, o296, f297((1, "a")), p298, t323, r327))
}
"##,
    )
    .unwrap();
    let interp = run_interpreter(&src);
    let native = run_native(dir.path(), &src, "wave1_parity_bin");
    assert_eq!(interp, native, "interpreter vs native mismatch");
    if has_node() {
        let js = run_js(dir.path(), &src, "wave1_parity");
        assert_eq!(js, interp, "js vs interpreter mismatch");
    }
}

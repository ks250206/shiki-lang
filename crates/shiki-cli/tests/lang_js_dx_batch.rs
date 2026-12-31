use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::tempdir;

fn shiki(dir: &Path, args: &[&str]) -> Output {
    let command = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.current_dir(dir).args(args);
        cmd
    };
    if !args.windows(2).any(|a| a == ["--target", "js"]) {
        return command().output().expect("run shiki");
    }
    let js = |pipeline: &str| {
        let trace = dir.join(format!("{pipeline}.jsonl"));
        let _ = fs::remove_file(&trace);
        let out = command()
            .args(["--pipeline", pipeline])
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .output()
            .expect("run shiki");
        assert!(out.status.success(), "{args:?} ({pipeline}): {out:?}");
        let row: serde_json::Value = serde_json::from_slice(&fs::read(trace).unwrap()).unwrap();
        assert_eq!(row["actualRoute"], "core", "{row}");
        assert_eq!(row["requestedPipeline"], pipeline, "{row}");
        assert!(
            row["events"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e["event"] != "handoff"),
            "{row}"
        );
        out
    };
    let auto = js("auto");
    let core = js("core");
    assert_eq!(auto, core, "{args:?}");
    core
}

fn run_interp(source: &str) -> String {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    let out = shiki(
        dir.path(),
        &["run", "main.shiki", "--target", "interpreter"],
    );
    assert!(
        out.status.success(),
        "interpreter failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn run_js(source: &str) -> String {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    let out = shiki(dir.path(), &["run", "main.shiki", "--target", "js"]);
    assert!(
        out.status.success(),
        "js failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn run_native(source: &str) -> String {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    let out = shiki(dir.path(), &["run", "main.shiki", "--target", "native"]);
    assert!(
        out.status.success(),
        "native failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn assert_interp_and_js(source: &str, expected: &str) {
    let interp = run_interp(source);
    assert_eq!(interp, expected, "interpreter output mismatch");
    let js = run_js(source);
    assert_eq!(js, expected, "js output mismatch");
}

#[test]
fn issue_414_comptime_reads_module_and_imported_consts() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("cfg.shiki"),
        r#"
pub const BASE: Int = 10
pub const FLAG: Bool = true
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import cfg

const DOUBLED: Int = comptime { cfg.BASE * 2 + 1 }
const LATER_USE: Int = comptime { EARLIER + DOUBLED }
const EARLIER: Int = 21

fn compute() -> Int {
  let x = comptime {
    if cfg.FLAG { LATER_USE } else { 0 }
  }
  x
}

fn main() effects { Console } {
  println(DOUBLED)
  println(LATER_USE)
  println(compute())
}
"#,
    )
    .unwrap();
    for target in ["interpreter", "js", "native"] {
        let out = shiki(dir.path(), &["run", "main.shiki", "--target", target]);
        assert!(
            out.status.success(),
            "{target} failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            "21\n42\n42\n",
            "{target} output mismatch"
        );
    }
}

#[test]
fn issue_414_comptime_rejects_cycles_and_shadowed_consts() {
    let dir = tempdir().unwrap();
    // Cyclic const through comptime must be rejected cleanly.
    fs::write(
        dir.path().join("cycle.shiki"),
        r#"
const A: Int = comptime { B + 1 }
const B: Int = comptime { A + 1 }
fn main() {}
"#,
    )
    .unwrap();
    let bad = shiki(dir.path(), &["check", "cycle.shiki"]);
    assert!(!bad.status.success());

    // Local variable shadowing a const inside a function must NOT silently read the const in comptime.
    fs::write(
        dir.path().join("shadow.shiki"),
        r#"
const X: Int = 5
fn f(X: Int) -> Int {
  comptime { X + 1 }
}
fn main() {}
"#,
    )
    .unwrap();
    let shadow = shiki(dir.path(), &["check", "shadow.shiki"]);
    assert!(!shadow.status.success());
}

#[test]
fn issue_308_const_usable_as_nat_dimension() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("dims.shiki"),
        r#"
pub const N: Int = 3
pub const M: Nat = 2
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import dims

const ROWS: Nat = 2
const COLS: Int = 3

fn dot3(a: Vector[F64, dims.N], b: Vector[F64, COLS]) -> F64 {
  a.dot(b)
}

fn main() effects { Console } {
  let v1: Vector[F64, dims.N] = [1.0, 2.0, 3.0]
  let v2: Vector[F64, COLS] = [4.0, 5.0, 6.0]
  println(dot3(v1, v2))
  let mat: Matrix[F64, ROWS, COLS] = [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]
  println(mat[1][2])
  let t: Tensor[F64, dims.M, dims.N] = Tensor[F64, 2, 3]([1.0, 2.0, 3.0, 4.0, 5.0, 6.0])
  println(t.sum())
}
"#,
    )
    .unwrap();
    for target in ["interpreter", "js", "native"] {
        let out = shiki(dir.path(), &["run", "main.shiki", "--target", target]);
        assert!(
            out.status.success(),
            "{target} failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            "32\n6\n21\n",
            "{target} output mismatch"
        );
    }

    // Negative Int const must be rejected as a Nat dimension.
    fs::write(
        dir.path().join("neg.shiki"),
        r#"
const NEG: Int = -1
fn f(v: Vector[F64, NEG]) -> Int { v.len() }
fn main() {}
"#,
    )
    .unwrap();
    let neg = shiki(dir.path(), &["check", "neg.shiki"]);
    assert!(!neg.status.success());
}

#[test]
fn issue_307_newtype_pattern_destructuring() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("ids.shiki"),
        r#"
pub newtype UserId = Int
pub fn make_user(n: Int) -> UserId { UserId(n) }
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import ids

newtype Score = Int

fn main() effects { Console } {
  let s = Score(99)
  let Score(raw) = s
  let m = match s { Score(x) => x + 1 }
  let u = ids.make_user(7)
  let ids.UserId(uid) = u
  let opt = match Some(u) {
    Some(ids.UserId(n)) => n * 10,
    None => 0,
  }
  println(raw)
  println(m)
  println(uid)
  println(opt)
}
"#,
    )
    .unwrap();
    for target in ["interpreter", "js", "native"] {
        let out = shiki(dir.path(), &["run", "main.shiki", "--target", target]);
        assert!(
            out.status.success(),
            "{target} failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            "99\n100\n7\n70\n",
            "{target} output mismatch"
        );
    }

    // Wrong arity on newtype pattern fails cleanly.
    fs::write(
        dir.path().join("bad.shiki"),
        r#"
newtype Score = Int
fn main() {
  let s = Score(1)
  let Score(a, b) = s
}
"#,
    )
    .unwrap();
    let bad = shiki(dir.path(), &["check", "bad.shiki"]);
    assert!(!bad.status.success());
}

#[test]
fn issue_309_enum_variant_constructors_as_first_class_values() {
    let source = r#"
enum Tag {
  Wrap(Int),
  Pair(Int, String),
  Empty,
}

fn apply_int(f: fn(Int) -> Tag, x: Int) -> Tag {
  f(x)
}

fn main() effects { Console } {
  let opts: Array[Option[Int]] = [1, 2, 3].iter().map(Some).collect()
  println(opts)
  let oks: Array[Result[Int, String]] = [10, 20].iter().map(Ok).collect()
  println(oks)
  let errs: Array[Result[Int, String]] = ["a"].iter().map(Err).collect()
  println(errs)
  let wrapped = [4, 5].iter().map(Tag.Wrap).collect()
  println(wrapped)
  println(apply_int(Tag.Wrap, 42))
  let mk = Tag.Pair
  println(mk(3, "ok"))
}
"#;
    let expected = "[Some(1), Some(2), Some(3)]\n[Ok(10), Ok(20)]\n[Err(\"a\")]\n[Wrap(4), Wrap(5)]\nWrap(42)\nPair(3, \"ok\")\n";
    assert_interp_and_js(source, expected);
    assert_eq!(run_native(source), expected);
}

#[test]
fn issue_431_js_complex_fft_and_window_parity() {
    let source = r#"
fn main() effects { Console } {
  let z: Complex[F64] = Complex(3.0, -4.0)
  assert z.real() == 3.0
  assert z.imag() == -4.0
  assert z.abs() == 5.0
  assert z * z.conj() == Complex(25.0, 0.0)
  assert z - z == Complex(0.0, 0.0)
  assert z + (-z) == Complex(0.0, 0.0)
  assert Complex(1e300, 1e300) / Complex(1e300, 1e300) == Complex(1.0, 0.0)
  assert Complex(1e-300, 1e-300) / Complex(1e-300, 1e-300) == Complex(1.0, 0.0)
  assert !(z / Complex(0.0, 0.0)).is_finite()
  println(z)
  println(z.to_string())

  let v = Complex(Quantity[F64, Volt](1.5), Quantity[F64, Volt](-2.0))
  let i = Quantity[F64, Ampere](0.5)
  let imp: Complex[Quantity[F64, Volt / Ampere]] = v / i
  println(imp)
  assert imp.real().value() == 3.0
  assert imp.imag().value() == -4.0
  assert imp.abs().value() == 5.0

  // Radix-2 FFT + IFFT round-trip
  let sig = [Complex(1.0, 0.0), Complex(2.0, 0.0), Complex(3.0, 0.0), Complex(4.0, 0.0)]
  let spec = sig.fft().unwrap()
  let back = spec.ifft().unwrap()
  assert (back[0].real() - 1.0).abs() < 1e-9
  assert (back[3].real() - 4.0).abs() < 1e-9
  println(spec[0])

  // Non-power-of-2 Bluestein FFT + RFFT
  let odd = [1.0, 2.0, 3.0, 4.0, 5.0]
  let rspec = odd.rfft().unwrap()
  assert rspec.len() == 3
  assert (rspec[0].real() - 15.0).abs() < 1e-9
  assert rspec[0].imag() == 0.0

  // Windowing
  let w = [1.0, 1.0, 1.0, 1.0].window("hann").unwrap()
  assert w.len() == 4
  assert w[0] == 0.0
  assert (w[2] - 1.0).abs() < 1e-12
  assert [1.0].window("bad").is_err()
  println("ok")
}
"#;
    let interp = run_interp(source);
    let js = run_js(source);
    assert_eq!(js, interp, "JS Complex/FFT/window mismatch vs interpreter");

    // Verify TypeScript bindings generation accepts Complex[F64] and Complex[Quantity].
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("api.shiki"),
        r#"
pub fn conj_f64(z: Complex[F64]) -> Complex[F64] {
  z.conj()
}
pub fn conj_ohm(z: Complex[Quantity[F64, Ohm]]) -> Complex[Quantity[F64, Ohm]] {
  z.conj()
}
"#,
    )
    .unwrap();
    let out_dir = dir.path().join("pkg");
    let out = shiki(
        dir.path(),
        &[
            "build",
            "api.shiki",
            "--target",
            "js",
            "--bindings",
            "typescript",
            "-o",
            out_dir.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "TS bindings build failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dts = fs::read_to_string(out_dir.join("index.d.ts")).unwrap();
    assert!(
        dts.contains("readonly re: number, readonly im: number"),
        "{dts}"
    );
    assert!(dts.contains("readonly unit: \"Ohm\""), "{dts}");
}

#[test]
fn issue_432_js_stdlib_compress_uuid_sparse_parity() {
    let source = r#"
import std.compress as compress
import std.uuid as uuid
import std.ulid as ulid
import std.nanoid as nanoid
import std.sparse as sparse

fn main() effects { Console } {
  // std.compress: gzip, zlib, deflate round-trips + bomb limit
  let payload = Bytes.utf8("hello shiki compression hello shiki compression hello shiki!").unwrap()
  let gz = compress.gzip_compress(payload).unwrap()
  assert compress.gzip_decompress_limit(gz, 1024).unwrap() == payload
  assert compress.gzip_decompress_limit(gz, 5).is_err()
  let zl = compress.zlib_compress(payload).unwrap()
  assert compress.zlib_decompress_limit(zl, 1024).unwrap() == payload
  let df = compress.deflate_compress(payload).unwrap()
  assert compress.deflate_decompress_limit(df, 1024).unwrap() == payload

  // std.uuid + std.ulid + std.nanoid
  let parsed = uuid.parse("550E8400-E29B-41D4-A716-446655440000").unwrap()
  println(parsed.to_string())
  let raw = parsed.to_bytes().unwrap()
  assert uuid.from_bytes(raw).unwrap() == parsed
  let v7 = uuid.v7(1700000000000, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]).unwrap()
  println(v7.version())
  let v5 = uuid.v5_text(uuid.namespace_dns(), "example.com").unwrap()
  println(v5.to_string())
  let v3 = uuid.v3_text(uuid.namespace_dns(), "example.com").unwrap()
  println(v3.to_string())
  let v4 = uuid.v4_from([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]).unwrap()
  println(v4.version())
  let u = ulid.from_parts(1700000000000, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]).unwrap()
  println(u.to_string())
  let nid = nanoid.from_random("abcdefgh", 8, [0, 1, 2, 3, 4, 5, 6, 7]).unwrap()
  println(nid)

  // std.sparse: coo/csr, mul (spmv), tridiagonal, cg (Jacobi/IC0), bicgstab
  let a = sparse.coo(3, 3, [0, 0, 1, 1, 1, 2, 2], [0, 1, 0, 1, 2, 1, 2], [4.0, -1.0, -1.0, 4.0, -1.0, -1.0, 4.0]).unwrap()
  let y = sparse.mul(a, [1.0, 2.0, 3.0]).unwrap()
  assert (y[0] - 2.0).abs() < 1e-12
  assert (y[1] - 4.0).abs() < 1e-12
  assert (y[2] - 10.0).abs() < 1e-12
  let tri = sparse.tridiagonal([-1.0, -1.0], [4.0, 4.0, 4.0], [-1.0, -1.0], [2.0, 4.0, 10.0]).unwrap()
  assert (tri[0] - 1.0).abs() < 1e-9
  assert (tri[1] - 2.0).abs() < 1e-9
  assert (tri[2] - 3.0).abs() < 1e-9
  let sol = sparse.cg(a, [2.0, 4.0, 10.0], 1e-12, 100, sparse.Preconditioner.Jacobi).unwrap()
  assert (sol.x[0] - 1.0).abs() < 1e-9
  assert (sol.x[2] - 3.0).abs() < 1e-9
  let sol_ic = sparse.cg(a, [2.0, 4.0, 10.0], 1e-12, 100, sparse.Preconditioner.IC0).unwrap()
  assert (sol_ic.x[1] - 2.0).abs() < 1e-9
  let sol_bi = sparse.bicgstab(a, [2.0, 4.0, 10.0], 1e-12, 100, sparse.Preconditioner.Jacobi).unwrap()
  assert (sol_bi.x[2] - 3.0).abs() < 1e-9
  println("all ok")
}
"#;
    let interp = run_interp(source);
    let js = run_js(source);
    assert_eq!(
        js, interp,
        "JS stdlib compress/uuid/sparse mismatch vs interpreter"
    );
}

#[test]
fn issue_280_js_async_op_handle_and_webformat_parity() {
    let source = r#"
import std.url as url
import std.http as http

effect Ask(key: String) -> String

async fn read_both() -> String effects { Async, Ask } {
  let a = Ask("first")
  let b = Ask("second")
  format("{}:{}", a, b)
}

async fn main() effects { Async, Console } {
  let ans = await Ask.handle(read_both(), fn(k) { "val_" + k })
  println(ans)
  let joined = await Task.join(
    Ask.handle(read_both(), fn(k) { "L_" + k }),
    Ask.handle(read_both(), fn(k) { "R_" + k })
  )
  println(joined)

  // WebFormat built-ins via std.url, std.http, and direct WebFormat calls
  let enc = url.encode("a b+c/d").unwrap()
  println(enc)
  println(url.decode(enc).unwrap())
  let q = url.parse_query("x=1&y=hello+world&x=2").unwrap()
  println(q)
  let cookie = WebFormat.cookie("session", "abc123").unwrap()
  println(cookie)
  let form = WebFormat.form("application/x-www-form-urlencoded", Bytes.utf8("name=Shiki&ver=1").unwrap(), 1024).unwrap()
  println(form)
  let req = http.Request {
    method: "POST",
    path: "/submit?a=1&b=two",
    headers: [("content-type", "application/x-www-form-urlencoded"), ("cookie", "sid=xyz")],
    body: Bytes.utf8("k=v").unwrap(),
  }
  println(http.query(req).unwrap())
  println(http.cookies(req).unwrap())
}
"#;
    let interp = run_interp(source);
    let js = run_js(source);
    assert_eq!(
        js, interp,
        "JS async Op.handle + WebFormat mismatch vs interpreter"
    );
}

#[test]
fn issue_281_diagnostics_cli() {
    let dir = tempdir().unwrap();

    // 1a. import std.json / std.yaml / std.toml prelude hint
    for (mod_name, builtin) in [
        ("std.json", "Json"),
        ("std.yaml", "Yaml"),
        ("std.toml", "Toml"),
    ] {
        fs::write(
            dir.path().join("imp.shiki"),
            format!("import {mod_name}\nfn main() {{}}\n"),
        )
        .unwrap();
        let out = shiki(dir.path(), &["check", "imp.shiki"]);
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("SHK-I002"), "{stderr}");
        assert!(stderr.contains(builtin), "{stderr}");
        assert!(stderr.contains("prelude"), "{stderr}");
        assert!(stderr.contains("std.serde"), "{stderr}");
    }

    // 1b. Missing struct field lists available accessible fields (not private fields)
    fs::write(
        dir.path().join("other.shiki"),
        "pub struct Opt { pub objective: F64, pub iterations: Int, secret: Int }\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("field.shiki"),
        "import other\nfn f(o: other.Opt) -> F64 { o.value }\nfn main() {}\n",
    )
    .unwrap();
    let out = shiki(dir.path(), &["check", "field.shiki"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("SHK-N001"), "{stderr}");
    assert!(
        stderr.contains("available fields: iterations, objective"),
        "{stderr}"
    );
    assert!(!stderr.contains("secret"), "private field leaked: {stderr}");

    // 1c. struct inside fn gives clear module-top-level error
    fs::write(
        dir.path().join("inner_struct.shiki"),
        "fn main() {\n  struct Local { x: Int }\n}\n",
    )
    .unwrap();
    let out = shiki(dir.path(), &["check", "inner_struct.shiki"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("SHK-P001"), "{stderr}");
    assert!(stderr.contains("module top level"), "{stderr}");

    // 1d. @unknown attribute lists valid attributes
    fs::write(
        dir.path().join("bad_attr.shiki"),
        "@unknown(1)\nfn main() {}\n",
    )
    .unwrap();
    let out = shiki(dir.path(), &["check", "bad_attr.shiki"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("SHK-P001"), "{stderr}");
    assert!(stderr.contains("unknown attribute '@unknown'"), "{stderr}");
    assert!(stderr.contains("@test"), "{stderr}");
    assert!(stderr.contains("@derive"), "{stderr}");

    // 1e. Unknown effect lists built-in effects when no close match
    fs::write(
        dir.path().join("bad_eff.shiki"),
        "fn main() effects { Entropy } {}\n",
    )
    .unwrap();
    let out = shiki(dir.path(), &["check", "bad_eff.shiki"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("SHK-E001"), "{stderr}");
    assert!(stderr.contains("unknown effect 'Entropy'"), "{stderr}");
    assert!(stderr.contains("built-in effects:"), "{stderr}");
    assert!(stderr.contains("Random"), "{stderr}");
}

#[test]
fn issue_281_async_console_capture() {
    let async_console = r#"
async fn speak(label: String) -> Int effects { Async, Console } {
  println("hello " + label)
  label.len()
}

async fn pure_caller() -> (Int, String) effects { Async } {
  await Console.capture(speak("world"))
}

async fn main() effects { Async, Console } {
  let (n, out) = await pure_caller()
  println(format("len={} out={}", n, out.trim()))

  let (arr, joined_out) = await Console.capture(Task.join(speak("one"), speak("two")))
  println(format("arr={} joined={}", arr, joined_out.trim()))

  let _ = await Console.handle(speak("handled"), fn(s) effects { Console } {
    println("INTERCEPT:" + s.trim())
  })
}
"#;
    let expected =
        "len=5 out=hello world\narr=[3, 3] joined=hello one\nhello two\nINTERCEPT:hello handled\n";
    assert_interp_and_js(async_console, expected);
    assert_eq!(run_native(async_console), expected);
}

#[test]
fn opus_review_regressions_parity_and_recovery() {
    // P1-1 & P1-2: Nested Task.join + stderr + per-write Console.handle granularity across all 3 targets.
    let nested_console = r#"
async fn leaf(tag: String) effects { Async, Console } {
  println("out " + tag)
  eprintln("err " + tag)
}

async fn nested(tag: String) effects { Async, Console } {
  println("A " + tag)
  let _ = await Task.join(leaf(tag + "1"), leaf(tag + "2"))
  println("C " + tag)
}

async fn main() effects { Async, Console } {
  let (_, cap) = await Console.capture(Task.join(nested("x"), nested("y")))
  print(cap)

  let _ = await Console.handle(Task.join(leaf("p"), leaf("q")), fn(chunk) effects { Console } {
    println("CHUNK:" + chunk.trim())
  })
}
"#;
    let expected_nested = concat!(
        "A x\nout x1\nerr x1\nout x2\nerr x2\nC x\n",
        "A y\nout y1\nerr y1\nout y2\nerr y2\nC y\n",
        "CHUNK:out p\nCHUNK:err p\nCHUNK:out q\nCHUNK:err q\n",
    );
    assert_interp_and_js(nested_console, expected_nested);
    assert_eq!(run_native(nested_console), expected_nested);

    // P1-3, P1-4, P1-5, P1-6, P2-1, P2-9, P2-11: Strict JS validation & limits parity vs interpreter.
    let strict_parity = r#"
import std.uuid as uuid
import std.ulid as ulid
import std.compress as compress

fn main() effects { Console } {
  // P1-3: UUID rejects braces, URN prefix, and non-hyphenated 32-hex
  println(uuid.parse("{550e8400-e29b-41d4-a716-446655440000}"))
  println(uuid.parse("urn:uuid:550e8400-e29b-41d4-a716-446655440000"))
  println(uuid.parse("550e8400e29b41d4a716446655440000"))

  // P1-4: ULID rejects I, L, O aliases and non-ASCII
  println(ulid.parse("O1ARZ3NDEKTSV4RRFFQ69G5FAV"))
  println(ulid.parse("01ARZ3NDEKTSV4RRFFQ69G5FAL"))
  println(ulid.parse("81ARZ3NDEKTSV4RRFFQ69G5FAV"))

  // P1-5: NanoID rejects duplicate alphabet characters & matches error text
  println(Ident.nanoid("aab", 5, [0, 1, 2, 3, 4, 5, 6, 7]))
  println(Ident.nanoid("a", 5, [0]))

  // P1-6: >1 MiB decompression limit (up to 16 MiB) allowed; byte errors match
  let gz = compress.gzip_compress([1, 2, 3]).unwrap()
  println(compress.gzip_decompress_limit(gz, 2000000).unwrap())
  println(compress.gzip_decompress_limit([256], 10))

  // P2-1: Gzip FHCRC bad CRC16 rejected
  let bad_fhcrc = [
    0x1f, 0x8b, 8, 2, 0, 0, 0, 0, 0, 255,
    0x00, 0x00,
    3, 0,
    0, 0, 0, 0, 0, 0, 0, 0
  ]
  println(compress.gzip_decompress_limit(bad_fhcrc, 64))

  // P2-9: WebFormat rejects Kelvin sign U+212A (ASCII-only lowercase)
  println(WebFormat.form("application/x-www-form-urlencoded; \u{212A}=1", [97, 61, 49], 1024))
}
"#;
    let interp_strict = run_interp(strict_parity);
    let js_strict = run_js(strict_parity);
    assert_eq!(
        js_strict, interp_strict,
        "JS strict validation/error parity mismatch"
    );

    // P2-2: Single tuple-payload enum variant usable as first-class function value
    // P2-10: Function-local const usable as Nat dimension
    let lang_regressions = r#"
enum Holder {
  Pair((Int, Int)),
}

fn main() effects { Console } {
  let f = Holder.Pair
  println(f((3, 4)))
  const L: Int = 2
  let v: Vector[F64, L] = [1.5, 2.5]
  println(v.dot(v))
}
"#;
    let expected_lang = "Pair((3, 4))\n8.5\n";
    assert_interp_and_js(lang_regressions, expected_lang);
    assert_eq!(run_native(lang_regressions), expected_lang);

    // P1-7: Recovery mode (LSP) reports zero false SHK-C001 on imported consts or valid local consts
    let (_, diags1) = shiki_syntax::parse_recovering(
        "import cfg\nfn f() -> Int { comptime { cfg.BASE * 2 } }\n",
        0,
    );
    assert!(diags1.is_empty(), "false recovery diagnostics: {diags1:?}");
    let (_, diags2) = shiki_syntax::parse_recovering(
        "import cfg\nconst A: Int = cfg.BASE\nconst B: Int = 5\nfn f() -> Int { comptime { B * 2 } }\n",
        0,
    );
    assert!(diags2.is_empty(), "false recovery diagnostics: {diags2:?}");
}

#[test]
fn standalone_file_under_broken_manifest() {
    // P2-5: Loose standalone file under src/ with broken manifest still runs when it has no imports
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("shiki.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n[dependencies]\nmissing = { path = \"../does_not_exist\" }\n",
    )
    .unwrap();
    fs::create_dir_all(dir.path().join("src")).unwrap();
    fs::write(
        dir.path().join("src/solo.shiki"),
        "fn main() effects { Console } { println(\"solo ok\") }\n",
    )
    .unwrap();
    let out = shiki(dir.path(), &["run", "src/solo.shiki"]);
    assert!(
        out.status.success(),
        "solo file under broken manifest failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "solo ok\n");
}

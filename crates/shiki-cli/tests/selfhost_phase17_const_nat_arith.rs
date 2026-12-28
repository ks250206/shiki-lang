//! Phase 17.2b [A2] regression and cross-target tests for linear arithmetic on
//! `const N: Nat` (Issue #722, ADR 0402):
//! - Normal form: commutativity, associativity, distributivity, `N + N == 2 * N`,
//!   `(N + 1) - 1 == N`, across function, struct, alias, method and module edges
//! - Subtraction under `where`, forwarded by generic callers, and its rejection
//!   without one
//! - The Nat range, 64-bit overflow, zero-length and oversized shapes
//! - Recursion cycles: the same Nat is accepted, a varying one is rejected
//! - Exclusions: products, division, remainder and solving a sum for its terms
//! - Strict direct Stage 2 Core traces on the Core VM, Native, JS, WasmGC and WASI
//! - `SHK-B002` on Stage 0 alone and `SHK-B001` for `--pipeline legacy`
#![cfg(not(target_family = "wasm"))]

use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn stage2_bin() -> Option<Option<PathBuf>> {
    if cfg!(shiki_embedded_stage2) {
        Some(None)
    } else {
        std::env::var_os("SHIKI_TEST_STAGE2")
            .or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"))
            .map(|s| Some(fs::canonicalize(s).expect("Stage 2 binary path")))
    }
}

fn shiki_cmd(dir: &Path, stage2: Option<&Path>) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .env("SHIKI_CACHE_DIR", dir.join("cache"));
    for name in [
        "SHIKI_NO_CACHE",
        "SHIKI_FRONTEND",
        "SHIKI_PIPELINE",
        "SHIKI_PIPELINE_TRACE",
        "SHIKI_STAGE2_BIN",
        "SHIKI_TEST_EMITTER",
        "SHIKI_STAGE2_HANDOFF",
        "SHIKI_TEST_FORCE_LEGACY_FALLBACK",
    ] {
        cmd.env_remove(name);
    }
    if let Some(bin) = stage2 {
        cmd.env("SHIKI_STAGE2_BIN", bin);
    }
    cmd
}

fn run_stage2(dir: &Path, stage: &Option<PathBuf>, args: &[&str]) -> Output {
    shiki_cmd(dir, stage.as_deref())
        .args(args)
        .output()
        .unwrap()
}

fn run_stage0(dir: &Path, args: &[&str]) -> Output {
    let mut cmd = shiki_cmd(dir, None);
    cmd.env("SHIKI_FRONTEND", "stage0").args(args);
    cmd.output().unwrap()
}

fn read_trace(path: &Path) -> Value {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("missing pipeline trace {}: {e}", path.display()));
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or_else(|| panic!("empty pipeline trace {}", path.display()));
    serde_json::from_str(line).unwrap_or_else(|e| panic!("invalid trace JSON {e}: {line}"))
}

fn validate_direct_stage2_core_trace(row: &Value, target: &str) -> Result<(), String> {
    if row["actualRoute"] != "core" {
        return Err(format!(
            "{target}: expected actualRoute == \"core\", got {row}"
        ));
    }
    if row["frontend"] != "stage2" {
        return Err(format!(
            "{target}: expected frontend == \"stage2\", got {row}"
        ));
    }
    if let Some(events) = row.get("events").and_then(Value::as_array) {
        for e in events {
            let name = e
                .get("event")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{target}: trace event missing `event` field: {row}"))?;
            if matches!(
                name,
                "handoff" | "fallback" | "legacy_fallback" | "stage2_rejected"
            ) {
                return Err(format!(
                    "{target}: forbidden routing event `{name}` in {row}"
                ));
            }
        }
    }
    Ok(())
}

fn assert_direct_stage2_core_trace(row: &Value, target: &str) {
    if let Err(msg) = validate_direct_stage2_core_trace(row, target) {
        panic!("{msg}");
    }
}

fn tool_available(name: &str) -> bool {
    Command::new(name)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

const ARITHMETIC: &str = r##"const N: Int = 999

type Ext[const N: Nat] = Vector[Int, N + 1]

struct Pairs[const N: Nat] {
  data: Vector[Int, 2 * N],
}

impl[const N: Nat] Pairs[N] {
  fn total(self: Self) -> Int { sum(self.data) + N }
  fn plus[const M: Nat](self: Self, v: Vector[Int, N + M]) -> Int { sum(v) * 100 + (N + M) }
}

struct Stack[const N: Nat, T] {
  items: Array[T],
}

impl[const N: Nat, T] Stack[N, T] {
  fn depth(self: Self) -> Int { N }
  fn push(self: Self, x: T) -> Stack[N + 1, T] { Stack { items: self.items.push(x) } }
  fn pop(self: Self) -> Stack[N - 1, T]
    where N >= 1
  {
    Stack { items: self.items.take(N - 1) }
  }
}

fn size[const N: Nat]() -> Int { N }

fn sum[const N: Nat](v: Vector[Int, N]) -> Int {
  let mut total = 0
  for x in v.to_array() {
    total += x
  }
  total
}

// `N + M`, `M + N` and `len` agree after substitution.
fn join[const N: Nat, const M: Nat](a: Vector[Int, N], b: Vector[Int, M], out: Vector[Int, N + M]) -> Vector[Int, M + N] {
  let len = N + M
  let mut joined = out
  for i in 0..<len {
    joined[i] = if i < N { a[i] } else { b[i - N] }
  }
  joined
}

fn commute[const A: Nat, const B: Nat, const C: Nat](v: Vector[Int, A + B + C]) -> Vector[Int, C + (B + A)] { v }
fn associate[const A: Nat, const B: Nat, const C: Nat](v: Vector[Int, (A + B) + C]) -> Vector[Int, A + (B + C)] { v }
fn distribute[const A: Nat, const B: Nat](v: Vector[Int, 2 * (A + B)]) -> Vector[Int, 2 * A + B * 2] { v }
fn double[const A: Nat](v: Vector[Int, A + A]) -> Vector[Int, 2 * A] { v }
fn cancel[const A: Nat](v: Vector[Int, (A + 1) - 1]) -> Vector[Int, A + 0] { v }
fn widen[const R: Nat, const C: Nat](m: Matrix[Int, R, 1 + C]) -> Matrix[Int, R, C + 1] { m }
fn pad[const R: Nat](t: Tensor[F64, R + 1, 2]) -> Tensor[F64, 1 + R, 2] { t }

fn tail[const N: Nat](v: Vector[Int, N], out: Vector[Int, N - 1]) -> Vector[Int, N - 1]
  where N >= 1
{
  let mut rest = out
  for i in 0..<N - 1 {
    rest[i] = v[i + 1]
  }
  rest
}

// A generic caller hands its own `where` on.
fn forward[const K: Nat](v: Vector[Int, K], out: Vector[Int, K - 1]) -> Int
  where K >= 2
{
  sum(tail[K](v, out))
}

fn gap[const N: Nat, const M: Nat]() -> Int
  where N >= M, M >= 1
{
  size[N - M]() * 10 + size[M - 1]()
}

fn scaled[const N: Nat]() -> String
  where 2 * N >= 3 && N < 100
{
  f"{size[2 * N - 3]()}/{size[(N - 1) * 2]()}/{size[99 - N]()}"
}

// The same Nat all the way around a cycle is one instance.
fn repeat[const N: Nat](n: Int) -> Int {
  if n == 0 { N } else { repeat[N](n - 1) + 1 }
}

fn even[const N: Nat](n: Int) -> Int {
  if n == 0 { N } else { odd[N](n - 1) }
}

fn odd[const N: Nat](n: Int) -> Int {
  if n == 0 { -N } else { even[N](n - 1) }
}

// Leaving a cycle with another Nat is not recursion.
fn enter[const N: Nat]() -> Int { repeat[N + 1](2) + repeat[2 * N](0) }

fn main() effects { Console } {
  let a: Vector[Int, 2] = [1, 2]
  let b: Vector[Int, 3] = [3, 4, 5]
  let zeros: Vector[Int, 5] = [0, 0, 0, 0, 0]
  let four: Vector[Int, 4] = [1, 2, 3, 4]
  println(f"join={join(a, b, zeros).to_array()}")
  println(f"commute={sum(commute[1, 2, 1](four))},{sum(associate[1, 1, 2](four))}")
  println(f"distribute={sum(distribute[1, 1](four))},{sum(double[2](four))},{sum(cancel[2](a))}")
  println(f"matrix={widen[1, 1]([[3, 4]])}")
  println(f"tensor={pad[1](Tensor[F64, 2, 2]([1.0, 2.0, 3.0, 4.0])).shape()}")
  let e: Ext[2] = [7, 8, 9]
  println(f"alias={sum(e)}")
  println(f"tail={tail[3](b, a).to_array()},{sum(tail(b, a))},{forward(b, a)}")
  println(f"where={gap[7, 3]()},{gap[3, 3]()},{scaled[4]()}")
  println(f"same={repeat[4](3)},{even[6](4)},{odd[6](2)},{enter[5]()}")
  let p: Pairs[2] = Pairs { data: four }
  println(f"method={p.total()},{p.plus[1](b)}")
  let s: Stack[0, Int] = Stack { items: [] }
  let t = s.push(5).push(6)
  let u: Stack[1, Int] = t.pop()
  println(f"stack={t.depth()},{u.depth()},{u.items}")
  let h = size[3 + 4]
  println(f"values={h()},{size[4294967294 + 1]()},{size[4294967295 - 4294967295]()}")
}
"##;

const ARITHMETIC_STDOUT: &str = "\
join=[1, 2, 3, 4, 5]
commute=10,10
distribute=10,10,3
matrix=[[3, 4]]
tensor=[2, 2]
alias=24
tail=[4, 5],9,9
where=42,2,5/6/95
same=7,6,-6,18
method=12,1203
stack=2,1,[5]
values=7,4294967295,0
";

const NATLIB: &str = r#"module natlib

pub type Longer[const N: Nat] = Vector[Int, N + 1]

pub fn last[const N: Nat](v: Vector[Int, N]) -> Int
  where N >= 1
{
  v[N - 1]
}

pub fn size[const N: Nat]() -> Int { N }

pub struct Ring[const N: Nat] {
  pub base: Int,
}

impl[const N: Nat] Ring[N] {
  pub fn slots(self: Self) -> Int { N }
  pub fn grown(self: Self) -> Ring[2 * N + 1] { Ring { base: self.base + N } }
  pub fn less[const M: Nat](self: Self) -> Ring[N - M]
    where N >= M
  {
    Ring { base: self.base - M }
  }
}
"#;

const CROSS_MODULE: &str = r#"import natlib
import natlib.{Longer, last}

fn ends[const K: Nat](v: Longer[K]) -> Int { last[K + 1](v) + natlib.last(v) }

fn main() effects { Console } {
  let v: Longer[2] = [1, 2, 30]
  let r = natlib.Ring[3] { base: 10 }
  let g = r.grown()
  let s = g.less[5]()
  println(format("{} {} {} {} {}", ends[2](v), g.slots(), g.base, s.slots(), s.base))
  println(natlib.size[2 * 3 + 1]())
}
"#;

const WASM_GC_RUNNER: &str = r#"
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
const { run } = await import(pathToFileURL(process.env.WASM_GC_HOST));
const result = await run(readFileSync(process.env.WASM_GC_MODULE), {
  stdout: (s) => process.stdout.write(s),
  stderr: (s) => process.stderr.write(s),
});
if (!result.ok) process.exitCode = 1;
"#;

fn stdout_of(output: &Output, what: &str) -> String {
    assert!(
        output.status.success(),
        "{what} failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).unwrap()
}

/// Run `entry` on every target and require a direct Stage 2 Core route.
fn verify_all_targets(dir: &Path, stage: &Option<PathBuf>, entry: &str, expected: &str) {
    for (name, extra) in [
        ("run", &[][..]),
        ("core-vm", &["--target", "interpreter"][..]),
    ] {
        let trace = dir.join(format!("trace-{name}.jsonl"));
        let out = shiki_cmd(dir, stage.as_deref())
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .arg("run")
            .args(extra)
            .arg(entry)
            .output()
            .unwrap();
        assert_eq!(stdout_of(&out, name), expected, "{name}");
        assert_direct_stage2_core_trace(&read_trace(&trace), name);
    }
    for (target, file) in [
        ("native", "app-native"),
        ("js", "app.mjs"),
        ("wasm-gc", "app-gc.wasm"),
        ("wasm", "app-wasi.wasm"),
    ] {
        let trace = dir.join(format!("trace-{target}.jsonl"));
        let artifact = dir.join(file);
        let build = shiki_cmd(dir, stage.as_deref())
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .args(["build", entry, "--target", target, "--pipeline", "core"])
            .arg("-o")
            .arg(&artifact)
            .output()
            .unwrap();
        stdout_of(&build, target);
        assert_direct_stage2_core_trace(&read_trace(&trace), target);
        let mut run = match target {
            "native" => Command::new(&artifact),
            "wasm" => {
                if !tool_available("wasmtime") {
                    eprintln!("skipping the {target} run: wasmtime is not installed");
                    continue;
                }
                let mut cmd = Command::new("wasmtime");
                cmd.args(["run", "-W", "gc=y,function-references=y,exceptions=y"])
                    .arg(&artifact);
                cmd
            }
            _ => {
                if !tool_available("node") {
                    eprintln!("skipping the {target} run: node is not installed");
                    continue;
                }
                let mut cmd = Command::new("node");
                if target == "js" {
                    cmd.arg(&artifact);
                } else {
                    // `build` writes the module alone; the host is in the source tree.
                    let host =
                        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/backend/wasmgc/host.mjs");
                    cmd.env("WASM_GC_HOST", host)
                        .env("WASM_GC_MODULE", &artifact)
                        .args(["--input-type=module", "-e", WASM_GC_RUNNER]);
                }
                cmd
            }
        };
        assert_eq!(
            stdout_of(&run.output().unwrap(), target),
            expected,
            "{target}"
        );
    }
}

#[test]
fn trace_validator_reads_the_event_field() {
    let row =
        |events: Value| json!({"frontend": "stage2", "actualRoute": "core", "events": events});
    assert!(validate_direct_stage2_core_trace(&row(json!([])), "native").is_ok());
    for event in ["handoff", "fallback", "legacy_fallback", "stage2_rejected"] {
        let bad = row(json!([{ "event": event }]));
        assert!(validate_direct_stage2_core_trace(&bad, "native").is_err());
    }
    assert!(
        validate_direct_stage2_core_trace(&row(json!([{ "kind": "handoff" }])), "native").is_err()
    );
    let legacy = json!({"frontend": "stage0", "actualRoute": "core", "events": []});
    assert!(validate_direct_stage2_core_trace(&legacy, "native").is_err());
}

#[test]
fn linear_arithmetic_runs_on_all_targets() {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), ARITHMETIC).unwrap();
    verify_all_targets(dir.path(), &stage, "main.shiki", ARITHMETIC_STDOUT);
}

/// The second run reads the interface of `natlib` from the import cache.
#[test]
fn arithmetic_and_where_cross_modules_and_the_cache() {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("natlib.shiki"), NATLIB).unwrap();
    fs::write(dir.path().join("cross.shiki"), CROSS_MODULE).unwrap();
    verify_all_targets(dir.path(), &stage, "cross.shiki", "60 7 13 2 8\n7\n");
    for (body, message) in [
        (
            "import natlib\nfn main() { let r = natlib.Ring[3] { base: 1 }\n let s = r.less[5]()\n () }\n",
            "requires `where N >= M`, which N = 3, M = 5 does not satisfy",
        ),
        (
            "import natlib\nfn g[const K: Nat](v: Vector[Int, K]) -> Int { natlib.last(v) }\nfn main() {}\n",
            "add `where K >= 1` to 'g'",
        ),
    ] {
        fs::write(dir.path().join("bad.shiki"), body).unwrap();
        for _ in 0..2 {
            let out = run_stage2(dir.path(), &stage, &["check", "bad.shiki"]);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success() && stderr.contains("SHK-T009") && stderr.contains(message),
                "{body}\n{stderr}"
            );
        }
    }
    // The cache must notice a changed constraint.
    let stricter = NATLIB.replace("where N >= 1", "where N >= 4");
    assert_ne!(stricter, NATLIB);
    fs::write(dir.path().join("natlib.shiki"), stricter).unwrap();
    let out = run_stage2(dir.path(), &stage, &["check", "cross.shiki"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && stderr.contains("requires `where N >= 4`"),
        "{stderr}"
    );
}

/// `command` is `check` for what the signatures show and `build` for what only
/// the instances of a generic body show.
fn assert_rejected(command: &str, cases: &[(&str, &str, &str)]) {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();
    for (source, code, message) in cases {
        fs::write(dir.path().join("bad.shiki"), source).unwrap();
        let args: &[&str] = if command == "check" {
            &["check", "bad.shiki"]
        } else {
            &[
                "build",
                "bad.shiki",
                "--target",
                "js",
                "--pipeline",
                "core",
                "-o",
                "bad.mjs",
            ]
        };
        let out = run_stage2(dir.path(), &stage, args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "accepted:\n{source}");
        assert!(
            stderr.contains(code) && stderr.contains(message),
            "expected {code} `{message}` for:\n{source}\ngot:\n{stderr}"
        );
    }
}

#[test]
fn subtraction_needs_a_constraint_that_callers_satisfy() {
    const TAIL: &str = "fn tail[const N: Nat](v: Vector[Int, N], o: Vector[Int, N - 1]) -> Vector[Int, N - 1] where N >= 1 { o }\n";
    let with_tail = |rest: &str| format!("{TAIL}{rest}");
    let zero = "fn need[const N: Nat]() -> Int where N >= 1 { N - 1 }\nfn main() { let a = need[0]()\n () }\n";
    let one = with_tail(
        "fn f(a: Vector[Int, 1], o: Vector[Int, 1]) { let r = tail[1](a, o)\n () }\nfn main() {}\n",
    );
    let forgotten = with_tail(
        "fn g[const K: Nat](v: Vector[Int, K], o: Vector[Int, K - 1]) -> Int where K >= 0 { 0 }\nfn main() {}\n",
    );
    let unproven = "fn need[const N: Nat]() -> Int where N >= 2 { N - 2 }\nfn g[const K: Nat]() -> Int where K >= 1 { need[K]() }\nfn main() {}\n";
    let wrong_shape = with_tail(
        "fn f(a: Vector[Int, 3], o: Vector[Int, 3]) { let r = tail[3](a, o)\n () }\nfn main() {}\n",
    );
    assert_rejected(
        "check",
        &[
            (
                "fn tail[const N: Nat](v: Vector[Int, N]) -> Vector[Int, N - 1] { v }\nfn main() {}\n",
                "SHK-T009",
                "it needs `where N >= 1`",
            ),
            (
                "fn f[const N: Nat, const M: Nat](v: Vector[Int, N - M]) -> Int where M >= N { 0 }\nfn main() {}\n",
                "SHK-T009",
                "it needs `where N >= M`",
            ),
            (
                "type T[const N: Nat] = Vector[Int, N - 1]\nfn main() {}\n",
                "SHK-T009",
                "it needs `where N >= 1`",
            ),
            (
                "struct S[const N: Nat] { v: Vector[Int, N - 1] }\nfn main() {}\n",
                "SHK-T009",
                "it needs `where N >= 1`",
            ),
            (
                "fn size[const N: Nat]() -> Int { N }\nfn f[const N: Nat]() -> Int { size[N - 1]() }\nfn main() {}\n",
                "SHK-T009",
                "it needs `where N >= 1`",
            ),
            (zero, "SHK-T009", "which N = 0 does not satisfy"),
            (&one, "SHK-T009", "Vector[Int, 0]"),
            (&forgotten, "SHK-T009", "it needs `where K >= 1`"),
            (unproven, "SHK-T009", "add `where K >= 2` to 'g'"),
            (
                &wrong_shape,
                "SHK-T009",
                "expected Vector[Int, 2], found Vector[Int, 3]",
            ),
        ],
    );
    // Only the instance of a generic body shows this empty Vector.
    assert_rejected(
        "build",
        &[(
            "fn len[const N: Nat](v: Vector[Int, N]) -> Int { N }\nfn f[const N: Nat]() -> Int where N >= 1 { let r: Array[Vector[Int, N - 1]] = []\n r.len() }\nfn main() { let a = f[1]()\n () }\n",
            "SHK-T009",
            "Vector[Int, 0]",
        )],
    );
}

#[test]
fn nat_range_and_shape_limits_hold_after_instantiation() {
    assert_rejected(
        "check",
        &[
            (
                "fn size[const N: Nat]() -> Int { N }\nfn main() { let a = size[4294967295 + 1]()\n () }\n",
                "SHK-T002",
                "out of range (expected 0..=4294967295)",
            ),
            (
                "fn size[const N: Nat]() -> Int { N }\nfn f[const N: Nat]() -> Int { size[4294967295 * (4294967295 * N)]() }\nfn main() {}\n",
                "SHK-T002",
                "out of range (expected 0..=4294967295)",
            ),
            (
                "fn e[const N: Nat, const M: Nat]() -> Array[Vector[Int, N + M]] { [] }\nfn main() { let a = e[1000000, 100000]()\n () }\n",
                "SHK-T009",
                "at most 1048576 elements",
            ),
            (
                "fn e[const N: Nat]() -> Array[Matrix[Int, N, 2 * N]] { [] }\nfn main() { let a = e[1000]()\n () }\n",
                "SHK-T009",
                "at most 1048576 elements",
            ),
            (
                "fn e[const N: Nat]() -> Array[Tensor[F64, N, N + 1]] { [] }\nfn main() { let a = e[1024]()\n () }\n",
                "SHK-T009",
                "at most 1048576 elements",
            ),
        ],
    );
    assert_rejected(
        "build",
        &[
            (
                "fn size[const N: Nat]() -> Int { N }\nfn f[const N: Nat]() -> Int { size[N + 1]() }\nfn main() { let a = f[4294967295]()\n () }\n",
                "SHK-T009",
                "4294967296 is out of range",
            ),
            (
                "fn size[const N: Nat]() -> Int { N }\nfn f[const N: Nat]() -> Int { size[4294967295 * N]() }\nfn main() { let a = f[4294967295]()\n () }\n",
                "SHK-T009",
                "const Nat arithmetic overflows",
            ),
            (
                "fn g[const N: Nat, const M: Nat]() -> Int { let a: Array[Vector[Int, N + M]] = []\n a.len() }\nfn main() { let a = g[1000000, 100000]()\n () }\n",
                "SHK-T009",
                "Vector[Int, 1100000]",
            ),
        ],
    );
}

#[test]
fn varying_nat_recursion_is_rejected_in_every_cycle() {
    const MESSAGE: &str = "changes its const Nat argument";
    assert_rejected(
        "check",
        &[
            // Direct, down and up.
            (
                "fn f[const N: Nat](n: Int) -> Int where N >= 1 { if n == 0 { N } else { f[N - 1](n - 1) } }\nfn main() {}\n",
                "SHK-T002",
                MESSAGE,
            ),
            (
                "fn f[const N: Nat](n: Int) -> Int { if n == 0 { N } else { f[N + 1](n - 1) } }\nfn main() {}\n",
                "SHK-T002",
                MESSAGE,
            ),
            // a[N] -> b[N - 1] -> a[N - 1]
            (
                "fn a[const N: Nat](n: Int) -> Int where N >= 1 { if n == 0 { N } else { b[N - 1](n) } }\nfn b[const N: Nat](n: Int) -> Int { if n == 0 { N } else { a[N](n - 1) } }\nfn main() {}\n",
                "SHK-T002",
                MESSAGE,
            ),
            // The change is in one call of a cycle of three.
            (
                "fn a[const N: Nat](n: Int) -> Int { b[N](n) }\nfn b[const N: Nat](n: Int) -> Int { c[N + 1](n) }\nfn c[const N: Nat](n: Int) -> Int { if n == 0 { N } else { a[N](n - 1) } }\nfn main() {}\n",
                "SHK-T002",
                MESSAGE,
            ),
            // A constant is another Nat than the caller's.
            (
                "fn f[const N: Nat](n: Int) -> Int { if n == 0 { N } else { f[3](n - 1) } }\nfn main() {}\n",
                "SHK-T002",
                "changes its const Nat argument N to `3`",
            ),
            // Exchanged parameters vary as well.
            (
                "fn f[const N: Nat, const M: Nat](n: Int) -> Int { if n == 0 { N } else { f[M, N](n - 1) } }\nfn main() {}\n",
                "SHK-T002",
                MESSAGE,
            ),
            // Through a closure, a function value and a method.
            (
                "fn f[const N: Nat](n: Int) -> Int { let k = fn(x: Int) -> Int { f[N + 1](x) }\n if n == 0 { N } else { k(n - 1) } }\nfn main() {}\n",
                "SHK-T002",
                MESSAGE,
            ),
            (
                "fn f[const N: Nat](n: Int) -> Int { let k = f[N + 1]\n if n == 0 { N } else { k(n - 1) } }\nfn main() {}\n",
                "SHK-T002",
                MESSAGE,
            ),
            (
                "struct B[const N: Nat] { n: Int }\nimpl[const N: Nat] B[N] { fn go(self: Self) -> Int { let b: B[N + 1] = B { n: self.n - 1 }\n if self.n == 0 { N } else { b.go() } } }\nfn main() {}\n",
                "SHK-T002",
                MESSAGE,
            ),
        ],
    );
}

#[test]
fn what_is_not_linear_or_not_determined_is_rejected() {
    assert_rejected(
        "check",
        &[
            (
                "fn f[const N: Nat, const M: Nat](v: Vector[Int, N * M]) -> Int { 0 }\nfn main() {}\n",
                "SHK-T002",
                "'N * M' is not linear",
            ),
            (
                "fn f[const N: Nat](v: Vector[Int, N / 2]) -> Int { 0 }\nfn main() {}\n",
                "SHK-T002",
                "has no '/'",
            ),
            (
                "fn f[const N: Nat](v: Vector[Int, N % 2]) -> Int { 0 }\nfn main() {}\n",
                "SHK-T002",
                "has no '%'",
            ),
            (
                "fn f[const N: Nat, const M: Nat](v: Vector[Int, N + M]) -> Int { N }\nfn main() { let v: Vector[Int, 5] = [1, 2, 3, 4, 5]\n let a = f(v)\n () }\n",
                "SHK-T003",
                "a sum does not determine its terms",
            ),
            (
                "fn f[const N: Nat](v: Vector[Int, N + 1]) -> Int { N }\nfn main() { let v: Vector[Int, 5] = [1, 2, 3, 4, 5]\n let a = f(v)\n () }\n",
                "SHK-T003",
                "a sum does not determine its terms",
            ),
            (
                "fn f[const N: Nat](v: Vector[Int, N + 1]) -> Vector[Int, N] { v }\nfn main() {}\n",
                "SHK-T009",
                "expected Vector[Int, N], found Vector[Int, N + 1]",
            ),
            (
                "fn f(x: Array[1 + 2]) -> Int { 0 }\nfn main() {}\n",
                "SHK-T002",
                "expected a type, found Nat arithmetic",
            ),
            (
                "fn f[T](x: T) -> Int where T >= 1 { 0 }\nfn main() {}\n",
                "SHK-T002",
                "this function has none",
            ),
            (
                "trait G { fn go(self: Self) -> Int }\nstruct B[const N: Nat] { n: Int }\nimpl[const N: Nat] G for B[N] { fn go(self: Self) -> Int where N >= 1 { 0 } }\nfn main() {}\n",
                "SHK-T007",
                "cannot declare a `where` clause",
            ),
            (
                "fn f[const N: Nat]() -> Int where N >= 1 || N == 0 { 0 }\nfn main() {}\n",
                "SHK-P001",
                "all of them must hold",
            ),
        ],
    );
}

#[test]
fn arithmetic_syntax_fails_closed_without_stage2() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("natlib.shiki"), NATLIB).unwrap();
    for (source, reason) in [
        (ARITHMETIC, "const Nat"),
        (CROSS_MODULE, "const Nat"),
        (
            "fn f[const N: Nat, const M: Nat](v: Vector[Int, N + M]) -> Int { 0 }\nfn main() {}\n",
            "const Nat arithmetic",
        ),
        (
            "fn f[const N: Nat](v: Vector[Int, N - 1]) -> Int { 0 }\nfn main() {}\n",
            "const Nat arithmetic",
        ),
        (
            "fn f[const N: Nat]() -> Int where N >= 1 { 0 }\nfn main() {}\n",
            "const Nat where clause",
        ),
        (
            "fn f[const N: Nat]() -> Int { 0 }\nfn main() { let a = f[2 + 1]()\n () }\n",
            "const Nat arithmetic",
        ),
        (
            "fn f[const N: Nat]() -> Int { 0 }\nfn g[const N: Nat]() -> Int { f[N + 1]() }\nfn main() {}\n",
            "const Nat arithmetic",
        ),
        (
            "fn f[const N: Nat](v: Vector[Int, N + 1]) -> Int { 0 }\nfn main() effects { Console } { let a = 1\n println(f\"a={a}\") }\n",
            "const Nat arithmetic",
        ),
    ] {
        fs::write(dir.path().join("main.shiki"), source).unwrap();
        for command in ["check", "run"] {
            let out = run_stage0(dir.path(), &[command, "main.shiki"]);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success() && stderr.contains("SHK-B002") && stderr.contains(reason),
                "{command}: expected SHK-B002 `{reason}` for:\n{source}\ngot:\n{stderr}"
            );
        }
    }
    // Constants alone and an imported function as a value.
    fs::write(
        dir.path().join("lib.shiki"),
        "module lib\npub fn pick[const N: Nat]() -> Int { 0 }\n",
    )
    .unwrap();
    for source in [
        "const A: Int = 2\nconst B: Int = 3\nfn accept(v: Vector[Int, A + B]) {}\nfn main() {}\n",
        "import lib.{pick}\nfn main() {\n  let g = pick[1 + 2]\n  let _ = g()\n}\n",
    ] {
        fs::write(dir.path().join("main.shiki"), source).unwrap();
        let out = run_stage0(dir.path(), &["check", "main.shiki"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success()
                && stderr.contains("SHK-B002")
                && stderr.contains("const Nat arithmetic"),
            "{source}\n{stderr}"
        );
    }
    // An index and a refinement look alike and stay on Stage 0.
    fs::write(
        dir.path().join("main.shiki"),
        "newtype Age = Int where self >= 0\nfn inc(x: Int) -> Int { x + 1 }\nfn main() effects { Console } {\n  let i = 0\n  let hs = [inc, inc]\n  println(hs[i + 1](4))\n}\n",
    )
    .unwrap();
    let out = run_stage0(dir.path(), &["run", "main.shiki"]);
    assert_eq!(stdout_of(&out, "stage0"), "5\n");
}

#[test]
fn legacy_pipeline_refuses_nat_arithmetic() {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("lib.shiki"),
        "module lib\npub fn pick[const N: Nat]() -> Int { 0 }\n",
    )
    .unwrap();
    for source in [
        ARITHMETIC,
        "const A: Int = 2\nconst B: Int = 3\nfn accept(v: Vector[Int, A + B]) {}\nfn main() {}\n",
        "import lib.{pick}\nfn main() {\n  let g = pick[1 + 2]\n  let _ = g()\n}\n",
    ] {
        fs::write(dir.path().join("main.shiki"), source).unwrap();
        let out = run_stage2(
            dir.path(),
            &stage,
            &["run", "--pipeline", "legacy", "main.shiki"],
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stderr.contains("SHK-B001") && stderr.contains("const Nat"),
            "{source}\n{stderr}"
        );
    }
}

#[test]
fn each_nat_obligation_is_checked_without_the_other_type_arguments() {
    let shape = "fn mk[T, const N: Nat](v: Vector[Int, N], o: Array[Vector[Int, N - 1]]) -> Int where N >= 1 { o.len() }\nfn main() { let v: Vector[Int, 1] = [1]\n let a = mk(v, [])\n () }\n";
    assert_rejected(
        "check",
        &[
            // Nothing tells `T`, which must not hide `N = 1`.
            (
                "fn guarded[T, const N: Nat](v: Vector[Int, N]) -> Int where N >= 2 { N }\nfn main() { let v: Vector[Int, 1] = [1]\n let a = guarded(v)\n () }\n",
                "SHK-T009",
                "'guarded' requires `where N >= 2`, which N = 1 does not satisfy",
            ),
            (
                "struct Q { n: Int }\nimpl Q { fn guarded[T, const N: Nat](self: Self, v: Vector[Int, N]) -> Int where N >= 2 { N } }\nfn main() { let v: Vector[Int, 1] = [1]\n let q = Q { n: 1 }\n let a = q.guarded(v)\n () }\n",
                "SHK-T009",
                "'Q.guarded' requires `where N >= 2`, which N = 1 does not satisfy",
            ),
            (shape, "SHK-T009", "Vector[Int, 0]"),
            (
                "fn guarded[T, const N: Nat]() -> Int where N >= 2 { N }\nfn main() { let a = guarded()\n () }\n",
                "SHK-T003",
                "that `where N >= 2` needs",
            ),
        ],
    );
}

#[test]
fn varying_nat_recursion_through_trait_dispatch_is_rejected() {
    const STEP: &str = "trait Step {\n  fn step(self: Self, n: Int) -> Int\n  fn twice(self: Self, n: Int) -> Int { self.step(n) + 1 }\n}\nstruct B[const N: Nat] { n: Int }\n";
    let program = |next: &str, method: &str, main: &str| {
        format!(
            "{STEP}impl[const N: Nat] Step for B[N] {{\n  fn step(self: Self, n: Int) -> Int {{\n    let b: {next} = B {{ n: 1 }}\n    if n == 0 {{ N }} else {{ relay([b], n - 1) }}\n  }}\n}}\nfn relay[T: Step](xs: Array[T], n: Int) -> Int {{ xs[0].{method}(n) }}\nfn main() effects {{ Console }} {{\n  let one: B[1] = B {{ n: 1 }}\n  let three: B[3] = B {{ n: 1 }}\n  println({main})\n}}\n"
        )
    };
    let direct = program("B[N + 1]", "step", "one.step(3)");
    let inherited = program("B[N + 1]", "twice", "one.twice(3)");
    // B[3] exists before B[1] reaches it, so no new instance shows the change.
    let known = program("B[3]", "step", "three.step(1) + one.step(3)");
    assert_rejected(
        "build",
        &[
            (&direct, "SHK-T002", "with `1` and again with `2`"),
            (
                &inherited,
                "SHK-T002",
                "this recursion changes a const Nat argument",
            ),
            (&known, "SHK-T002", "with `1` and again with `3`"),
        ],
    );
    // The same Nat around the cycle, for two receivers of another Nat each.
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();
    let same = program("B[N]", "twice", "relay([one], 2) * 100 + relay([three], 2)");
    fs::write(dir.path().join("main.shiki"), same).unwrap();
    verify_all_targets(dir.path(), &stage, "main.shiki", "406\n");
}

#[test]
fn item_and_reshape_need_a_known_size() {
    assert_rejected(
        "check",
        &[
            (
                "fn scalar[const N: Nat](x: Tensor[F64, N + 1]) -> F64 { x.item() }\nfn main() { let a = scalar[1](Tensor[F64, 2].ones())\n () }\n",
                "SHK-T009",
                "item needs a tensor whose dimensions are all known",
            ),
            (
                "fn first[const N: Nat](x: Tensor[F64, N + 1]) -> Tensor[F64, 1] { x.reshape([1]) }\nfn main() { let a = first[1](Tensor[F64, 2].ones())\n () }\n",
                "SHK-T009",
                "reshape needs a tensor whose dimensions are all known",
            ),
            (
                "fn scalar[const N: Nat](x: Tensor[F64, N]) -> F64 { x.item() }\nfn main() {}\n",
                "SHK-T009",
                "item needs a tensor whose dimensions are all known",
            ),
            (
                "fn main() { let a = Tensor[F64, 2 + 1].zeros()\n () }\n",
                "SHK-P001",
                "a tensor constructor takes decimal dimensions",
            ),
        ],
    );
}

/// Inference and specialization agree once other arguments leave one term.
#[test]
fn a_sum_with_one_open_term_is_inferred_in_any_order() {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"fn f[const N: Nat, const M: Nat](a: Vector[Int, M], b: Vector[Int, N + M - 1]) -> Int where M >= 1 { N }
fn g[const N: Nat, const M: Nat](b: Vector[Int, N + M - 1], a: Vector[Int, M]) -> Int where M >= 1 { N }
struct Q { n: Int }
impl Q {
  fn chain[const N: Nat, const M: Nat, const K: Nat](self: Self, c: Vector[Int, N + M - 3], b: Vector[Int, M + K - 1], a: Vector[Int, K]) -> Int
    where K >= 1, M >= 3
  {
    N * 100 + M * 10 + K
  }
}
fn main() effects { Console } {
  let a: Vector[Int, 1] = [1]
  let b: Vector[Int, 3] = [1, 2, 3]
  let q = Q { n: 1 }
  println(format("{} {} {}", f(a, b), g(b, a), q.chain(b, b, a)))
}
"#,
    )
    .unwrap();
    verify_all_targets(dir.path(), &stage, "main.shiki", "3 3 331\n");
}

#[test]
fn the_operator_limit_counts_groups_on_every_path() {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();
    let ones = |n: usize| " + 1".repeat(n);
    for (count, accepted) in [(64, true), (65, false)] {
        let flat = format!("N{}", ones(count));
        let grouped = format!("(N{}) + (1{})", ones(32), ones(count - 33));
        for sum in [flat, grouped] {
            assert_eq!(sum.matches('+').count(), count);
            for source in [
                format!(
                    "fn f[const N: Nat](v: Vector[Int, {sum}]) -> Int {{ N }}\nfn main() {{}}\n"
                ),
                format!(
                    "fn size[const N: Nat]() -> Int {{ N }}\nfn f[const N: Nat]() -> Int {{ size[{sum}]() }}\nfn main() {{}}\n"
                ),
                format!("fn f[const N: Nat]() -> Int where {sum} >= 1 {{ N }}\nfn main() {{}}\n"),
            ] {
                fs::write(dir.path().join("main.shiki"), &source).unwrap();
                let out = run_stage2(dir.path(), &stage, &["check", "main.shiki"]);
                let stderr = String::from_utf8_lossy(&out.stderr);
                assert_eq!(out.status.success(), accepted, "{source}\n{stderr}");
                assert!(
                    accepted
                        || stderr.contains("SHK-P001") && stderr.contains("at most 64 operators"),
                    "{source}\n{stderr}"
                );
            }
        }
    }
}

/// The function that a default value becomes keeps the `where` clause.
#[test]
fn default_arguments_keep_the_where_clause() {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"fn size[const N: Nat]() -> Int { N }
fn f[const N: Nat](x: Int = size[N - 1]()) -> Int where N >= 1 { x + N }
fn g[const N: Nat](v: Vector[Int, N], x: Int = size[N - 1]()) -> Int where (N - 1) * 2 >= 0, N >= 1 { x + N * 10 }
fn h[const K: Nat](v: Vector[Int, K + 1]) -> Int { g(v) }
fn main() effects { Console } {
  println(format("{} {} {} {}", f[3](5), g([1, 2, 3]), g([1, 2, 3], x: 9), h[2]([1, 2, 3])))
}
"#,
    )
    .unwrap();
    verify_all_targets(dir.path(), &stage, "main.shiki", "8 32 39 32\n");
}

/// A cached caller must not outlive the `where` clause it was checked against.
#[test]
fn a_tighter_where_clause_invalidates_cached_callers() {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();
    const LIB: &str = "module lib\nfn one() -> Int { 1 }\npub fn last[const N: Nat](v: Vector[Int, N]) -> Int where N >= 1 { v[N - one()] }\n";
    fs::write(
        dir.path().join("main.shiki"),
        "import lib\nfn main() {\n  let v: Vector[Int, 3] = [1, 2, 3]\n  let _ = lib.last(v)\n}\n",
    )
    .unwrap();
    let check = |source: &str| {
        fs::write(dir.path().join("lib.shiki"), source).unwrap();
        let out = shiki_cmd(dir.path(), stage.as_deref())
            .env("SHIKI_CACHE_TRACE", "1")
            .args(["check", "main.shiki"])
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let (ok, log) = check(LIB);
    assert!(ok && log.contains("cache miss module @ "), "{log}");
    let (ok, log) = check(LIB);
    assert!(ok && log.contains("cache hit graph check "), "{log}");
    // A new body keeps the interface, so the caller itself is reused.
    let (ok, log) = check(&LIB.replace("{ 1 }", "{ 2 - 1 }"));
    assert!(
        ok && log.contains("cache hit module @ ") && log.contains("cache miss module lib "),
        "{log}"
    );
    // Only the clause of the import changes; the caller's text does not.
    let (ok, log) = check(
        &LIB.replace("N >= 1", "N >= 4")
            .replace("{ 1 }", "{ 2 - 1 }"),
    );
    assert!(!ok && log.contains("cache miss module @ "), "{log}");
    assert!(
        log.contains("SHK-T009") && log.contains("requires `where N >= 4`, which N = 3"),
        "{log}"
    );
}

//! Phase 17.4b [D1] tests for the elision of refinement checks (Issue #731,
//! ADR 0404):
//! - Proven checks are gone from Core, and `--explain` says so
//! - Every other check stays, with its reason, and fails or traps as before
//! - A proof that needs too many steps leaves the check in place
//! - `SHIKI_OPT_DISABLE=refinement-elision` keeps every check, with the same
//!   output on the Core VM, Native, JS, WasmGC and WASI
//! - Strict direct Stage 2 Core traces on all of them
//!
//! Each program runs with newtypes and with equal structs (see `as_structs`).
#![cfg(not(target_family = "wasm"))]

use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const PASS: &str = "refinement-elision";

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
        "SHIKI_OPT_DISABLE",
        "SHIKI_PIPELINE",
        "SHIKI_PIPELINE_TRACE",
        "SHIKI_STAGE2_BIN",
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

fn validate_direct_stage2_core_trace(row: &Value, target: &str) -> Result<(), String> {
    if row["actualRoute"] != "core" || row["frontend"] != "stage2" {
        return Err(format!(
            "{target}: expected a Stage 2 Core route, got {row}"
        ));
    }
    for e in row["events"].as_array().into_iter().flatten() {
        let name = e["event"]
            .as_str()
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
    Ok(())
}

fn assert_direct_stage2_core_trace(path: &Path, target: &str) {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("missing pipeline trace {}: {e}", path.display()));
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap();
    let row = serde_json::from_str(line).unwrap();
    validate_direct_stage2_core_trace(&row, target).unwrap_or_else(|e| panic!("{e}"));
}

fn tool_available(name: &str) -> bool {
    Command::new(name)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

const WASM_GC_RUNNER: &str = r#"
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
const { run } = await import(pathToFileURL(process.env.WASM_GC_HOST));
const result = await run(readFileSync(process.env.WASM_GC_MODULE), {
  stdout: (s) => process.stdout.write(s),
  stderr: (s) => process.stderr.write(s),
});
if (!result.ok) {
  process.stderr.write(JSON.stringify(result.trap));
  process.exitCode = 1;
}
"#;

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn succeeded(output: &Output, what: &str) {
    assert!(
        output.status.success(),
        "{what} failed:\nstdout: {}\nstderr: {}",
        text(&output.stdout),
        text(&output.stderr)
    );
}

type Run = (&'static str, bool, String, String);

/// Run `main.shiki` on each target with a direct Stage 2 Core route, and give
/// the target, the success, stdout and stderr of each run. See [`as_structs`]
/// for the programs that Core JS cannot run.
fn runs(dir: &Path, stage: &Option<PathBuf>, disabled: &str) -> Vec<Run> {
    let source = fs::read_to_string(dir.join("main.shiki")).unwrap();
    // Core JS also makes one constructor for all arguments of a `const N: Nat`
    // (the struct `Below` here), with or without the pass.
    let js = !source.contains("newtype ") && !source.contains("struct Below[");
    let targets = ["core-vm", "native", "js", "wasm-gc", "wasm"];
    std::thread::scope(|scope| {
        let jobs: Vec<_> = targets
            .into_iter()
            .filter(|t| *t != "js" || js)
            .map(|t| scope.spawn(move || run_on(dir, stage, disabled, t)))
            .collect();
        jobs.into_iter()
            .filter_map(|job| job.join().unwrap())
            .collect()
    })
}

fn run_on(
    dir: &Path,
    stage: &Option<PathBuf>,
    disabled: &str,
    target: &'static str,
) -> Option<Run> {
    let trace = dir.join(format!("trace-{target}.jsonl"));
    let _ = fs::remove_file(&trace);
    let mut cmd = shiki_cmd(dir, stage.as_deref());
    cmd.env("SHIKI_PIPELINE_TRACE", &trace)
        .env("SHIKI_OPT_DISABLE", disabled);
    let done = |o: Output| Some((target, o.status.success(), text(&o.stdout), text(&o.stderr)));
    if target == "core-vm" {
        cmd.args(["run", "--target", "interpreter", "main.shiki"]);
        let out = cmd.output().unwrap();
        assert_direct_stage2_core_trace(&trace, target);
        return done(out);
    }
    let artifact = dir
        .join(format!("app-{target}"))
        .with_extension(match target {
            "native" => std::env::consts::EXE_EXTENSION,
            "js" => "mjs",
            _ => "wasm",
        });
    cmd.args(["build", "main.shiki", "--target", target])
        .args(["--pipeline", "core", "-o"])
        .arg(&artifact);
    succeeded(&cmd.output().unwrap(), target);
    assert_direct_stage2_core_trace(&trace, target);
    let tool = match target {
        "native" => None,
        "wasm" => Some("wasmtime"),
        _ => Some("node"),
    };
    if let Some(tool) = tool.filter(|t| !tool_available(t)) {
        eprintln!("skipping the {target} run: {tool} is not installed");
        return None;
    }
    let mut run = Command::new(tool.map_or(artifact.as_os_str(), |t| t.as_ref()));
    match target {
        "js" => {
            run.arg(&artifact);
        }
        "wasm" => {
            run.args(["run", "-W", "gc=y,function-references=y,exceptions=y"])
                .arg(&artifact);
        }
        "wasm-gc" => {
            // `build` writes the module alone; the host is in the source tree.
            let host = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/backend/wasmgc/host.mjs");
            run.env("WASM_GC_HOST", host)
                .env("WASM_GC_MODULE", &artifact)
                .args(["--input-type=module", "-e", WASM_GC_RUNNER]);
        }
        _ => {}
    }
    done(run.output().unwrap())
}

/// The same program with a struct for each `newtype`. Its lines and decisions
/// are the same. Core JS lowers no refined newtype (`features.none`), but it
/// does lower a struct with an invariant.
fn as_structs(source: &str) -> String {
    let lines = source.lines().map(|line| {
        let Some((name, predicate)) = line
            .strip_prefix("newtype ")
            .and_then(|l| l.split_once(" = Int where "))
        else {
            return line.replace(".value()", ".v");
        };
        let predicate = predicate.replace("self", "v");
        format!("struct {name} {{ v: Int, invariant {predicate} }}")
    });
    lines.collect::<Vec<_>>().join("\n") + "\n"
}

/// Both forms of a program.
fn forms(source: &str) -> [String; 2] {
    let structs = as_structs(source);
    assert!(!structs.contains("newtype"), "{structs}");
    [source.to_owned(), structs]
}

/// The `line -> decisions` that `--explain` reports for `main.shiki`.
fn explained(dir: &Path, stage: &Option<PathBuf>) -> BTreeMap<usize, Vec<String>> {
    let report = || {
        let out = shiki_cmd(dir, stage.as_deref())
            .args(["build", "main.shiki", "--target", "native", "--explain"])
            .args(["-o", "explained"])
            .output()
            .unwrap();
        succeeded(&out, "--explain");
        text(&out.stderr)
            .lines()
            .filter(|l| l.contains("note[SHK-B008]"))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let rows = report();
    // The second build must not lose the notes to the compile cache.
    assert_eq!(rows, report());
    let mut out: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for row in rows {
        let (place, message) = row.split_once(": note[SHK-B008]: check of ").unwrap();
        let mut place = place.split(':');
        assert_eq!(place.next(), Some("main.shiki"), "{row}");
        let line = place.next().unwrap().parse().unwrap();
        out.entry(line)
            .or_default()
            .push(message.split_once("' ").unwrap().1.to_owned());
        assert!(!message.contains("::"), "{row}");
    }
    out
}

/// The decisions that the `//!` comments of a test program ask for.
fn expected(source: &str) -> BTreeMap<usize, Vec<String>> {
    let mut out = BTreeMap::new();
    for (i, line) in source.lines().enumerate() {
        if let Some((_, reason)) = line.split_once("//! ") {
            let reason = match reason {
                "elided" => "elided: proven by contextual linear facts (trap-free)",
                r => r,
            };
            out.insert(i + 1, vec![reason.to_owned()]);
        }
    }
    out
}

/// Per function of the Core of `main.shiki`: the calls of constructors, and
/// the traps of a failed invariant.
fn checks(dir: &Path, stage: &Option<PathBuf>, disabled: &str) -> BTreeMap<String, (usize, usize)> {
    let out = shiki_cmd(dir, stage.as_deref())
        .env("SHIKI_OPT_DISABLE", disabled)
        .args([
            "build",
            "main.shiki",
            "--target",
            "native",
            "--emit",
            "core",
        ])
        .output()
        .unwrap();
    succeeded(&out, "--emit core");
    let core = text(&out.stdout);
    // The linked prelude puts the module in front of a name.
    let name = |l: &str| {
        let id = l.strip_prefix("fn ")?.split(' ').next()?;
        let name = l.split('"').nth(1)?.trim_start_matches("@::");
        Some((id.to_owned(), name.to_owned()))
    };
    let makers: Vec<_> = core
        .lines()
        .filter_map(name)
        .filter(|(_, n)| n.ends_with("@try_from"))
        .map(|(id, _)| format!("= call {id}("))
        .collect();
    let mut out = BTreeMap::new();
    let mut current = String::new();
    for line in core.lines() {
        if let Some((_, n)) = name(line) {
            current = n;
        }
        let row: &mut (usize, usize) = out.entry(current.clone()).or_default();
        row.0 += usize::from(makers.iter().any(|m| line.contains(m)));
        row.1 +=
            usize::from(line.contains("trap \"SHK-R004\"") && line.contains("invariant failed"));
    }
    out
}

/// `shiki run --target interpreter` leaves a program without Stage 2 syntax to
/// the host. The `const N: Nat` keeps each program on the Core VM of Stage 2.
const TYPES: &str = r#"
fn direct[const N: Nat]() -> Int { N }
newtype Positive = Int where self > 0
newtype NonNeg = Int where self >= 0
newtype Percent = Int where self >= 0 && self <= 100
newtype AddOnePos = Int where self + 1 > 0
struct Range { lo: Int, hi: Int, invariant lo <= hi }
struct Ratio { n: Int, d: Int, invariant n / d > 0 }
fn pos(r: Result[Positive, String]) -> String { match r { Ok(v) => v.value().to_string(), Err(e) => e } }
fn nat(r: Result[NonNeg, String]) -> String { match r { Ok(v) => v.value().to_string(), Err(e) => e } }
fn pct(r: Result[Percent, String]) -> String { match r { Ok(v) => v.value().to_string(), Err(e) => e } }
fn add(r: Result[AddOnePos, String]) -> String { match r { Ok(v) => v.value().to_string(), Err(e) => e } }
"#;

const PROVEN: &str = r#"
fn guarded(x: Int) -> Result[Positive, String] {
  if x > 0 {
    Positive.try_from(x) //! elided
  } else {
    Err("small")
  }
}

fn negated(x: Int) -> Result[Positive, String] {
  if x <= 0 {
    Err("small")
  } else {
    Positive.try_from(x) //! elided
  }
}

fn early(x: Int) -> Result[Percent, String] {
  if x < 0 || x > 100 {
    return Err("range")
  }
  Percent.try_from(x) //! elided
}

fn widened(p: Positive) -> Result[NonNeg, String] {
  NonNeg.try_from(p.value()) //! elided
}

fn sized[const N: Nat]() -> Result[Positive, String]
  where N >= 1
{
  Positive.try_from(N) //! elided
}

fn literal() -> Result[Percent, String] {
  Percent.try_from(42) //! elided
}

fn bounded(x: Int) -> Result[Percent, String] {
  if 0 <= x && x < 100 {
    let y = x + 1
    Percent.try_from(y) //! elided
  } else {
    Err("range")
  }
}

fn required(x: Int) -> Result[Positive, String]
  requires x >= 5
{
  Positive.try_from(x - 4) //! elided
}

fn span(x: Int) -> Int {
  let r = Range { lo: x, hi: x + 3 } //! elided
  r.hi - r.lo
}

fn ordered(r: Range) -> Result[NonNeg, String] {
  if r.lo >= 0 {
    NonNeg.try_from(r.hi) //! elided
  } else {
    Err("low")
  }
}

fn nonzero(n: Int, d: Int) -> Result[AddOnePos, String] {
  if d > 0 && n >= 0 && n < 1000 {
    AddOnePos.try_from(n / d) //! elided
  } else {
    Err("d")
  }
}

fn counted(n: Int) -> Int {
  let mut total = 0
  let mut i = 0
  while i < n {
    match NonNeg.try_from(i) { //! elided
      Ok(v) => { total += v.value() },
      Err(_) => { total -= 1000 },
    }
    i += 1
  }
  total
}

fn main() effects { Console } {
  for x in [-1, 0, 1, 99, 100, 101] {
    println(f"{x}: {pos(guarded(x))} {pos(negated(x))} {pct(early(x))} {pct(bounded(x))} {span(x)}")
  }
  match guarded(7) {
    Ok(p) => println(nat(widened(p))),
    Err(e) => println(e),
  }
  println(f"{pos(sized[3]())} {pct(literal())} {pos(required(5))} {counted(5)}")
  println(f"{nat(ordered(Range { lo: 2, hi: 6 }))} {add(nonzero(9, 2))} {add(nonzero(9, 0))}") //! elided
}
"#;

#[test]
fn trace_validator_reads_the_event_field() {
    let row =
        |events: Value| json!({"frontend": "stage2", "actualRoute": "core", "events": events});
    assert!(validate_direct_stage2_core_trace(&row(json!([])), "native").is_ok());
    for event in ["handoff", "fallback", "legacy_fallback", "stage2_rejected"] {
        let bad = row(json!([{ "event": event }]));
        assert!(validate_direct_stage2_core_trace(&bad, "native").is_err());
    }
    let unnamed = row(json!([{ "kind": "handoff" }]));
    assert!(validate_direct_stage2_core_trace(&unnamed, "native").is_err());
    let legacy = json!({"frontend": "stage0", "actualRoute": "core", "events": []});
    assert!(validate_direct_stage2_core_trace(&legacy, "native").is_err());
}

fn package(source: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    dir
}

#[test]
fn proven_checks_leave_core_and_every_target_agrees() {
    let Some(stage) = stage2_bin() else { return };
    for source in forms(&format!("{TYPES}{PROVEN}")) {
        let dir = package(&source);
        let dir = dir.path();
        assert_eq!(explained(dir, &stage), expected(&source));
        let with = checks(dir, &stage, "");
        assert!(with.values().all(|c| *c == (0, 0)), "{with:?}");
        let without = checks(dir, &stage, PASS);
        for name in [
            "guarded", "negated", "early", "widened", "literal", "bounded", "required", "ordered",
            "nonzero", "counted",
        ] {
            assert_eq!(without[name], (1, 0), "{name}: {without:?}");
        }
        assert_eq!(without["span"], (1, 1), "{without:?}");
        assert_eq!(checks(dir, &stage, "all"), without);
        let expected = "\
-1: small small range range 3
0: small small 0 1 3
1: 1 1 1 2 3
99: 99 99 99 100 3
100: 100 100 100 range 3
101: 101 101 range range 3
7
3 42 1 10
6 4 d
";
        for disabled in ["", PASS] {
            for (target, ok, stdout, stderr) in runs(dir, &stage, disabled) {
                assert!(ok, "{target}: {stderr}");
                assert_eq!(stdout, expected, "{target} without {disabled:?}");
            }
        }
    }
}

const RETAINED: &str = r#"
newtype Tested = Int where tested(self)
newtype Square = Int where self * self >= 0
newtype Quotient = Int where 100 / self > 0

fn tested(n: Int) -> Bool { 10 / n > 0 }

fn unknown(x: Int) -> Result[Positive, String] {
  if x >= 0 {
    Positive.try_from(x) //! retained: unproven
  } else {
    Err("low")
  }
}

fn assigned(x: Int, y: Int) -> Result[Positive, String] {
  let mut v = x
  if v > 0 {
    v = y
    Positive.try_from(v) //! retained: unproven
  } else {
    Err("low")
  }
}

fn merged(x: Int, flip: Bool) -> Result[Positive, String] {
  let mut v = x
  if x > 0 {
    if flip {
      v = -x
    }
    Positive.try_from(v) //! retained: unproven
  } else {
    Err("low")
  }
}

fn looped(x: Int) -> Result[Positive, String] {
  let mut v = x
  if v > 0 {
    while v > -3 {
      v -= 2
    }
    Positive.try_from(v) //! retained: unproven
  } else {
    Err("low")
  }
}

fn either(x: Int) -> Result[Percent, String] {
  if x >= 0 || x <= 100 {
    Percent.try_from(x) //! retained: unproven
  } else {
    Err("low")
  }
}

fn overflow(x: Int) -> Result[AddOnePos, String] {
  if x > 0 {
    AddOnePos.try_from(x) //! retained: potential Int overflow in predicate
  } else {
    Err("low")
  }
}

fn divided(x: Int) -> Result[Quotient, String] {
  if x < 50 {
    Quotient.try_from(x) //! retained: potential division by zero or overflow in predicate
  } else {
    Err("high")
  }
}

fn called(x: Int) -> Result[Tested, String] {
  if x > 0 && x < 9 {
    Tested.try_from(x) //! retained: function call in predicate
  } else {
    Err("low")
  }
}

fn squared(x: Int) -> Result[Square, String] {
  if x > 0 && x < 9 {
    Square.try_from(x) //! retained: non-linear / unsupported expression
  } else {
    Err("low")
  }
}

fn recursive(n: Int) -> Result[Positive, String] {
  if n > 0 {
    recursive(n - 1)
  } else {
    Positive.try_from(1) //! retained: in recursion, where the check counts toward the call depth limit
  }
}

fn main() effects { Console } {
  println(f"{pos(unknown(0))}, {pos(unknown(1))}, {pos(assigned(1, -1))}, {pos(assigned(1, 2))}")
  println(f"{pos(merged(2, true))}, {pos(merged(2, false))}, {pos(looped(4))}, {pct(either(-1))}, {pct(either(1))}")
  println(f"{add(overflow(1))}, {divided(5).is_ok()}, {divided(-5).is_ok()}, {called(3).is_ok()}, {squared(3).is_ok()}, {pos(recursive(3))}")
}
"#;

#[test]
fn other_checks_stay_with_a_reason() {
    let Some(stage) = stage2_bin() else { return };
    for source in forms(&format!("{TYPES}{RETAINED}")) {
        let dir = package(&source);
        let dir = dir.path();
        assert_eq!(explained(dir, &stage), expected(&source));
        assert_eq!(checks(dir, &stage, ""), checks(dir, &stage, PASS));
        let expected = "\
Positive refinement failed, 1, Positive refinement failed, 2
Positive refinement failed, 2, Positive refinement failed, Percent refinement failed, 1
1, true, false, true, true, 1
";
        for (target, ok, stdout, stderr) in runs(dir, &stage, "") {
            assert!(ok, "{target}: {stderr}");
            assert_eq!(
                stdout.replace("invariant", "refinement"),
                expected,
                "{target}"
            );
        }
    }
}

/// A check that traps or fails at run time does so on every target, with the
/// same output as without the pass.
#[test]
fn retained_checks_trap_as_before() {
    let Some(stage) = stage2_bin() else { return };
    let predicate =
        "newtype Tested = Int where tested(self)\nfn tested(n: Int) -> Bool { 10 / n > 0 }\n";
    let cases = [
        // `self + 1` overflows at the largest Int.
        (
            "SHK-R001",
            "",
            "fn go(x: Int, y: Int) -> Bool { if x > y { AddOnePos.try_from(x).is_ok() } else { false } }",
            "9223372036854775807, 0",
        ),
        (
            "SHK-R002",
            "",
            "fn go(n: Int, d: Int) -> Bool { if n > 0 { Ratio.try_from(n, d).is_ok() } else { false } }",
            "1, 0",
        ),
        // The smallest Int divided by -1.
        (
            "SHK-R001",
            "",
            "fn go(n: Int, d: Int) -> Bool { if d != 0 { Ratio.try_from(n, d).is_ok() } else { false } }",
            "Int.MIN, -1",
        ),
        (
            "SHK-R002",
            predicate,
            "fn go(x: Int, y: Int) -> Bool { if x >= y { Tested.try_from(x).is_ok() } else { false } }",
            "0, 0",
        ),
        // The struct literal traps when its invariant fails.
        (
            "SHK-R004",
            "",
            "fn go(x: Int, y: Int) -> Bool {\n  let mut lo = x\n  if lo <= y {\n    lo = y + 1\n    let r = Range { lo, hi: y }\n    r.lo > 0\n  } else { false }\n}",
            "1, 2",
        ),
    ];
    for (code, types, go, args) in cases {
        let source = format!(
            "{TYPES}{types}{go}\nfn main() effects {{ Console }} {{\n  println(\"start\")\n  println(go({args}))\n}}\n"
        );
        for source in forms(&source) {
            let dir = package(&source);
            let dir = dir.path();
            assert_eq!(checks(dir, &stage, "")["go"].0, 1, "{source}");
            let with = runs(dir, &stage, "");
            assert_eq!(with, runs(dir, &stage, PASS), "{source}");
            for (target, ok, stdout, stderr) in with {
                assert!(!ok && stdout == "start\n", "{target}: {stdout}\n{stderr}");
                assert!(stderr.contains(code), "{target}: {stderr}\n{source}");
            }
        }
    }
}

/// The budget counts steps, so it ends the same proof at the same place on
/// every machine. The program then keeps its check and its meaning.
#[test]
fn an_exhausted_budget_keeps_the_check() {
    let Some(stage) = stage2_bin() else { return };
    let source = |terms: usize| {
        let all: Vec<_> = (0..terms).map(|k| format!("self + {k} > 0")).collect();
        format!(
            "fn direct[const N: Nat]() -> Int {{ N }}\nnewtype Long = Int where {}\nfn go(x: Int) -> Result[Long, String] {{\n  if x > 0 && x < 9 {{\n    Long.try_from(x)\n  }} else {{\n    Err(\"no\")\n  }}\n}}\nfn main() effects {{ Console }} {{\n  println(f\"{{go(1).is_ok()}} {{go(0).is_ok()}}\")\n}}\n",
            all.join(" && ")
        )
    };
    for (terms, reason, calls) in [
        (
            3,
            "elided: proven by contextual linear facts (trap-free)",
            0,
        ),
        (700, "retained: solver budget exceeded", 1),
    ] {
        for source in forms(&source(terms)) {
            let dir = package(&source);
            let dir = dir.path();
            assert_eq!(
                explained(dir, &stage),
                BTreeMap::from([(5, vec![reason.to_owned()])])
            );
            assert_eq!(checks(dir, &stage, "")["go"].0, calls);
            for (target, ok, stdout, stderr) in runs(dir, &stage, "") {
                assert!(ok, "{target}: {stderr}");
                assert_eq!(stdout, "true false\n", "{target}");
            }
        }
    }
}

/// `Gen[3]` and `Gen[5]` are one type in Core. A value of one must not prove
/// the predicate of the other.
#[test]
fn a_const_nat_argument_is_part_of_the_type() {
    let Some(stage) = stage2_bin() else { return };
    let source = r#"pub struct Below[const N: Nat] { n: Int, invariant n < N }
fn narrow(b: Below[5]) -> Result[Below[3], String] { Below[3].try_from(b.n) }
fn keep(x: Int) -> Result[Below[3], String] {
  if x < 3 { Below[3].try_from(x) } else { Err("high") }
}
fn main() effects { Console } {
  println(narrow(Below { n: 4 }).is_ok())
  println(keep(2).is_ok())
}
"#;
    let dir = package(source);
    let dir = dir.path();
    let checks = checks(dir, &stage, "");
    assert_eq!((checks["narrow"].0, checks["keep"].0), (1, 0), "{checks:?}");
    for (target, ok, stdout, stderr) in runs(dir, &stage, "") {
        assert!(ok, "{target}: {stderr}");
        assert_eq!(stdout, "false\ntrue\n", "{target}");
    }
}

#[test]
fn explain_writes_json_notes() {
    let Some(stage) = stage2_bin() else { return };
    let dir = package("newtype P = Int where self > 0\nfn main() {\n  let _ = P.try_from(1)\n}\n");
    let out = shiki_cmd(dir.path(), stage.as_deref())
        .args(["build", "main.shiki", "--target", "native", "--explain"])
        .args(["--format", "json", "-o", "app"])
        .output()
        .unwrap();
    succeeded(&out, "--explain --format json");
    let notes: Vec<Value> = text(&out.stderr)
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .filter(|v: &Value| v["code"] == "SHK-B008")
        .collect();
    assert_eq!(notes.len(), 1, "{}", text(&out.stderr));
    assert_eq!(notes[0]["severity"], "note");
    assert_eq!(notes[0]["schemaVersion"], 1);
    assert_eq!(notes[0]["line"], 3);
    assert_eq!(notes[0]["span"]["file"], "main.shiki");
    assert_eq!(
        notes[0]["message"],
        "check of 'P' elided: proven by contextual linear facts (trap-free)"
    );
}

//! Phase 17.3a, ADR 0403. Exercise the distributed CLI boundary, including
//! the import cache and direct execution on all four Core targets.
#![cfg(not(target_family = "wasm"))]

use lsp_server::Message;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufReader, Write},
    path::Path,
    process::{Command, Output, Stdio},
};
use url::Url;

const MEASURES: &str = r#"module measures
pub unit km = 1000 * Meter
pub unit ms = Milli[Second]
pub unit kWh = Kilo[Watt] * Hour
pub unit electron = 1.602176634e-19 * Joule
pub unit atomic = 1e-10 * Meter
pub unit pressure = 1e5 * Pascal
unit hidden = km
"#;
const ARITHMETIC: &str = r#"import measures as u
import measures.{ms, kWh}
unit stretch = 2 * lane
unit lane = u.km
unit tile = u.km ^ 2
unit tenth = 0.1 * Meter
fn speed(d: Quantity[F64, u.km], t: Quantity[F64, ms]) -> Quantity[F64, MeterPerSecond] { d / t }
fn main() effects { Console } {
  let d = Quantity[F64, stretch](1.25)
  println(d)
  println(d.format_unit(u.km, 3))
  println(d.to(u.km))
  println(speed(d, Quantity[F64, ms](500.0)))
  println(Quantity[F64, kWh](1.0).to(Joule))
  println(Quantity[F64, u.electron](1.0).to(eV))
  println(Quantity[F64, u.atomic](1.0).to(Angstrom))
  println(Quantity[F64, u.pressure](1.0).to(bar))
  println(f"distance={d}")
  println((d * d).to(tile))
  println(d / d)
  println(Quantity[F64, tenth](3.0).value() == 0.30000000000000004)
  println(Quantity[F64, tenth](-0.0))
  println(Quantity[F64, lane](1e-12))
  println(Quantity[F64, lane](1e7))
}
"#;
const ESCAPES: &str = r#"struct Row { distance: Quantity[F64, Meter] }
fn show(x: dyn Display) effects { Console } { println(x) }
fn main() effects { Console } {
  let q = Quantity[F64, UserMeter](2.5)
  let yes: Option[Quantity[F64, Meter]] = Some(q)
  let no: Option[Quantity[F64, Meter]] = None
  println(q)
  println(yes)
  println(no)
  println([yes, no])
  println(Row { distance: q })
  let read = fn() { q }
  println(read())
  show(q)
}
"#;
const LOCAL: &str = r#"unit step = 0.125 * Meter
fn accumulate(n: Int) -> F64 {
  let mut total = 0.0
  for i in 0..<n {
    let x = Quantity[F64, step](i.to_f64())
    let y = x + Quantity[F64, Meter](0.5)
    total += (y * 2.0).value()
  }
  total
}
fn main() effects { Console } { println(accumulate(100000)) }
"#;

fn cli(dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .env("SHIKI_CACHE_DIR", dir.join("cache"));
    for var in [
        "SHIKI_FRONTEND",
        "SHIKI_STAGE2_BIN",
        "SHIKI_TEST_EMITTER",
        "SHIKI_STAGE2_HANDOFF",
        "SHIKI_TEST_FORCE_LEGACY_FALLBACK",
        "SHIKI_NO_CACHE",
        "SHIKI_PIPELINE",
        "SHIKI_PIPELINE_TRACE",
        "SHIKI_OPT_DISABLE",
        "SHIKI_NATIVE_COUNTS",
    ] {
        cmd.env_remove(var);
    }
    cmd
}

fn stage2(dir: &Path) -> Option<Command> {
    let mut cmd = cli(dir);
    if !cfg!(shiki_embedded_stage2) {
        let exe = std::env::var_os("SHIKI_TEST_STAGE2")
            .or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"))?;
        cmd.env("SHIKI_STAGE2_BIN", fs::canonicalize(exe).unwrap());
    }
    Some(cmd)
}

fn success(out: Output) -> Output {
    assert!(out.status.success(), "{out:?}");
    out
}

fn edition(dir: &Path, source: &str) -> Vec<u8> {
    fs::write(
        dir.join("edition.shiki"),
        source.replace("UserMeter", "Meter"),
    )
    .unwrap();
    success(
        cli(dir)
            .env("SHIKI_FRONTEND", "stage0")
            .args(["run", "edition.shiki"])
            .output()
            .unwrap(),
    )
    .stdout
}

fn direct(dir: &Path, target: &str, disable: &str) -> Output {
    let trace = dir.join("trace.jsonl");
    let _ = fs::remove_file(&trace);
    let mut cmd = stage2(dir).unwrap();
    let native = target == "native";
    cmd.env("SHIKI_PIPELINE_TRACE", &trace)
        .env("SHIKI_OPT_DISABLE", disable)
        .args([
            if native { "build" } else { "run" },
            "main.shiki",
            "--target",
            target,
            "--pipeline",
            "core",
        ]);
    if native {
        cmd.args(["-o", "app.exe"]);
    }
    let result = success(cmd.output().unwrap());
    let row: Value = serde_json::from_slice(&fs::read(trace).unwrap()).unwrap();
    assert_eq!(row["frontend"], "stage2", "{row}");
    assert_eq!(row["actualRoute"], "core", "{row}");
    assert_eq!(row["requestedPipeline"], "core", "{row}");
    assert_eq!(row["target"], target, "{row}");
    assert_eq!(row["requestedRoute"], "core", "{row}");
    assert_eq!(row["route"], "core", "{row}");
    assert!(row["reason"].is_null() && row["feature"].is_null(), "{row}");
    // Native builds use the original single outcome record (ADR 0262).
    // An event-bearing route must have no host handoff, rejection or retry.
    if !native || row.get("events").is_some() {
        for e in row["events"].as_array().expect("route events") {
            let name = e["event"].as_str().expect("event name");
            assert!(
                !matches!(
                    name,
                    "handoff" | "fallback" | "stage2_rejected" | "host_rejected"
                ),
                "{row}"
            );
            assert_eq!(e["by"], "stage2", "{row}");
        }
    }
    if native {
        success(
            Command::new(dir.join("app.exe"))
                .current_dir(dir)
                .env("SHIKI_NATIVE_COUNTS", "1")
                .output()
                .unwrap(),
        )
    } else {
        result
    }
}

#[test]
fn stage0_fails_closed_even_with_interpolation_and_imports() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("measures.shiki"), MEASURES).unwrap();
    for source in [
        "unit km = 1000 * Meter\nfn main() {}",
        "pub unit X = Meter\nfn main() effects { Console } { println(f\"{1}\") }",
        "import measures as u\nfn main() effects { Console } { let d = Quantity[F64, u.km](1.0); println(f\"{d}\") }",
        "import measures.{ms}\nfn main() { let _ = Quantity[F64, ms](1.0) }",
    ] {
        fs::write(dir.join("main.shiki"), source).unwrap();
        for action in ["check", "run"] {
            let out = cli(dir)
                .env("SHIKI_FRONTEND", "stage0")
                .args([action, "main.shiki"])
                .output()
                .unwrap();
            assert!(!out.status.success() && out.stdout.is_empty(), "{out:?}");
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("SHK-B002"),
                "{out:?}"
            );
        }
    }
    fs::write(
        dir.join("main.shiki"),
        "// unit x = Meter\nfn unit() -> String { \"unit y = Meter\" }\nfn main() {}",
    )
    .unwrap();
    success(
        cli(dir)
            .env("SHIKI_FRONTEND", "stage0")
            .args(["check", "main.shiki"])
            .output()
            .unwrap(),
    );
}

#[test]
fn to_method_defers_unit_parsing_without_a_local_quantity_type() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let Some(mut check) = stage2(dir) else { return };
    fs::write(
        dir.join("lengths.shiki"),
        "module lengths\npub fn distance() -> Quantity[F64, Meter] { Quantity[F64, Meter](2000.0) }",
    )
    .unwrap();
    // The consumer has no unit declarations, imported aliases or Quantity
    // tokens. Only the method call signals that it needs unit resolution.
    let source = r#"import lengths
fn main() effects { Console } {
  println(lengths.distance().to(Kilo[Meter]) == 2.0)
}
"#;
    let main = dir.join("main.shiki");
    fs::write(&main, source).unwrap();
    assert_eq!(direct(dir, "native", "").stdout, b"true\n");

    fs::write(main, source.replace("Meter", "Unknown")).unwrap();
    let out = check.args(["check", "main.shiki"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("unknown SI unit"),
        "{out:?}"
    );
}

#[test]
fn aliases_and_escaping_quantities_match_all_targets() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    if stage2(dir).is_none() {
        return;
    }
    fs::write(dir.join("measures.shiki"), MEASURES).unwrap();
    let escaped = edition(dir, ESCAPES);
    for (source, expected) in [
        (ARITHMETIC.to_owned(), b"2500 Meter\n2.50 km\n2.5\n5000 MeterPerSecond\n3600000\n1\n1\n1\ndistance=2500 Meter\n6.25\n1\ntrue\n-0 Meter\n1e-9 Meter\n1e10 Meter\n".to_vec()),
        (format!("unit UserMeter = Meter\n{ESCAPES}"), escaped),
    ] {
        fs::write(dir.join("main.shiki"), source).unwrap();
        for target in ["interpreter", "native", "wasm-gc", "js"] {
            assert_eq!(direct(dir, target, "none").stdout, expected, "{target}");
        }
        assert_eq!(direct(dir, "native", "escape-analysis").stdout, expected);
    }
}

#[test]
fn rejects_invalid_units_before_execution() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    if stage2(dir).is_none() {
        return;
    }
    fs::write(dir.join("measures.shiki"), MEASURES).unwrap();
    for (source, reason) in [
        ("unit X = Unknown ^ 0", "unknown SI"),
        ("unit X = Meter * Unknown", "unknown SI"),
        (
            "unit X = Meter\nfn f(x: Quantity[F64, Unknown]) {}",
            "unknown SI",
        ),
        (
            "unit LoopA = 2 * LoopB; unit LoopB = 2 * LoopA",
            "cyclic unit",
        ),
        ("unit SelfLoop = SelfLoop", "cyclic unit"),
        ("unit X = 0 * Second", "positive finite"),
        ("unit X = -1 * Meter", "positive finite"),
        ("unit X = NaN * Meter", "positive finite"),
        ("unit X = inf * Meter", "positive finite"),
        ("unit X = 1e999 * Meter", "positive finite"),
        ("unit X = 1e308 * Hour", "outside F64"),
        ("unit X = 1e-320 * Angstrom", "outside F64"),
        ("unit X = Meter; unit X = Second", "duplicate"),
        ("unit Meter = Second", "shadowed"),
        ("unit m = 2 * Second", "shadowed"),
        ("unit s = 2 * Meter", "shadowed"),
        ("unit kg = 2 * Gram", "shadowed"),
        ("unit J = 2 * Watt", "shadowed"),
        ("unit K = 2 * Second", "shadowed"),
        ("unit degC = 2 * Kelvin", "shadowed"),
        ("unit A = 2 * Meter", "shadowed"),
        ("unit ohm = 2 * Ohm", "shadowed"),
        ("unit Huge = Meter ^ 32768", "16-bit exponent"),
        ("unit Huge = Meter ^ -32769", "16-bit exponent"),
        (
            "unit Over = Meter ^ 20000 * Meter ^ 20000",
            "dimension exponent overflow",
        ),
        (
            "unit Big = Meter ^ 20000; unit Bigger = Big * Big",
            "dimension exponent overflow",
        ),
        (
            "unit Big = Meter ^ 20000; unit Bigger = Big ^ 2",
            "16-bit exponent",
        ),
        ("unit X = Second\nstruct X {}", "conflicting"),
        ("import measures.{km}\nunit km = Second", "shadowed"),
        ("import measures.{hidden}", "private"),
        ("unit TempC = Celsius", "offset"),
        ("unit TempF = 2 * Fahrenheit", "offset"),
        ("unit TempC = Kelvin + 273.15", "offset"),
        (
            "unit km = Kilo[Meter]\nfn f() { let _ = Quantity[F64, km](1.0) + Quantity[F64, Second](1.0) }",
            "SHK-T010",
        ),
        (
            "unit km = Kilo[Meter]\nfn f() { let _ = Quantity[F64, km](1.0).to(Second) }",
            "SHK-T010",
        ),
    ] {
        fs::write(
            dir.join("main.shiki"),
            format!("{source}\nfn main() {{}}\n"),
        )
        .unwrap();
        let out = stage2(dir)
            .unwrap()
            .args(["check", "main.shiki"])
            .output()
            .unwrap();
        assert!(
            !out.status.success() && String::from_utf8_lossy(&out.stderr).contains(reason),
            "{source}: {out:?}"
        );
    }
}

#[test]
fn quantities_keep_the_edition_ffi_restriction() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let Some(compiler) = stage2(dir) else { return };
    let source = r#"extern "C" fn take(x: Quantity[F64, Meter]) -> F64 effects { Unsafe }
fn main() {}
"#;
    let mut legacy = cli(dir);
    legacy.env("SHIKI_FRONTEND", "stage0");
    let alias = format!(
        "unit UserMeter = Meter\n{}",
        source.replace("Meter", "UserMeter")
    );
    let mut diagnostics = Vec::new();
    for (mut cmd, input) in [(legacy, source), (compiler, alias.as_str())] {
        fs::write(dir.join("main.shiki"), input).unwrap();
        let out = cmd.args(["check", "main.shiki"]).output().unwrap();
        assert!(!out.status.success(), "{out:?}");
        let error = String::from_utf8(out.stderr).unwrap();
        let (_, detail) = error
            .split_once("error[SHK-T011]")
            .expect("extern C signature");
        diagnostics.push(detail.to_owned());
    }
    assert_eq!(diagnostics[0], diagnostics[1]);
}

#[test]
fn imported_scale_invalidates_the_consumer() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    if stage2(dir).is_none() {
        return;
    }
    fs::write(dir.join("main.shiki"), "import facade as u\nfn main() effects { Console } { let x = Quantity[F64, u.lane](1.0); println(f\"{x}\") }\n").unwrap();
    fs::write(
        dir.join("facade.shiki"),
        "module facade\nimport measures.{km}\npub unit lane = 2 * km\n",
    )
    .unwrap();
    for (factor, cache, expected) in [
        (1000, "miss", "2000 Meter\n"),
        (1000, "hit", "2000 Meter\n"),
        (1500, "miss", "3000 Meter\n"),
    ] {
        fs::write(
            dir.join("measures.shiki"),
            format!("module measures\npub unit km = {factor} * Meter\n"),
        )
        .unwrap();
        let out = success(
            stage2(dir)
                .unwrap()
                .env("SHIKI_CACHE_TRACE", "1")
                .args(["check", "main.shiki"])
                .output()
                .unwrap(),
        );
        let log = String::from_utf8_lossy(&out.stderr);
        if cache == "hit" {
            assert!(
                log.contains("hit graph check") || log.contains("hit module @ "),
                "{log}"
            );
        } else {
            assert!(log.contains("miss module @ "), "{log}");
        }
        assert_eq!(
            direct(dir, "interpreter", "none").stdout,
            expected.as_bytes()
        );
    }
}

#[test]
fn native_local_projection_removes_only_temporary_boxes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    if stage2(dir).is_none() {
        return;
    }
    fs::write(dir.join("main.shiki"), LOCAL).unwrap();
    for (disable, boxes) in [("none", 0), ("escape-analysis", 400_000)] {
        let out = direct(dir, "native", disable);
        assert_eq!(out.stdout, b"1250087500\n");
        let counts = String::from_utf8_lossy(&out.stderr);
        assert!(
            counts.contains(&format!("alloc_count={boxes} free_count={boxes}")),
            "{counts}"
        );
        assert!(
            counts.contains(&format!("retain_count=0 release_count={boxes}")),
            "{counts}"
        );
    }
}

#[test]
fn native_wire_codecs_preserve_si_records() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    if stage2(dir).is_none() {
        return;
    }
    let body = r#"struct Sample { x: Quantity[F64, Meter] }
fn main() effects { Console } {
  let rows = [Sample { x: Quantity[F64, UserMeter](2.5) }]
  println(Json.encode(rows))
  println(Csv.encode(rows))
}
"#;
    let expected = edition(dir, body);
    fs::write(
        dir.join("main.shiki"),
        format!("unit UserMeter = Meter\n{body}"),
    )
    .unwrap();
    for disable in ["none", "escape-analysis"] {
        assert_eq!(direct(dir, "native", disable).stdout, expected);
    }
}

#[test]
fn edition_unit_identifier_does_not_trigger_stage2() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source = r#"struct Rec { unit: Int }
fn main() effects { Console } {
  let unit = 10
  let s = Rec { unit: 20 }
  let mut x = 0
  let mut y = 0
  x = unit
  y = 1
  println(x + y)
  x = s.unit
  y = 1
  println(x + y)
}
"#;
    fs::write(dir.join("main.shiki"), source).unwrap();
    let stage0 = success(
        cli(dir)
            .env("SHIKI_FRONTEND", "stage0")
            .args(["run", "main.shiki"])
            .output()
            .unwrap(),
    );
    assert_eq!(stage0.stdout, b"11\n21\n");
    if let Some(mut cmd) = stage2(dir) {
        let legacy = success(
            cmd.args(["run", "main.shiki", "--pipeline", "legacy"])
                .output()
                .unwrap(),
        );
        assert_eq!(legacy.stdout, b"11\n21\n");
    }
}

#[test]
fn tools_accept_imported_and_derived_units() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    if stage2(dir).is_none() {
        return;
    }
    let measures = "module measures\npub unit km = 1000 * Meter\n";
    let main_src = r#"import measures as u
unit lane = 2 * u.km

fn double_km(d: Quantity[F64, u.km]) -> F64 {
  d.to(lane)
}

@test
fn lane_is_two_km() {
  let d = Quantity[F64, u.km](4.0)
  assert double_km(d) == 2.0
}

fn main() {}
"#;
    fs::write(dir.join("measures.shiki"), measures).unwrap();
    fs::write(dir.join("main.shiki"), main_src).unwrap();

    // 1. shiki fmt --check
    success(
        stage2(dir)
            .unwrap()
            .args(["fmt", "--check", "main.shiki"])
            .output()
            .unwrap(),
    );

    // 2. shiki test
    let test_out = success(
        stage2(dir)
            .unwrap()
            .args(["test", "main.shiki", "--format=json"])
            .output()
            .unwrap(),
    );
    let report: Value = serde_json::from_slice(&test_out.stderr).unwrap();
    assert_eq!(report["passed"], 1, "{report}");

    // 3. shiki module-info
    let mi_payload = json!({
        "schemaVersion": 1,
        "modules": [{ "path": "main.shiki", "source": main_src }],
    })
    .to_string();
    let mut mi_child = stage2(dir)
        .unwrap()
        .arg("module-info")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    mi_child
        .stdin
        .take()
        .unwrap()
        .write_all(mi_payload.as_bytes())
        .unwrap();
    let mi_out = success(mi_child.wait_with_output().unwrap());
    let mi_json: Value = serde_json::from_slice(&mi_out.stdout).unwrap();
    assert_eq!(mi_json["ok"], true, "{mi_json}");

    // 4. shiki analysis
    let an_payload = json!({
        "schemaVersion": 1,
        "documentVersion": 1,
        "graphGeneration": 1,
        "modules": [
            { "key": "@", "path": "main.shiki", "source": main_src },
            { "key": "measures", "path": "measures.shiki", "source": measures },
        ],
    })
    .to_string();
    let mut an_child = stage2(dir)
        .unwrap()
        .arg("analysis")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    an_child
        .stdin
        .take()
        .unwrap()
        .write_all(an_payload.as_bytes())
        .unwrap();
    let an_out = success(an_child.wait_with_output().unwrap());
    let an_json: Value = serde_json::from_slice(&an_out.stdout).unwrap();
    assert_eq!(
        an_json["diagnostics"].as_array().unwrap().len(),
        0,
        "{an_json}"
    );

    // 5. Stage 2 LSP (`compiler/lsp.shiki`) when an external Stage 2 binary is provided
    if let Some(exe) =
        std::env::var_os("SHIKI_TEST_STAGE2").or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"))
    {
        let measures_uri = Url::from_file_path(dir.join("measures.shiki"))
            .unwrap()
            .to_string();
        let main_uri = Url::from_file_path(dir.join("main.shiki"))
            .unwrap()
            .to_string();
        let mut lsp_child = Command::new(fs::canonicalize(exe).unwrap())
            .current_dir(dir)
            .env("SHIKI_CACHE_DIR", dir.join("cache"))
            .arg("lsp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = lsp_child.stdin.take().unwrap();
        for mut msg in [
            json!({"id": 1, "method": "initialize", "params": {}}),
            json!({"method": "initialized", "params": {}}),
            json!({"method": "textDocument/didOpen", "params": {"textDocument": {"uri": measures_uri, "text": measures, "version": 1}}}),
            json!({"method": "textDocument/didOpen", "params": {"textDocument": {"uri": main_uri, "text": main_src, "version": 1}}}),
            json!({"id": 2, "method": "shutdown", "params": null}),
            json!({"method": "exit"}),
        ] {
            msg["jsonrpc"] = json!("2.0");
            let body = msg.to_string();
            write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
        }
        drop(stdin);
        let mut stdout = BufReader::new(lsp_child.stdout.take().unwrap());
        let mut diags: Option<Vec<Value>> = None;
        while let Some(msg) = Message::read(&mut stdout).unwrap() {
            let val = serde_json::to_value(msg).unwrap();
            if val["method"] == "textDocument/publishDiagnostics"
                && val["params"]["uri"] == main_uri
            {
                diags = Some(val["params"]["diagnostics"].as_array().unwrap().clone());
            }
        }
        assert!(lsp_child.wait().unwrap().success());
        let published = diags.expect("LSP should publish diagnostics for main.shiki");
        let errs: Vec<&Value> = published.iter().filter(|d| d["severity"] == 1).collect();
        assert!(errs.is_empty(), "unexpected LSP errors: {errs:?}");
    }
}

#[test]
fn derived_imported_unit_preserves_specialize_and_instantiated() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    if stage2(dir).is_none() {
        return;
    }
    fs::write(dir.join("measures.shiki"), MEASURES).unwrap();
    let four_target_source = r#"import measures.{km}
unit lane = 2 * km

trait Show[T] {
  fn show(self: Self, x: T) -> String
  fn tag(self: Self, x: T) -> String { self.show(x) }
}

struct Boxed { d: Quantity[F64, lane] }

impl Show[Int] for Boxed {
  fn show(self: Self, x: Int) -> String { f"{self.d.to(km)}:{x}" }
}

fn render(v: dyn Show[Int]) -> String { v.tag(3) }

fn main() effects { Console } {
  let b = Boxed { d: Quantity[F64, lane](1.5) }
  println(render(b))
  println(b.tag(4))
}
"#;
    fs::write(dir.join("main.shiki"), four_target_source).unwrap();
    let expected = b"3:3\n3:4\n";
    for target in ["interpreter", "native", "wasm-gc", "js"] {
        assert_eq!(direct(dir, target, "none").stdout, expected, "{target}");
    }

    // Native runs both `specialize_with` (closed `dyn Show[Int]`) and
    // `instantiated` (blanket impls + multi-instance generic trait defaults).
    let native_source = r#"import measures.{km}
unit lane = 2 * km

trait Show[T] {
  fn show(self: Self, x: T) -> String
  fn tag(self: Self, x: T) -> String { self.show(x) }
}

trait Get[T] {
  fn get(self: Self) -> T
  fn pair(self: Self, x: T) -> Array[T] { [self.get(), x] }
}

trait Mark {
  fn mark(self: Self) -> Int
}

trait Wrap {
  fn wrap(self: Self) -> Int
}

impl[T: Mark] Wrap for T {
  fn wrap(self: Self) -> Int { self.mark() + 10 }
}

struct Boxed { d: Quantity[F64, lane] }
struct Label { text: String }

impl Show[Int] for Boxed {
  fn show(self: Self, x: Int) -> String { f"{self.d.to(km)}:{x}" }
}

impl Get[Int] for Boxed {
  fn get(self: Self) -> Int { self.d.to(km).to_int().unwrap() }
}

impl Get[String] for Label {
  fn get(self: Self) -> String { self.text }
}

impl Mark for Boxed {
  fn mark(self: Self) -> Int { self.d.to(km).to_int().unwrap() }
}

fn render(v: dyn Show[Int]) -> String { v.tag(3) }

fn main() effects { Console } {
  let b = Boxed { d: Quantity[F64, lane](1.5) }
  let l = Label { text: "ok" }
  println(render(b))
  println(b.pair(4))
  println(l.pair("go"))
  println(b.wrap())
}
"#;
    fs::write(dir.join("main.shiki"), native_source).unwrap();
    assert_eq!(
        direct(dir, "native", "none").stdout,
        b"3:3\n[3, 4]\n[\"ok\", \"go\"]\n13\n"
    );
}

#[test]
fn local_shadowing_of_unit_module_alias() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    if stage2(dir).is_none() {
        return;
    }
    fs::write(dir.join("measures.shiki"), MEASURES).unwrap();
    let source = r#"import measures as u
import measures.{ms}
struct Rec { km: Int }
struct Other {}
impl Other {
  fn to(self: Self, n: Int) -> Int { n * 10 }
}
fn from_param(u: Rec) -> Int {
  Other {}.to(u.km)
}
fn from_selective(ms: Int) -> Int {
  Other {}.to(ms)
}
fn from_let() -> Int {
  let ms = 3
  Other {}.to(ms)
}
fn main() effects { Console } {
  println(from_param(Rec { km: 7 }))
  println(from_selective(4))
  println(from_let())
  println(Quantity[F64, u.km](2.5).to(u.km))
  println(Quantity[F64, ms](250.0).to(ms))
}
"#;
    fs::write(dir.join("main.shiki"), source).unwrap();
    assert_eq!(
        direct(dir, "interpreter", "none").stdout,
        b"70\n40\n30\n2.5\n250\n"
    );
}

#[test]
fn package_visibility_for_unit_aliases_across_packages() {
    let tmp = tempfile::tempdir().unwrap();
    let dep = tmp.path().join("dep");
    let app = tmp.path().join("app");
    if stage2(tmp.path()).is_none() {
        return;
    }
    fs::create_dir_all(dep.join("src")).unwrap();
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        dep.join("shiki.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        dep.join("src/units_mod.shiki"),
        "module units_mod\npub unit pub_km = 1000 * Meter\npub(pkg) unit pkg_km = 500 * Meter\n",
    )
    .unwrap();
    fs::write(
        dep.join("src/lib.shiki"),
        "module lib\nimport units_mod.{pkg_km}\npub import units_mod.{pub_km}\npub fn half_km(n: F64) -> Quantity[F64, Meter] { Quantity[F64, pkg_km](n) }\n",
    )
    .unwrap();
    fs::write(
        app.join("shiki.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\ndep = { path = \"../dep\" }\n",
    )
    .unwrap();

    // Same-package pub(pkg) unit works inside dep, and pub unit works across packages.
    fs::write(
        app.join("src/main.shiki"),
        "import dep as d\nfn main() effects { Console } {\n  println(d.half_km(3.0))\n  println(Quantity[F64, d.pub_km](2.0))\n}\n",
    )
    .unwrap();
    let ok = success(
        stage2(&app)
            .unwrap()
            .args(["run", "src/main.shiki", "--pipeline", "core"])
            .output()
            .unwrap(),
    );
    assert_eq!(ok.stdout, b"1500 Meter\n2000 Meter\n");

    // Cross-package selective import of pub(pkg) unit fails with SHK-N004.
    fs::write(
        app.join("src/main.shiki"),
        "import dep.units_mod.{pkg_km}\nfn main() { let _ = Quantity[F64, pkg_km](1.0) }\n",
    )
    .unwrap();
    let sel_err = stage2(&app)
        .unwrap()
        .args(["check", "src/main.shiki"])
        .output()
        .unwrap();
    let sel_stderr = String::from_utf8_lossy(&sel_err.stderr);
    assert!(
        !sel_err.status.success()
            && sel_stderr.contains("SHK-N004")
            && sel_stderr.contains("pub(pkg)"),
        "{sel_err:?}"
    );

    // Cross-package qualified use of pub(pkg) unit fails with SHK-T010.
    fs::write(
        app.join("src/main.shiki"),
        "import dep.units_mod as u\nfn main() { let _ = Quantity[F64, u.pkg_km](1.0) }\n",
    )
    .unwrap();
    let qual_err = stage2(&app)
        .unwrap()
        .args(["check", "src/main.shiki"])
        .output()
        .unwrap();
    let qual_stderr = String::from_utf8_lossy(&qual_err.stderr);
    assert!(
        !qual_err.status.success() && qual_stderr.contains("SHK-T010"),
        "{qual_err:?}"
    );
}

#[test]
fn js_core_reports_failing_assert_in_quantity_program() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    if stage2(dir).is_none() {
        return;
    }
    fs::write(
        dir.join("main.shiki"),
        "unit km = 1000 * Meter\nfn main() {\n  let d = Quantity[F64, km](1.0)\n  assert d.to(Meter) == 999.0\n}\n",
    )
    .unwrap();
    let trace = dir.join("trace.jsonl");
    let out = stage2(dir)
        .unwrap()
        .env("SHIKI_PIPELINE_TRACE", &trace)
        .args(["run", "main.shiki", "--target", "js", "--pipeline", "core"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("SHK-R003"), "{out:?}");
    let row: Value = serde_json::from_slice(&fs::read(trace).unwrap()).unwrap();
    assert_eq!(row["frontend"], "stage2", "{row}");
    assert_eq!(row["actualRoute"], "core", "{row}");
    assert_eq!(row["target"], "js", "{row}");
}

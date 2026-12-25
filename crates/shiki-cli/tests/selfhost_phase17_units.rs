//! Phase 17.3a, ADR 0403. Exercise the distributed CLI boundary, including
//! the import cache and direct execution on all four Core targets.
#![cfg(not(target_family = "wasm"))]

use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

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
        ("unit A = 2 * B; unit B = 2 * A", "cyclic unit"),
        ("unit A = A", "cyclic unit"),
        ("unit X = 0 * Second", "positive finite"),
        ("unit X = -1 * Meter", "positive finite"),
        ("unit X = NaN * Meter", "positive finite"),
        ("unit X = inf * Meter", "positive finite"),
        ("unit X = 1e999 * Meter", "positive finite"),
        ("unit X = 1e308 * Hour", "outside F64"),
        ("unit X = 1e-320 * Angstrom", "outside F64"),
        ("unit X = Meter; unit X = Second", "duplicate"),
        ("unit Meter = Second", "shadowed"),
        ("unit X = Second\nstruct X {}", "conflicting"),
        ("import measures.{km}\nunit km = Second", "shadowed"),
        ("import measures.{hidden}", "private"),
        ("unit C = Celsius", "offset"),
        ("unit F = 2 * Fahrenheit", "offset"),
        ("unit C = Kelvin + 273.15", "offset"),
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
        assert!(log.contains(&format!("{cache} module @ ")), "{log}");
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

//! Phase 17.3b, ADR 0406. Sparse user-defined base dimensions (B2) and
//! closed-scalar `Quantity[F32, U]` (B3) across all four Core targets.
#![cfg(not(target_family = "wasm"))]

use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

const FINANCE: &str = r#"module finance
pub dimension Currency
pub unit USD: Currency
pub unit Cent: Currency = 0.01 * USD
pub unit JPY: Currency = 0.0067 * USD
dimension InternalLedger
unit hidden_unit: InternalLedger
"#;

const MOD_A: &str = r#"module mod_a
pub dimension Token
pub unit Tok: Token
"#;

const MOD_B: &str = r#"module mod_b
pub dimension Token
pub unit Tok: Token
"#;

const ANGLE: &str = r#"module angle
pub dimension Angle
pub unit rad: Angle
pub unit deg: Angle = 0.017453292519943295 * rad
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
fn stage0_rejects_dimensions_typed_units_and_f32_quantities_with_b002() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("finance.shiki"), FINANCE).unwrap();
    for source in [
        "dimension Currency\nfn main() {}",
        "pub dimension Pixel\nfn main() {}",
        "pub(pkg) dimension Angle\nfn main() {}",
        "dimension Currency\nunit USD: Currency\nfn main() {}",
        "import finance as fin\nfn main() { let _ = Quantity[F64, fin.USD](1.0) }",
        "fn main() { let _ = Quantity[F32, Meter](1.0f32) }",
        "fn f(x: Quantity[F32, Second]) -> F32 { x.value() }\nfn main() {}",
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
                "{source}: {out:?}"
            );
        }
    }
    // Ordinary Edition 2026 code using `dimension` / `unit` as identifiers stays Stage 0.
    fs::write(
        dir.join("main.shiki"),
        "// dimension Pixel\nstruct S { dimension: Int, unit: Int }\nfn main() {\n  let dimension = 3\n  let unit = 4\n  let s = S { dimension, unit }\n  assert s.dimension + s.unit == 7\n}\n",
    )
    .unwrap();
    success(
        cli(dir)
            .env("SHIKI_FRONTEND", "stage0")
            .args(["run", "main.shiki"])
            .output()
            .unwrap(),
    );
}

#[test]
fn sparse_user_dimensions_and_si_composition_match_all_four_targets() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    if stage2(dir).is_none() {
        return;
    }
    fs::write(dir.join("finance.shiki"), FINANCE).unwrap();
    fs::write(dir.join("angle.shiki"), ANGLE).unwrap();
    let main_src = r#"import finance as fin
import finance.{Currency, USD, Cent}
import angle.{Angle, rad, deg}

dimension Pixel
unit px: Pixel
unit rem: Pixel = 16 * px
unit rate = USD / Hour
unit px_speed = px / Second

fn add_money(a: Quantity[F64, fin.Currency], b: Quantity[F64, Currency]) -> Quantity[F64, USD] {
  a + b
}

fn show(x: dyn Display) effects { Console } { println(x) }

fn main() effects { Console } {
  let a = Quantity[F64, fin.USD](12.0)
  let b = Quantity[F64, Cent](350.0)
  let total = add_money(a, b)
  println(total)
  println(total.to(fin.USD))
  println(total.format_unit(fin.Cent, 4))
  let hourly = Quantity[F64, rate](3600.0)
  println(hourly.to(USD / Second))
  println((hourly * Quantity[F64, Hour](2.0)).to(USD))
  let width = Quantity[F64, rem](2.0)
  println(width)
  println(width.to(px))
  let area = width * width
  println(area)
  println(area.sqrt())
  println(width / Quantity[F64, px](4.0))
  let vel = Quantity[F64, px_speed](60.0)
  println(vel)
  let turn = Quantity[F64, deg](180.0)
  println(turn.to(deg))
  println(turn.format_unit(deg, 3))
  show(total)
  show(width)
}
"#;
    fs::write(dir.join("main.shiki"), main_src).unwrap();
    let expected = b"15.5 finance.Currency\n15.5\n1550 Cent\n1\n7200\n32 Pixel\n32\n1024 Pixel^2\n32 Pixel\n8\n60 s^-1 Pixel^1\n180\n180 deg\n15.5 finance.Currency\n32 Pixel\n";
    for target in ["interpreter", "native", "wasm-gc", "js"] {
        assert_eq!(direct(dir, target, "none").stdout, expected, "{target}");
    }
    assert_eq!(direct(dir, "native", "escape-analysis").stdout, expected);
}

#[test]
fn quantity_f32_operations_rounding_and_escapes_match_all_four_targets() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    if stage2(dir).is_none() {
        return;
    }
    fs::write(dir.join("finance.shiki"), FINANCE).unwrap();
    let main_src = r#"import finance.{USD, Cent}
unit km = 1000 * Meter

struct Reading {
  dist: Quantity[F32, Meter],
  cost: Option[Quantity[F32, USD]],
}

fn show(x: dyn Display) effects { Console } { println(x) }

fn main() effects { Console } {
  let a = Quantity[F32, Meter](0.1f32)
  let b = Quantity[F32, Meter](0.2f32)
  let sum = a + b
  println(a)
  println(sum)
  println(sum - a)
  println(-a)
  println(a == Quantity[F32, Meter](0.1f32))
  println(a < b)
  println(a.min(b))
  println(a.max(b))
  println((-a).abs())
  let d = Quantity[F32, km](1.25f32)
  let t = Quantity[F32, Second](25.0f32)
  let v = d / t
  println(d)
  println(v)
  println((v * 2.0f32).value())
  println((2.0f32 * v).value())
  println(1.0f32 / t)
  println(d.to(km))
  println(d.format_unit(km, 3))
  println(a.to(Milli[Meter]))
  println(a.in_milli())
  let area = Quantity[F32, Meter](3.0f32).powi(2)
  println(area)
  println(area.sqrt())
  println(d / d)
  let c = Quantity[F32, Celsius](25.0f32)
  println(c)
  println(c.to(Fahrenheit))
  let mut acc = Quantity[F32, Meter](1.0f32)
  acc += Quantity[F32, Meter](2.5f32)
  acc -= Quantity[F32, Meter](0.5f32)
  println(acc)
  println(Quantity[F32, Meter](-0.0f32))
  println(Quantity[F32, Meter](1e-7f32))
  println(Quantity[F32, Meter](1e9f32))
  let price = Quantity[F32, Cent](125.0f32)
  let yes: Option[Quantity[F32, USD]] = Some(price)
  let no: Option[Quantity[F32, USD]] = None
  println(yes)
  println(no)
  println(Reading { dist: d, cost: yes })
  let cap = fn() { price }
  println(cap())
  show(d)
  show(price)
}
"#;
    fs::write(dir.join("main.shiki"), main_src).unwrap();
    let expected = b"0.1 Meter\n0.3 Meter\n0.20000002 Meter\n-0.1 Meter\ntrue\ntrue\n0.1 Meter\n0.2 Meter\n0.1 Meter\n1250 Meter\n50 MeterPerSecond\n100\n100\n0.04 Hertz\n1.25\n1.25 km\n100\n100\n9 SquareMeter\n3 Meter\n1\n298.15 Kelvin\n76.99999\n3 Meter\n-0 Meter\n1e-7 Meter\n1e9 Meter\nSome(1.25 finance.Currency)\nNone\nReading { cost: Some(1.25 finance.Currency), dist: 1250 Meter }\n1.25 finance.Currency\n1250 Meter\n1.25 finance.Currency\n";
    for target in ["interpreter", "native", "wasm-gc", "js"] {
        assert_eq!(direct(dir, target, "none").stdout, expected, "{target}");
    }
    assert_eq!(direct(dir, "native", "escape-analysis").stdout, expected);
}

#[test]
fn quantity_f32_json_and_csv_roundtrip_matches_core_targets() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    if stage2(dir).is_none() {
        return;
    }
    let main_src = r#"struct Sample {
  distance: Quantity[F32, Meter],
  @serde(unit = "km")
  range: Quantity[F32, Meter],
  optional: Option[Quantity[F32, Second]],
}

fn main() -> Result[Unit, String] effects { Console } {
  let row = Sample {
    distance: Quantity[F32, Meter](0.1f32),
    range: Quantity[F32, Kilo[Meter]](1.5f32),
    optional: Some(Quantity[F32, Second](2.5f32)),
  }
  let encoded = Json.encode(row)?
  println(encoded)
  let decoded: Sample = Json.decode(encoded)?
  println(decoded.distance)
  println(decoded.range)
  println(decoded.optional)
  let table = [
    row,
    Sample {
      distance: Quantity[F32, Meter](2.0f32),
      range: Quantity[F32, Kilo[Meter]](0.25f32),
      optional: None,
    },
  ]
  let csv = Csv.encode(table)?
  print(csv)
  let parsed: Array[Sample] = Csv.decode(csv)?
  println(parsed[0].distance)
  println(parsed[0].range)
  println(parsed[1].optional)
  Ok(())
}
"#;
    fs::write(dir.join("main.shiki"), main_src).unwrap();
    let expected = direct(dir, "native", "none").stdout;
    assert_eq!(direct(dir, "native", "escape-analysis").stdout, expected);
    assert_eq!(direct(dir, "wasm-gc", "none").stdout, expected);
    let text = String::from_utf8(expected).unwrap();
    assert!(text.contains("\"value\":0.1"), "{text}");
    assert!(text.contains("\"range\":1.5"), "{text}");
    assert!(
        text.contains("0.1 Meter\n1500 Meter\nSome(2.5 Second)"),
        "{text}"
    );
}

#[test]
fn nominal_dimension_safety_and_invalid_b2_b3_rejections() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    if stage2(dir).is_none() {
        return;
    }
    fs::write(dir.join("mod_a.shiki"), MOD_A).unwrap();
    fs::write(dir.join("mod_b.shiki"), MOD_B).unwrap();
    fs::write(dir.join("finance.shiki"), FINANCE).unwrap();

    for (source, expected_err) in [
        // Cross-module same-name dimensions NEVER unify
        (
            "import mod_a as a\nimport mod_b as b\nfn main() { let _ = Quantity[F64, a.Tok](1.0) + Quantity[F64, b.Tok](1.0) }",
            "SHK-T010",
        ),
        (
            "import mod_a as a\nimport mod_b as b\nfn main() { let _ = Quantity[F64, a.Tok](1.0).to(b.Tok) }",
            "SHK-T010",
        ),
        (
            "import mod_a as a\nimport mod_b as b\nfn main() { let _x: Quantity[F64, b.Token] = Quantity[F64, a.Token](1.0) }",
            "SHK-T001",
        ),
        // Local same-name dimension vs imported same-name dimension NEVER unify
        (
            "import mod_a as a\ndimension Token\nfn main() { let _ = Quantity[F64, Token](1.0) + Quantity[F64, a.Token](1.0) }",
            "SHK-T010",
        ),
        // Duplicate / shadowed / reserved dimension names
        ("dimension Meter\nfn main() {}", "shadowed"),
        ("dimension kg\nfn main() {}", "shadowed"),
        (
            "dimension Pixel\ndimension Pixel\nfn main() {}",
            "duplicate",
        ),
        (
            "dimension Pixel\nunit Pixel = Meter\nfn main() {}",
            "shadowed",
        ),
        (
            "dimension Pixel\nstruct Pixel {}\nfn main() {}",
            "conflicting",
        ),
        // Dimension annotation mismatch on typed unit
        (
            "dimension Pixel\ndimension Angle\nunit bad: Pixel = Angle\nfn main() {}",
            "SHK-T010",
        ),
        // Scaled unit without '=' on `unit Name: Dim`
        (
            "unit km = 1000 * Meter\nunit bad: km\nfn main() {}",
            "SHK-T010",
        ),
        // Private dimension / unit rejection
        (
            "import finance.{InternalLedger}\nfn main() { let _ = Quantity[F64, InternalLedger](1.0) }",
            "private",
        ),
        (
            "import finance.{hidden_unit}\nfn main() { let _ = Quantity[F64, hidden_unit](1.0) }",
            "private",
        ),
        // Exponent overflow on user-defined dimension
        (
            "dimension Pixel\nunit huge = Pixel ^ 32768\nfn main() {}",
            "16-bit exponent",
        ),
        (
            "dimension Pixel\nunit over = Pixel ^ 20000 * Pixel ^ 20000\nfn main() {}",
            "dimension exponent overflow",
        ),
        (
            "dimension Pixel\nunit min_exp = Pixel ^ -32768\nunit neg_over = One / min_exp\nfn main() {}",
            "dimension exponent overflow",
        ),
        // Cyclic typed unit
        (
            "dimension Pixel\nunit a: Pixel = b\nunit b: Pixel = a\nfn main() {}",
            "cyclic unit",
        ),
        // Closed scalar set {F32, F64}: reject Int, String, F16, generic T
        (
            "fn main() { let _ = Quantity[Int, Meter](1) }",
            "quantities require F32 or F64",
        ),
        (
            "fn f(x: Quantity[String, Meter]) {}\nfn main() {}",
            "quantities require F32 or F64",
        ),
        (
            "fn f(x: Quantity[F16, Meter]) {}\nfn main() {}",
            "quantities require F32 or F64",
        ),
        (
            "fn f[T](x: Quantity[T, Meter]) {}\nfn main() {}",
            "quantities require F32 or F64",
        ),
        // No mixing Quantity[F32, U] and Quantity[F64, U] or F64
        (
            "fn main() { let _ = Quantity[F32, Meter](1.0f32) + Quantity[F64, Meter](1.0) }",
            "SHK-T010",
        ),
        (
            "fn main() { let _ = Quantity[F32, Meter](1.0f32) * Quantity[F64, Second](1.0) }",
            "SHK-T010",
        ),
        (
            "fn main() { let _ = Quantity[F32, Meter](1.0f32) * 2.0 }",
            "SHK-T010",
        ),
        (
            "fn main() { let _ = Quantity[F32, Meter](1.0f32) == Quantity[F64, Meter](1.0) }",
            "SHK-T010",
        ),
        (
            "fn main() { let _x: Quantity[F64, Meter] = Quantity[F32, Meter](1.0f32) }",
            "SHK-T001",
        ),
        (
            "fn main() { let _ = Quantity[F32, Meter](1.0) }",
            "SHK-T001",
        ),
    ] {
        fs::write(dir.join("main.shiki"), format!("{source}\n")).unwrap();
        let out = stage2(dir)
            .unwrap()
            .args(["check", "main.shiki"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stderr.contains(expected_err),
            "expected '{expected_err}' for:\n{source}\ngot: {out:?}"
        );
    }
}

#[test]
fn package_visibility_for_dimensions_across_packages() {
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
        dep.join("src/dims.shiki"),
        "module dims\npub dimension PublicDim\npub unit pub_u: PublicDim\npub(pkg) dimension PkgDim\npub(pkg) unit pkg_u: PkgDim\n",
    )
    .unwrap();
    fs::write(
        dep.join("src/lib.shiki"),
        "module lib\nimport dims.{PkgDim, pkg_u}\npub import dims.{PublicDim, pub_u}\npub fn pkg_val(n: F64) -> F64 { Quantity[F64, pkg_u](n).to(PkgDim) }\n",
    )
    .unwrap();
    fs::write(
        app.join("shiki.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\ndep = { path = \"../dep\" }\n",
    )
    .unwrap();

    fs::write(
        app.join("src/main.shiki"),
        "import dep as d\nfn main() effects { Console } {\n  println(d.pkg_val(4.0))\n  println(Quantity[F64, d.pub_u](2.5))\n}\n",
    )
    .unwrap();
    let ok = success(
        stage2(&app)
            .unwrap()
            .args(["run", "src/main.shiki", "--pipeline", "core"])
            .output()
            .unwrap(),
    );
    assert_eq!(ok.stdout, b"4\n2.5 dep.dims.PublicDim\n");

    // Cross-package selective import of pub(pkg) dimension fails with SHK-N004.
    fs::write(
        app.join("src/main.shiki"),
        "import dep.dims.{PkgDim}\nfn main() { let _ = Quantity[F64, PkgDim](1.0) }\n",
    )
    .unwrap();
    let err = stage2(&app)
        .unwrap()
        .args(["check", "src/main.shiki"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&err.stderr);
    assert!(
        !err.status.success() && stderr.contains("SHK-N004") && stderr.contains("pub(pkg)"),
        "{err:?}"
    );
}

#[test]
fn incremental_cache_invalidates_on_dimension_and_unit_scale_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    if stage2(dir).is_none() {
        return;
    }
    fs::write(
        dir.join("main.shiki"),
        "import facade as f\nfn main() effects { Console } { println(Quantity[F64, f.Chip](4.0).to(f.USD)) }\n",
    )
    .unwrap();
    fs::write(
        dir.join("facade.shiki"),
        "module facade\npub import money.{USD}\nimport money.{Coin}\npub unit Chip = 2 * Coin\n",
    )
    .unwrap();
    for (factor, cache, expected) in [
        ("0.25", "miss", b"2\n".as_slice()),
        ("0.25", "hit", b"2\n".as_slice()),
        ("0.5", "miss", b"4\n".as_slice()),
    ] {
        fs::write(
            dir.join("money.shiki"),
            format!(
                "module money\npub dimension Currency\npub unit USD: Currency\npub unit Coin: Currency = {factor} * USD\n"
            ),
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
        assert_eq!(direct(dir, "interpreter", "none").stdout, expected);
    }
}

#[test]
fn fmt_module_info_and_analysis_accept_user_dimensions_and_f32_quantities() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    if stage2(dir).is_none() {
        return;
    }
    let finance = "module finance\npub dimension Currency\npub unit USD: Currency\npub unit Cent: Currency = 0.01 * USD\n";
    let main_src = "import finance as fin\nimport finance.{USD}\ndimension Pixel\nunit px: Pixel\n\nfn main() effects { Console } {\n  let m: Quantity[F32, fin.USD] = Quantity[F32, USD](2.5f32)\n  let p = Quantity[F64, px](10.0)\n  println(m.format_unit(fin.Cent, 3))\n  println(p)\n}\n";
    fs::write(dir.join("finance.shiki"), finance).unwrap();
    fs::write(dir.join("main.shiki"), main_src).unwrap();

    success(
        stage2(dir)
            .unwrap()
            .args(["fmt", "--check", "finance.shiki", "main.shiki"])
            .output()
            .unwrap(),
    );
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
    let info = success(mi_child.wait_with_output().unwrap());
    let info_json: Value = serde_json::from_slice(&info.stdout).unwrap();
    assert_eq!(info_json["ok"], true, "{info_json}");

    let an_payload = json!({
        "schemaVersion": 1,
        "documentVersion": 1,
        "graphGeneration": 1,
        "modules": [
            { "key": "@", "path": "main.shiki", "source": main_src },
            { "key": "finance", "path": "finance.shiki", "source": finance },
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
    let analysis = success(an_child.wait_with_output().unwrap());
    let analysis_json: Value = serde_json::from_slice(&analysis.stdout).unwrap();
    assert!(
        analysis_json["diagnostics"].as_array().unwrap().is_empty(),
        "{analysis_json}"
    );
}

#[test]
fn edition2026_f64_quantity_zero_regression_parity() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    if stage2(dir).is_none() {
        return;
    }
    let body = r#"struct Measure {
  len: Quantity[F64, Meter],
  temp: Quantity[F64, Kelvin],
}
fn main() effects { Console } {
  let d = Quantity[F64, Kilo[UserMeter]](1.25)
  let t = Quantity[F64, Second](25.0)
  let c = Quantity[F64, Celsius](25.0)
  let row = Measure { len: d, temp: c }
  println(d)
  println(d / t)
  println(d.format_unit(Kilo[Meter], 3))
  println(c)
  println(c.to(Fahrenheit))
  println(Some(d))
  println(row)
}
"#;
    fs::write(
        dir.join("edition.shiki"),
        body.replace("UserMeter", "Meter"),
    )
    .unwrap();
    let stage0 = success(
        cli(dir)
            .env("SHIKI_FRONTEND", "stage0")
            .args(["run", "edition.shiki"])
            .output()
            .unwrap(),
    )
    .stdout;
    fs::write(
        dir.join("main.shiki"),
        format!("unit UserMeter = Meter\n{body}"),
    )
    .unwrap();
    for target in ["interpreter", "native", "wasm-gc", "js"] {
        assert_eq!(direct(dir, target, "none").stdout, stage0, "{target}");
    }

    let codec_body = r#"struct Measure {
  len: Quantity[F64, Meter],
  temp: Quantity[F64, Kelvin],
}
fn main() -> Result[Unit, String] effects { Console } {
  let row = Measure { len: Quantity[F64, Kilo[UserMeter]](1.25), temp: Quantity[F64, Celsius](25.0) }
  println(Json.encode(row)?)
  println(Csv.encode([row])?)
  Ok(())
}
"#;
    fs::write(
        dir.join("edition_codec.shiki"),
        codec_body.replace("UserMeter", "Meter"),
    )
    .unwrap();
    let stage0_codec = success(
        cli(dir)
            .env("SHIKI_FRONTEND", "stage0")
            .args(["run", "edition_codec.shiki"])
            .output()
            .unwrap(),
    )
    .stdout;
    fs::write(
        dir.join("main.shiki"),
        format!("unit UserMeter = Meter\n{codec_body}"),
    )
    .unwrap();
    for target in ["native", "wasm-gc"] {
        assert_eq!(direct(dir, target, "none").stdout, stage0_codec, "{target}");
    }
}

#[test]
fn complex_and_quantity_f32_mixing_rejected_without_ice() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    if stage2(dir).is_none() {
        return;
    }
    let cases = [
        (
            "z_mul_q32",
            "fn main() {\n  let z = Complex(Quantity[F64, Meter](1.0), Quantity[F64, Meter](2.0))\n  let q = Quantity[F32, Second](3.0f32)\n  let _ = z * q\n}\n",
        ),
        (
            "q32_mul_z",
            "fn main() {\n  let z = Complex(Quantity[F64, Meter](1.0), Quantity[F64, Meter](2.0))\n  let q = Quantity[F32, Second](3.0f32)\n  let _ = q * z\n}\n",
        ),
        (
            "z_div_q32",
            "fn main() {\n  let z = Complex(Quantity[F64, Meter](1.0), Quantity[F64, Meter](2.0))\n  let q = Quantity[F32, Second](3.0f32)\n  let _ = z / q\n}\n",
        ),
        (
            "q32_div_z",
            "fn main() {\n  let z = Complex(Quantity[F64, Meter](1.0), Quantity[F64, Meter](2.0))\n  let q = Quantity[F32, Second](3.0f32)\n  let _ = q / z\n}\n",
        ),
        (
            "complex_f64_mul_q32",
            "fn main() {\n  let z = Complex(1.0, 2.0)\n  let q = Quantity[F32, Meter](3.0f32)\n  let _ = z * q\n}\n",
        ),
        (
            "array_lift_complex_mul_q32",
            "fn main() {\n  let zs = [Complex(Quantity[F64, Meter](1.0), Quantity[F64, Meter](2.0))]\n  let q = Quantity[F32, Second](3.0f32)\n  let _ = zs * q\n}\n",
        ),
        (
            "vector_lift_complex_mul_q32",
            "fn main() {\n  let v: Vector[Complex[Quantity[F64, Meter]], 2] = [Complex(Quantity[F64, Meter](1.0), Quantity[F64, Meter](0.0)), Complex(Quantity[F64, Meter](0.0), Quantity[F64, Meter](1.0))]\n  let q = Quantity[F32, Second](2.0f32)\n  let _ = v * q\n}\n",
        ),
    ];
    for (name, src) in cases {
        let sub = dir.join(name);
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("main.shiki"), src).unwrap();
        let out = stage2(&sub)
            .unwrap()
            .args(["check", "main.shiki"])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{name} should fail");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("SHK-T010"), "{name}: {err}");
        assert!(err.contains("cannot mix"), "{name}: {err}");
    }
}

#[test]
fn complex_user_dimension_display_parity_across_four_targets() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    if stage2(dir).is_none() {
        return;
    }
    fs::write(
        dir.join("finance.shiki"),
        "module finance\npub dimension Currency\npub unit USD: Currency\n",
    )
    .unwrap();
    fs::write(
        dir.join("main.shiki"),
        r#"import finance as fin
dimension Pixel
unit px: Pixel

fn main() effects { Console } {
  let zp = Complex(Quantity[F64, px](1.0), Quantity[F64, px](2.0))
  let zc = Complex(Quantity[F64, fin.USD](3.0), Quantity[F64, fin.USD](-4.0))
  println(zp)
  println(zc)
}
"#,
    )
    .unwrap();
    let expected = b"Complex(1, 2) Pixel\nComplex(3, -4) finance.Currency\n";
    for target in ["interpreter", "native", "wasm-gc", "js"] {
        assert_eq!(direct(dir, target, "none").stdout, expected, "{target}");
    }
}

#[test]
fn user_dimension_codecs_roundtrip_and_visibility_across_codec_targets() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    if stage2(dir).is_none() {
        return;
    }
    fs::write(
        dir.join("finance.shiki"),
        "module finance\npub dimension Currency\npub unit USD: Currency\n",
    )
    .unwrap();
    fs::write(
        dir.join("secret.shiki"),
        "module secret\ndimension Ledger\npub unit Entry: Ledger\n",
    )
    .unwrap();
    fs::write(
        dir.join("main.shiki"),
        r#"import finance.{USD}
import secret as sec
dimension Pixel
unit px: Pixel

struct Receipt {
  width: Quantity[F32, px],
  total: Quantity[F64, USD],
  rate: Quantity[F64, USD / Second],
  entry: Quantity[F64, sec.Entry],
}

fn main() -> Result[Unit, String] effects { Console } {
  let r = Receipt {
    width: Quantity[F32, px](16.5f32),
    total: Quantity[F64, USD](42.25),
    rate: Quantity[F64, USD / Second](2.5),
    entry: Quantity[F64, sec.Entry](7.0),
  }
  let js = Json.encode(r)?
  println(js)
  let r2 = Json.decode[Receipt](js)?
  println(r2.width)
  println(r2.total)
  println(r2.rate)
  println(r2.entry)
  let bad = Json.decode[Receipt](js.replace("finance.Currency", "Pixel"))
  println(bad.is_err())
  let csv = Csv.encode([r])?
  println(csv.trim())
  let rows = Csv.decode[Receipt](csv)?
  println(rows[0].width)
  println(rows[0].total)
  println(rows[0].entry)
  Ok(())
}
"#,
    )
    .unwrap();
    let first = direct(dir, "native", "none").stdout;
    let text = String::from_utf8(first.clone()).unwrap();
    assert!(text.contains("\"unit\":\"Pixel\""), "{text}");
    assert!(text.contains("\"unit\":\"finance.Currency\""), "{text}");
    assert!(
        text.contains("\"unit\":\"s^-1 finance.Currency^1\""),
        "{text}"
    );
    assert!(text.contains("\"unit\":\"secret.Ledger\""), "{text}");
    assert!(text.contains("16.5 Pixel\n"), "{text}");
    assert!(text.contains("42.25 finance.Currency\n"), "{text}");
    assert!(text.contains("7 secret.Ledger\n"), "{text}");
    assert!(text.contains("true\n"), "{text}");
    assert_eq!(direct(dir, "wasm-gc", "none").stdout, first);
}

#[test]
fn scaled_dim_expr_before_equals_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    if stage2(dir).is_none() {
        return;
    }
    fs::write(
        dir.join("main.shiki"),
        "unit km = 1000 * Meter\nunit bad: km = 3 * Meter\nfn main() {}\n",
    )
    .unwrap();
    let out = stage2(dir)
        .unwrap()
        .args(["check", "main.shiki"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("SHK-T010"), "{err}");
    assert!(
        err.contains("expected a dimension without scale factor"),
        "{err}"
    );
}

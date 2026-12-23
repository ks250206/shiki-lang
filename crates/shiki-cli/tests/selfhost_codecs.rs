//! Stage 2 static compile-time typed codecs (Phase 13.1, Issue #584).
//! Verifies Json, Toml, Yaml, and Csv codegen under `--target native --pipeline core`
//! (`frontend=stage2`, `actualRoute=core`) with byte-for-byte parity against the
//! reference interpreter and no runtime reflection or interpreter fallback.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;

use object::{Object, ObjectSymbol};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const RUST: &str = env!("CARGO_BIN_EXE_shiki");

fn success(output: Output) -> Output {
    assert!(
        output.status.success(),
        "command failed ({:?}):\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn has_providers_archive() -> bool {
    let archive = if cfg!(target_env = "msvc") {
        "shiki_providers.lib"
    } else {
        "libshiki_providers.a"
    };
    repo_root().join("target/release").join(archive).is_file()
}

fn resolve_stage2(dir: &Path) -> Option<PathBuf> {
    if cfg!(shiki_embedded_stage2) {
        return None;
    }
    if let Some(stage) = std::env::var_os("SHIKI_TEST_STAGE2") {
        return Some(PathBuf::from(stage));
    }
    let seed = dir.join(format!("stage1{}", std::env::consts::EXE_SUFFIX));
    stage1::build(&seed);
    Some(seed)
}

fn build_core(dir: &Path, stage: Option<&Path>, src: &Path, exe: &Path, trace: &Path) -> Output {
    let _ = fs::remove_file(trace);
    let _ = fs::remove_file(exe);
    let mut cmd = Command::new(RUST);
    cmd.current_dir(dir)
        .env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
        .env_remove("SHIKI_STAGE2_BIN")
        .env("SHIKI_CACHE_DIR", dir.join("cache"))
        .env("SHIKI_PIPELINE", "core")
        .env("SHIKI_PIPELINE_TRACE", trace)
        .args(["build"])
        .arg(src)
        // Explanations need source paths for every injected provider too.
        .args(["--target=native", "--pipeline=core", "--explain", "-o"])
        .arg(exe);
    if let Some(s) = stage {
        cmd.env("SHIKI_STAGE2_BIN", s);
    }
    let out = success(cmd.output().unwrap());
    let rows: Vec<Value> = fs::read_to_string(trace)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 1, "expected 1 trace event, got {rows:?}");
    assert_eq!(rows[0]["frontend"], "stage2", "{}", rows[0]);
    assert_eq!(rows[0]["actualRoute"], "core", "{}", rows[0]);
    out
}

fn verify_file_parity(dir: &Path, stage: Option<&Path>, name: &str, src: &Path) -> PathBuf {
    let exe = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let trace = dir.join(format!("{name}.trace.jsonl"));
    build_core(dir, stage, src, &exe, &trace);

    let expected = success(
        Command::new(RUST)
            .current_dir(dir)
            .args(["run"])
            .arg(src)
            .args(["--frontend", "stage0", "--target", "interpreter"])
            .output()
            .unwrap(),
    );
    let actual = success(Command::new(&exe).current_dir(dir).output().unwrap());
    assert_eq!(
        actual.status.code(),
        expected.status.code(),
        "{name}: exit code mismatch"
    );
    assert_eq!(
        String::from_utf8_lossy(&actual.stdout),
        String::from_utf8_lossy(&expected.stdout),
        "{name}: stdout parity mismatch"
    );
    assert_eq!(
        String::from_utf8_lossy(&actual.stderr),
        String::from_utf8_lossy(&expected.stderr),
        "{name}: stderr parity mismatch"
    );
    exe
}

fn verify_source_parity(dir: &Path, stage: Option<&Path>, name: &str, source: &str) -> PathBuf {
    let src = dir.join(format!("{name}.shiki"));
    fs::write(&src, source).unwrap();
    verify_file_parity(dir, stage, name, &src)
}

#[test]
fn stage2_static_typed_codecs_parity_and_stdlib() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage_buf = resolve_stage2(dir);
    let stage = stage_buf.as_deref();
    let providers = has_providers_archive();
    let root = repo_root();

    // 1. Conformance codec suites (pure JSON/CSV always; TOML/YAML/Regex when providers built).
    let pure_suites = [
        "codecs",
        "json-codec",
        "csv-serde",
        "csv-text-stream",
        "csv",
        "serde-parse-json",
    ];
    for suite in pure_suites {
        let path = root.join(format!("tests/conformance/{suite}.shiki"));
        verify_file_parity(dir, stage, suite, &path);
    }
    if providers {
        for suite in [
            "std-toml-codecs",
            "std-yaml-codecs",
            "std-yaml-text",
            "std-regex-json",
            "generic-codecs-only",
        ] {
            let path = root.join(format!("tests/conformance/{suite}.shiki"));
            verify_file_parity(dir, stage, suite, &path);
        }
    }

    // 2. Comprehensive edge-case parity (Option[Option[T]], strict vs lenient,
    //    duplicate keys, tagged/adjacent/untagged enums, recursive types & 128-level
    //    depth limit, generic T: Codec + function values, custom serde, flatten,
    //    Quantity, CSV edge cases, large numbers, 4/16 MiB size-limit boundaries).
    let edge_json_csv = include_str!("codecs/edge_json_csv.shiki");
    let json_exe = verify_source_parity(dir, stage, "edge_json_csv", edge_json_csv);

    // 3. Dead-stripping & no-interpreter-fallback check on JSON/CSV-only binary
    let bytes = fs::read(&json_exe).unwrap();
    let obj = object::File::parse(bytes.as_slice()).unwrap();
    for sym in obj.symbols().chain(obj.dynamic_symbols()) {
        let name = sym.name().unwrap_or("").to_lowercase();
        for forbidden in [
            "cranelift",
            "regalloc2",
            "shiki_emit",
            "shiki_compiler",
            "shiki_jit",
            "shiki_provider_v1_formats",
        ] {
            assert!(
                !name.contains(forbidden),
                "unexpected symbol `{name}` in pure JSON/CSV Stage 2 binary"
            );
        }
    }

    // 4. TOML & YAML edge cases + 4 MiB boundaries (when providers archive exists)
    if providers {
        let edge_toml_yaml = include_str!("codecs/edge_toml_yaml.shiki");
        let toml_exe = verify_source_parity(dir, stage, "edge_toml_yaml", edge_toml_yaml);
        let bytes = fs::read(&toml_exe).unwrap();
        let obj = object::File::parse(bytes.as_slice()).unwrap();
        for sym in obj.symbols().chain(obj.dynamic_symbols()) {
            let name = sym.name().unwrap_or("").to_lowercase();
            for forbidden in [
                "cranelift",
                "regalloc2",
                "shiki_emit",
                "shiki_compiler",
                "shiki_jit",
            ] {
                assert!(
                    !name.contains(forbidden),
                    "unexpected compiler symbol `{name}` in TOML/YAML Stage 2 binary"
                );
            }
        }
    }

    // 5. Representative tests across target std modules under Stage 2 Core
    let stdlib_probe = r##"import std.serde as serde
import std.csv as csv
import std.data as data
import std.ui as ui
import std.plot as plot
import std.nn as nn
import std.ml as ml
import std.vector as vector

fn main() -> Result[Unit, String] effects { Console } {
  // std.serde
  let v = serde.parse_json("{\"k\":[1,2.5,true,null,\"hi\"]}")?
  println(v.to_json())

  // std.csv + std.data
  let csv_in = "name,score\na,10\nb,20\n"
  let df = data.read_csv(csv_in)?
  let df_json = data.to_json(df)?
  let df2 = data.from_json(df_json)?
  println(data.ints(df2, "score")?.values)
  let rd = csv.open_text(csv_in, csv.options())?
  let (row1, _) = csv.next_text(rd)?.unwrap()
  println(row1)

  // std.ui
  println(ui.table(["c1", "c2"], [["x", "1"]])?)
  println(ui.markdown("# title")?)

  // std.plot
  let ax = plot.Axis { label: "x", low: 0.0, high: 1.0, intervals: 2 }
  let ay = plot.Axis { label: "y", low: 0.0, high: 2.0, intervals: 2 }
  let panel = plot.panel(ax, ay, [plot.line("s", ("", [0.0, 1.0]), ("", [1.0, 2.0]))])?
  println(plot.show("demo", [panel])?.starts_with("{\"panels\":"))

  // std.nn
  let nn_json = nn.encode([0.5, -0.25], [1, 1])?
  println(nn.decode(nn_json, [1, 1])?)

  // std.ml
  let mdl = ml.linear([1.0, 2.0, 3.0], [2.0, 4.0, 6.0])?
  let mdl_json = ml.encode_model(mdl)?
  let mdl2 = ml.decode_model(mdl_json)?
  println(ml.predict(mdl2, 4.0))

  // std.vector
  let idx = vector.index(2, vector.Metric.Cosine)?.add("a", [1.0, 0.0])?.add("b", [0.0, 1.0])?
  let idx_json = idx.to_json()?
  let idx2 = vector.from_json(idx_json)?
  println(idx2.dim)
  Ok(())
}
"##;
    // 6. Adversarial review regression tests (B2, B3, B4, B5)
    // B2: @serde(default) / @serde(skip) honors field defaults, user impl Default,
    //     @derive(Default) enums, and rejects types without Default.
    let b2_defaults_json = include_str!("codecs/defaults_json.shiki");
    verify_source_parity(dir, stage, "b2_default_impls_json", b2_defaults_json);
    // R5-B1: user-declared `struct T` with inherent `fn default() -> Self` must
    // not collide with the generated `<prefix>_default` helper's type parameter.
    let r5_struct_t_default = include_str!("codecs/struct_named_t.shiki");
    verify_source_parity(dir, stage, "r5_b1_struct_t_default", r5_struct_t_default);
    if providers {
        let b2_defaults_ty = include_str!("codecs/defaults_toml_yaml.shiki");
        verify_source_parity(dir, stage, "b2_default_impls_ty", b2_defaults_ty);
    }

    // B2 negative: type without Default must be rejected at compile time.
    {
        let bad_src = dir.join("b2_no_default.shiki");
        let bad_exe = dir.join("b2_no_default.exe");
        fs::write(
            &bad_src,
            "struct NoDef { x: Int }\nstruct Bad { @serde(default) d: NoDef, name: String }\nfn main() effects { Console } { let r: Result[Bad, String] = Json.decode(\"{\\\"name\\\":\\\"a\\\"}\"); println(r) }\n",
        )
        .unwrap();
        let compiler = stage.unwrap_or_else(|| Path::new(RUST));
        let build = Command::new(compiler)
            .args([
                "build",
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                bad_exe.to_str().unwrap(),
                bad_src.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            !build.status.success(),
            "expected Stage 2 compile rejection for @serde(default) on NoDef"
        );
        let stderr = String::from_utf8_lossy(&build.stderr);
        assert!(
            stderr.contains("does not implement Default"),
            "unexpected diagnostic for B2 NoDef: {stderr}"
        );

        let inh_src = dir.join("b2_inherent_default.shiki");
        let inh_exe = dir.join("b2_inherent_default.exe");
        fs::write(
            &inh_src,
            "struct InherentDef { x: Int }\nimpl InherentDef { fn default(self: Self) -> Int { self.x } }\nstruct BadInherent { @serde(default) d: InherentDef, name: String }\nfn main() effects { Console } { let r: Result[BadInherent, String] = Json.decode(\"{\\\"name\\\":\\\"a\\\"}\"); println(r) }\n",
        )
        .unwrap();
        let inh_build = Command::new(compiler)
            .args([
                "build",
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                inh_exe.to_str().unwrap(),
                inh_src.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            !inh_build.status.success(),
            "expected Stage 2 compile rejection for @serde(default) on InherentDef"
        );
        let inh_stderr = String::from_utf8_lossy(&inh_build.stderr);
        assert!(
            inh_stderr.contains("does not implement Default"),
            "unexpected diagnostic for B2 InherentDef: {inh_stderr}"
        );

        let inh0_src = dir.join("b2_inherent_zero_default.shiki");
        let inh0_exe = dir.join("b2_inherent_zero_default.exe");
        fs::write(
            &inh0_src,
            "struct InherentZero { x: Int }\nimpl InherentZero { fn default() -> Self { InherentZero { x: 9 } } }\nstruct BadInherentZero { @serde(default) d: InherentZero, name: String }\nfn main() effects { Console } { let r: Result[BadInherentZero, String] = Json.decode(\"{\\\"name\\\":\\\"a\\\"}\"); println(r) }\n",
        )
        .unwrap();
        let inh0_build = Command::new(compiler)
            .args([
                "build",
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                inh0_exe.to_str().unwrap(),
                inh0_src.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            !inh0_build.status.success(),
            "expected Stage 2 compile rejection for @serde(default) on InherentZero"
        );
        let inh0_stderr = String::from_utf8_lossy(&inh0_build.stderr);
        assert!(
            inh0_stderr.contains("does not implement Default"),
            "unexpected diagnostic for B2 InherentZero: {inh0_stderr}"
        );
    }

    // B3: Cross-module custom-serde helper cache isolation (mod_a.Rec vs mod_b.Rec)
    {
        let b3_dir = dir.join("b3_cross_mod");
        fs::create_dir_all(&b3_dir).unwrap();
        fs::write(
            b3_dir.join("mod_a.shiki"),
            r#"module mod_a
pub fn enc_a(v: Int) -> Int { v - 10 }
pub fn dec_a(w: Int) -> Int { w + 10 }
pub struct Rec {
  @serde(serialize = "enc_a", deserialize = "dec_a")
  pub v: Int,
}
"#,
        )
        .unwrap();
        fs::write(
            b3_dir.join("mod_b.shiki"),
            r#"module mod_b
pub fn enc_b(v: Int) -> Int { v - 200 }
pub fn dec_b(w: Int) -> Int { w + 200 }
pub struct Rec {
  @serde(serialize = "enc_b", deserialize = "dec_b")
  pub v: Int,
}
"#,
        )
        .unwrap();
        let b3_main = b3_dir.join("main.shiki");
        let body = if providers {
            r#"import mod_a
import mod_b
fn main() effects { Console } {
  let ja: mod_a.Rec = Json.decode("{\"v\":5}").unwrap()
  let jb: mod_b.Rec = Json.decode("{\"v\":5}").unwrap()
  let ta: mod_a.Rec = Toml.decode("v = 5\n").unwrap()
  let tb: mod_b.Rec = Toml.decode("v = 5\n").unwrap()
  let ya: mod_a.Rec = Yaml.decode("v: 5\n").unwrap()
  let yb: mod_b.Rec = Yaml.decode("v: 5\n").unwrap()
  println((ja.v, jb.v, ta.v, tb.v, ya.v, yb.v))
  assert ja.v == 15 && jb.v == 205
  assert ta.v == 15 && tb.v == 205
  assert ya.v == 15 && yb.v == 205
}
"#
        } else {
            r#"import mod_a
import mod_b
fn main() effects { Console } {
  let ja: mod_a.Rec = Json.decode("{\"v\":5}").unwrap()
  let jb: mod_b.Rec = Json.decode("{\"v\":5}").unwrap()
  println((ja.v, jb.v))
  assert ja.v == 15 && jb.v == 205
}
"#
        };
        fs::write(&b3_main, body).unwrap();
        verify_file_parity(&b3_dir, stage, "b3_cross_mod_custom", &b3_main);
    }

    // B4: Untagged-enum decoding threads the value budget across failed attempts
    //     so deeply nested backtracking fails fast instead of taking O(2^n).
    let b4_untagged_dos = if providers {
        include_str!("codecs/untagged_budget.shiki")
    } else {
        include_str!("codecs/untagged_budget_json.shiki")
    };
    let t_b4 = std::time::Instant::now();
    verify_source_parity(dir, stage, "b4_untagged_budget", b4_untagged_dos);
    assert!(
        t_b4.elapsed().as_secs() < 30,
        "untagged-enum budget test took too long: {:?}",
        t_b4.elapsed()
    );

    // B5: Linear O(n) scaling of csv.open_text / csv.next_text on 3,000 rows
    let b5_csv_linear = include_str!("codecs/csv_stream.shiki");
    verify_source_parity(dir, stage, "b5_csv_linear_stream", b5_csv_linear);

    verify_source_parity(dir, stage, "stdlib_modules_probe", stdlib_probe);
}

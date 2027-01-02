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
        .env_remove("SHIKI_TEST_EMITTER")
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
    let b4_exe = verify_source_parity(dir, stage, "b4_untagged_budget", b4_untagged_dos);
    // Mostly the native build (about 10 s on an idle machine, over 30 s when CI runs four tests
    // at once). Exponential backtracking over 80 levels would never finish, so this is only a backstop.
    assert!(
        t_b4.elapsed().as_secs() < 90,
        "untagged-enum budget test took too long: {:?}",
        t_b4.elapsed()
    );
    // The decoding alone takes about 0.5 s. Time it without the build, so a slow decoder cannot hide.
    let t_b4_run = std::time::Instant::now();
    success(Command::new(&b4_exe).current_dir(dir).output().unwrap());
    assert!(
        t_b4_run.elapsed().as_secs() < 10,
        "untagged-enum budget decoding took too long: {:?}",
        t_b4_run.elapsed()
    );

    // B5: Linear O(n) scaling of csv.open_text / csv.next_text on 3,000 rows
    let b5_csv_linear = include_str!("codecs/csv_stream.shiki");
    verify_source_parity(dir, stage, "b5_csv_linear_stream", b5_csv_linear);

    verify_source_parity(dir, stage, "stdlib_modules_probe", stdlib_probe);

    // 6. Typed JSON over a generated corpus, and its allocations (Issue #661).
    json_decode_parity(dir, stage, "json_decode", 20_000, |s| s);
    json_decode_parity(dir, stage, "json_decode_recursive", 300, |s| s);
    json_decode_parity(dir, stage, "json_decode_names", 13, |s| {
        ["a", "b", "c", "d"].iter().fold(s, |s, name| {
            s.replace(
                &format!("NAME_{}", name.to_uppercase()),
                &name.repeat(40_000),
            )
        })
    });
    json_reader_is_private(dir, stage);
    json_key_index_limit(dir, stage);
    json_key_tables_are_written_once(dir);
    json_decode_allocations(dir, stage);
}

/// Values, messages and positions equal the interpreter's, byte for byte.
fn json_decode_parity(
    dir: &Path,
    stage: Option<&Path>,
    name: &str,
    least: usize,
    edit: impl Fn(String) -> String,
) {
    let source = match name {
        "json_decode" => include_str!("selfhost/json_decode.shiki"),
        "json_decode_recursive" => include_str!("selfhost/json_decode_recursive.shiki"),
        "json_decode_names" => include_str!("selfhost/json_decode_names.shiki"),
        _ => unreachable!(),
    };
    let src = dir.join(format!("{name}.shiki"));
    fs::write(&src, edit(source.to_owned())).unwrap();
    let exe = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    build_core(
        dir,
        stage,
        &src,
        &exe,
        &dir.join(format!("{name}.trace.jsonl")),
    );
    let expected = success(
        Command::new(RUST)
            .current_dir(dir)
            .arg("run")
            .arg(&src)
            .args(["--frontend", "stage0", "--target", "interpreter"])
            .output()
            .unwrap(),
    )
    .stdout;
    let actual = success(Command::new(&exe).current_dir(dir).output().unwrap()).stdout;
    if expected != actual {
        // The whole output can be over 1 MB, so show the first differences only.
        let (want, got) = (
            String::from_utf8_lossy(&expected),
            String::from_utf8_lossy(&actual),
        );
        let different: Vec<_> = want
            .split('\n')
            .zip(got.split('\n'))
            .enumerate()
            .filter(|(_, (want, got))| want != got)
            .take(10)
            .collect();
        panic!(
            "{name}: {} and {} bytes; first (line, (interpreter, native)): {different:#?}",
            expected.len(),
            actual.len()
        );
    }
    let lines = expected.iter().filter(|&&b| b == b'\n').count();
    assert!(lines >= least, "{name}: only {lines} results");
}

/// The readers trust their offsets, so a program that could call them could
/// cut a character in half. Only generated decoders may.
fn json_reader_is_private(dir: &Path, stage: Option<&Path>) {
    // Generated Wasm writers name the standard byte buffer through the
    // provider. Public functions take whole strings and values, never a position.
    let provider = include_str!("../src/providers/serde.shiki");
    for line in provider.lines().filter(|l| l.starts_with("pub ")) {
        assert!(
            line.starts_with("pub fn native_")
                || line.starts_with("pub fn v_")
                || line == "pub type JsonBuffer = octets.ByteBuf",
            "public in std.serde: {line}"
        );
        assert!(!line.contains("JsonCursor"), "{line}");
    }
    for (n, call) in [
        "serde.j_entry(\"é\", 0, 1)",
        "serde.j_buffer()",
        "serde.j_append_quote(\"\", \"x\")",
        "serde.js_text(\"é\", 1)",
        "serde.js_key(\"\", 0, \"\", 1, 0, 0)",
        "serde.js_want(\"a\", 33554432, \"\", 1)",
        "serde.j_find(\"\", 1, \"a\")",
        "serde.raw_text(\"é\", 0, 1)",
        "serde.json_cursor(\"é\", false)",
        "serde.JsonCursor { text: \"é\", pos: 1, end: 9, remaining: 9, lenient: false }",
    ]
    .iter()
    .enumerate()
    {
        // The decoder in the same program makes the compiler open the readers.
        let source = format!(
            "import std.serde as serde\nfn main() effects {{ Console }} {{\n  let ok: Result[Array[Int], String] = Json.decode(\"[1]\")\n  println(ok)\n  let bad = {call}\n}}\n"
        );
        let src = dir.join(format!("json_private_{n}.shiki"));
        fs::write(&src, source).unwrap();
        let exe = dir.join(format!("json_private_{n}{}", std::env::consts::EXE_SUFFIX));
        let mut cmd = Command::new(RUST);
        cmd.current_dir(dir)
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_TEST_EMITTER")
            .env("SHIKI_CACHE_DIR", dir.join("cache"))
            .arg("build")
            .arg(&src)
            .args(["--target=native", "--pipeline=core", "-o"])
            .arg(&exe);
        if let Some(s) = stage {
            cmd.env("SHIKI_STAGE2_BIN", s);
        }
        let out = cmd.output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "accepted {call}");
        assert!(
            err.contains("SHK-N004") && err.contains("is private"),
            "{call}: {err}"
        );
        assert!(!exe.exists());
    }
}

/// js_key packs the index above 46 bits of state, so 2^17 does not fit. A type
/// with that many names takes too long to compile. Instead, run the source of
/// the lookup itself over byte arrays, as only std.serde has the byte leaves.
fn json_key_index_limit(dir: &Path, stage: Option<&Path>) {
    let provider = include_str!("../src/providers/serde.shiki").replace("\r\n", "\n");
    let mut source = String::from(
        "const POS: Int = 33554431\nconst ONE: Int = 33554432\nfn raw_byte(text: Array[Int], i: Int) -> Int { text[i] }\nfn raw_text(text: Array[Int], start: Int, end: Int) -> Array[Int] { Array.from_fn(end - start, fn(i: Int) { text[start + i] }) }\n",
    );
    for name in [
        "skip_ws",
        "spaced",
        "name_at",
        "js_key",
        "same_name",
        "j_find",
    ] {
        let start = provider.find(&format!("\nfn {name}(")).unwrap();
        let len = provider[start..].find("\n}\n").unwrap() + 3;
        source += &provider[start..start + len]
            .replace(": String", ": Array[Int]")
            .replace(".byte_len()", ".len()");
    }
    source += r#"
fn main() effects { Console } {
  // Names 131071, 131072 and 131073 are x, y and z. All before are empty.
  let n = 131074
  let base = (n + 1) * 5
  let table = Array.from_fn(base + 3, fn(i: Int) {
    if i >= base { 120 + i - base } else {
      let at = base + (i / 5 - 131071).max(0)
      48 + (at >> (24 - i % 5 * 6)) % 64
    }
  })
  for (name, index) in [(120, 131071), (121, 131072), (122, 131073)] {
    assert j_find(table, n, [name]) == index
    for hint in [0, 131071, 131072] {
      let r = js_key([34, name, 34, 58, 49], 1048576 * ONE, table, n, hint, 58)
      if index < 131072 {
        assert r >> 46 == index && r & 70368744177663 == 1048576 * ONE + 4
      } else {
        assert r == -1
      }
    }
  }
  assert j_find(table, n, [119]) == -1
  println("limit holds")
}
"#;
    verify_source_parity(dir, stage, "json_key_index_limit", &source);
}

/// Names have no length limit of their own, so a second copy of a table could
/// push the generated source over the 16 MiB limit of a file.
fn json_key_tables_are_written_once(dir: &Path) {
    let dir = dir.join("json_tables");
    fs::create_dir_all(&dir).unwrap();
    for entry in fs::read_dir(repo_root().join("compiler")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "shiki") {
            fs::copy(&path, dir.join(path.file_name().unwrap())).unwrap();
        }
    }
    let src = dir.join("json_tables.shiki");
    // The names of one table follow each other nowhere else. Each generic
    // instance has its own decoder and so its own table.
    let source = r#"import check
import native_formats

fn main() effects { Console } {
  let source = "enum Shape[T] { @serde(rename = \"left_\") A(T), @serde(rename = \"right\") B }\n@serde(unit = \"string\") enum Mixed { @serde(rename = \"unit_\") C, @serde(rename = \"plain\") D, @serde(rename = \"load_\") E(Int), @serde(rename = \"more\") F(Int) }\nstruct Row { @serde(rename = \"first_\") a: Int, @serde(rename = \"last\") b: Int }\nfn main() {\n  let a: Result[Array[Shape[Int]], String] = Json.decode(\"[]\")\n  let b: Result[Array[Shape[String]], String] = Json.decode(\"[]\")\n  let c: Result[Array[Mixed], String] = Json.decode(\"[]\")\n  let d: Result[Array[Row], String] = Json.decode(\"[]\")\n}\n"
  match check.check_package([("@", source)]) {
    Ok(c) => {
      let made = native_formats.specialize(c, [("@", source)], [], false).0[0].1
      for names in ["left_right", "unit_plain", "load_more", "first_last"] {
        println(names + " " + (made.split(names).len() - 1).to_string())
      }
    },
    Err(e) => println(e.message),
  }
}
"#;
    fs::write(&src, source).unwrap();
    let out = success(
        Command::new(RUST)
            .current_dir(&dir)
            .arg("run")
            .arg(&src)
            .args(["--frontend", "stage0", "--target", "interpreter"])
            .output()
            .unwrap(),
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        text.lines().collect::<Vec<_>>(),
        [
            "left_right 2",
            "unit_plain 1",
            "load_more 1",
            "first_last 1"
        ]
    );
}

/// Counts are exact and repeatable, unlike times. The difference of two sizes
/// leaves only what one more record costs.
fn json_decode_allocations(dir: &Path, stage: Option<&Path>) {
    let src = dir.join("json_allocs.shiki");
    fs::write(&src, include_str!("selfhost/json_decode_allocs.shiki")).unwrap();
    let exe = dir.join(format!("json_allocs{}", std::env::consts::EXE_SUFFIX));
    build_core(dir, stage, &src, &exe, &dir.join("json_allocs.trace.jsonl"));
    let run = |shape: &str, records: usize, decodes: usize| -> usize {
        let out = success(
            Command::new(&exe)
                .args([&records.to_string(), &decodes.to_string(), shape])
                .env("SHIKI_NATIVE_COUNTS", "1")
                .output()
                .unwrap(),
        );
        let last = records - 1;
        let name = match shape {
            "escaped" => format!("a\\né\\\"{last}"),
            _ => format!("user{last}"),
        };
        let line = format!("({records}, {last}, \"{name}\", [1.5, 2.25, {last}])");
        let text = String::from_utf8(out.stdout).unwrap();
        assert_eq!(text.lines().collect::<Vec<_>>(), vec![line; decodes]);
        let err = String::from_utf8(out.stderr).unwrap();
        let count = |key: &str| -> usize {
            let rest = err.split_once(key).unwrap().1;
            rest.split_whitespace().next().unwrap().parse().unwrap()
        };
        assert_eq!(count("alloc_count="), count("free_count="), "{err}");
        count("alloc_count=")
    };
    // A record, its name, two results, the key table and two for the array (the
    // empty one and the first push) are 7. The name is a view of an input up to
    // 4 KiB. These inputs are larger, so a short name has its own bytes (#660).
    // Before #661 the first was 127. Three escapes add 7 pieces of the name.
    // Up to eight unknown keys and their values add nothing (#1247).
    for (shape, most) in [
        ("plain", 7),
        ("escaped", 13),
        ("reordered", 7),
        ("ignored", 7),
    ] {
        let decode = |records| {
            run(shape, records, 2)
                .checked_sub(run(shape, records, 1))
                .filter(|&n| n > 0)
                .expect("a second decode allocates")
        };
        let more = decode(2000)
            .checked_sub(decode(1000))
            .filter(|&n| n >= 1000)
            .expect("more records allocate more");
        assert!(
            more <= most * 1000,
            "{shape}: 1,000 more records cost {more}"
        );
    }
}

/// Issue #785: Calling a `[T: Codec]` function defined in another module (or
/// dependency package) that invokes `Json.encode`/`Json.decode` (or other
/// static codecs) must monomorphize and lower cleanly under Stage 2 Native AOT
/// (and WASI/JS parity where tools exist), without falling back to
/// `SHK-B001: native intrinsic Json.encode`.
#[test]
fn cross_module_generic_codec_native_aot() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage_buf = resolve_stage2(dir);
    let stage = stage_buf.as_deref();
    let compiler = stage.unwrap_or_else(|| Path::new(RUST));

    // 1. Exact Issue #785 minimal package reproduction (`edition = "2026"`).
    {
        let pkg = dir.join("issue785_repro");
        fs::create_dir_all(pkg.join("src")).unwrap();
        fs::write(
            pkg.join("shiki.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
        )
        .unwrap();
        fs::write(
            pkg.join("src/wire.shiki"),
            r#"module wire

pub fn encode[T: Codec](value: T) -> Result[String, String] {
  Json.encode(value)
}
"#,
        )
        .unwrap();
        let main_path = pkg.join("src/main.shiki");
        fs::write(
            &main_path,
            r#"import wire

pub struct User { pub name: String }

fn main() effects { Console } {
  let user = User { name: "Alice" }
  println(wire.encode(user).unwrap())
}
"#,
        )
        .unwrap();
        // Project-mode Native AOT build (`shiki build --target native -o demo`) + parity.
        let exe = pkg.join(format!("demo_785{}", std::env::consts::EXE_SUFFIX));
        let trace = pkg.join("demo_785.trace.jsonl");
        let mut build_cmd = Command::new(RUST);
        build_cmd
            .current_dir(&pkg)
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_TEST_EMITTER")
            .env("SHIKI_CACHE_DIR", pkg.join("cache"))
            .env("SHIKI_PIPELINE", "core")
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .args([
                "build",
                "--target=native",
                "--pipeline=core",
                "--explain",
                "-o",
            ])
            .arg(&exe);
        if let Some(s) = stage {
            build_cmd.env("SHIKI_STAGE2_BIN", s);
        }
        success(build_cmd.output().unwrap());
        let rows: Vec<Value> = fs::read_to_string(&trace)
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(rows.len(), 1, "expected 1 trace event, got {rows:?}");
        assert_eq!(rows[0]["frontend"], "stage2", "{}", rows[0]);
        assert_eq!(rows[0]["actualRoute"], "core", "{}", rows[0]);

        let expected = success(
            Command::new(RUST)
                .current_dir(&pkg)
                .args(["run", "--frontend", "stage0", "--target", "interpreter"])
                .output()
                .unwrap(),
        );
        let out = success(Command::new(&exe).current_dir(&pkg).output().unwrap());
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&expected.stdout)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "{\"name\":\"Alice\"}\n"
        );

        // Also check JS parity if node is installed, and WASI parity if wasmtime is installed.
        if Command::new("node")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            let js_out = pkg.join("demo_785.mjs");
            let mut cmd = Command::new(RUST);
            cmd.current_dir(&pkg)
                .env_remove("SHIKI_FRONTEND")
                .env_remove("SHIKI_STAGE2_BIN")
                .env_remove("SHIKI_TEST_EMITTER")
                .env("SHIKI_CACHE_DIR", pkg.join("cache_js"))
                .args(["build", "src/main.shiki", "--target=js", "-o"])
                .arg(&js_out);
            if let Some(s) = stage {
                cmd.env("SHIKI_STAGE2_BIN", s);
            }
            success(cmd.output().unwrap());
            let run_js = success(Command::new("node").arg(&js_out).output().unwrap());
            assert_eq!(
                String::from_utf8_lossy(&run_js.stdout),
                "{\"name\":\"Alice\"}\n"
            );
            let mut wg_cmd = Command::new(RUST);
            wg_cmd
                .current_dir(&pkg)
                .env_remove("SHIKI_FRONTEND")
                .env_remove("SHIKI_STAGE2_BIN")
                .env_remove("SHIKI_TEST_EMITTER")
                .env("SHIKI_CACHE_DIR", pkg.join("cache_wasmgc"))
                .args(["run", "src/main.shiki", "--target=wasm-gc"]);
            if let Some(s) = stage {
                wg_cmd.env("SHIKI_STAGE2_BIN", s);
            }
            let run_wg = success(wg_cmd.output().unwrap());
            assert_eq!(
                String::from_utf8_lossy(&run_wg.stdout),
                "{\"name\":\"Alice\"}\n"
            );
        }
        if Command::new("wasmtime")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            let wasm_out = pkg.join("demo_785.wasm");
            let mut cmd = Command::new(RUST);
            cmd.current_dir(&pkg)
                .env_remove("SHIKI_FRONTEND")
                .env_remove("SHIKI_STAGE2_BIN")
                .env_remove("SHIKI_TEST_EMITTER")
                .env("SHIKI_CACHE_DIR", pkg.join("cache_wasi"))
                .args(["build", "src/main.shiki", "--target=wasm", "-o"])
                .arg(&wasm_out);
            if let Some(s) = stage {
                cmd.env("SHIKI_STAGE2_BIN", s);
            }
            success(cmd.output().unwrap());
            let run_wasi = success(Command::new("wasmtime").arg(&wasm_out).output().unwrap());
            assert_eq!(
                String::from_utf8_lossy(&run_wasi.stdout),
                "{\"name\":\"Alice\"}\n"
            );
        }
    }

    // 2. Comprehensive multi-module matrix:
    //    - Json.encode + Json.decode (inferred & explicit type args)
    //    - Nested structs, enums, generic structs, private structs, `where T: Codec`
    //    - Multiple distinct app-defined types passed to the same cross-module fn
    //    - Two modules exposing same-named `encode[T: Codec]` (cache key isolation)
    //    - Private helpers, private generic codec helpers, private structs/fields in callee module
    //    - Parameter shadowing module alias (`wire: T` inside `wire.shiki`)
    //    - Selective imports (`import models.{Profile}`), aliases (`import wire_b as wb`), `pub import`
    //    - 4-hop cross-module generic chain (`main -> hop1 -> hop2 -> hop3 -> wire -> Json.*`)
    //    - Higher-order function value (`apply(wire.encode)`)
    {
        let multi = dir.join("issue785_multi");
        fs::create_dir_all(&multi).unwrap();
        fs::write(
            multi.join("wire.shiki"),
            r#"module wire

const PREFIX: String = "v1:"

struct Envelope[T] {
  tag: String,
  payload: T,
}

fn priv_tag() -> String { PREFIX + "ok" }

fn priv_encode[U: Codec](v: U) -> Result[String, String] {
  Json.encode(v)
}

pub fn encode[T: Codec](value: T) -> Result[String, String] {
  priv_encode(value)
}

pub fn decode[T: Codec](text: String) -> Result[T, String] {
  Json.decode(text)
}

pub fn wrap_encode[T: Codec](wire: T) -> Result[String, String] {
  let env = Envelope { tag: priv_tag(), payload: wire }
  Json.encode(env)
}

pub fn encode_pair[T: Codec, U: Codec](a: T, b: U) -> Result[String, String] {
  Json.encode((a, b))
}
"#,
        )
        .unwrap();
        fs::write(
            multi.join("wire_b.shiki"),
            r#"module wire_b

pub fn encode[T: Codec](value: T) -> Result[String, String] {
  let s = Json.encode(value)?
  Ok("B:" + s)
}
"#,
        )
        .unwrap();
        fs::write(
            multi.join("reexport.shiki"),
            r#"module reexport

pub import wire.{encode}
"#,
        )
        .unwrap();
        fs::write(
            multi.join("hop3.shiki"),
            r#"module hop3

import wire

pub fn enc3[T: Codec](v: T) -> Result[String, String] { wire.encode(v) }
pub fn dec3[T: Codec](s: String) -> Result[T, String] { wire.decode(s) }
"#,
        )
        .unwrap();
        fs::write(
            multi.join("hop2.shiki"),
            r#"module hop2

import hop3 as h3

pub fn enc2[T: Codec](v: T) -> Result[String, String] { h3.enc3(v) }
pub fn dec2[T: Codec](s: String) -> Result[T, String] { h3.dec3(s) }
"#,
        )
        .unwrap();
        fs::write(
            multi.join("hop1.shiki"),
            r#"module hop1

import hop2

pub fn roundtrip[T: Codec](v: T) -> Result[T, String] {
  let raw = hop2.enc2(v)?
  hop2.dec2(raw)
}
"#,
        )
        .unwrap();
        fs::write(
            multi.join("models.shiki"),
            r#"module models

pub struct Profile {
  pub nick: String,
  pub score: Int,
}

pub fn make_profile(nick: String, score: Int) -> Profile {
  Profile { nick, score }
}
"#,
        )
        .unwrap();
        let main_path = multi.join("main.shiki");
        fs::write(
            &main_path,
            r#"import wire
import wire_b as wb
import reexport
import hop1
import models.{Profile, make_profile}

pub struct User { pub name: String }
struct PrivateItem { pub id: Int, pub tags: Array[String] }
pub enum Event { Created(User), Deleted(Int), Ping }
pub struct Order { pub buyer: User, pub event: Event, pub profile: Profile }

fn apply_enc(f: fn(User) -> Result[String, String], u: User) -> Result[String, String] {
  f(u)
}

fn main() effects { Console } {
  let u = User { name: "Alice" }
  let item = PrivateItem { id: 7, tags: ["a", "b"] }
  let ord = Order {
    buyer: User { name: "Bob" },
    event: Event.Created(User { name: "Cara" }),
    profile: make_profile("neo", 42),
  }

  let ju = wire.encode(u).unwrap()
  let ji = wire.encode(item).unwrap()
  let jo = wire.encode(ord).unwrap()
  println(ju)
  println(ji)
  println(jo)

  // Decode (inferred and explicit type argument)
  let u_dec: User = wire.decode(ju).unwrap()
  let item_dec = wire.decode[PrivateItem](ji).unwrap()
  let ord_dec: Order = wire.decode(jo).unwrap()
  println((u_dec.name, item_dec.id, item_dec.tags, ord_dec.buyer.name, ord_dec.profile.nick))

  // Same-named encode in another module (wire_b) + pub import re-export + private helper/struct/shadowing
  println(wb.encode(u).unwrap())
  println(reexport.encode(u).unwrap())
  println(wire.wrap_encode(u).unwrap())

  // 4-hop cross-module generic chain (main -> hop1 -> hop2 -> hop3 -> wire -> Json)
  let rt_u = hop1.roundtrip(u).unwrap()
  let rt_o = hop1.roundtrip(ord).unwrap()
  let rt_e = hop1.roundtrip(Event.Ping).unwrap()
  println((rt_u, rt_o.event, rt_e))

  // Higher-order function value and multi-parameter generic Codec function
  println(apply_enc(wire.encode, u).unwrap())
  println(wire.encode_pair(u, item).unwrap())
}
"#,
        )
        .unwrap();
        verify_file_parity(&multi, stage, "multi_785", &main_path);
    }

    // 3. Cross-package dependency: app package `app` depends on path package `wirepkg`
    //    which internally calls a submodule `wirepkg.inner` to invoke `Json.encode`/`Json.decode`
    //    on an `Account` struct defined in `app`.
    {
        let ws = dir.join("issue785_cross_pkg");
        let dep = ws.join("wirepkg");
        let app = ws.join("app");
        fs::create_dir_all(dep.join("src")).unwrap();
        fs::create_dir_all(app.join("src")).unwrap();
        fs::write(
            dep.join("shiki.toml"),
            "[package]\nname = \"wirepkg\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
        )
        .unwrap();
        fs::write(
            dep.join("src/inner.shiki"),
            r#"module inner

pub(pkg) fn raw_encode[T: Codec](v: T) -> Result[String, String] {
  Json.encode(v)
}

pub(pkg) fn raw_decode[T: Codec](s: String) -> Result[T, String] {
  Json.decode(s)
}
"#,
        )
        .unwrap();
        fs::write(
            dep.join("src/lib.shiki"),
            r#"module lib

import inner

pub fn roundtrip[T: Codec](v: T) -> Result[T, String] {
  let text = inner.raw_encode(v)?
  inner.raw_decode(text)
}
"#,
        )
        .unwrap();
        fs::write(
            app.join("shiki.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nwirepkg = { path = \"../wirepkg\" }\n",
        )
        .unwrap();
        let app_main = app.join("src/main.shiki");
        fs::write(
            &app_main,
            r#"import wirepkg

pub struct Account { pub id: Int, pub owner: String }

fn main() effects { Console } {
  let acc = Account { id: 99, owner: "Ada" }
  let rt = wirepkg.roundtrip(acc).unwrap()
  println((rt.id, rt.owner))
}
"#,
        )
        .unwrap();
        let exe = app.join(format!("cross_pkg_785{}", std::env::consts::EXE_SUFFIX));
        let trace = app.join("cross_pkg_785.trace.jsonl");
        let mut build_cmd = Command::new(RUST);
        build_cmd
            .current_dir(&app)
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_TEST_EMITTER")
            .env("SHIKI_CACHE_DIR", app.join("cache"))
            .env("SHIKI_PIPELINE", "core")
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .args([
                "build",
                "--target=native",
                "--pipeline=core",
                "--explain",
                "-o",
            ])
            .arg(&exe);
        if let Some(s) = stage {
            build_cmd.env("SHIKI_STAGE2_BIN", s);
        }
        success(build_cmd.output().unwrap());
        let rows: Vec<Value> = fs::read_to_string(&trace)
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(rows.len(), 1, "expected 1 trace event, got {rows:?}");
        assert_eq!(rows[0]["frontend"], "stage2", "{}", rows[0]);
        assert_eq!(rows[0]["actualRoute"], "core", "{}", rows[0]);

        let expected = success(
            Command::new(RUST)
                .current_dir(&app)
                .args(["run", "--frontend", "stage0", "--target", "interpreter"])
                .output()
                .unwrap(),
        );
        let actual = success(Command::new(&exe).current_dir(&app).output().unwrap());
        assert_eq!(
            String::from_utf8_lossy(&actual.stdout),
            String::from_utf8_lossy(&expected.stdout)
        );
        assert_eq!(String::from_utf8_lossy(&actual.stdout), "(99, \"Ada\")\n");
    }

    // 4. Negative check: non-Codec type argument passed to cross-module `T: Codec`
    //    must still be rejected with SHK-T007 (`does not implement Codec`).
    {
        let neg = dir.join("issue785_neg");
        fs::create_dir_all(&neg).unwrap();
        fs::write(
            neg.join("wire.shiki"),
            "module wire\npub fn encode[T: Codec](value: T) -> Result[String, String] { Json.encode(value) }\n",
        )
        .unwrap();
        let bad_main = neg.join("main.shiki");
        fs::write(
            &bad_main,
            "import wire\nfn main() effects { Console } {\n  let s: Set[Int] = Set.new()\n  println(wire.encode(s))\n}\n",
        )
        .unwrap();
        let bad_exe = neg.join("bad_785.exe");
        let build = Command::new(compiler)
            .current_dir(&neg)
            .args([
                "build",
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                bad_exe.to_str().unwrap(),
                bad_main.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            !build.status.success(),
            "expected non-Codec type argument to fail compilation"
        );
        let stderr = String::from_utf8_lossy(&build.stderr);
        assert!(
            stderr.contains("SHK-T007") && stderr.contains("does not implement Codec"),
            "unexpected diagnostic for non-Codec arg: {stderr}"
        );
    }

    // 5. Round 1 review regression suite (P0-1, P1-2, P1-3, P1-4, P1-5, P2-1, P2-2, TOML/YAML):
    //    - P0-1: conflicting `const PREFIX` in wire vs main, pattern const `SPECIAL`,
    //      imported `cfg.LIMIT`, and non-codec `[T: Codec]` passthrough fn
    //    - P1-2: `T.default()` inside `[T: Codec + Default]`
    //    - P1-3: direct recursion (`encode_all`) and mutual recursion (`enc_even`/`enc_odd`)
    //    - P1-4 & P2-2: private associated fn `Envelope.make`, private instance method,
    //      and private field mutation (`env.rev = ...`)
    //    - P1-5: nested `fn helper(...)` + nested local `const` inside `wire` callee
    //    - P2-4: cross-module Toml/Yaml encode & decode (when providers archive built)
    {
        let r1 = dir.join("issue785_review_r1");
        fs::create_dir_all(&r1).unwrap();
        let providers = has_providers_archive();
        fs::write(
            r1.join("cfg.shiki"),
            r#"module cfg

pub const LIMIT: Int = 10
"#,
        )
        .unwrap();
        let wire_body = if providers {
            r##"module wire

import cfg

const PREFIX: String = "wire:"
const SPECIAL: Int = 7

struct Envelope[T] {
  tag: String,
  rev: Int,
  payload: T,
}

impl[T] Envelope[T] {
  fn make(tag: String, payload: T) -> Envelope[T] {
    Envelope { tag, rev: 1, payload }
  }

  fn bump_and_label(self: Self) -> String {
    self.tag + "#" + self.rev.to_string()
  }
}

pub fn passthrough[T: Codec](v: T) -> T { v }

pub fn const_and_match[T: Codec](v: T, n: Int) -> Result[String, String] {
  let k = match n {
    SPECIAL => "special:",
    cfg.LIMIT => "limit:",
    _ => "other:",
  }
  Ok(PREFIX + k + Json.encode(v)?)
}

pub fn load_or_default[T: Codec + Default](s: String) -> T {
  Json.decode(s).unwrap_or(T.default())
}

pub fn encode_all[T: Codec](xs: Array[T], i: Int) -> Result[String, String] {
  if i >= xs.len() { return Ok("") }
  let head = Json.encode(xs[i])?
  let tail = encode_all(xs, i + 1)?
  Ok(if tail == "" { head } else { head + "|" + tail })
}

pub fn enc_even[T: Codec](v: T, n: Int) -> Result[String, String] {
  if n <= 0 {
    let s = Json.encode(v)?
    Ok("E:" + s)
  } else {
    enc_odd(v, n - 1)
  }
}

pub fn enc_odd[T: Codec](v: T, n: Int) -> Result[String, String] {
  if n <= 0 {
    let s = Json.encode(v)?
    Ok("O:" + s)
  } else {
    enc_even(v, n - 1)
  }
}

pub fn with_assoc_and_field[T: Codec](v: T) -> Result[String, String] {
  let mut env = Envelope.make(PREFIX + "env", v)
  env.rev = 2
  let lbl = env.bump_and_label()
  let raw = Json.encode(env)?
  Ok(lbl + "=>" + raw)
}

pub fn with_nested[T: Codec](v: T) -> Result[String, String] {
  const LOCAL_MARK: String = "::"
  fn helper(s: String) -> String {
    PREFIX + LOCAL_MARK + s
  }
  let raw = Json.encode(v)?
  Ok(helper(raw))
}

pub fn toml_roundtrip[T: Codec](v: T) -> Result[T, String] {
  let s = Toml.encode(v)?
  Toml.decode(s)
}

pub fn yaml_roundtrip[T: Codec](v: T) -> Result[T, String] {
  let s = Yaml.encode(v)?
  Yaml.decode(s)
}
"##
        } else {
            r##"module wire

import cfg

const PREFIX: String = "wire:"
const SPECIAL: Int = 7

struct Envelope[T] {
  tag: String,
  rev: Int,
  payload: T,
}

impl[T] Envelope[T] {
  fn make(tag: String, payload: T) -> Envelope[T] {
    Envelope { tag, rev: 1, payload }
  }

  fn bump_and_label(self: Self) -> String {
    self.tag + "#" + self.rev.to_string()
  }
}

pub fn passthrough[T: Codec](v: T) -> T { v }

pub fn const_and_match[T: Codec](v: T, n: Int) -> Result[String, String] {
  let k = match n {
    SPECIAL => "special:",
    cfg.LIMIT => "limit:",
    _ => "other:",
  }
  Ok(PREFIX + k + Json.encode(v)?)
}

pub fn load_or_default[T: Codec + Default](s: String) -> T {
  Json.decode(s).unwrap_or(T.default())
}

pub fn encode_all[T: Codec](xs: Array[T], i: Int) -> Result[String, String] {
  if i >= xs.len() { return Ok("") }
  let head = Json.encode(xs[i])?
  let tail = encode_all(xs, i + 1)?
  Ok(if tail == "" { head } else { head + "|" + tail })
}

pub fn enc_even[T: Codec](v: T, n: Int) -> Result[String, String] {
  if n <= 0 {
    let s = Json.encode(v)?
    Ok("E:" + s)
  } else {
    enc_odd(v, n - 1)
  }
}

pub fn enc_odd[T: Codec](v: T, n: Int) -> Result[String, String] {
  if n <= 0 {
    let s = Json.encode(v)?
    Ok("O:" + s)
  } else {
    enc_even(v, n - 1)
  }
}

pub fn with_assoc_and_field[T: Codec](v: T) -> Result[String, String] {
  let mut env = Envelope.make(PREFIX + "env", v)
  env.rev = 2
  let lbl = env.bump_and_label()
  let raw = Json.encode(env)?
  Ok(lbl + "=>" + raw)
}

pub fn with_nested[T: Codec](v: T) -> Result[String, String] {
  const LOCAL_MARK: String = "::"
  fn helper(s: String) -> String {
    PREFIX + LOCAL_MARK + s
  }
  let raw = Json.encode(v)?
  Ok(helper(raw))
}
"##
        };
        fs::write(r1.join("wire.shiki"), wire_body).unwrap();
        let main_body = if providers {
            r#"import wire

// Conflicting constants with `wire.shiki` (P0-1: must NOT be captured by cloned fns)
const PREFIX: String = "app:"
const SPECIAL: Int = 999

pub struct User { pub name: String }

impl Default for User {
  fn default() -> Self { User { name: "anon" } }
}

fn main() effects { Console } {
  let u = wire.passthrough(User { name: "Alice" })
  println(PREFIX + SPECIAL.to_string())
  println(wire.const_and_match(u, 7).unwrap())
  println(wire.const_and_match(u, 10).unwrap())
  println(wire.const_and_match(u, 999).unwrap())

  // P1-2: T.default()
  let ok_u: User = wire.load_or_default("{\"name\":\"Bob\"}")
  let fb_u: User = wire.load_or_default("{invalid")
  println((ok_u.name, fb_u.name))

  // P1-3: direct + mutual recursion
  println(wire.encode_all([User { name: "A" }, User { name: "B" }], 0).unwrap())
  println(wire.enc_even(u, 4).unwrap())
  println(wire.enc_even(u, 3).unwrap())

  // P1-4 & P2-2: private associated fn, private instance method, private field mutation
  println(wire.with_assoc_and_field(u).unwrap())

  // P1-5: nested fn + nested local const
  println(wire.with_nested(u).unwrap())

  // Cross-module TOML & YAML
  println(wire.toml_roundtrip(u).unwrap().name)
  println(wire.yaml_roundtrip(u).unwrap().name)
}
"#
        } else {
            r#"import wire

const PREFIX: String = "app:"
const SPECIAL: Int = 999

pub struct User { pub name: String }

impl Default for User {
  fn default() -> Self { User { name: "anon" } }
}

fn main() effects { Console } {
  let u = wire.passthrough(User { name: "Alice" })
  println(PREFIX + SPECIAL.to_string())
  println(wire.const_and_match(u, 7).unwrap())
  println(wire.const_and_match(u, 10).unwrap())
  println(wire.const_and_match(u, 999).unwrap())

  let ok_u: User = wire.load_or_default("{\"name\":\"Bob\"}")
  let fb_u: User = wire.load_or_default("{invalid")
  println((ok_u.name, fb_u.name))

  println(wire.encode_all([User { name: "A" }, User { name: "B" }], 0).unwrap())
  println(wire.enc_even(u, 4).unwrap())
  println(wire.enc_even(u, 3).unwrap())

  println(wire.with_assoc_and_field(u).unwrap())
  println(wire.with_nested(u).unwrap())
}
"#
        };
        let r1_main = r1.join("main.shiki");
        fs::write(&r1_main, main_body).unwrap();
        verify_file_parity(&r1, stage, "review_r1_785", &r1_main);
    }

    // 6. P1-1: Transitive synthetic package edge uniqueness across two modules
    //    (`app/a -> midx -> xpkg` and `app/b -> midy -> ypkg`).
    {
        let ws = dir.join("issue785_p1_1_edges");
        let xpkg = ws.join("xpkg");
        let ypkg = ws.join("ypkg");
        let midx = ws.join("midx");
        let midy = ws.join("midy");
        let app = ws.join("app");
        for p in [&xpkg, &ypkg, &midx, &midy, &app] {
            fs::create_dir_all(p.join("src")).unwrap();
        }
        fs::write(
            xpkg.join("shiki.toml"),
            "[package]\nname = \"xpkg\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
        )
        .unwrap();
        fs::write(
            xpkg.join("src/lib.shiki"),
            "module lib\npub fn enc[T: Codec](v: T) -> Result[String, String] { Ok(\"X:\" + Json.encode(v)?) }\n",
        )
        .unwrap();
        fs::write(
            ypkg.join("shiki.toml"),
            "[package]\nname = \"ypkg\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
        )
        .unwrap();
        fs::write(
            ypkg.join("src/lib.shiki"),
            "module lib\npub fn enc[T: Codec](v: T) -> Result[String, String] { Ok(\"Y:\" + Json.encode(v)?) }\n",
        )
        .unwrap();
        fs::write(
            midx.join("shiki.toml"),
            "[package]\nname = \"midx\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nxpkg = { path = \"../xpkg\" }\n",
        )
        .unwrap();
        fs::write(
            midx.join("src/lib.shiki"),
            "module lib\nimport xpkg\npub fn send[T: Codec](v: T) -> Result[String, String] { xpkg.enc(v) }\n",
        )
        .unwrap();
        fs::write(
            midy.join("shiki.toml"),
            "[package]\nname = \"midy\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nypkg = { path = \"../ypkg\" }\n",
        )
        .unwrap();
        fs::write(
            midy.join("src/lib.shiki"),
            "module lib\nimport ypkg\npub fn send[T: Codec](v: T) -> Result[String, String] { ypkg.enc(v) }\n",
        )
        .unwrap();
        fs::write(
            app.join("shiki.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nmidx = { path = \"../midx\" }\nmidy = { path = \"../midy\" }\n",
        )
        .unwrap();
        fs::write(
            app.join("src/a.shiki"),
            "module a\nimport midx\npub struct ItemA { pub x: Int }\npub fn run_a() -> String { midx.send(ItemA { x: 1 }).unwrap() }\n",
        )
        .unwrap();
        fs::write(
            app.join("src/b.shiki"),
            "module b\nimport midy\npub struct ItemB { pub y: Int }\npub fn run_b() -> String { midy.send(ItemB { y: 2 }).unwrap() }\n",
        )
        .unwrap();
        fs::write(
            app.join("src/main.shiki"),
            "import a\nimport b\nfn main() effects { Console } {\n  println(a.run_a())\n  println(b.run_b())\n}\n",
        )
        .unwrap();

        let exe = app.join(format!("edges_785{}", std::env::consts::EXE_SUFFIX));
        let trace = app.join("edges_785.trace.jsonl");
        let mut build_cmd = Command::new(RUST);
        build_cmd
            .current_dir(&app)
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_TEST_EMITTER")
            .env("SHIKI_CACHE_DIR", app.join("cache"))
            .env("SHIKI_PIPELINE", "core")
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .args([
                "build",
                "--target=native",
                "--pipeline=core",
                "--explain",
                "-o",
            ])
            .arg(&exe);
        if let Some(s) = stage {
            build_cmd.env("SHIKI_STAGE2_BIN", s);
        }
        success(build_cmd.output().unwrap());
        let expected = success(
            Command::new(RUST)
                .current_dir(&app)
                .args(["run", "--frontend", "stage0", "--target", "interpreter"])
                .output()
                .unwrap(),
        );
        let actual = success(Command::new(&exe).current_dir(&app).output().unwrap());
        assert_eq!(
            String::from_utf8_lossy(&actual.stdout),
            String::from_utf8_lossy(&expected.stdout)
        );
        assert_eq!(
            String::from_utf8_lossy(&actual.stdout),
            "X:{\"x\":1}\nY:{\"y\":2}\n"
        );
    }

    // 7. P2-3: Polymorphic recursion in a cross-module `[T: Codec]` function
    //    must terminate cleanly with a clear SHK-B001 convergence diagnostic.
    {
        let poly = dir.join("issue785_poly_rec");
        fs::create_dir_all(&poly).unwrap();
        fs::write(
            poly.join("wire.shiki"),
            r#"module wire
pub fn poly_rec[T: Codec](x: T, n: Int) -> Result[String, String] {
  if n <= 0 { Json.encode(x) } else { poly_rec([x], n - 1) }
}
"#,
        )
        .unwrap();
        let poly_main = poly.join("main.shiki");
        fs::write(
            &poly_main,
            "import wire\nfn main() effects { Console } { println(wire.poly_rec(1, 2).unwrap()) }\n",
        )
        .unwrap();
        let poly_exe = poly.join("poly_rec.exe");
        let build = Command::new(compiler)
            .current_dir(&poly)
            .args([
                "build",
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                poly_exe.to_str().unwrap(),
                poly_main.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            !build.status.success(),
            "expected polymorphic recursion to fail cleanly"
        );
        let stderr = String::from_utf8_lossy(&build.stderr);
        assert!(
            stderr.contains("SHK-B001") && stderr.contains("did not converge"),
            "unexpected diagnostic for polymorphic recursion: {stderr}"
        );
    }
}

#[test]
fn provider_codec_edges_match_the_interpreter() {
    if !has_providers_archive() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let stage = resolve_stage2(dir.path());
    verify_source_parity(
        dir.path(),
        stage.as_deref(),
        "provider_edges",
        r##"
import std.serde
import std.schema
import std.binary
import std.archive
import std.uuid
import std.ulid
import std.data

fn main() effects { Console } {
  let escaped = "\"雪\\n\\t\\\"\\uD83D\\uDE00\""
  assert serde.parse_json(escaped).unwrap() == serde.Text("雪\n\t\"😀")
  // Check both sides of the fourth-escape boundary and errors after a spill.
  for count in [0, 1, 3, 4, 5, 2048] {
    let prefix = "\"雪" + "\\n".repeat(count)
    let text = prefix + "\\uD83D\\uDE00\\\"z\""
    let expected = "雪" + "\n".repeat(count) + "😀\"z"
    assert Json.decode[String](text) == Ok(expected)
    assert serde.parse_json(text) == Ok(serde.Text(expected))
    if count < 10 {
      for suffix in ["\\q\"", "\\uD800\"", "\\u12雪\"", "\\t\n\"", "\\", "\\n"] {
        println(Json.decode[String](prefix + suffix))
        println(serde.parse_json(prefix + suffix))
      }
    }
  }
  assert serde.parse_json("[0,1.0,2e0]").unwrap() == serde.List([serde.Int(0), serde.Float(1.0), serde.Float(2.0)])
  for text in ["\"é\\u12雪\"", "\"\\uD800\"", "\"\\uD800\\u0041\"", "\"\\uDC00\"", "\"\\q", "1e+", "{\"a\":0,\"\\u0061\":1}", "[".repeat(65) + "0" + "]".repeat(65)] {
    println(serde.parse_json(text))
  }

  let spec = "{\"additionalProperties\":false,\"properties\":{\"a/b~\":{\"items\":{\"$ref\":\"#/$defs/N\"},\"prefixItems\":[true]}},\"required\":[\"z\"],\"$defs\":{\"N\":{\"maximum\":0,\"minimum\":4,\"type\":\"integer\"}}}"
  let errors = schema.validate_json(spec, "{\"a/b~\":[0,2],\"extra\":1}").unwrap()
  assert errors.len() == 4 && errors[0].path == "/z" && errors[3].path == "/extra"
  assert errors[1].path == "/a~1b~0/1" && errors[1].message == "number 2 < minimum 4"
  assert errors[2].path == "/a~1b~0/1" && errors[2].message == "number 2 > maximum 0"
  let mut nested = "true"
  for _ in 0..<20 { nested = "{\"allOf\":[" + nested + "]}" }
  assert schema.validate_json(nested, "null").unwrap().is_empty()

  let prefix = binary.writer().write_bytes([0, 128, 255]).unwrap()
  let extended = prefix.write_u8(1).unwrap()
  assert prefix.to_bytes() == [0, 128, 255] && extended.to_bytes() == [0, 128, 255, 1]
  assert prefix.write_bytes([256]).is_err()
  let msg = serde.List([serde.Int(-25), serde.Text("\u{0}雪")])
  let bytes = binary.to_cbor(msg).unwrap()
  assert bytes == [130, 56, 24, 100, 0, 233, 155, 170]
  assert binary.from_cbor(bytes).unwrap() == msg
  let entry = archive.entry("雪".repeat(40), prefix.to_bytes()).unwrap()
  let tar = archive.to_tar([entry]).unwrap()
  assert archive.from_tar(tar, archive.default_extract_options()).unwrap() == [entry]

  assert uuid.format(uuid.parse("ABCDEF01-2345-6789-ABCD-EF0123456789").unwrap()) == "abcdef01-2345-6789-abcd-ef0123456789"
  assert uuid.parse("abcdef01-2345-6789-abcd-ef012345678z").is_err()
  let id = ulid.parse("7" + "z".repeat(25)).unwrap()
  assert ulid.format(id) == "7" + "Z".repeat(25)
  assert ulid.timestamp_millis(id) == 281474976710655
  assert ulid.parse("8" + "0".repeat(25)).is_err()
  assert ulid.parse("0".repeat(25) + "i").is_err()

  let df = data.read_csv("n,label,flag\r\n-0,\"雪,\"\"x\"\"\ny\",true\r\n2.5,\"\",false\n,,\n\n").unwrap()
  assert df.rows == 3
  assert df.strings("label").unwrap().values == [Some("雪,\"x\"\ny"), Some(""), None]
  assert df.floats("n").unwrap().values == [Some(-0.0), Some(2.5), None]
  assert df.bools("flag").unwrap().values == [Some(true), Some(false), None]
  assert data.read_csv("a,a\nx,y").is_err()
  assert data.read_csv("a\n\"x\"y").is_err()
}
"##,
    );
}

#[test]
fn csv_byte_offsets_are_private() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = resolve_stage2(dir);
    let reject = |target: &str, name: &str, offsets: &str, code: &str| {
        fs::write(
            dir.join("main.shiki"),
            format!(
                r#"import std.csv
fn main() effects {{ Console }} {{
  println(csv.{name}(Bytes.from_utf8("é"), {offsets}, csv.options()))
}}
"#
            ),
        )
        .unwrap();
        let mut cmd = Command::new(RUST);
        cmd.current_dir(dir)
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_STAGE2_BIN");
        if target == "interpreter" {
            cmd.args(["run", "main.shiki", "--frontend", "stage0"]);
        } else {
            cmd.args(["build", "main.shiki", "--pipeline", "core"]);
            if let Some(stage) = &stage {
                cmd.env("SHIKI_STAGE2_BIN", stage);
            }
        }
        let out = cmd.args(["--target", target]).output().unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && error.contains(code) && error.contains(name),
            "{target} {name}: {out:?}"
        );
    };
    for target in ["interpreter", "native", "wasm", "wasm-gc", "wasip2", "js"] {
        reject(target, "native_record_at_bytes", "1", "SHK-N001");
    }
    // The rewritten module's replacement must also reject external callers.
    for target in ["native", "wasm", "wasm-gc", "wasip2"] {
        reject(target, "csv_record_at_bytes", "1, 2", "SHK-N004");
    }
}

#[test]
fn csv_reader_matches_the_interpreter() {
    let dir = tempfile::tempdir().unwrap();
    let stage = resolve_stage2(dir.path());
    verify_source_parity(
        dir.path(),
        stage.as_deref(),
        "csv_reader",
        include_str!("codecs/csv_reader.shiki"),
    );
    verify_source_parity(
        dir.path(),
        stage.as_deref(),
        "csv_limits",
        r#"
import std.csv as csv

fn width(text: String) -> Result[Int, String] {
  let reader = csv.open_text(text, csv.options().with_header(false))?
  let (cells, _) = csv.next_text(reader)?.unwrap()
  Ok(cells.len())
}

fn main() effects { Console } {
  let opts = csv.options().with_header(false)
  let wide = ",".repeat(65535)
  println(width(wide))
  println(width(wide + ","))
  println(Csv.columns("x,".repeat(64) + "x", ','))
  let mut large = "a".repeat(65536)
  for _ in 0..<8 { large += large }
  println(width(large + ",b"))
  println(Csv.records(large + ",b", opts).is_err())
  let row = wide + "\n"
  println(Csv.records(row.repeat(16) + "x", opts).map(fn(rows: Array[Array[Option[String]]]) { rows.len() }))
}
"#,
    );
}

#[test]
fn checked_array_base64_views_and_limits() {
    use shiki_interpreter::{ir, native_codegen};
    if !cfg!(shiki_providers) && !has_providers_archive() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = resolve_stage2(dir);
    verify_source_parity(
        dir,
        stage.as_deref(),
        "packing",
        r#"
import std.bytes

fn show(xs: Array[Int]) effects { Console } {
  println((Bytes.from_array(xs), bytes.base64(xs), bytes.base64url(xs)))
}

fn main() effects { Console } {
  show([])
  let whole = [Int.MIN, 0, 255, 251, 254, Int.MAX]
  let ints = whole.slice(1, 5).unwrap()
  show(ints)
  let owner = Bytes.from_array([42, 0, 255, 251, 254, 17]).unwrap()
  let view = owner.to_array().slice(1, 5).unwrap()
  show(view)
  show(view.slice(1, 1).unwrap())
  let shared = Bytes.from_array(view).unwrap()
  let changed = view.set(1, 9)
  assert shared.to_array() == ints && changed == [0, 9, 251, 254]
  assert owner.to_array() == [42, 0, 255, 251, 254, 17]
  assert whole == [Int.MIN, 0, 255, 251, 254, Int.MAX]
  for bad in [-1, 256, Int.MIN, Int.MAX] { show([0, 255, bad]) }
  // The limit belongs to the codecs. It precedes even a bad first byte.
  let packed = Bytes.filled(16777217, 42).unwrap().to_array()
  assert Bytes.from_array(packed).unwrap().len() == 16777217
  assert bytes.base64(packed) == Err("byte limit exceeded")
  assert bytes.base64url(packed) == Err("byte limit exceeded")
  let too_long = Array.filled(16777216, -1).push(0)
  assert bytes.base64(too_long) == Err("byte limit exceeded")
  assert bytes.base64url(too_long) == Err("byte limit exceeded")
}
"#,
    );

    // Exercise selection on the real provider's Core. A matching name and
    // signature alone must never authorize skipping the validation loop.
    let mut cmd = Command::new(RUST);
    cmd.current_dir(dir)
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_FRONTEND");
    if let Some(stage) = stage {
        cmd.env("SHIKI_STAGE2_BIN", stage);
    }
    let out = success(
        cmd.args([
            "build",
            "packing.shiki",
            "--target",
            "native",
            "--emit",
            "core-json",
        ])
        .output()
        .unwrap(),
    );
    let mut request: Value = serde_json::from_slice(&out.stdout).unwrap();
    let mut core: ir::Program<ir::core::Function> =
        serde_json::from_value(request["core"].take()).unwrap();
    let selected = |p: &ir::Program<ir::core::Function>| {
        ir::verify(p).unwrap();
        !native_codegen::sequence_defines(p).contains("SHIKI_NO_CHECKED_ARRAY")
    };
    assert!(selected(&core));
    ir::opt::verify_aot(&mut core, &ir::opt::OptConfig::default()).unwrap();
    assert!(selected(&core));
    let valid = core
        .functions
        .iter()
        .position(|f| f.signature.item.name == "std.octets::valid")
        .unwrap();
    let checked = core
        .functions
        .iter()
        .position(|f| f.signature.item.name == "std.octets::checked_array")
        .unwrap();
    use ir::{Literal::Int, core::Op};
    core.functions[valid].blocks[1].instructions[0].op = Op::Literal(Int(254));
    assert!(!selected(&core));
    core.functions[valid].blocks[1].instructions[0].op = Op::Literal(Int(255));
    core.functions[checked].blocks[5].instructions[0].op = Op::Text("different error".into());
    assert!(!selected(&core));
}

#[test]
fn float_bytes_round_once_and_preserve_signed_zero() {
    let dir = tempfile::tempdir().unwrap();
    let stage = resolve_stage2(dir.path());
    verify_source_parity(
        dir.path(),
        stage.as_deref(),
        "float_bytes",
        r#"
import std.bytes
fn main() effects { Console } {
  for sign in [0, Int.MIN] {
    // Half the minimum subnormal, minimum normal, halfway points at
    // 1.0 (even/odd), maximum finite F32, overflow and nonfinite values.
    for exp in [0, 873, 874, 896, 897, 1023, 1150, 1151, 2047] {
      for frac in [0, 1, 268435456, 805306368, 4503599358935039, 4503599358935040] {
        let bits = sign | (exp << 52) | frac
        let x = bytes.f64_from_le(bytes.i64_to_le(bits)).unwrap()
        let y = bytes.f64_from_be(bytes.i64_to_be(bits)).unwrap()
        println((x.to_bits(), y.to_bits(), bytes.f64_to_be(x), bytes.f64_to_le(y)))
        println((bytes.f32_to_be(x), bytes.f32_to_le(y)))
      }
    }
    for word in [0, 1, 8388607, 8388608, 2139095039, 2139095040, 2139095041] {
      let bits = word | ((sign >> 32) & 2147483648)
      println(bytes.f32_from_le(bytes.u32_to_le(bits).unwrap()).unwrap().to_bits())
      println(bytes.f32_from_be(bytes.u32_to_be(bits).unwrap()).unwrap().to_bits())
    }
  }
  println((bytes.f32_from_le([256]), bytes.f64_from_be([0])))
}
"#,
    );
}

#[test]
fn regex_direct_results_preserve_utf8_empty_matches_and_errors() {
    if !has_providers_archive() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let stage = resolve_stage2(dir.path());
    verify_source_parity(
        dir.path(),
        stage.as_deref(),
        "regex_direct",
        r#"
import std.regex
fn main() effects { Console } {
  for pattern in ["", "a*", "雪|é", "(a)", "[", "x"] {
    for text in ["", "雪aéab𐀀", "a\u{0}abc"] {
      println((regex.is_match(pattern, text), regex.find(pattern, text)))
      println((regex.find_all(pattern, text), regex.find_all_spans(pattern, text)))
      println((regex.replace_all(pattern, text, "$1雪"), regex.replace_all(pattern, text, "")))
    }
  }
  // The original buffer goes out of scope before these parts are read.
  let parts = regex.find_all("雪|a+", "a".repeat(5000) + "雪").unwrap()
  println((parts[0].len(), parts[1]))
}
"#,
    );
}

#[test]
fn csv_reader_streams_without_per_cell_frames() {
    let dir = tempfile::tempdir().unwrap();
    let stage = resolve_stage2(dir.path());
    let exe = verify_source_parity(
        dir.path(),
        stage.as_deref(),
        "csv_many",
        r#"
import std.csv

fn count_cells(text: String) -> Int {
  let mut r = csv.open_text(text, csv.options()).unwrap()
  let mut count = 0
  loop {
    match csv.next_text(r).unwrap() {
      Some((cells, next)) => {
        count += cells.len()
        r = next
      },
      None => break,
    }
  }
  count
}

fn main() effects { Console } {
  let text = "id,name,score,city\n" + "1,\"雪\"\"山\",3.5,\r\n".repeat(1600)
  println(count_cells(text))
  // Rescanning the remaining blank lines on every read would exceed
  // the frame and retain budgets below even for this short input.
  println(count_cells("id\n" + "\n".repeat(256) + "x\n"))
}
"#,
    );
    let run = success(
        Command::new(exe)
            .env("SHIKI_NATIVE_COUNTS", "full")
            .output()
            .unwrap(),
    );
    assert_eq!(run.stdout, b"6400\n257\n");
    let counts = String::from_utf8(run.stderr).unwrap();
    let count = |name: &str| -> usize {
        counts
            .split_whitespace()
            .find_map(|s| s.strip_prefix(name))
            .unwrap_or_else(|| panic!("missing {name} in {counts}"))
            .parse()
            .unwrap()
    };
    assert_eq!(count("alloc_count="), count("free_count="));
    assert_eq!(
        count("alloc_count=") + count("retain_count="),
        count("release_count=")
    );
    // Allow the header, EOF, input construction and some variation in inlining.
    assert!(count("frame_count=") < 1600 * 5, "{counts}");
    assert!(count("retain_count=") < 1600 * 20, "{counts}");
}

#[test]
fn csv_record_cells_match_the_interpreter() {
    let dir = tempfile::tempdir().unwrap();
    let stage = resolve_stage2(dir.path());
    verify_source_parity(
        dir.path(),
        stage.as_deref(),
        "csv_cells",
        r#"
import std.csv as csv
fn main() effects { Console } {
  let opts = csv.options().with_header(false)
  for text in ["", "\r\n", "\n,\n\n", ",", "\"\";a", "\"\" ,a", "\"\"\r\n,,", "\"a,b\",\"a\"\"b\",\r\n\r\n雪,,\"\",", "\"a\r\nb\",c", "a\rb", "\"broken", "a\"b", "\"a\"b", "x\r\n\"broken"] {
    println(Csv.records(text, opts))
    println(Csv.record_at(text, 0, opts))
  }
  println(Csv.columns("a,b,c\r\n,\"\",\"x,y\"\r\n", ','))
}
"#,
    );
}

/// The tree names a tag that two enums of a module declare `Enum@Tag`.
#[test]
fn enums_with_the_same_tags_have_codecs() {
    let dir = tempfile::tempdir().unwrap();
    let stage = resolve_stage2(dir.path());
    verify_source_parity(
        dir.path(),
        stage.as_deref(),
        "shared_tags",
        r#"
enum Plain { Off, Float(F64), Both(Int, String), Named { low: Int } }
enum Other { Off, Float { low: F64 }, Both(Int), Named(String) }
@serde(tag = "kind")
enum Inner { Off, Named { low: Int } }
@serde(tag = "kind", content = "data")
enum Beside { Off, Float(F64), Both(Int, String), Named { low: Int } }
@serde(untagged)
enum Bare { Float(F64), Named(String), Both(Int, String) }
@serde(rename_all = "snake_case", unit = "string")
enum Word { Off, Both }
struct All { a: Array[Plain], b: Array[Other], c: Array[Inner], d: Array[Beside], e: Array[Bare], f: Array[Word] }
fn main() effects { Console } {
  let all = All {
    a: [Plain.Off, Plain.Float(1.5), Plain.Both(1, "x"), Plain.Named { low: 2 }],
    b: [Other.Off, Other.Float { low: 0.5 }, Other.Both(3), Other.Named("n")],
    c: [Inner.Off, Inner.Named { low: 4 }],
    d: [Beside.Off, Beside.Float(2.5), Beside.Both(5, "y"), Beside.Named { low: 6 }],
    e: [Bare.Float(3.5), Bare.Named("m"), Bare.Both(7, "z")],
    f: [Word.Off, Word.Both],
  }
  let json = Json.encode(all).unwrap()
  println(json)
  let back: Result[All, String] = Json.decode(json)
  println(back)
  let wrong: Result[Plain, String] = Json.decode("{\"Missing\":1}")
  println(wrong)
}
"#,
    );
}

#[test]
fn json_writer_reuses_the_prefix_and_releases_it_on_error() {
    let dir = tempfile::tempdir().unwrap();
    let stage = resolve_stage2(dir.path());
    let exe = verify_source_parity(
        dir.path(),
        stage.as_deref(),
        "json_writer_allocs",
        r#"
struct Item { name: String, flags: (Int, Bool), score: F64 }
fn main() effects { Console } {
  let mut rows: Array[Item] = []
  for i in 0..<2048 {
    rows = rows.push(Item { name: "東京🙂", flags: (i, true), score: 1.25 })
  }
  println(Json.encode_declared(rows).unwrap().byte_len())
  println(Json.encode(rows.push(Item { name: "bad", flags: (0, false), score: 1.0 / 0.0 })))
}
"#,
    );
    let run = success(
        Command::new(exe)
            .env("SHIKI_NATIVE_COUNTS", "full")
            .output()
            .unwrap(),
    );
    let counts = String::from_utf8(run.stderr).unwrap();
    let count = |name: &str| -> usize {
        counts
            .split_whitespace()
            .find_map(|s| s.strip_prefix(name))
            .unwrap_or_else(|| panic!("missing {name} in {counts}"))
            .parse()
            .unwrap()
    };
    assert_eq!(count("alloc_count="), count("free_count="));
    assert_eq!(
        count("alloc_count=") + count("retain_count="),
        count("release_count=")
    );
    // Allow six allocations per input row, including both passes, plus
    // fixed setup. Building arrays and joining at every level breaks this.
    assert!(count("alloc_count=") < 6 * 2048 + 128, "{counts}");
    // One complete document and another that fails on its last value.
    // Copying the growing prefix on every record would exceed 200 MiB.
    assert!(count("copy_bytes=") < 8 * 1024 * 1024, "{counts}");
}

/// The exit status, output and remaining diagnostics of a counted run, after
/// a check that every reference and allocation was given back.
fn balanced(exe: &Path, name: &str) -> Vec<u8> {
    let out = success(
        Command::new(exe)
            .env("SHIKI_NATIVE_COUNTS", "full")
            .env("ASAN_OPTIONS", "detect_leaks=1")
            .output()
            .unwrap(),
    );
    let counts = String::from_utf8(out.stderr).unwrap();
    assert!(!counts.contains("Sanitizer"), "{name}: {counts}");
    assert!(!counts.contains("runtime error"), "{name}: {counts}");
    let count = |key: &str| -> usize {
        counts
            .split_whitespace()
            .find_map(|s| s.strip_prefix(key))
            .unwrap_or_else(|| panic!("missing {key} in {counts}"))
            .parse()
            .unwrap()
    };
    let alloc = count("alloc_count=");
    assert_eq!(alloc, count("free_count="), "{name}");
    assert_eq!(
        alloc + count("retain_count="),
        count("release_count="),
        "{name}"
    );
    out.stdout
}

/// Build `name` with ASan and UBSan, or return None if this host has neither.
#[cfg(target_os = "linux")]
fn sanitized(dir: &Path, stage: Option<&Path>, name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let flags = "-fsanitize=address,undefined -fno-sanitize-recover=undefined";
    let cc = dir.join(format!("{name}-san.cc"));
    fs::write(&cc, format!("#!/bin/sh\nexec cc {flags} \"$@\"\n")).unwrap();
    fs::set_permissions(&cc, fs::Permissions::from_mode(0o755)).unwrap();
    let probe = dir.join(format!("{name}-san.c"));
    fs::write(&probe, "int main(void) { return 0; }\n").unwrap();
    let exe = dir.join(format!("{name}-san.exe"));
    let run = |cmd: &mut Command| cmd.output().is_ok_and(|o| o.status.success());
    if !run(Command::new(&cc).arg(&probe).arg("-o").arg(&exe)) || !run(&mut Command::new(&exe)) {
        return None;
    }
    let mut cmd = Command::new(RUST);
    cmd.current_dir(dir)
        .env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_STAGE2_BIN")
        .env("SHIKI_CACHE_DIR", dir.join("cache"))
        .env("SHIKI_NATIVE_INSTRUMENT", "1")
        .env("CC", &cc)
        .args(["build", &format!("{name}.shiki")])
        .args(["--target=native", "--pipeline=core", "-o"])
        .arg(&exe);
    if let Some(stage) = stage {
        cmd.env("SHIKI_STAGE2_BIN", stage);
    }
    success(cmd.output().unwrap());
    Some(exe)
}

#[cfg(not(target_os = "linux"))]
fn sanitized(_: &Path, _: Option<&Path>, _: &str) -> Option<PathBuf> {
    None
}

/// #1256. The kernels of sequence.c accept what the facades accept, build the
/// same values, and leave every diagnostic to the portable bodies.
#[test]
fn format_kernels_match_the_interpreter_and_balance_references() {
    if !has_providers_archive() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = resolve_stage2(dir);
    // TSan needs providers and a std with instrumentation (-Zbuild-std): it
    // cannot see the locks of the ordinary archives around `format_tasks`.
    let cases = [
        ("dom_parity", include_str!("codecs/dom_parity.shiki")),
        ("dom_lifetimes", include_str!("codecs/dom_lifetimes.shiki")),
        ("json_quotes", include_str!("codecs/json_quotes.shiki")),
        ("json_growth", include_str!("codecs/json_growth.shiki")),
        ("regex_groups", include_str!("codecs/regex_groups.shiki")),
        ("format_tasks", include_str!("codecs/format_tasks.shiki")),
    ];
    std::thread::scope(|scope| {
        for (name, source) in cases {
            let stage = stage.as_deref();
            scope.spawn(move || {
                let exe = verify_source_parity(dir, stage, name, source);
                let expected = balanced(&exe, name);
                if let Some(exe) = sanitized(dir, stage, name) {
                    assert!(balanced(&exe, name) == expected, "{name}");
                }
            });
        }
    });
}

/// #1275. One buffer takes a whole value. A text that outgrows it leaves room
/// for the fields after it, so those do not double the buffer again.
#[test]
fn json_encoding_grows_one_buffer_and_leaves_room() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = resolve_stage2(dir);
    let exe = verify_source_parity(
        dir,
        stage.as_deref(),
        "encode_work",
        r#"
struct Reply { id: Int, body: String, count: Int, name: String, total: Int }
fn main() effects { Console } {
  let body = "<li>\"日本語\"</li>".repeat(40)
  let mut size = 0
  for i in 0..<1000 {
    size += Json.encode(Reply { id: i, body, count: 5, name: "高橋", total: 7 * i }).unwrap().byte_len()
  }
  println(size)
}
"#,
    );
    let out = Command::new(exe)
        .env("SHIKI_NATIVE_COUNTS", "full")
        .output()
        .unwrap();
    let counts = String::from_utf8(success(out).stderr).unwrap();
    let count = |key: &str| -> usize {
        let value = counts.split_whitespace().find_map(|s| s.strip_prefix(key));
        value.unwrap().parse().unwrap()
    };
    // The body moves the short first text to a block of its own. An exact fit
    // would take one more block per value for `,"count":5`.
    assert!(count("realloc_count=") < 64, "{counts}");
}

/// A document that parses takes two blocks per container, one per tuple, scalar
/// and short string, and does not run the loops of the portable parser.
#[test]
fn json_documents_need_no_frames_or_temporary_values() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = resolve_stage2(dir);
    let exe = verify_source_parity(
        dir,
        stage.as_deref(),
        "dom_work",
        r#"
import std.serde
fn main() effects { Console } {
  let row = "{\"id\": 12, \"name\": \"plain text\", \"ok\": [true, null, 2.5]}"
  let text = "[" + (row + ",").repeat(999) + row + "]"
  println(serde.parse_json(text).unwrap().as_array().unwrap().len())
}
"#,
    );
    let out = Command::new(exe)
        .env("SHIKI_NATIVE_COUNTS", "full")
        .output()
        .unwrap();
    let counts = String::from_utf8(success(out).stderr).unwrap();
    let count = |key: &str| -> usize {
        let value = counts.split_whitespace().find_map(|s| s.strip_prefix(key));
        value.unwrap().parse().unwrap()
    };
    // Per row: an object and a list (4), three tuples, four scalars and four
    // strings. The repeated source text costs one operation per row.
    assert!(count("alloc_count=") < 15 * 1000 + 64, "{counts}");
    assert!(count("frame_count=") < 64, "{counts}");
    assert!(count("opcode_count=") < 1000 + 64, "{counts}");
}

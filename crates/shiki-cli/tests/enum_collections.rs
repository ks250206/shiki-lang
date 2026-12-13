use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

fn cli(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

fn ok_stdout(out: Output, context: &str) -> String {
    assert!(
        out.status.success(),
        "{context} failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// Differential conformance across ALL 4 targets: interpreter, native, wasm, and js.
#[test]
fn enum_set_and_map_match_across_all_four_targets() {
    let mut big_variants = Vec::new();
    for i in 0..70 {
        big_variants.push(format!("B{i:02}"));
    }
    let source = format!(
        r#"
enum Stage {{ Init, Parse, TypeCheck, Emit, Done }}
enum Big {{ {} }}

fn main() effects {{ Console }} {{
  let empty: EnumSet[Stage] = EnumSet.empty()
  let all: EnumSet[Stage] = EnumSet.all()
  let a = EnumSet.from_array([Stage.Done, Stage.Init, Stage.TypeCheck])
  let b = EnumSet.single(Stage.Parse).insert(Stage.TypeCheck)
  println(empty)
  println(all)
  println(a.to_array())
  println(a.union(b).to_array())
  println(a.intersection(b).to_array())
  println(a.difference(b).to_array())
  println(a.symmetric_difference(b).to_array())
  println((empty.is_subset(a), a.is_subset(all), all.is_superset(a), a.is_subset(b), a.len(), empty.is_empty()))

  // COW snapshot immutability on EnumSet
  let mut s = a
  let s_snap = s
  s = s.insert(Stage.Emit).remove(Stage.Init)
  println((s_snap, s, s_snap == a, s == s_snap))

  // >64-variant EnumSet
  let big_all: EnumSet[Big] = EnumSet.all()
  let big_sub = EnumSet.from_array([Big.B69, Big.B64, Big.B63, Big.B00])
  let big_diff = big_all.difference(big_sub)
  println((big_all.len(), big_sub.len(), big_diff.len(), big_sub.to_array(), big_diff.union(big_sub) == big_all))

  // EnumMap exhaustive literal, from_fn, filled, indexing, COW, iteration
  let mut m: EnumMap[Stage, Int] = EnumMap {{
    Done: 5,
    Init: 1,
    Emit: 4,
    Parse: 2,
    TypeCheck: 3,
  }}
  let m_snap = m
  m[Stage.Parse] = 20
  m[Stage.Emit] += 10
  let m2 = m.set(Stage.Init, 100).with(Stage.Done, 500)
  println((m_snap[Stage.Parse], m[Stage.Parse], m[Stage.Emit], m2.get(Stage.Done)))
  println(m_snap)
  println(m2)
  println(m.keys().collect())
  println(m.values().collect())
  println(m.entries().collect())

  let from_fn: EnumMap[Stage, Int] = EnumMap.from_fn(fn(st) {{
    match st {{
      Stage.Init => 1,
      Stage.Parse => 2,
      Stage.TypeCheck => 3,
      Stage.Emit => 4,
      Stage.Done => 5,
    }}
  }})
  let filled: EnumMap[Stage, Int] = EnumMap.filled(9)
  println((from_fn == m_snap, filled.values().collect(), filled.len()))

  let mut sum = 0
  for st in m {{
    sum += m[st]
  }}
  println(sum)
}}
"#,
        big_variants.join(", ")
    );

    let dir = tempdir().unwrap();
    let file = dir.path().join("enum_collections.shiki");
    fs::write(&file, &source).unwrap();
    let path = file.to_str().unwrap();

    let interp = ok_stdout(
        cli(dir.path(), &["run", path, "--target", "interpreter"]),
        "interpreter",
    );
    let native = ok_stdout(
        cli(dir.path(), &["run", path, "--target", "native"]),
        "native",
    );
    let wasm = ok_stdout(cli(dir.path(), &["run", path, "--target", "wasm"]), "wasm");

    let js_file = dir.path().join("enum_collections.mjs");
    ok_stdout(
        cli(
            dir.path(),
            &[
                "build",
                path,
                "--target",
                "js",
                "-o",
                js_file.to_str().unwrap(),
            ],
        ),
        "build js",
    );
    let js = ok_stdout(
        Command::new("node")
            .current_dir(dir.path())
            .args([
                "--input-type=module",
                "-e",
                "import { main } from './enum_collections.mjs'; main();",
            ])
            .output()
            .unwrap(),
        "run js",
    );

    assert_eq!(native, interp, "native vs interpreter mismatch");
    assert_eq!(wasm, interp, "wasm vs interpreter mismatch");
    assert_eq!(js, interp, "js vs interpreter mismatch");
}

/// Differential JSON and TOML codec checks across interpreter, native, and wasm.
#[test]
fn enum_set_and_map_codecs_match_across_interpreter_native_and_wasm() {
    let source = r#"
enum Perm { Read, Write, Exec }
struct Config {
  flags: EnumSet[Perm],
  quotas: EnumMap[Perm, Int],
}

fn main() effects { Console } {
  let cfg = Config {
    flags: EnumSet.from_array([Perm.Exec, Perm.Read]),
    quotas: EnumMap { Read: 100, Write: 50, Exec: 10 },
  }
  let j = Json.encode(cfg).unwrap()
  let cfg_j: Config = Json.decode(j).unwrap()
  assert cfg_j == cfg
  println(j)

  let t = Toml.encode(cfg).unwrap()
  let cfg_t: Config = Toml.decode(t).unwrap()
  assert cfg_t == cfg

  let missing_json: Result[EnumMap[Perm, Int], String] = Json.decode("{\"Read\":1,\"Write\":2}")
  let unknown_json: Result[EnumSet[Perm], String] = Json.decode("[\"Read\",\"Delete\"]")
  let missing_toml: Result[EnumMap[Perm, Int], String] = Toml.decode("Read = 1\nExec = 2\n")
  println((missing_json.is_err(), unknown_json.is_err(), missing_toml.is_err()))
}
"#;
    let dir = tempdir().unwrap();
    let file = dir.path().join("enum_codecs.shiki");
    fs::write(&file, source).unwrap();
    let path = file.to_str().unwrap();

    let interp = ok_stdout(
        cli(dir.path(), &["run", path, "--target", "interpreter"]),
        "interpreter codecs",
    );
    let native = ok_stdout(
        cli(dir.path(), &["run", path, "--target", "native"]),
        "native codecs",
    );
    let wasm = ok_stdout(
        cli(dir.path(), &["run", path, "--target", "wasm"]),
        "wasm codecs",
    );
    assert_eq!(native, interp, "native vs interpreter codecs mismatch");
    assert_eq!(wasm, interp, "wasm vs interpreter codecs mismatch");
}

//! Enum sets and maps on `--target native`, against the interpreter. The
//! `release` shards run a CLI without Stage 2, whose `run` answers with the
//! evaluator. `backends` runs the packaged CLI (`SHIKI_TEST_CLI`), which must
//! generate the native program itself (#878).
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

fn cli(dir: &Path, args: &[&str]) -> Output {
    let packaged = std::env::var_os("SHIKI_TEST_CLI");
    Command::new(packaged.unwrap_or_else(|| env!("CARGO_BIN_EXE_shiki").into()))
        .current_dir(dir)
        .args(args)
        .env("SHIKI_PIPELINE_TRACE", dir.join("trace.jsonl"))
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

/// Differential conformance across interpreter and native.
#[test]
fn enum_set_and_map_match_interpreter_and_native() {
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
    assert_eq!(native, interp, "native vs interpreter mismatch");
    if std::env::var_os("SHIKI_TEST_CLI").is_some() {
        let trace = fs::read_to_string(dir.path().join("trace.jsonl")).unwrap();
        let last: serde_json::Value = serde_json::from_str(trace.lines().last().unwrap()).unwrap();
        assert_eq!(last["target"], "native", "{trace}");
        assert_eq!(last["actualRoute"], "core", "{trace}");
    }
}

/// Differential JSON and TOML codec checks across interpreter and native. No
/// native code is generated for these codecs yet, so any route may answer.
#[test]
fn enum_set_and_map_codecs_match_interpreter_and_native() {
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
    assert_eq!(native, interp, "native vs interpreter codecs mismatch");
}

/// A type of the entry module may have the name of a type parameter of the
/// linked preludes. Without `beside` the host reported `SHK-T002` inside
/// `<std.wasmgc_prelude>` or `<complex>`.
#[test]
fn entry_types_named_like_prelude_type_parameters() {
    // A type for every letter, so that the replacements need longer names.
    let letters = ('A'..='Z').fold(String::new(), |s, c| {
        format!("{s}struct {c} {{ x: Int }}\n")
    }) + r#"fn main() effects { Console } {
  let b: Bytes = Bytes.from_array([1, 2]).unwrap()
  println((Z { x: 1 }, b.len(), [1, 2].par_map(fn(x: Int) { x * 2 })))
}"#;
    let programs = [
        // The byte container links the whole prelude on every target.
        (
            r#"enum K { A, B }
struct V { x: Int }
fn main() effects { Console } {
  let b: Bytes = Bytes.from_array([1, 2]).unwrap()
  println((K.B, V { x: 3 }, b.len()))
}"#,
            "(B, V { x: 3 }, 2)\n",
            &["interpreter", "native", "wasm-gc"][..],
        ),
        // The parallel subset is a file of its own.
        (
            r#"enum T { A, B }
struct U { x: Int }
fn id[D](x: D) -> D { x }
fn main() effects { Console } {
  println([1, 2, 3].par_map(fn(x: Int) { x * 2 }))
  println([1, 2, 3].par_reduce(0, fn(a: Int, b: Int) { a + b }))
  println((id(T.A), id(U { x: 4 })))
}"#,
            "[2, 4, 6]\n6\n(A, U { x: 4 })\n",
            &["interpreter", "native", "js", "wasm-gc"],
        ),
        (
            r#"enum T { A, B }
fn main() effects { Console } {
  let xs = [1.0, 2.0].fft().unwrap()
  println((T.B, xs.len()))
}"#,
            "(B, 2)\n",
            &["interpreter"],
        ),
        (
            r#"@derive(Eq, Hash)
enum K { A, B }
enum E { C }
fn main() effects { Console } {
  let m: Map[K, Int] = Map.new().insert(K.B, 2)
  assert m.len() == 1
  println((m, [E.C].iter().map(fn(e: E) { e }).collect()))
}"#,
            "(Map{B: 2}, [C])\n",
            &["interpreter", "native", "js", "wasm-gc"],
        ),
        // The prelude has locals named `x`, which are not type parameters.
        (
            r#"struct x { value: Int }
fn main() effects { Console } {
  println((x { value: 3 }, Bytes.from_array([1, 2]).unwrap().len()))
}"#,
            "(x { value: 3 }, 2)\n",
            &["interpreter", "native", "wasm-gc"],
        ),
        // The variants leave no other letter, but they shadow no type.
        (
            r#"enum K { D,F,G,H,I,J,L,M,N,O,P,Q,R,S,W,X,Y,Z }
fn main() effects { Console } {
  println((K.D, K.Z, Bytes.from_array([1, 2]).unwrap().len()))
}"#,
            "(D, Z, 2)\n",
            &["interpreter", "native", "wasm-gc"],
        ),
        (
            &letters,
            "(Z { x: 1 }, 2, [2, 4])\n",
            &["interpreter", "native", "wasm-gc"],
        ),
    ];
    let dir = tempdir().unwrap();
    for (i, (source, expected, targets)) in programs.into_iter().enumerate() {
        let file = dir.path().join(format!("names{i}.shiki"));
        fs::write(&file, source).unwrap();
        for target in targets {
            let out = cli(
                dir.path(),
                &["run", file.to_str().unwrap(), "--target", target],
            );
            assert_eq!(
                ok_stdout(out, &format!("{source}\non {target}")),
                expected,
                "{target}"
            );
        }
    }
}

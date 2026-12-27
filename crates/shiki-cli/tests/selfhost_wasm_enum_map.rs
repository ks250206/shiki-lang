//! Build each artifact with Stage 2 directly. Any handoff fails the test.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/wasm.rs"]
mod wasm;

use std::{path::Path, process::Command};

fn check_counts(stderr: &str) {
    let count = |key: &str| -> u64 {
        stderr
            .split_whitespace()
            .find_map(|s| s.strip_prefix(key))
            .unwrap_or_else(|| panic!("missing {key} in {stderr}"))
            .parse()
            .unwrap()
    };
    let alloc = count("alloc_count=");
    assert_eq!(alloc, count("free_count="), "{stderr}");
    assert_eq!(
        alloc + count("retain_count="),
        count("release_count="),
        "{stderr}"
    );
}

fn compiled(dir: &Path, expected: &wasm::Outcome) {
    for (target, file) in [("native", "native.exe"), ("js", "program.mjs")] {
        let built = wasm::stage2(
            dir,
            &[
                "build",
                "main.shiki",
                "--target",
                target,
                "--pipeline",
                "core",
                "-o",
                file,
            ],
        );
        assert!(built.status.success(), "{target}: {built:?}");
        let mut command = if target == "native" {
            let mut command = Command::new(dir.join(file));
            command.env("SHIKI_NATIVE_COUNTS", "1");
            command
        } else {
            let mut command = Command::new("node");
            command.arg(file);
            command
        };
        let output = command.current_dir(dir).output().unwrap();
        assert_eq!(&wasm::outcome(&output), expected, "{target}");
        if target == "native" {
            check_counts(&wasm::text(&output.stderr));
        }
    }
    wasm::compare("EnumMap", dir, expected);
}

fn compare(source: &str) -> String {
    let dir = wasm::project(source);
    let expected = wasm::interpret(dir.path());
    assert!(expected.success, "{expected:?}");
    compiled(dir.path(), &expected);
    expected.stdout
}

#[test]
fn operations_and_order() {
    assert_eq!(
        compare(
            r#"enum K { Z, A, M }
struct Counter { counts: EnumMap[K, Int] }
fn main() effects { Console } {
  let mut m: EnumMap[K, Int] = EnumMap.filled(0)
  let snap = m
  m = m.set(K.A, m.get(K.A) + 1)
  let n = m.with(K.M, 2)
  assert m != n && snap[K.A] == 0 && m[K.M] == 0
  assert n.len() == 3 && !n.is_empty()
  assert n == EnumMap[K] { A: 1, M: 2, Z: 0 }
  let literal = EnumMap { K.M: 2, K.Z: 0, K.A: 1 }
  assert literal == n
  let mut c = Counter { counts: n }
  c.counts[K.M] += 3
  c.counts[K.Z] = 7
  let mut keys: Array[K] = []
  for k in n { keys = keys.push(k) }
  assert keys == n.keys().collect()
  assert n.entries().collect() == n.iter().collect()
  println((c.counts, n.values().collect(), keys))
  println(f"map={n}")
}"#
        ),
        "(EnumMap{Z: 7, A: 1, M: 5}, [0, 1, 2], [Z, A, M])\nmap=EnumMap{Z: 0, A: 1, M: 2}\n"
    );
}

#[test]
fn values_and_nested_updates() {
    compare(include_str!("fixtures/enum-map.shiki"));
}

#[test]
fn many_keys() {
    let variants = (0..70)
        .map(|i| format!("V{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        r#"enum Key {{ {variants} }}
fn main() effects {{ Console }} {{
  let m: EnumMap[Key, Int] = EnumMap.from_fn(fn(k) {{ if k == Key.V69 {{ 3 }} else {{ 1 }} }})
  let n = m.set(Key.V64, 2)
  println((n.len(), n[Key.V0], n[Key.V64], n[Key.V69], m[Key.V64]))
}}"#
    );
    assert_eq!(compare(&source), "(70, 1, 2, 3, 1)\n");
}

#[test]
fn main_error() {
    let dir = wasm::project(
        r#"enum K { Z, A }
fn main() -> Result[Unit, EnumMap[K, String]] {
  Err(EnumMap { A: "hi", Z: "bye" })
}"#,
    );
    let expected = wasm::interpret(dir.path());
    assert!(
        expected
            .failure
            .as_deref()
            .unwrap()
            .ends_with(r#"error[SHK-R011]: EnumMap{Z: "bye", A: "hi"}"#)
    );
    compiled(dir.path(), &expected);
}

#[test]
fn static_json_codec() {
    compare(
        r#"enum K { Z, A }
struct Row { m: EnumMap[K, Int] }
fn roundtrip[T: Codec](x: T) -> Result[T, String] {
  Json.decode(Json.encode(x)?)
}
fn main() effects { Console } {
  let m: EnumMap[K, Int] = EnumMap { A: 2, Z: 1 }
  let text = Json.encode(m).unwrap()
  println(text)
  let n: Result[EnumMap[K, Int], String] = Json.decode(text)
  println(n)
  println(roundtrip(Row { m }))
  let extra: Result[EnumMap[K, Int], String] = Json.decode_lenient("{\"A\":2,\"Other\":5,\"Z\":1}")
  println(extra)
  for src in ["{}", "{\"Z\":1,\"Z\":2}", "{\"A\":1,\"X\":2}", "{\"A\":null,\"Z\":1}"] {
    let r: Result[EnumMap[K, Option[Int]], String] = Json.decode(src)
    println(r)
  }
}"#,
    );
}

#[test]
fn generic_key_and_value() {
    // The frozen frontend requires a concrete key in a function signature.
    // Stage 2 checks the unit enum after specializing the caller.
    let dir = wasm::project(
        r#"enum Key { Z, A }
fn read[K, V](m: EnumMap[K, V], k: K) -> V { m[k] }
fn main() effects { Console } {
  let m = EnumMap.filled[Key]("ok")
  let n = EnumMap { Z: "ok", A: "ok" }
  assert m == n
  println(read(m, Key.A))
}"#,
    );
    compiled(
        dir.path(),
        &wasm::Outcome {
            stdout: "ok\n".into(),
            success: true,
            failure: None,
        },
    );
}

#[test]
fn static_document_codecs() {
    let native = if cfg!(target_env = "msvc") {
        "shiki_providers.lib"
    } else {
        "libshiki_providers.a"
    };
    let target = wasm::root().join("target");
    if !target.join("release").join(native).exists()
        || !target
            .join("wasm32-wasip1/release/shiki_providers.wasm")
            .exists()
    {
        eprintln!("TOML and YAML require native and WASI providers");
        return;
    }
    compare(
        r#"enum K { Z, A }
fn main() effects { Console } {
  let m: EnumMap[K, Int] = EnumMap { A: 2, Z: 1 }
  let toml = Toml.encode(m).unwrap()
  println(toml)
  let t: Result[EnumMap[K, Int], String] = Toml.decode(toml)
  println(t)
  let yaml = Yaml.encode(m).unwrap()
  println(yaml)
  let y: Result[EnumMap[K, Int], String] = Yaml.decode(yaml)
  println(y)
}"#,
    );
}

#[test]
fn shared_variant_names() {
    let dir = wasm::project(
        r#"enum Key { Z, A }
enum Other { Z }
fn main() effects { Console } {
  let m: EnumMap[Key, Int] = EnumMap { A: 2, Z: 1 }
  let n = EnumMap { Key.Z: 1, Key.A: 2 }
  println((m == n, m[Key.Z], m))
  let text = Json.encode(m).unwrap()
  let decoded: Result[EnumMap[Key, Int], String] = Json.decode(text)
  println((text, decoded))
}"#,
    );
    let expected = wasm::interpret(dir.path());
    assert!(expected.success, "{expected:?}");
    compiled(dir.path(), &expected);
    // The native run command and the AOT builder both need the prelude.
    let run = wasm::stage2(dir.path(), &["run", "main.shiki", "--target", "native"]);
    assert_eq!(wasm::outcome(&run), expected);
}

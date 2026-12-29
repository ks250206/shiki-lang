//! ADR 0454. Run the modules emitted by Stage 2 directly, with handoff disabled.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/wasm.rs"]
mod wasm;

use std::process::Command;

fn compare_native(source: &str) -> (tempfile::TempDir, wasm::Outcome) {
    let dir = wasm::project(source);
    let expected = wasm::interpret(dir.path());
    assert!(expected.success, "{expected:?}");
    let exe = dir
        .path()
        .join(format!("native{}", std::env::consts::EXE_SUFFIX));
    let built = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir.path())
        .env("SHIKI_STAGE2_BIN", wasm::compiler())
        .args([
            "build",
            "main.shiki",
            "--target",
            "native",
            "--pipeline",
            "core",
            "-o",
        ])
        .arg(&exe)
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    let native = Command::new(exe).current_dir(dir.path()).output().unwrap();
    assert!(native.status.success(), "{native:?}");
    assert_eq!(native.stdout, expected.stdout.as_bytes());
    (dir, expected)
}

fn compare(source: &str) -> String {
    let (dir, expected) = compare_native(source);
    wasm::compare("EnumSet", dir.path(), &expected);
    expected.stdout
}

#[test]
fn enum_set_commands() {
    assert_eq!(
        compare(include_str!("fixtures/enum-set.shiki")),
        include_str!("fixtures/enum-set.stdout")
    );
}

#[test]
fn enum_set_across_word_boundary() {
    let variants = (0..70)
        .map(|i| format!("V{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        r#"enum Key {{ {variants} }}
fn main() effects {{ Console }} {{
  let all: EnumSet[Key] = EnumSet.all()
  let keys = EnumSet.from_array([Key.V69, Key.V64, Key.V63, Key.V0])
  let rest = all.difference(keys)
  println((all.len(), rest.len(), keys.to_array(), rest.union(keys) == all))
}}"#
    );
    assert_eq!(compare(&source), "(70, 66, [V0, V63, V64, V69], true)\n");
}

#[test]
fn enum_set_in_ledger_records() {
    let source = concat!(
        include_str!("../../../tests/wac/shiki/ledger/app.shiki"),
        "\n",
        include_str!("../../../tests/wasm-matrix/drivers/wac-ledger.shiki.in")
    );
    let result = wasm::same("ledger", source);
    assert!(result.success, "{result:?}");
    assert!(result.stdout.contains("closed: old\n"));
}

#[test]
fn native_enum_set_membership() {
    let (_, result) = compare_native(
        r#"enum Phase { Start, Read, Done }
fn main() effects { Console } {
  let phases = EnumSet.single(Phase.Start).insert(Phase.Done)
  println((Phase.Start in phases, Phase.Read in phases, Phase.Done in phases))
}"#,
    );
    assert_eq!(result.stdout, "(true, false, true)\n");
}

/// A declared `EnumSet` hides the built-in one in its module only. An enum may
/// also have the name of a type parameter of the prelude.
#[test]
fn declared_enum_set_and_prelude_parameter_names() {
    assert_eq!(
        compare(
            r#"enum Color { Red, Green }
struct EnumSet[K] { items: Array[K], tag: Int }
fn make[K](x: K) -> EnumSet[K] { EnumSet { items: [x], tag: 7 } }
fn main() effects { Console } {
  let s: EnumSet[Color] = make(Color.Green)
  println((s, s.items.len()))
}"#
        ),
        "(EnumSet { items: [Green], tag: 7 }, 1)\n"
    );
    assert_eq!(
        compare(
            r#"enum EnumSet { A, B(Int) }
fn main() effects { Console } { println([EnumSet.A, EnumSet.B(3)]) }"#
        ),
        "[A, B(3)]\n"
    );
    for name in ["K", "T"] {
        let source = r#"enum NAME { A, B, C }
struct WgEnumSet { n: Int }
fn enumset_items(x: Int) -> Int { x }
fn main() effects { Console } {
  let all: EnumSet[NAME] = EnumSet.all()
  let s = all.remove(NAME.B)
  println((s, s.contains(NAME.C), WgEnumSet { n: enumset_items(1) }))
}"#
        .replace("NAME", name);
        assert_eq!(
            compare(&source),
            "(EnumSet{A, C}, true, WgEnumSet { n: 1 })\n"
        );
    }
}

#[test]
fn enum_set_json_round_trip() {
    assert_eq!(
        compare(
            r#"enum Perm { Read, Write, Exec }
struct Config { flags: EnumSet[Perm] }
fn main() effects { Console } {
  let empty: EnumSet[Perm] = EnumSet.empty()
  println(Json.encode(empty).unwrap())
  println(Json.encode(EnumSet.single(Perm.Read)).unwrap())
  let flags = EnumSet.single(Perm.Exec).insert(Perm.Read)
  let text = Json.encode(Config { flags }).unwrap()
  println(text)
  let decoded: Config = Json.decode(text).unwrap()
  println(decoded.flags == flags)
  let repeated: EnumSet[Perm] = Json.decode("[\"Read\",\"Read\"]").unwrap()
  println(repeated.len())
  let invalid: Result[EnumSet[Perm], String] = Json.decode("[\"Missing\"]")
  println(invalid.is_err())
}"#
        ),
        "[]\n[\"Read\"]\n{\"flags\":[\"Read\",\"Exec\"]}\ntrue\n1\ntrue\n",
    );
}

#[test]
fn enum_set_document_round_trip() {
    let target = wasm::root().join("target");
    let archive = if cfg!(target_env = "msvc") {
        "shiki_providers.lib"
    } else {
        "libshiki_providers.a"
    };
    if !target.join("release").join(archive).is_file()
        || !target
            .join("wasm32-wasip1/release/shiki_providers.wasm")
            .is_file()
    {
        eprintln!("TOML and YAML require native and WASI providers");
        return;
    }
    compare(
        r#"enum Perm { Read, Write, Exec }
struct Config { flags: EnumSet[Perm] }
fn main() effects { Console } {
  let c = Config { flags: EnumSet.single(Perm.Exec).insert(Perm.Read) }
  let t: Config = Toml.decode(Toml.encode(c).unwrap()).unwrap()
  let y: Config = Yaml.decode(Yaml.encode(c).unwrap()).unwrap()
  println((t.flags.to_array(), y.flags.to_array()))
}"#,
    );
}

#[test]
fn masks_and_large_sets_in_the_same_program() {
    let tags = |count| {
        (0..count)
            .map(|i| format!("V{i}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let source = format!(
        r#"enum Word {{ {} }}
enum Wide {{ {} }}
fn main() effects {{ Console }} {{
  let all: EnumSet[Word] = EnumSet.all()
  let ends = EnumSet.single(Word.V0).insert(Word.V63)
  let middle = all.remove(Word.V63).remove(Word.V0)
  let extra = EnumSet.from_array([Word.V0, Word.V63, Word.V63])
  println((all.len(), ends.len(), middle.len(), ends.contains(Word.V63), middle.contains(Word.V63)))
  println((all.difference(middle) == ends, ends.union(middle) == all, ends == extra))
  println((ends.intersection(middle).is_empty(), all.symmetric_difference(ends) == middle))
  println((ends.is_subset(all), ends.is_superset(all), ends != middle))
  let big: EnumSet[Wide] = EnumSet.all()
  let xs = EnumSet.single(Wide.V129).insert(Wide.V64).insert(Wide.V0)
  println((big.len(), big.difference(xs).len(), xs.to_array(), big.union(xs) == big))
}}"#,
        tags(64),
        tags(130)
    );
    assert_eq!(
        compare(&source),
        "(64, 2, 62, true, false)\n(true, true, true)\n(true, true)\n(true, false, true)\n(130, 127, [V0, V64, V129], true)\n"
    );
}

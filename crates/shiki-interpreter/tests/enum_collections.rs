use shiki_interpreter::check;
use shiki_syntax::{Fallible, load, parse};

fn run(src: &str) -> Fallible<String> {
    let program = parse(src)?;
    let mut output = vec![];
    check(&program)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

fn run_modules(entry: &str, modules: &[(&str, &str)]) -> Fallible<String> {
    let loaded = load(entry, |path, _| {
        modules
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, source)| (*source).to_string())
            .ok_or(std::io::ErrorKind::NotFound.into())
    })?;
    let mut output = vec![];
    check(&loaded)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

fn check_err(src: &str) -> (String, String) {
    let program = parse(src).expect("should parse");
    let err = check(&program).err().expect("expected type error");
    (err.code.to_string(), err.message)
}

#[test]
fn enum_set_rejects_payload_and_non_unit_types() {
    let (code, msg) = check_err(
        r#"
enum Shape { Point, Circle(F64), Rect(F64, F64) }
fn main() {
  let s: EnumSet[Shape] = EnumSet.empty()
}
"#,
    );
    assert_eq!(code, "SHK-T002");
    assert!(
        msg.contains("unit-only enum") && msg.contains("Circle"),
        "{msg}"
    );

    let (code, msg) = check_err(
        r#"
enum Shape { Point, Circle(F64) }
fn main() {
  let s = EnumSet.single(Shape.Point)
}
"#,
    );
    assert_eq!(code, "SHK-T002");
    assert!(
        msg.contains("unit-only enum") && msg.contains("Circle"),
        "{msg}"
    );

    let (code, msg) = check_err(
        r#"
fn main() {
  let s: EnumSet[Int] = EnumSet.empty()
}
"#,
    );
    assert_eq!(code, "SHK-T002");
    assert!(
        msg.contains("unit-only enum") && msg.contains("Int"),
        "{msg}"
    );

    let (code, msg) = check_err(
        r#"
struct Point { x: Int, y: Int }
fn main() {
  let s: EnumSet[Point] = EnumSet.empty()
}
"#,
    );
    assert_eq!(code, "SHK-T002");
    assert!(msg.contains("unit-only enum"), "{msg}");

    let (code, msg) = check_err(
        r#"
fn bad[E](s: EnumSet[E]) -> Int { s.len() }
fn main() {}
"#,
    );
    assert_eq!(code, "SHK-T002");
    assert!(msg.contains("unit-only enum"), "{msg}");

    let (code, msg) = check_err(
        r#"
affine enum Token { A, B }
fn main() {
  let s: EnumSet[Token] = EnumSet.empty()
}
"#,
    );
    assert_eq!(code, "SHK-T002");
    assert!(msg.contains("non-affine"), "{msg}");

    let (code, msg) = check_err(
        r#"
fn main() {
  let s = EnumSet.empty()
}
"#,
    );
    assert_eq!(code, "SHK-T003");
    assert!(msg.contains("cannot infer"), "{msg}");
}

#[test]
fn enum_set_operations_declaration_order_and_cow() {
    let out = run(r#"
enum Stage { Init, Parse, TypeCheck, Emit, Done }

fn main() effects { Console } {
  let e: EnumSet[Stage] = EnumSet.empty()
  assert e.is_empty() && e.len() == 0
  assert e.to_array() == []
  assert e.iter().collect() == []

  let all: EnumSet[Stage] = EnumSet.all()
  assert !all.is_empty() && all.len() == 5
  assert all.to_array() == [Stage.Init, Stage.Parse, Stage.TypeCheck, Stage.Emit, Stage.Done]
  assert all.contains(Stage.Init) && all.contains(Stage.Done)

  let s1 = EnumSet.single(Stage.Emit)
  assert s1.len() == 1 && s1.contains(Stage.Emit) && !s1.contains(Stage.Init)

  // Inserted out of alphabetical AND out of declaration order, still iterates in declaration order!
  let a = EnumSet.from_array([Stage.Done, Stage.Init, Stage.TypeCheck, Stage.Init])
  assert a.len() == 3
  assert a.to_array() == [Stage.Init, Stage.TypeCheck, Stage.Done]
  assert a.iter().rev().collect() == [Stage.Done, Stage.TypeCheck, Stage.Init]

  let b = EnumSet.from_array([Stage.TypeCheck, Stage.Parse])
  assert a.union(b).to_array() == [Stage.Init, Stage.Parse, Stage.TypeCheck, Stage.Done]
  assert a.intersection(b).to_array() == [Stage.TypeCheck]
  assert a.difference(b).to_array() == [Stage.Init, Stage.Done]
  assert a.symmetric_difference(b).to_array() == [Stage.Init, Stage.Parse, Stage.Done]

  assert e.is_subset(a) && a.is_subset(all) && all.is_superset(a) && a.is_superset(e)
  assert !a.is_subset(b) && !a.is_superset(b)
  assert a.is_subset(a) && a.is_superset(a)

  // COW value semantics: snapshots remain unchanged
  let mut live = a
  let snap = live
  live = live.insert(Stage.Emit)
  live = live.remove(Stage.Init)
  assert snap == a
  assert snap.contains(Stage.Init) && !snap.contains(Stage.Emit)
  assert live.to_array() == [Stage.TypeCheck, Stage.Emit, Stage.Done]
  assert live != snap

  // for-loop iterates in declaration order
  let mut collected: Array[Stage] = []
  for st in live {
    collected = collected.push(st)
  }
  assert collected == [Stage.TypeCheck, Stage.Emit, Stage.Done]

  println(live)
}
"#)
    .unwrap();
    assert_eq!(out, "EnumSet{TypeCheck, Emit, Done}\n");
}

#[test]
fn enum_set_and_map_handle_more_than_64_variants() {
    let mut variants = Vec::new();
    for i in 0..75 {
        variants.push(format!("V{i:02}"));
    }
    let enum_decl = format!("enum Big {{ {} }}", variants.join(", "));
    let src = format!(
        r#"{enum_decl}

fn main() effects {{ Console }} {{
  let empty: EnumSet[Big] = EnumSet.empty()
  let all: EnumSet[Big] = EnumSet.all()
  assert empty.len() == 0 && empty.is_empty()
  assert all.len() == 75 && !all.is_empty()
  assert all.contains(Big.V00) && all.contains(Big.V63) && all.contains(Big.V64) && all.contains(Big.V74)

  let mut s: EnumSet[Big] = EnumSet.from_array([Big.V74, Big.V64, Big.V63, Big.V00])
  assert s.len() == 4
  assert s.to_array() == [Big.V00, Big.V63, Big.V64, Big.V74]
  assert s.is_subset(all) && all.is_superset(s)
  let rest = all.difference(s)
  assert rest.len() == 71
  assert !rest.contains(Big.V00) && !rest.contains(Big.V63) && !rest.contains(Big.V64) && !rest.contains(Big.V74)
  assert rest.contains(Big.V01) && rest.contains(Big.V62) && rest.contains(Big.V65) && rest.contains(Big.V73)
  assert rest.union(s) == all
  assert rest.intersection(s) == empty
  assert all.symmetric_difference(s) == rest

  s = s.remove(Big.V64).insert(Big.V65)
  assert !s.contains(Big.V64) && s.contains(Big.V65)
  assert s.to_array() == [Big.V00, Big.V63, Big.V65, Big.V74]

  let mut m: EnumMap[Big, Int] = EnumMap.filled(0)
  assert m.len() == 75
  m[Big.V00] = 10
  m[Big.V63] = 63
  m[Big.V64] = 64
  m[Big.V74] = 74
  assert m[Big.V00] == 10 && m[Big.V63] == 63 && m[Big.V64] == 64 && m[Big.V74] == 74
  assert m[Big.V32] == 0

  let encoded = Json.encode(s).unwrap()
  let decoded: EnumSet[Big] = Json.decode(encoded).unwrap()
  assert decoded == s
  println((all.len(), s.len(), m[Big.V74]))
}}
"#
    );
    let out = run(&src).unwrap();
    assert_eq!(out, "(75, 4, 74)\n");
}

#[test]
fn enum_map_exhaustiveness_and_duplicate_compile_errors() {
    // Missing single variant
    let (code, msg) = check_err(
        r#"
enum Color { Red, Green, Blue }
fn main() {
  let m: EnumMap[Color, Int] = EnumMap { Red: 1, Green: 2 }
}
"#,
    );
    assert_eq!(code, "SHK-T002");
    assert!(msg.contains("missing variant 'Blue'"), "{msg}");

    // Missing multiple variants (e.g. after adding new variants to enum)
    let (code, msg) = check_err(
        r#"
enum Color { Red, Green, Blue, Alpha }
fn main() {
  let m = EnumMap[Color] { Red: 1, Green: 2 }
}
"#,
    );
    assert_eq!(code, "SHK-T002");
    assert!(msg.contains("Blue") && msg.contains("Alpha"), "{msg}");

    // Duplicate variant
    let (code, msg) = check_err(
        r#"
enum Color { Red, Green, Blue }
fn main() {
  let m: EnumMap[Color, Int] = EnumMap { Red: 1, Red: 2, Green: 3, Blue: 4 }
}
"#,
    );
    assert_eq!(code, "SHK-N002");
    assert!(msg.contains("duplicate variant 'Red'"), "{msg}");

    // Unknown variant
    let (code, msg) = check_err(
        r#"
enum Color { Red, Green, Blue }
fn main() {
  let m: EnumMap[Color, Int] = EnumMap { Red: 1, Green: 2, Blue: 3, Yellow: 4 }
}
"#,
    );
    assert_eq!(code, "SHK-T002");
    assert!(msg.contains("unknown variant"), "{msg}");

    // Wrong enum in qualified key
    let (code, msg) = check_err(
        r#"
enum Color { Red, Green }
enum Other { X }
fn main() {
  let m: EnumMap[Color, Int] = EnumMap { Color.Red: 1, Other.X: 2 }
}
"#,
    );
    assert_eq!(code, "SHK-T002");
    assert!(msg.contains("belongs to"), "{msg}");

    // Adding a variant also breaks EnumMap.from_fn with match
    let (code, msg) = check_err(
        r#"
enum Color { Red, Green, Blue }
fn main() {
  let m: EnumMap[Color, Int] = EnumMap.from_fn(fn(c) {
    match c {
      Color.Red => 1,
      Color.Green => 2,
    }
  })
}
"#,
    );
    assert_eq!(code, "SHK-M001");
    assert!(
        msg.contains("Blue") || msg.contains("non-exhaustive"),
        "{msg}"
    );

    // Payload enum rejected for EnumMap
    let (code, msg) = check_err(
        r#"
enum Opt { Empty, Full(Int) }
fn main() {
  let m: EnumMap[Opt, Int] = EnumMap.filled(0)
}
"#,
    );
    assert_eq!(code, "SHK-T002");
    assert!(
        msg.contains("unit-only enum") && msg.contains("Full"),
        "{msg}"
    );
}

#[test]
fn enum_map_operations_indexing_cow_and_iteration() {
    let out = run(r#"
enum Priority { Low, Medium, High }

struct Counter {
  counts: EnumMap[Priority, Int],
}

fn read_high[T](m: EnumMap[Priority, T]) -> T {
  m[Priority.High]
}

fn main() effects { Console } {
  // Literal with keys written out of declaration order
  let m1: EnumMap[Priority, Int] = EnumMap {
    High: 100,
    Low: 1,
    Medium: 10,
  }
  assert m1.len() == 3 && !m1.is_empty()
  assert m1[Priority.Low] == 1
  assert m1.get(Priority.Medium) == 10
  assert read_high(m1) == 100

  // Qualified variant keys without explicit type annotation
  let m2 = EnumMap {
    Priority.Low: 1,
    Priority.Medium: 10,
    Priority.High: 100,
  }
  assert m1 == m2

  // Explicit type argument on literal
  let m3 = EnumMap[Priority] { Low: 1, Medium: 10, High: 100 }
  assert m3 == m1

  // from_fn with inferred parameter type
  let m4: EnumMap[Priority, Int] = EnumMap.from_fn(fn(p) {
    match p {
      Priority.Low => 1,
      Priority.Medium => 10,
      Priority.High => 100,
    }
  })
  assert m4 == m1

  // filled
  let zeros: EnumMap[Priority, Int] = EnumMap.filled(0)
  assert zeros.values().collect() == [0, 0, 0]

  // COW value semantics via set, with, index assignment, compound assignment, and nested struct place
  let mut live = m1
  let snap = live
  live = live.set(Priority.Low, 2)
  let updated = live.with(Priority.Medium, 20)
  assert snap[Priority.Low] == 1 && snap[Priority.Medium] == 10
  assert live[Priority.Low] == 2 && live[Priority.Medium] == 10
  assert updated[Priority.Medium] == 20

  live[Priority.High] = 200
  live[Priority.High] += 50
  assert live[Priority.High] == 250
  assert snap[Priority.High] == 100

  let mut c = Counter { counts: zeros }
  let c_snap = c
  c.counts[Priority.Medium] += 7
  assert c.counts[Priority.Medium] == 7
  assert c_snap.counts[Priority.Medium] == 0

  // Declaration-order iteration for keys, values, entries, iter, and for
  assert live.keys().collect() == [Priority.Low, Priority.Medium, Priority.High]
  assert live.values().collect() == [2, 10, 250]
  assert live.entries().collect() == [(Priority.Low, 2), (Priority.Medium, 10), (Priority.High, 250)]
  assert live.iter().collect() == [(Priority.Low, 2), (Priority.Medium, 10), (Priority.High, 250)]

  let mut keys: Array[Priority] = []
  for k in live {
    keys = keys.push(k)
  }
  assert keys == [Priority.Low, Priority.Medium, Priority.High]

  println(live)
}
"#)
    .unwrap();
    assert_eq!(out, "EnumMap{Low: 2, Medium: 10, High: 250}\n");
}

#[test]
fn enum_set_and_map_json_toml_and_yaml_codecs() {
    let out = run(r#"
enum Perm { Read, Write, Exec }

struct Policy {
  name: String,
  allowed: EnumSet[Perm],
  limits: EnumMap[Perm, Int],
}

fn main() effects { Console } {
  let p = Policy {
    name: "worker",
    allowed: EnumSet.from_array([Perm.Exec, Perm.Read]),
    limits: EnumMap { Read: 10, Write: 0, Exec: 5 },
  }

  // JSON round-trip (declaration order)
  let js_set = Json.encode(p.allowed).unwrap()
  assert js_set == "[\"Read\",\"Exec\"]"
  let dec_set: EnumSet[Perm] = Json.decode("[\"Exec\",\"Read\",\"Exec\"]").unwrap()
  assert dec_set == p.allowed

  let js_map = Json.encode(p.limits).unwrap()
  assert js_map == "{\"Read\":10,\"Write\":0,\"Exec\":5}"
  let dec_map: EnumMap[Perm, Int] = Json.decode("{\"Exec\":5,\"Read\":10,\"Write\":0}").unwrap()
  assert dec_map == p.limits

  let js_policy = Json.encode(p).unwrap()
  let dec_policy: Policy = Json.decode(js_policy).unwrap()
  assert dec_policy == p

  // JSON validation errors
  let bad_set_unknown: Result[EnumSet[Perm], String] = Json.decode("[\"Read\",\"Delete\"]")
  assert bad_set_unknown.is_err()
  let bad_set_type: Result[EnumSet[Perm], String] = Json.decode("[1]")
  assert bad_set_type.is_err()
  let bad_set_not_arr: Result[EnumSet[Perm], String] = Json.decode("{}")
  assert bad_set_not_arr.is_err()

  let bad_map_missing: Result[EnumMap[Perm, Int], String] = Json.decode("{\"Read\":1,\"Write\":2}")
  assert bad_map_missing.is_err()
  let bad_map_opt_missing: Result[EnumMap[Perm, Option[Int]], String] = Json.decode("{\"Read\":1,\"Write\":null}")
  assert bad_map_opt_missing.is_err()
  let bad_map_unknown: Result[EnumMap[Perm, Int], String] = Json.decode("{\"Read\":1,\"Write\":2,\"Exec\":3,\"Admin\":4}")
  assert bad_map_unknown.is_err()
  let bad_map_dup: Result[EnumMap[Perm, Int], String] = Json.decode("{\"Read\":1,\"Read\":2,\"Write\":3,\"Exec\":4}")
  assert bad_map_dup.is_err()

  // Lenient JSON ignores extra unknown keys while still requiring all variants
  let lenient_ok: EnumMap[Perm, Int] = Json.decode_lenient("{\"Read\":1,\"Write\":2,\"Exec\":3,\"Extra\":99}").unwrap()
  assert lenient_ok[Perm.Exec] == 3
  let lenient_missing: Result[EnumMap[Perm, Int], String] = Json.decode_lenient("{\"Read\":1,\"Write\":2,\"Extra\":99}")
  assert lenient_missing.is_err()

  // TOML round-trip: top-level EnumMap and struct containing EnumSet + EnumMap
  let toml_map = Toml.encode(p.limits).unwrap()
  let dec_toml_map: EnumMap[Perm, Int] = Toml.decode(toml_map).unwrap()
  assert dec_toml_map == p.limits

  let toml_policy = Toml.encode(p).unwrap()
  let dec_toml_policy: Policy = Toml.decode(toml_policy).unwrap()
  assert dec_toml_policy == p

  // TOML validation errors
  let bad_toml_missing: Result[EnumMap[Perm, Int], String] = Toml.decode("Read = 1\nWrite = 2\n")
  assert bad_toml_missing.is_err()
  let bad_toml_unknown: Result[EnumMap[Perm, Int], String] = Toml.decode("Read = 1\nWrite = 2\nExec = 3\nOther = 4\n")
  assert bad_toml_unknown.is_err()
  let bad_toml_set: Result[Policy, String] = Toml.decode("name = \"x\"\nallowed = [\"Unknown\"]\n[limits]\nRead = 1\nWrite = 2\nExec = 3\n")
  assert bad_toml_set.is_err()

  // YAML round-trip
  let yaml_policy = Yaml.encode(p).unwrap()
  let dec_yaml_policy: Policy = Yaml.decode(yaml_policy).unwrap()
  assert dec_yaml_policy == p

  println("codecs ok")
}
"#)
    .unwrap();
    assert_eq!(out, "codecs ok\n");
}

#[test]
fn user_defined_struct_named_enum_set_or_map_keeps_precedence() {
    let out = run(r#"
struct EnumSet { tag: Int }
struct EnumMap { value: String }

fn main() effects { Console } {
  let s = EnumSet { tag: 7 }
  let m = EnumMap { value: "custom" }
  println((s.tag, m.value))
}
"#)
    .unwrap();
    assert_eq!(out, "(7, \"custom\")\n");
}

#[test]
fn explicit_type_args_work_for_all_six_enum_constructors() {
    let out = run(r#"
enum Color { Red, Green, Blue }

fn main() effects { Console } {
  let e = EnumSet.empty[Color]()
  let a = EnumSet.all[Color]()
  let s = EnumSet.single[Color](Color.Green)
  let f = EnumSet.from_array[Color]([Color.Blue, Color.Red])
  assert e.is_empty() && a.len() == 3 && s.to_array() == [Color.Green]
  assert f.to_array() == [Color.Red, Color.Blue]

  let m1 = EnumMap.filled[Color](0)
  let m2 = EnumMap.filled[Color, Int](7)
  let m3 = EnumMap.from_fn[Color](fn(c) {
    match c { Color.Red => 1, Color.Green => 2, Color.Blue => 3 }
  })
  let m4 = EnumMap.from_fn[Color, Int](fn(c) {
    match c { Color.Red => 10, Color.Green => 20, Color.Blue => 30 }
  })
  assert m1[Color.Red] == 0 && m2[Color.Blue] == 7
  assert m3.values().collect() == [1, 2, 3]
  assert m4.values().collect() == [10, 20, 30]
  println((e.len(), a.len(), m2[Color.Green], m4[Color.Blue]))
}
"#)
    .unwrap();
    assert_eq!(out, "(0, 3, 7, 30)\n");

    let (code, msg) = check_err(
        r#"
fn main() {
  let bad = EnumSet.empty[Int]()
}
"#,
    );
    assert_eq!(code, "SHK-T002");
    assert!(msg.contains("unit-only enum"), "{msg}");
}

#[test]
fn multi_module_enum_map_privacy_and_bare_key_scoping() {
    // (a) Private enum in another module cannot be constructed via bare EnumMap literal.
    let mod_secret = r#"
module mod_a
enum Secret { HiddenA, HiddenB }
pub fn touch() -> Int { 1 }
"#;
    let err = run_modules(
        r#"
import mod_a
fn main() {
  let _ = mod_a.touch()
  let m = EnumMap { HiddenA: 1, HiddenB: 2 }
}
"#,
        &[("mod_a", mod_secret)],
    )
    .expect_err("private enum from imported module must not be constructible via bare EnumMap");
    assert_eq!(err.code, "SHK-T003", "{}", err.message);

    // Explicit EnumMap[mod_a.Secret] is also rejected as private.
    let err = run_modules(
        r#"
import mod_a
fn main() {
  let m = EnumMap[mod_a.Secret] { HiddenA: 1, HiddenB: 2 }
}
"#,
        &[("mod_a", mod_secret)],
    )
    .expect_err("private enum from imported module must be rejected by visibility");
    assert_eq!(err.code, "SHK-N004", "{}", err.message);

    // (b) Submodule's bare EnumMap { Red: 1, Green: 2 } resolves to its own Color even when
    //     main also defines enum Traffic { Red, Yellow }.
    // (c) Explicit EnumMap[mod_a.Color] { Red: 1, Green: 2 } works in main when Color is pub.
    let mod_color = r#"
module mod_a
pub enum Color { Red, Green }
pub fn local_sum() -> Int {
  let m = EnumMap { Red: 10, Green: 20 }
  m[Color.Red] + m[Color.Green]
}
"#;
    let out = run_modules(
        r#"
import mod_a
enum Traffic { Red, Yellow }
fn main() effects { Console } {
  let t = EnumMap { Red: 1, Yellow: 2 }
  let c = EnumMap[mod_a.Color] { Red: 3, Green: 4 }
  let c_typed: EnumMap[mod_a.Color, Int] = EnumMap { Red: 5, Green: 6 }
  println((mod_a.local_sum(), t[Traffic.Red] + t[Traffic.Yellow], c[mod_a.Color.Red] + c[mod_a.Color.Green], c_typed[mod_a.Color.Green]))
}
"#,
        &[("mod_a", mod_color)],
    )
    .unwrap();
    assert_eq!(out, "(30, 3, 7, 6)\n");
}

#[test]
fn shadowing_enum_map_with_enum_or_type_alias_disables_builtin_literal() {
    let (code, _) = check_err(
        r#"
enum EnumMap { A, B }
fn main() {
  let x = EnumMap { A: 1, B: 2 }
}
"#,
    );
    assert_eq!(code, "SHK-N001");

    let (code, _) = check_err(
        r#"
type EnumMap = Int
enum Color { Red }
fn main() {
  let x = EnumMap { Red: 1 }
}
"#,
    );
    assert_eq!(code, "SHK-N001");

    // User-defined enum named EnumMap remains usable as a normal enum.
    let out = run(r#"
enum EnumMap { A, B }
fn main() effects { Console } {
  let v: EnumMap = EnumMap.A
  println(v)
}
"#)
    .unwrap();
    assert_eq!(out, "A\n");
}

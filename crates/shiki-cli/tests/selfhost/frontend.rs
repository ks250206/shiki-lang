//! Frontend soundness and host elaboration regressions.
use super::{run_stage2, stage2_bin};
use std::{fs, path::Path, process::Output};

fn success(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
}

fn check(dir: &Path, stage: &Option<std::path::PathBuf>, source: &str, expected: &str) -> String {
    fs::write(dir.join("main.shiki"), source).unwrap();
    let out = run_stage2(dir, stage, &["check", "main.shiki"]);
    if expected.is_empty() {
        return success(out);
    }
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(
        !out.status.success() && error.contains(expected),
        "{source}\nexpected {expected}, got {error}"
    );
    error
}

#[test]
fn member_visibility() {
    let Some(stage) = stage2_bin() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let vault = r#"pub struct Vault { pub label: String, pin: Int }
impl Vault {
  fn secret(self: Self) -> Int { self.pin }
  pub fn read(self: Self) -> Int { self.secret() }
}
pub fn make() -> Vault { Vault { label: "x", pin: 42 } }
"#;
    let uses = [
        "let _ = v.pin",
        r#"let _ = Vault { label: "x", pin: 42 }"#,
        "let _ = Vault { label: v.label, ..v }",
        "let Vault { label: _, pin } = v",
        "let _ = v.secret()",
    ];
    let packaged = vault
        .replace(", pin: Int", ", pub(pkg) pin: Int")
        .replace("fn secret", "pub(pkg) fn secret");
    for (src, code) in [(vault, "SHK-N004"), (packaged.as_str(), "")] {
        fs::write(dir.join("vault.shiki"), format!("module vault\n{src}")).unwrap();
        for body in uses {
            check(
                dir,
                &stage,
                &format!("import vault.{{Vault, make}}\nfn main() {{ let v = make(); {body} }}"),
                code,
            );
        }
        check(
            dir,
            &stage,
            "import vault\nfn main() { let _ = vault.make().read() }",
            "",
        );
    }
    fs::create_dir_all(dir.join("dep/src")).unwrap();
    fs::write(
        dir.join("dep/shiki.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        dir.join("dep/src/lib.shiki"),
        format!("module lib\n{packaged}"),
    )
    .unwrap();
    fs::create_dir_all(dir.join("app/src")).unwrap();
    fs::write(dir.join("app/shiki.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\ndep = { path = \"../dep\" }\n").unwrap();
    for body in uses {
        check(
            &dir.join("app/src"),
            &stage,
            &format!("import dep.{{Vault, make}}\nfn main() {{ let v = make(); {body} }}"),
            "SHK-N004",
        );
    }
}

#[test]
fn conversions_and_no_alloc() {
    let Some(stage) = stage2_bin() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for call in [
        r#"Int.from("hello")"#,
        "F64.from([1, 2, 3])",
        r#"Bool.from("nope")"#,
        "U8.from(999999)",
        "F64.from(42)",
        "U16.from(-1i8)",
        "Int.from(1u64)",
        "I16.from(1u16)",
        "U8.try_from(1u8)",
        "F64.try_from(1u8)",
        "Int.try_from(true)",
    ] {
        check(
            dir,
            &stage,
            &format!("fn main() {{ let _ = {call} }}"),
            "SHK-T007",
        );
    }
    for (call, interface) in [
        ("Int.from(None.unwrap())", "From"),
        ("U8.try_from([])", "TryFrom"),
    ] {
        let error = check(
            dir,
            &stage,
            &format!("fn main() {{ let _ = {call} }}"),
            "SHK-T003",
        );
        assert!(
            error.contains(&format!("cannot infer the type converted by {interface}")),
            "{error}"
        );
    }
    let mut src = String::from(
        "fn main() { let _ = U8.try_from(1); let _ = Int.try_from(2u64); let _ = U8.try_from(9i16); let _ = String.from('a') }\n",
    );
    for (i, (a, b)) in [
        ("U32", "Int"),
        ("I32", "I64"),
        ("F32", "F64"),
        ("U8", "F64"),
        ("F16", "F32"),
        ("BF16", "F32"),
        ("Int", "I128"),
        ("U64", "I128"),
        ("U32", "U64"),
        ("I8", "I16"),
        ("U8", "U16"),
        ("U16", "I32"),
        ("U16", "U32"),
        ("U64", "U128"),
    ]
    .iter()
    .enumerate()
    {
        src.push_str(&format!(
            "@no_alloc\nfn widen{i}(x: {a}) -> {b} {{ {b}.from(x) }}\n"
        ));
    }
    check(dir, &stage, &src, "");
    check(
        dir,
        &stage,
        "@no_alloc\nfn bad(c: Char) -> String { String.from(c) }",
        "SHK-T014",
    );
    check(
        dir,
        &stage,
        "fn leaf() -> U8 { let _ = [1]; 1u8 }\n@no_alloc\nfn bad() -> Int { Int.from(leaf()) }",
        "SHK-T014",
    );
    let error = check(
        dir,
        &stage,
        "@no_alloc\nfn bad(x: Int) -> Int effects { Console } { dbg!(x) }",
        "SHK-T014",
    );
    assert!(
        error.contains("dbg!") && !error.contains("$dbg:"),
        "{error}"
    );
}

#[test]
fn finite_records_and_newtypes() {
    let Some(stage) = stage2_bin() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for src in [
        "struct Bad { next: Bad }",
        "struct Bad { b: B }\nstruct B { a: Bad }",
        "@derive(Default)\nstruct Bad { next: Bad }",
        "struct Bad { data: (Int, Bad) }",
        "struct Bad { data: E }\nenum E { Wrap(Bad) }",
    ] {
        let error = check(dir, &stage, src, "SHK-T001");
        assert!(error.contains("struct Bad can never be built"), "{error}");
    }
    check(
        dir,
        &stage,
        "struct Node { a: Option[Node], b: Array[Node], c: Map[Int, Node], d: Tree }\nenum Tree { Branch(Node), Leaf }",
        "",
    );
    for decl in [
        "struct S { x: Int }",
        "enum S { A }",
        "newtype S = Int",
        "struct Box[T] { x: T }\ntype S = Box[Int]",
    ] {
        let error = check(
            dir,
            &stage,
            &format!("{decl}\nnewtype Wrapped = S"),
            "SHK-T002",
        );
        assert!(
            error.contains("newtype requires a scalar or built-in base type"),
            "{error}"
        );
    }
    check(
        dir,
        &stage,
        "struct Pair { x: Int, y: Int }\nnewtype WrappedPair = Pair",
        "SHK-T002",
    );
    check(
        dir,
        &stage,
        r#"struct Conn { id: Int }
affine newtype Session = Conn
linear newtype Handle = Conn
fn main() effects { Console } {
  let session = Session(Conn { id: 20 })
  let handle = Handle(Conn { id: 22 })
  println(session.value().id + handle.value().id)
}
"#,
        "",
    );
    assert_eq!(
        success(run_stage2(dir, &stage, &["run", "main.shiki"])),
        "42\n"
    );
    check(
        dir,
        &stage,
        "newtype A = Int\nnewtype B = (Int, String)\nnewtype C = Option[A]\nnewtype D = Array[A]",
        "",
    );
}

#[test]
fn generator_context_and_modifiers() {
    let Some(stage) = stage2_bin() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for attr in ["generator", "lemma", "ghost"] {
        let err = check(dir, &stage, &format!("@{attr} fn f() {{}}"), "SHK-P001");
        assert!(
            err.contains(&format!("unknown attribute '@{attr}'")),
            "{err}"
        );
    }
    let err = check(
        dir,
        &stage,
        "generator fn bad() -> Iterator[Int] effects { Console } { yield 1 }",
        "SHK-E001",
    );
    assert!(err.contains("reusable generators must be pure"), "{err}");
    check(
        dir,
        &stage,
        r#"fn yield(n: Int) -> Int { n + 1 }
fn ordinary() -> Int { yield(4); yield(1) }
generator fn nums() -> Iterator[Int] {
  yield (1 + 2)
  match true { true => yield (3), false => yield (0) }
}
generator fn pairs(a: Int, b: Int) -> Iterator[(Int, Int)] { yield (a, b) }
ghost fn ok() -> Bool { true }
lemma fn note() ensures true {}
fn main() effects { Console } {
  println(ordinary())
  println(nums().collect())
  println(pairs(4, 5).collect())
}
"#,
        "",
    );
    assert_eq!(
        success(run_stage2(dir, &stage, &["run", "main.shiki"])),
        "2\n[3, 3]\n[(4, 5)]\n"
    );
}

#[test]
fn pipe_arguments_and_evaluation_order() {
    let Some(stage) = stage2_bin() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let error = check(
        dir,
        &stage,
        "fn f(a: Int, b: Int) -> Int { a + b }\nfn main() { let _ = 5 |> f(a: _, b: _) }",
        "SHK-P001",
    );
    assert!(error.contains("can appear at most once"), "{error}");
    check(
        dir,
        &stage,
        r#"fn combine(a: Int, scale: Int = 2) -> Int { a * scale }
fn f(a: Int, b: Int) -> Int { a - b }
fn log(n: Int) -> Int effects { Console } { println(n); n }
fn main() effects { Console } {
  println(5 |> combine())
  println(5 |> combine(10))
  println(5 |> combine(scale: 10))
  println(5 |> combine)
  println(5 |> f(b: 3))
  println(5 |> f(b: 3, a: _))
  println(log(7) |> f(b: log(4), a: _))
  println(5 |> combine |> combine(scale: 3))
}
"#,
        "",
    );
    for target in [None, Some("native"), Some("wasm-gc"), Some("js")] {
        let mut args = vec!["run", "main.shiki"];
        if let Some(t) = target {
            args.extend(["--target", t]);
        }
        assert_eq!(
            success(run_stage2(dir, &stage, &args)),
            "10\n50\n50\n10\n2\n2\n7\n4\n3\n30\n",
            "{args:?}"
        );
    }
}

#[test]
fn trait_receiver_host_elaboration() {
    let Some(stage) = stage2_bin() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    check(
        dir,
        &stage,
        r#"trait A {
  fn a(self) -> Int
  fn twice(self) -> Int { self.a() + self.a() }
}
struct Item { n: Int }
impl A for Item { fn a(self: Self) -> Int { self.n } }
fn main() effects { Console } { println(Item { n: 21 }.twice()) }
"#,
        "",
    );
    for args in [
        vec!["run", "main.shiki"],
        vec!["run", "main.shiki", "--target", "native"],
    ] {
        assert_eq!(success(run_stage2(dir, &stage, &args)), "42\n");
    }
    let proof = run_stage2(dir, &stage, &["prove", "main.shiki", "--format=json"]);
    let report: serde_json::Value = serde_json::from_slice(&proof.stdout).unwrap();
    assert_eq!(report["status"], "typed", "{proof:?}");
}

#[test]
fn trait_imports_survive_lint_fix() {
    let Some(stage) = stage2_bin() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("model.shiki"),
        "module model\npub struct Item { pub n: Int }\n",
    )
    .unwrap();
    fs::write(
        dir.join("ext.shiki"),
        r#"module ext
import model.{Item}
pub trait Score { fn score(self: Self) -> Int }
pub trait Mk { fn zero() -> Self }
impl Mk for Item { fn zero() -> Self { Item { n: 0 } } }
pub trait Unused { fn unused(self: Self) -> Int }
impl Score for Item { fn score(self: Self) -> Int { self.n } }
"#,
    )
    .unwrap();
    fs::write(
        dir.join("facade.shiki"),
        "module facade\npub import ext.{Score}\n",
    )
    .unwrap();
    let score = "Item { n: 42 }.score()";
    for (import, call) in [
        ("import ext.{Score}", score),
        ("import ext", score),
        ("import facade", score),
        ("import ext.{Mk}", "Item.zero().n"),
    ] {
        let src = format!(
            "import model.{{Item}}\n{import}\nfn main() effects {{ Console }} {{ println({call}) }}\n"
        );
        check(dir, &stage, &src, "");
        for args in [
            vec!["lint", "main.shiki"],
            vec!["lint", "--fix", "main.shiki"],
        ] {
            success(run_stage2(dir, &stage, &args));
            assert_eq!(fs::read_to_string(dir.join("main.shiki")).unwrap(), src);
        }
    }
    // Keep the direct import of the selected Add impl's module even
    // though factory already imports it transitively.
    fs::write(
        dir.join("numbers.shiki"),
        r#"module numbers
pub struct N { pub n: Int }
impl Add for N {
  type Output = N
  fn add(self: N, other: N) -> N { N { n: self.n + other.n } }
}
"#,
    )
    .unwrap();
    fs::write(
        dir.join("factory.shiki"),
        "module factory\nimport numbers\npub fn one() -> numbers.N { numbers.N { n: 1 } }\n",
    )
    .unwrap();
    let src = "import factory\nimport numbers\nfn main() effects { Console } { println((factory.one() + factory.one()).n) }\n";
    check(dir, &stage, src, "");
    success(run_stage2(dir, &stage, &["lint", "--fix", "main.shiki"]));
    assert_eq!(fs::read_to_string(dir.join("main.shiki")).unwrap(), src);
    fs::write(dir.join("main.shiki"), "import ext.{Score, Unused}\nimport model.{Item}\nfn main() effects { Console } { println(Item { n: 1 }.score()) }\n").unwrap();
    let out = run_stage2(dir, &stage, &["lint", "--format=json", "main.shiki"]);
    let diagnostics = String::from_utf8(out.stdout).unwrap();
    assert!(
        diagnostics.contains("SHK-W005")
            && diagnostics.contains("Unused")
            && !diagnostics.contains("unused import ext.Score"),
        "{diagnostics}"
    );
}

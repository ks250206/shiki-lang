//! Checked source through both lowerers, both verifiers and CoreVm.
#[path = "selfhost_lower/read.rs"]
mod read;
use shiki_interpreter::ir::{self, Program, core::Function};
use std::{path::Path, process::Command};

fn run(p: &Program<Function>, entry: &str) -> (String, String) {
    let verified = ir::verify(p).unwrap();
    let exe = ir::compile(&verified).unwrap();
    let mut output = String::new();
    let result = exe.call_with(exe.function(entry).unwrap(), &[], &mut |err, text| {
        output.push_str(&format!("{err}:{text:?}"));
        Ok(())
    });
    // call_with erases aggregate and text results to Unit. Also compare
    // their displayed value using a fresh VM invocation.
    let id = exe.function(entry).unwrap();
    if result.is_ok()
        && matches!(
            p.functions[id.0].signature.result,
            ir::IrTy::Adt(..) | ir::IrTy::String
        )
    {
        return (output, format!("{:?}", exe.call_shown(id, &[])));
    }
    (output, format!("{result:?}"))
}

#[test]
fn differential() {
    const FLOAT: &str = "fn run() -> Bool { 1.25 * 2.0 > 1.5 }";
    const CHAR: &str = "fn run() -> Char { 'λ' }";
    const SQRT: &str = "fn run() -> F64 { 4.0.sqrt() }";
    const ALPHA: &str = "fn run() -> Bool { 'λ'.is_alphabetic() }";
    const UPPER: &str = r#"fn run() -> String { "hello".to_upper() }"#;
    const DYN_FIELDS: &str = r#"trait Val { fn val(self: Self) -> Int }
impl Val for Int { fn val(self: Self) -> Int { self } }
struct Holder { x: dyn Val }
enum E { V(dyn Val) }
fn run() -> Int { let h = Holder { x: 4 }; let e = E.V(2); match e { V(v) => v.val() + h.x.val() } }"#;
    const DYN_ARRAY: &str = r#"trait Val { fn val(self: Self) -> Int }
struct A { n: Int }
impl Val for A { fn val(self: Self) -> Int { self.n } }
impl Val for Int { fn val(self: Self) -> Int { self } }
fn sum(xs: Array[dyn Val]) -> Int { xs[0].val() + xs[1].val() }
fn run() -> Int { sum([A { n: 2 }, 5]) }"#;
    const STRING_MATCH: &str = r#"fn classify(s: String) -> Int { match s { "a" => 1, _ => 0 } }
fn run() -> Int { classify("a") }"#;
    const GUARDED_MATCH: &str = r#"fn run() -> Int effects { Console } { match { println("s"); "b" } { "a" => 1, "b" if false => 2, other => other.len() } }"#;
    let cases = [
        (DYN_FIELDS, ""),
        (
            r#"fn run() -> Int effects { Console } { let mut a = [1]; a[{ println("i"); 0 }] = { println("r"); 9 }; a[0] }"#,
            "",
        ),
        (
            r#"fn run() -> Int effects { Console } { let mut a = [1]; a[{ println("i"); 0 }] += { println("r"); 5 }; a[0] }"#,
            "",
        ),
        (
            "fn run() -> Int { let mut a = [[4]]; a[0][0] -= 1; a[0][0] *= 4; a[0][0] /= 2; a[0][0] %= 5; a[0][0] }",
            "",
        ),
        (
            "enum E { A(Int), B }\nfn run() -> E { if true { E.A(3) } else { E.B } }",
            "",
        ),
        (
            "import math\nfn run() -> math.E { if true { math.E.A(3) } else { math.E.B } }",
            "module math\npub enum E { A(Int), B }",
        ),
        (
            "import math\nfn run() -> Int { math.zero().value() }",
            "module math\npub struct Meter { pub v: Int }\nimpl Meter { pub fn value(self: Self) -> Int { self.v } }\npub fn zero() -> Meter { Meter { v: 0 } }",
        ),
        (DYN_ARRAY, ""),
        (STRING_MATCH, ""),
        (GUARDED_MATCH, ""),
        (
            "fn g[T](x: T) -> T { x }\nfn f[T](x: T) -> (T, Int) { g((x, 1)) }\nfn run() -> Int { f(3).0 }",
            "",
        ),
        (
            "import math\nfn run() -> Int { math.make().val() }",
            "module math\npub struct V { pub x: Int }\npub trait Val { fn val(self: Self) -> Int }\nimpl Val for V { fn val(self: Self) -> Int { self.x } }\npub fn make() -> V { V { x: 1 } }",
        ),
        (
            "fn run() -> Int { let pair = (2, 3); match Some(pair) { Some((x, 3)) if x > 0 => x, _ => 0 } }",
            "",
        ),
        (
            "fn run() -> Int { let mut a = 0; for i in [1,2].as_slice() { a += i }; a }",
            "",
        ),
        (
            "fn run() -> Option[Int] effects { Console } { defer { println(2) }; let v: Option[Int] = None; let n = v?; Some(n) }",
            "",
        ),
        (
            "fn run() -> Int { let mut a = 0; 'outer: while a < 2 { a += 1; break 'outer }; a }",
            "",
        ),
        (
            r#"fn run() -> Int effects { Console } { let mut a = 0; for i in 0..<4 { defer { println(i) }; if i == 2 { break }; a += i }; a }
"#,
            "",
        ),
        (
            "fn run() -> Int { let mut a = 1; if true { a = 7 }; a }",
            "",
        ),
        (
            "fn run() -> Int effects { Console } { defer { println(5) }; defer { let x = 8 / 0 }; 1 / 0 }",
            "",
        ),
        ("fn run() -> Int { let f = fn() { 7 }; f() }", ""),
        ("fn run() -> Int { let mut a = [1]; a[0] = 2; a[0] }", ""),
        (
            r#"fn run() -> Int { let mut a = 0; while a < 5 { a += 1; if a == 2 { break } }; a }
"#,
            "",
        ),
        (
            r#"fn run() -> Int { let mut a = 0; loop { a += 1; if a == 3 { break } }; a }
"#,
            "",
        ),
        (
            include_str!("../../../tests/conformance/classify.shiki"),
            "",
        ),
        (include_str!("../../../tests/conformance/option.shiki"), ""),
        (
            r#"struct R { x: Int, invariant x > 0 }
fn run() -> Int { R { x: 1 }.x }
"#,
            "",
        ),
        (
            r#"fn run() -> Int { assert false; 0 }
"#,
            "",
        ),
        (
            r#"fn size(local x: Slice[Int]) -> Int { x.len() }
fn run() -> Int { let a = [1, 2]; size(a.as_slice()) }
"#,
            "",
        ),
        (
            r#"fn run() -> Int { "abc".as_view().len() }
"#,
            "",
        ),
        (
            "struct R { x: Int, invariant x > 0 }\nfn make(v: Int) -> Int { R { x: v }.x }\nfn run() -> Int { make(0) }",
            "",
        ),
        ("fn run() -> Int { comptime { 20 + 22 } }", ""),
        (
            r#"trait Val { fn val(self: Self) -> Int }
impl Val for Int { fn val(self: Self) -> Int { self } }
fn get[T: Val](x: T) -> Int { x.val() }
fn dynval(x: dyn Val) -> Int { x.val() }
fn run() -> Int { get(2) + dynval(4) }
"#,
            "",
        ),
        (
            r#"trait Val { fn val(self: Self) -> Int { 3 } }
impl Val for Int {}
fn run() -> Int { 2.val() }
"#,
            "",
        ),
        (
            r#"struct Box { value: Int }
trait Val { fn val(self: Self) -> Int }
impl Val for Box { fn val(self: Self) -> Int { self.value } }
fn run() -> Int { Box { value: 2 }.val() }
"#,
            "",
        ),
        (
            r#"fn run() -> Int { let x = (2, 3); let (a,b) = x; a + b }
"#,
            "",
        ),
        (
            r#"fn run() -> Int { let mut a = [1,2]; a[0] = 4; a[0] }
"#,
            "",
        ),
        (
            r#"fn run() -> Int { let a = [1, 2]; a.view(0, 1).len() }
"#,
            "",
        ),
        (
            r#"effect Ask(x: Int) -> Int
fn body() -> Int effects { Ask } { Ask(3) }
fn run() -> Int { Ask.handle(body, fn(x: Int) { x + 1 }) }
"#,
            "",
        ),
        (
            r#"fn inc(x: Int) -> Int { x + 1 }
fn run() -> Int {
  let a = 5
  let f = fn(x: Int) { x + a }
  let g = inc
  g(f(1))
}
"#,
            "",
        ),
        (
            r#"fn run() -> Int {
  let a = 5
  let f = fn(x: Int) { fn(y: Int) { a + x + y } }
  f(2)(1)
}
"#,
            "",
        ),
        (
            r#"struct Pair { a: Int, b: Int }
enum E { A(Int), B }
fn add(x: Option[Int]) -> Option[Int] { let y = x?; Some(y + 1) }
fn run() -> Int {
  let a = Pair { b: 2, a: 3 }
  let x = (a.a, a.b)
  match A(x.0) { A(i) if i > 0 => i, _ => 0 }
}
"#,
            "",
        ),
        (
            r#"fn run() -> Result[Int, String] { let x: Result[Int, String] = Err("bad"); let y = x?; Ok(y) }
"#,
            "",
        ),
        (
            r#"fn run() -> Int { let x = Some(4); match x { Some(i) => i, None => 0 } }
"#,
            "",
        ),
        (
            r#"fn run() -> Int { let x = Some(4); match x { Some(i) if i > 1 => i, _ => 0 } }
"#,
            "",
        ),
        ("fn run() -> Int { match 4 { 2 => 3, _ => 7 } }", ""),
        (
            "fn run() -> Int { match true { true => 3, false => 5 } }",
            "",
        ),
        (
            "fn run() -> Result[Int, String] effects { Console } { defer { println(1) }; errdefer { println(2) }; let r: Result[Int, String] = Err(\"bad\"); let x = r?; Ok(x) }",
            "",
        ),
        (
            "fn run() -> Int { let mut a = 0; for i in 0..<4 { if i == 1 { continue }; a += i }; a }",
            "",
        ),
        (
            "fn run() -> Int { let mut a = 0; for i in 0..=4 { a += i }; a }",
            "",
        ),
        (
            "fn run() -> Int { let mut a = 0; for i in [1, 2] { a += i }; a }",
            "",
        ),
        (include_str!("../../../examples/hello.shiki"), ""),
        (
            "fn run() -> Int effects { Console } { defer { println(1) }; errdefer { println(2) }; 4 / 0 }",
            "",
        ),
        (
            "fn run() -> Int effects { Console } { defer { println(1) }; defer { println(2) }; return 8 }",
            "",
        ),
        ("fn run() -> Int requires true ensures result > 0 { 0 }", ""),
        ("fn run() -> Int requires false { 1 }", ""),
        ("fn run() -> Int { 6 * 7 - 11 / 2 + 3 % 2 }", ""),
        ("fn run() -> Int { 4 / 0 }", ""),
        ("fn run() -> Bool { false && 1 / 0 > 0 || !false }", ""),
        (
            "fn run() -> Int { let mut a = 0; while a < 5 { a += 1 }; if a == 5 { a } else { -a } }",
            "",
        ),
        ("fn id[T](x: T) -> T { x }\nfn run() -> Int { id(42) }", ""),
        ("fn run() effects { Console } { println(\"hi\") }", ""),
        ("fn run() -> Int { [1, 2].push(3)[1] }", ""),
        ("fn run() -> Int { (\"a\" + \"b\").byte_len() }", ""),
        (
            "fn id[T](x: T) -> T { x }\nfn run() -> Int { id[Int](42) }",
            "",
        ),
        (
            "struct P { n: Int }\nimpl P { fn of(n: Int) -> P { P { n: n } } }\nfn run() -> Int { P.of(3).n }",
            "",
        ),
        (
            "struct P { n: Int }\nfn read(p: Option[P]) -> Option[Int] { Some(p?.n) }\nfn run() -> Int { match read(Some(P { n: 4 })) { Some(n) => n, None => 0 } }",
            "",
        ),
        (
            "fn run() -> F64 { let t = Tensor[F32, 2]([1.0, 2.0]); (t * t).sum() }",
            "",
        ),
        (FLOAT, ""),
        (SQRT, ""),
        (ALPHA, ""),
        (
            "fn run() -> Bool { 'λ'.is_xid_start() && '_'.is_xid_continue() }",
            "",
        ),
        (UPPER, ""),
        (CHAR, ""),
        (
            "import math\nfn run() -> Int { math.inc(1) }",
            "module math\npub fn inc(x: Int) -> Int { x + 1 }",
        ),
    ];
    let dir = tempfile::tempdir().unwrap();
    for file in
        std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../compiler")).unwrap()
    {
        let path = file.unwrap().path();
        if path.extension().is_some_and(|e| e == "shiki") && !path.ends_with("main.shiki") {
            std::fs::copy(&path, dir.path().join(path.file_name().unwrap())).unwrap();
        }
    }
    // Rust strict lowering rejects these trait, operator and ghost cases.
    // Require both verifiers and pin the result of executing each extension.
    let extensions = [
        (
            r#"fn run() -> Int { let mut n = 0; for (i, c) in "aλ雪🌍".char_byte_indices() { if c.is_xid_start() { n += i } }; n }"#,
            "Ok(Int(4))",
        ),
        (
            r#"fn run() -> Int { let mut n = 0; for ch in "aλ雪🌍".chars() { n += 1 }; n }"#,
            "Ok(Int(4))",
        ),
        (
            "trait Base { fn base(self: Self) -> Int }\ntrait Sub: Base { fn inc(self: Self) -> Int { self.base() + 1 } }\nimpl Base for Int { fn base(self: Self) -> Int { self } }\nimpl Sub for Int {}\nfn run() -> Int { 2.inc() }",
            "Ok(Int(3))",
        ),
        (
            "@derive(Eq)\nstruct V { x: Int }\nfn run() -> Bool { V { x: 2 } == V { x: 2 } }",
            "Ok(Bool(true))",
        ),
        ("fn run() -> Int { let a = 2; (a << 1) | 1 }", "Ok(Int(5))"),
        (
            "fn shift(x: Int, n: Int) -> Int { (x << 0) >> 63 } fn run() -> Int { shift(-1, 0) }",
            "Ok(Int(-1))",
        ),
        (
            "fn shift(x: Int, n: Int) -> Int { (x << n) + (x >> 64) + (x << -1) } fn run() -> Int { 0 }",
            "Ok(Int(0))",
        ),
        (
            "@derive(Display)\nstruct V { x: Int }\nfn run() -> String { V { x: 2 }.to_string() }",
            "Ok(\"V { x: 2 }\")",
        ),
        (
            r#"struct V { x: Int }
impl Add for V {
  type Output = Int
  fn add(self: Self, rhs: Self) -> Int { self.x + rhs.x }
}
fn run() -> Int { V { x: 1 } + V { x: 2 } }
"#,
            "Ok(Int(3))",
        ),
        (
            r#"ghost fn valid(x: Int) -> Bool { x > 0 }
fn run() -> Int requires valid(0) { 1 }
"#,
            "Ok(Int(1))",
        ),
    ];
    let mut driver = String::from("module driver\nimport lower\nfn main() effects { Console } {\n");
    for (source, dep) in cases {
        driver.push_str(&format!("  print(lower.describe([(\"@\", {source:?}), (\"math\", {dep:?})]))\n  println(\"--\")\n"));
    }
    let specialized = [
        "enum Pick { A(Int, Int), B(Int, Int) }\nfn run() -> Int { let Pick.A(x, y) | Pick.B(y, x) = Pick.B(2, 4); x * 10 + y }",
        include_str!("selfhost/nat.shiki"),
        include_str!("selfhost/coalesce.shiki"),
        include_str!("selfhost/patterns.shiki"),
        include_str!("selfhost/guards.shiki"),
        "enum Void {}\nstruct Empty { value: Void }\nfn absurd(e: Empty) -> Int { match e {} }",
    ];
    for source in specialized
        .into_iter()
        .chain(extensions.map(|(source, _)| source))
    {
        driver.push_str(&format!(
            "  print(lower.describe([(\"@\", {source:?})]))\n  println(\"--\")\n"
        ));
    }
    driver.push_str("  print(lower.describe([(\"@\", \"fn run(x: U8) -> U8 { x }\")]))\n}\n");
    let path = dir.path().join("driver.shiki");
    std::fs::write(&path, driver).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .arg("run")
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    let dumps = text.split_terminator("--\n").collect::<Vec<_>>();
    assert_eq!(
        dumps.len(),
        cases.len() + specialized.len() + extensions.len() + 1
    );
    let rejection = dumps.last().unwrap();
    assert!(
        rejection.starts_with("! SHK-B001 ") && rejection.lines().count() == 1,
        "{rejection}"
    );
    let (specialized, extra) = dumps[cases.len()..].split_at(specialized.len());
    let [binding, nat, coalesce, patterns, guards, empty] = specialized else {
        unreachable!()
    };
    let verified = |text: &str| {
        assert!(!text.starts_with('!'), "{text}");
        let p = read::read(text);
        ir::verify(&p).unwrap();
        p
    };
    assert_eq!(run(&verified(binding), "run").1, "Ok(Int(42))");
    verified(guards);
    // An empty match still covers all values of an uninhabited product.
    let program = verified(empty);
    assert!(matches!(
        program.functions[0].blocks[0]
            .terminator
            .as_ref()
            .unwrap()
            .kind,
        ir::core::Exit::Unreachable
    ));
    // Both explicit and inferred [1, 2] calls share one instance. The
    // forwarded [2, 1] argument must specialize the entire signature.
    let dims = verified(nat)
        .functions
        .iter()
        .filter(|f| f.signature.item.name == "same")
        .map(|f| {
            assert_eq!(f.signature.params[0].ty, f.signature.result);
            let ir::IrTy::Tensor(_, dims) = &f.signature.result else {
                panic!()
            };
            dims.clone()
        })
        .collect::<Vec<_>>();
    assert_eq!(dims, [vec![1, 2], vec![2, 1]]);
    let mut preserved = 0;
    let mut unwrapped = 0;
    for b in &verified(coalesce)
        .functions
        .iter()
        .find(|f| f.signature.item.name == "main")
        .unwrap()
        .blocks
    {
        if let ir::core::Exit::Switch {
            value,
            cases,
            default,
        } = &b.terminator.as_ref().unwrap().kind
        {
            if let Some(edge) = default {
                assert_eq!(cases.len(), 1);
                assert_eq!(cases[0].variant.0, 0);
                assert_eq!(edge.args, [*value]);
                preserved += 1;
            } else {
                assert_eq!(cases.len(), 2);
                unwrapped += 1;
            }
        }
    }
    assert_eq!((preserved, unwrapped), (2, 3));
    // The struct still projects in pattern order. The named variant
    // receives its fields directly from the switch in declaration order.
    let program = verified(patterns);
    let pick = program
        .functions
        .iter()
        .find(|f| f.signature.item.name == "pick")
        .unwrap();
    let fields = pick
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter_map(|i| {
            if let ir::core::Op::Field(_, index) = i.op {
                Some((index.0, i.result.ty.clone()))
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(fields, [(1, ir::IrTy::String), (0, ir::IrTy::Int)]);
    let named = pick
        .blocks
        .iter()
        .find_map(|b| {
            let ir::core::Exit::Switch { cases, .. } = &b.terminator.as_ref()?.kind else {
                return None;
            };
            cases.iter().find(|c| c.variant.0 == 1)
        })
        .unwrap();
    let params = &pick.blocks[named.edge.target.0].params;
    assert_eq!(params[0].ty, ir::IrTy::Int);
    assert_eq!(params[1].ty, ir::IrTy::String);
    // A reversed pattern binds the suffix to text and guards on id.
    let output = run(&program, "main").0;
    assert!(output.contains("雪") && output.contains("短"), "{output}");
    for ((source, want), text) in extensions.into_iter().zip(extra) {
        let ast = shiki_syntax::parse(source).unwrap();
        let checked = shiki_interpreter::check(&ast).unwrap();
        assert!(ir::lower_checked_to_core(&checked).is_err());
        if source.starts_with("fn shift(") {
            let guards = if source.contains("<< n") { 3 } else { 0 };
            assert_eq!(text.matches("trap \"SHK-R001\"").count(), guards, "{text}");
        }
        let program = read::read(text);
        assert_eq!(run(&program, "run").1, want, "{source}");
    }
    let mut executed = 0;
    let mut bad = vec![];
    for ((source, dep), actual) in cases.into_iter().zip(dumps) {
        let ast = shiki_syntax::load(source, |_, _| Ok(dep.into())).unwrap();
        let checked = shiki_interpreter::check(&ast).unwrap();
        let rust = if source.contains("assert false") {
            ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap()
        } else {
            ir::lower_checked_to_core(&checked).unwrap()
        };
        let expected = ir::dump_core(&rust);
        if actual != expected {
            bad.push(format!("{source}\nexpected {expected}got {actual}"));
            continue;
        }
        let shiki = read::read(actual);
        let entry = if source.contains("fn main(") {
            "main"
        } else if dep.is_empty() {
            "run"
        } else {
            "@::run"
        };
        // A dyn value in an aggregate still needs a second register.
        if matches!(source, DYN_FIELDS | DYN_ARRAY) {
            for p in [&rust, &shiki] {
                let verified = ir::verify(p).unwrap();
                assert_eq!(ir::compile(&verified).err().unwrap().feature, "type");
            }
            continue;
        }
        executed += 1;
        assert_eq!(run(&rust, entry), run(&shiki, entry), "{source}");
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
    eprintln!(
        "{} exact dumps, {executed} paired CoreVm executions, {} additional VM expectations",
        cases.len(),
        extensions.len()
    );
}

#[test]
fn checked_forms_outside_rust_core() {
    for (source, feature) in [
        (
            "struct Box[T] { v: T }\nimpl[T] Box[T] { fn of(v: T) -> Box[T] { Box { v: v } } }\nfn run() -> Int { Box[Int].of(3).v }",
            "generic inherent impl",
        ),
        (
            "struct P { n: Int }\nfn run() -> Int { let p = Some(P { n: 4 }); p?.n ?? 0 }",
            "rewrite",
        ),
    ] {
        let ast = shiki_syntax::parse(source).unwrap();
        let checked = shiki_interpreter::check(&ast).unwrap();
        let unsupported = ir::lower_checked_to_core(&checked).err().unwrap();
        assert_eq!(unsupported.feature, feature);
    }
}

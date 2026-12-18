//! The native direct path for `Result[Struct, String]`, `Option[Struct]`,
//! structs and enums (#257, ADR 0250). These tests read what
//! `shiki build --target native --explain` reports through the library,
//! without a Rust toolchain; `tests/backends.rs` builds the same programs
//! and compares them with the interpreter on native and WASM.

/// The program's lowering for `--target native`, or the first construct
/// that keeps it on the full runtime: its source text and the reason.
fn lower(input: &str) -> Result<String, (String, String)> {
    let program = shiki_syntax::parse(input).unwrap();
    let checked = shiki_interpreter::check(&program).unwrap();
    if let Some((span, why)) = checked.explain_native().unwrap() {
        return Err((input[span.start..span.end].to_owned(), why));
    }
    let (code, _) = checked.lower_native().unwrap();
    // The full runtime carries the interpreter's library; the direct path
    // never does.
    assert!(!code.contains("mod science"), "{input}");
    Ok(code)
}

/// The kind of program #257 reported: a function returning
/// `Result[CustomStruct, String]` with `?`.
const PARSE_RECORDS: &str = r#"struct Entry { key: String, amount: Int }

fn parse(line: String) -> Result[Entry, String] {
  let parts = line.split("=")
  if parts.len() != 2 {
    return Err(format("expected key=amount, found {}", line))
  }
  let amount = parts[1].trim().to_int().ok_or("amount is not a number")?
  Ok(Entry { key: parts[0].trim(), amount: amount })
}

fn total(lines: Array[String]) -> Result[Int, String] {
  let mut sum = 0
  for line in lines {
    sum += parse(line)?.amount
  }
  Ok(sum)
}

fn main() -> Result[Unit, String] effects { Console } {
  println(total(["a = 1", "b = 2"])?)
  println(parse("c"))
  Ok(())
}
"#;

const OPTION_STRUCTS: &str = r#"struct P { x: F64, y: F64 }
impl P {
  fn norm(self: Self) -> F64 { (self.x * self.x + self.y * self.y).sqrt() }
}

fn nearest(ps: Array[P], limit: F64) -> Option[P] {
  let mut best: Option[P] = None
  for p in ps {
    let closer = match best {
      Some(b) => p.norm() < b.norm(),
      None => true,
    }
    if p.norm() <= limit && closer { best = Some(p) }
  }
  best
}

fn nearest_x(ps: Array[P]) -> Option[F64] {
  let p = nearest(ps, 10.0)?
  Some(p.x)
}

fn main() effects { Console } {
  let ps = [P { x: 3.0, y: 4.0 }, P { x: 1.0, y: 0.0 }]
  println(nearest(ps, 2.0).map(fn(p) { p.x }).unwrap_or(-1.0))
  println(nearest(ps, 0.5))
  println(nearest_x(ps))
}
"#;

const ENUM_ERRORS: &str = r#"enum Error { Empty, Bad { line: Int, text: String } }
struct Row { id: Int, name: String }

fn row(n: Int, text: String) -> Result[Row, Error] {
  if text.is_empty() { return Err(Error.Empty) }
  match text.to_int() {
    Some(id) => Ok(Row { id: id, name: text }),
    None => Err(Error.Bad { line: n, text: text }),
  }
}

impl Error {
  fn code(self: Self) -> Int {
    match self {
      Error.Empty => 1,
      Error.Bad { line, .. } => 100 + line,
    }
  }
}

fn main() -> Result[Unit, Error] effects { Console } {
  let r = row(1, "7")?
  println(r)
  println(row(2, "x").map_err(fn(e) { e.code() }))
  assert row(3, "") == Err(Error.Empty)
  let _ = row(4, "y")?
  Ok(())
}
"#;

#[test]
fn results_options_and_enums_stay_on_the_direct_path() {
    for program in [
        PARSE_RECORDS,
        OPTION_STRUCTS,
        ENUM_ERRORS,
        include_str!("../../../tests/conformance/direct-enums.shiki"),
        include_str!("../../../tests/conformance/direct-results.shiki"),
    ] {
        assert!(lower(program).is_ok(), "{program}: {:?}", lower(program));
    }
}

/// An enum is a Rust enum whose hidden first variant is the value a move
/// leaves behind; variants are built and matched by position.
#[test]
fn enums_lower_to_rust_enums() {
    let code = lower(
        "enum Shape { Circle(F64), Rect { w: F64, h: F64 }, Empty }\nfn main() effects { Console } {\n  let s = Shape.Rect { w: 1.0, h: 2.0 }\n  match s {\n    Shape.Rect { w, .. } => println(w),\n    _ => println(Shape.Empty),\n  }\n}\n",
    )
    .unwrap();
    assert!(
        code.contains("#[derive(Clone,PartialEq,Default)] enum Enum0 {#[default] Moved,V0(f64),V1((f64,f64,)),V2(),}"),
        "{code}"
    );
    assert!(code.contains("Enum0::V1({let a1="), "{code}");
}

#[test]
fn explain_names_what_still_keeps_the_full_runtime() {
    let cases = [
        // A type that contains itself could nest without bound.
        (
            "enum L { Nil, Cons(Int, Array[L]) }\nfn first(l: L) -> Int { 0 }\nfn main() { let _ = first(L.Nil) }",
            ("l", "a parameter of type L"),
        ),
        // Generic enums and affine enums keep the full runtime.
        (
            "enum Tree[T] { Leaf, Node(T) }\nfn main() effects { Console } {\n  let t: Tree[Int] = Tree.Node(3)\n  println(t)\n}",
            ("Tree.Node(3)", "a value of type Tree[Int]"),
        ),
        (
            "affine enum Door { Open(Int), Shut }\nfn main() effects { Console } {\n  let d = Door.Open(1)\n  match d { Door.Open(n) => println(n), Door.Shut => println(0) }\n}",
            ("Door.Open(1)", "a value of type Door"),
        ),
        // A variant constructor passed as a function value.
        (
            "enum Shape { Circle(F64), Empty }\nfn main() effects { Console } {\n  println([1.0].iter().map(Shape.Circle).collect())\n}",
            ("Shape.Circle", "a value of type fn(F64) -> Shape"),
        ),
        // A comparison through a derived standard trait.
        (
            "@derive(Eq, Hash, Ord)\nenum Level { Low, High }\nfn main() effects { Console } {\n  println(Level.Low < Level.High)\n}",
            ("Level.Low < Level.High", "standard traits"),
        ),
        // Methods outside the direct subset name themselves.
        (
            "fn main() effects { Console } {\n  let a: Option[Int] = Some(1)\n  println(a.zip(Some(2)))\n}",
            ("a.zip(Some(2))", "the method 'zip' on Option[Int]"),
        ),
    ];
    for (program, (text, why)) in cases {
        assert_eq!(
            lower(program).err(),
            Some((text.to_owned(), why.to_owned())),
            "{program}"
        );
    }
}

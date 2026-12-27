//! Pure generators can trace their cleanups with dbg! even when the first
//! trap would otherwise mask a second assertion failure.
pub const FAILURES: &[(&str, &str)] = &[
    (
        "abandon",
        r#"generator fn source() -> Iterator[Int] {
  defer { dbg!() }
  errdefer { assert false }
  yield 0
}
fn fail(propagate: Bool) -> Result[Int, String] effects { Console } {
  errdefer { println("caller") }
  for x in source() {
    errdefer { println("consumer") }
    if propagate {
      let r: Result[Int, String] = Err("propagated")
      let _ = r?
    }
    return Err("returned")
  }
  Ok(0)
}
fn main() effects { Console } {
  println(fail(false))
  println(fail(true))
}
"#,
    ),
    (
        "consumer",
        r#"generator fn source() -> Iterator[Int] {
  errdefer { dbg!() }
  defer { dbg!() }
  yield 0
  let _ = 1 / 0
}
fn main() effects { Console } {
  errdefer { println("caller") }
  for x in source() {
    errdefer { println("consumer") }
    println(1 / x)
  }
}
"#,
    ),
    (
        "producer",
        r#"generator fn source() -> Iterator[Int] {
  errdefer { dbg!() }
  defer { dbg!() }
  yield 1
  let _ = 1 / 0
}
fn main() effects { Console } {
  errdefer { println("caller") }
  for x in source() { println(1 / x) }
}
"#,
    ),
    (
        "outer",
        r#"generator fn source() -> Iterator[Int] {
  errdefer { dbg!() }
  defer { dbg!() }
  yield 0
}
generator fn outer() -> Iterator[Int] {
  errdefer { dbg!() }
  for x in source() {
    yield 1 / x
  }
}
fn main() effects { Console } {
  errdefer { println("caller") }
  println(outer().sum())
}
"#,
    ),
];

// Both defer blocks have arena index 4 and zero visible locals. The first
// division installs a consumer handler. The second needs the producer one.
pub const MAIN: &str = r#"import gen
fn main() effects { Console } {
  for _ in gen.values() {
    defer { println("consumer cleanup") }
    let _ = 1 / 1
  }
}
"#;
pub const GEN: &str = r#"module gen
pub generator fn values() -> Iterator[Int] {
  yield 0
  defer { dbg!() }
  let _ = 1 / 0
}
"#;

pub const NESTED: &[(&str, &str)] = &[
    (
        "nested",
        include_str!("../fixtures/iterator_fusion/nested.shiki"),
    ),
    (
        "literals",
        include_str!("../fixtures/iterator_fusion/literals.shiki"),
    ),
];

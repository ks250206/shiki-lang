//! Struct of arrays (ADR 0109): checker rules, value semantics, traps and
//! the column bridge to std.data and std.columnar.

use std::io::ErrorKind;

use shiki_interpreter::check;
use shiki_syntax::{Diagnostic, Fallible, load};

const GEO: &str = "pub struct Point { pub x: Int, y: Int }";

fn run(src: &str) -> Fallible<String> {
    let program = load(src, |name, _| {
        if name == "geo" {
            Ok(GEO.into())
        } else {
            Err(ErrorKind::NotFound.into())
        }
    })?;
    let mut output = vec![];
    check(&program)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

fn fails(src: &str) -> Diagnostic {
    run(src).unwrap_err()
}

fn reject(src: &str, code: &str, message: &str) {
    let err = fails(src);
    assert_eq!(err.code, code, "{src}: {err:?}");
    assert!(err.message.contains(message), "{src}: {err:?}");
}

const ROWS: &str = "struct P { x: F64, id: Int }\n";

#[test]
fn row_types_must_be_plain_structs() {
    for (ty, found) in [
        ("Int", "Int"),
        ("(Int, F64)", "(Int, F64)"),
        ("Option[P]", "Option[P]"),
        ("Array[P]", "Array[P]"),
        ("Shape", "Shape"),
        ("Soa[P]", "Soa[P]"),
    ] {
        let src = format!(
            "{ROWS}enum Shape {{ Dot, Line(Int) }}\nfn f(xs: Soa[{ty}]) -> Int {{ xs.len() }}\nfn main() {{}}"
        );
        reject(
            &src,
            "SHK-T001",
            &format!("T must be a struct, found {found}"),
        );
    }
    // A type parameter cannot promise a struct either.
    reject(
        "fn f[T](xs: Soa[T]) -> Int { xs.len() }\nfn main() {}",
        "SHK-T001",
        "T must be a struct, found T",
    );
    // Annotations inside bodies and constructor results are checked too.
    reject(
        "fn main() { let xs: Soa[Int] = Soa.new()\n assert xs.is_empty() }",
        "SHK-T001",
        "found Int",
    );
    reject(
        "fn main() { let xs = Soa.from_array([1, 2])\n assert xs.len() == 2 }",
        "SHK-T001",
        "found Int",
    );
}

#[test]
fn affine_and_invariant_rows_are_guarded() {
    // An affine row would be duplicated by column reads.
    reject(
        "affine struct Handle { id: Int }\nfn main() { let xs: Soa[Handle] = Soa.new()\n assert xs.is_empty() }",
        "SHK-T013",
        "Handle is affine",
    );
    // Column writes and from_columns would skip a struct invariant.
    let guarded = "struct Pos { x: Int, invariant x >= 0 }\n";
    reject(
        &format!(
            "{guarded}fn main() {{ let mut xs = Soa.from_array([Pos.try_from(1).unwrap()])\n xs.x = [-1] }}"
        ),
        "SHK-T012",
        "a column write skips the invariant of Pos",
    );
    reject(
        &format!(
            "{guarded}fn main() {{ let xs = Soa.from_columns(Pos {{ x: [-1] }})\n assert xs.len() == 1 }}"
        ),
        "SHK-T012",
        "columns cannot be checked by the invariant of Pos",
    );
}

#[test]
fn from_columns_takes_a_struct_literal_of_columns() {
    reject(
        &format!(
            "{ROWS}fn main() {{ let p = P {{ x: 1.0, id: 1 }}\n let xs = Soa.from_columns(p)\n assert xs.len() == 1 }}"
        ),
        "SHK-T001",
        "Soa.from_columns expects a struct literal",
    );
    reject(
        &format!(
            "{ROWS}fn main() {{ let xs = Soa.from_columns(P {{ x: [1.0] }})\n assert xs.len() == 1 }}"
        ),
        "SHK-T002",
        "missing column 'id'",
    );
    reject(
        &format!(
            "{ROWS}fn main() {{ let xs = Soa.from_columns(P {{ x: 1.0, id: [1] }})\n assert xs.len() == 1 }}"
        ),
        "SHK-T001",
        "expected Array[F64], found F64",
    );
    // Columns and rows are typed like the struct's fields.
    reject(
        &format!(
            "{ROWS}fn main() {{ let xs: Soa[P] = Soa.new()\n let ys = xs.push(P {{ x: 1.0, id: 1 }})\n let zs: Array[Int] = ys.x\n assert zs.len() == 1 }}"
        ),
        "SHK-T001",
        "expected Int, found F64",
    );
    let err = fails(&format!(
        "{ROWS}fn main() {{ let mut xs: Soa[P] = Soa.new()\n xs.id = [1.5] }}"
    ));
    assert_eq!(err.code, "SHK-T001", "{err:?}");
    let err = fails(&format!(
        "{ROWS}fn main() {{ let xs: Soa[P] = Soa.new()\n assert xs.mass.len() == 0 }}"
    ));
    assert!(err.message.contains("mass"), "{err:?}");
}

#[test]
fn a_user_struct_named_soa_takes_precedence() {
    // Soa is not in the Edition 2026 prelude, so user code keeps the name.
    assert_eq!(
        run(r#"
struct Soa { new: Int }
fn make(n: Int) -> Soa { Soa { new: n } }
fn main() effects { Console } { println(make(3).new) }
"#)
        .unwrap(),
        "3\n"
    );
    let err = fails("fn main() { let xs = Soa.nope() }");
    assert!(err.message.contains("Soa"), "{err:?}");
}

#[test]
fn private_fields_stay_private_in_columns() {
    let err = fails(
        "import geo\nfn main() { let xs = Soa.from_columns(geo.Point { x: [1], y: [2] })\n assert xs.len() == 1 }",
    );
    assert_eq!(err.code, "SHK-N004", "{err:?}");
}

#[test]
fn writes_copy_one_column_and_keep_snapshots() {
    assert_eq!(
        run(&format!(
            r#"{ROWS}
fn bump(xs: Soa[P]) -> Soa[P] {{
  let mut ys = xs
  ys.id[0] += 1
  ys
}}
fn main() effects {{ Console }} {{
  let a = Soa.from_array([P {{ x: 1.0, id: 1 }}, P {{ x: 2.0, id: 2 }}])
  let b = bump(a)
  let mut c = b
  c[1] = P {{ x: 9.0, id: 9 }}
  c.x = c.x.scale(2.0)
  println((a, b.id, c))
  println((a == b, a.x == b.x, c.get(1), c.get(2)))
  let mut d = c
  let first = d.pop()
  d = d.push(P {{ x: 0.5, id: 5 }})
  println((first, d.to_array(), c.len()))
}}
"#
        ))
        .unwrap(),
        "(Soa[P { id: 1, x: 1 }, P { id: 2, x: 2 }], [2, 2], Soa[P { id: 2, x: 2 }, P { id: 9, x: 18 }])\n\
         (false, true, Some(P { id: 9, x: 18 }), None)\n\
         (Some((P { id: 9, x: 18 }, Soa[P { id: 2, x: 2 }])), [P { id: 2, x: 2 }, P { id: 9, x: 18 }, P { id: 5, x: 0.5 }], 2)\n"
    );
}

#[test]
fn numeric_loops_write_columns_without_touching_snapshots() {
    // The interpreter's numeric loops move a packed column out of its Soa;
    // an alias taken before or inside the loop must keep the old values.
    assert_eq!(
        run(&format!(
            r#"{ROWS}
fn main() effects {{ Console }} {{
  let mut g = Soa.from_columns(P {{ x: [1.0, 2.0, 3.0], id: [1, 2, 3] }})
  let before = g
  let mut copies = [0.0]
  for i in 0..<g.x.len() {{
    let old = g.x
    g.x[i] = g.x[i] * 10.0
    g.id[i] += i
    copies = copies.push(old[i] + g.x[i])
  }}
  println((g, before, copies))
}}
"#
        ))
        .unwrap(),
        "(Soa[P { id: 1, x: 10 }, P { id: 3, x: 20 }, P { id: 5, x: 30 }], Soa[P { id: 1, x: 1 }, P { id: 2, x: 2 }, P { id: 3, x: 3 }], [0, 11, 22, 33])\n"
    );
}

#[test]
fn bounds_lengths_and_capacities_trap() {
    for (body, message) in [
        ("println(xs[2])", "index 2 out of bounds for length 2"),
        ("xs[-1] = xs[0]", "index -1 out of bounds for length 2"),
        (
            "xs.x = [1.0]",
            "column 'x' has length 1, but the struct of arrays has 2 rows",
        ),
        ("xs.id[2] = 1", "index 2 out of bounds for length 2"),
        (
            "let e: Soa[P] = Soa.with_capacity(-1)\n println(e)",
            "invalid capacity -1",
        ),
        (
            "let e = Soa.from_columns(P { x: [1.0], id: [1, 2] })\n println(e)",
            "column 'x' has length 1, but column 'id' has length 2",
        ),
    ] {
        let src = format!(
            "{ROWS}fn main() effects {{ Console }} {{\n let mut xs = Soa.from_array([P {{ x: 1.0, id: 1 }}, P {{ x: 2.0, id: 2 }}])\n {body}\n}}"
        );
        let err = fails(&src);
        assert_eq!(err.code, "SHK-R007", "{src}: {err:?}");
        assert!(err.message.contains(message), "{src}: {err:?}");
    }
}

#[test]
fn columns_bridge_to_data_frames_and_parquet() {
    let src = r#"
import std.data as data
import std.columnar as columnar

struct Reading { sensor: String, t: F64, value: F64, ok: Bool }

fn to_frame(rs: Soa[Reading]) -> Result[data.DataFrame, String] {
  data.frame([
    data.Strings(data.series("sensor", rs.sensor)),
    data.Floats(data.series("t", rs.t)),
    data.Floats(data.series("value", rs.value)),
    data.Bools(data.series("ok", rs.ok)),
  ])
}

fn from_frame(df: data.DataFrame) -> Result[Soa[Reading], String] {
  Ok(Soa.from_columns(Reading {
    sensor: df.string_values("sensor")?,
    t: df.float_values("t")?,
    value: df.float_values("value")?,
    ok: df.bool_values("ok")?,
  }))
}

fn main() -> Result[Unit, String] effects { Console } {
  let df = data.read_csv("sensor,t,value,ok\na,0.0,1.5,true\nb,0.5,2.5,false\na,1.0,3.5,true\n")?
  let rs = from_frame(df)?
  println(rs.value.add_scaled(2.0, rs.t))
  let back = to_frame(rs)?
  print(back.to_csv()?)
  let again = from_frame(columnar.from_parquet(columnar.to_parquet(back)?)?)?
  println(again == rs)
  Ok(())
}
"#;
    assert_eq!(
        run(src).unwrap(),
        "[1.5, 3.5, 5.5]\nsensor,t,value,ok\r\na,0.0,1.5,true\r\nb,0.5,2.5,false\r\na,1.0,3.5,true\r\ntrue\n"
    );
}

#[test]
fn in_place_column_writes_and_large_capacity_and_object_keys() {
    // Uniquely owned `xs[i].x = ...` and `xs.x[i] = ...` outside the numeric
    // fast path update the column buffer in place while preserving COW when
    // aliased.
    let src = r#"
struct Row { name: String, x: Int }
fn main() effects { Console } {
  let mut xs: Soa[Row] = Soa.with_capacity(5000000000)
  for i in 0..<2000 { xs = xs.push(Row { name: "a", x: i }) }
  for i in 0..<2000 { xs[i].x = i + 1 }
  let snap = xs
  xs[0].x = 999
  xs.x[1] = 888
  println((xs[0].x, xs[1].x, xs[1999].x, snap[0].x, snap[1].x))
}
"#;
    assert_eq!(run(src).unwrap(), "(999, 888, 2000, 1, 2)\n");
}

#[test]
fn unique_soa_push_and_pop_through_helper_reuse_storage() {
    let src = r#"
struct P { x: Int, y: F64 }
fn append(xs: Soa[P], p: P) -> Soa[P] { xs.push(p) }
fn main() effects { Console } {
  let mut xs: Soa[P] = Soa.new()
  for i in 0..<10000 { xs = append(xs, P { x: i, y: i.to_f64() }) }
  let snap = xs
  let Some((_, shorter)) = xs.pop() else { return }
  println((xs.len(), snap.len(), shorter.len(), shorter[9998].x, snap[9999].x))
}
"#;
    assert_eq!(run(src).unwrap(), "(10000, 10000, 9999, 9998, 9999)\n");
}

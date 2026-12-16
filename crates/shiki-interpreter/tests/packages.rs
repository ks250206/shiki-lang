use shiki_interpreter::check;
use shiki_syntax::{Fallible, load};
use std::collections::HashSet;

fn run(entry: &str, modules: &[(&str, &str)]) -> Fallible<String> {
    let mut visited = HashSet::new();
    let program = load(entry, |path, id| {
        assert!(visited.insert(path.to_owned()), "loaded {path} twice");
        assert_eq!(visited.len(), id);
        modules
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, source)| source.to_string())
            .ok_or(std::io::ErrorKind::NotFound.into())
    })?;
    let mut out = vec![];
    check(&program)?.run(&mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

#[test]
fn diamond_imports_and_closure_scopes() {
    let entry = "import left\nimport right as r\nfn main() effects { Console } { println(left.go() + r.go()) }";
    let branch = "import math.common\nfn inc(x: Int) -> Int { x+1 }
        pub fn go() -> Int {
          let inc = fn(n: Int) { n * 3 }
          inc(common.seven())
        }";
    assert_eq!(
        run(
            entry,
            &[
                ("left", branch),
                ("right", branch),
                ("math.common", "pub fn seven() -> Int { 7 }")
            ]
        )
        .unwrap(),
        "42\n"
    );
}

#[test]
fn module_resolution_errors() {
    let entry = "import a\nfn main() {}";
    for (a, code) in [
        ("import a", "SHK-I003"),
        ("import b", "SHK-I003"),
        ("module wrong", "SHK-I002"),
        ("import missing", "SHK-I002"),
        ("import b\nimport b", "SHK-N002"),
        ("fn bad() -> Int { true }", "SHK-T001"),
        ("fn bad() { ¥ }", "SHK-L001"),
    ] {
        let err = run(entry, &[("a", a), ("b", "import a")]).unwrap_err();
        assert_eq!(err.code, code, "{a}: {err:?}");
        assert_eq!(
            err.span.file,
            if a == "module wrong" {
                0
            } else if a == "import b" {
                2
            } else {
                1
            },
            "{a}"
        );
    }
}

#[test]
fn private_names_and_members() {
    let lib = "pub struct Box { n: Int }
        impl Box { fn hidden(self: Self) -> Int { self.n } }
        fn private() {}
        pub fn make() -> Box { Box { n: 42 } }";
    for expr in [
        "a.private()",
        "a.make().n",
        "a.make().hidden()",
        "a.Box { n: 1 }",
    ] {
        let src = format!("import a\nfn main() {{ {expr}; }}");
        assert_eq!(
            run(&src, &[("a", lib)]).unwrap_err().code,
            "SHK-N004",
            "{expr}"
        );
    }
}

#[test]
fn imported_trait_enum_and_forwarded_bound() {
    let entry = "import api\nimport shapes as s
        fn measure[T: api.Area](x: T) -> Int { x.area() }
        fn forward[U: api.Area](x: U) -> Int { measure(x) }
        fn main() effects { Console } {
          let shape: s.Shape = s.Shape.Square(6)
          println(forward(shape))
          println(match shape { s.Square(n) => n, s.Empty => 0 })
        }";
    let shapes = "import api
        pub enum Shape { Square(Int), Empty }
        impl api.Area for Shape {
          fn area(self: Self) -> Int { match self { Square(n) => n*n, Empty => 0 } }
        }";
    let api = "pub trait Area { fn area(self: Self) -> Int }";
    assert_eq!(
        run(entry, &[("api", api), ("shapes", shapes)]).unwrap(),
        "36\n6\n"
    );
}

#[test]
fn method_signatures_and_bounds_are_nominal() {
    let base = "struct A {} trait T { fn copy(self: Self) -> Self }
        fn copy[X: T](x: X) -> X { x.copy() }";
    for bad in [
        "impl T for A {}",
        "impl T for A { fn copy(self: Self) -> Bool { false } }",
        "impl T for A { fn copy(self: Self) -> Self effects { Console } { self } }",
        "impl T for A { fn copy(x: Self) -> Self { x } }",
        "impl A { fn copy(self: Self) -> Self { self } } fn main() { copy(A {}); }",
        "fn main() { let f: fn(Int) -> Int = copy; f(1); }",
        "fn forward[B](b: B) -> B { copy(b) }",
        "impl T for A { fn copy(self: Self) -> Self { self } } impl T for A {}",
        "impl A { fn x(self: Self) {} fn x(self: Self) {} }",
        "impl T for Int {}",
    ] {
        let src = format!("{base} {bad}");
        assert_eq!(run(&src, &[]).unwrap_err().code, "SHK-T007", "{bad}");
    }
}

#[test]
fn method_bodies_and_effects_are_checked() {
    for (body, code) in [
        ("impl S { fn a(self: Self) -> Int { false } }", "SHK-T001"),
        (
            "impl S { fn a(self: Self) effects { Console } {} } fn main() { S {}.a() }",
            "SHK-E001",
        ),
        (
            "trait T { fn a(self: Self) effects { Console } } fn f[X: T](x: X) { x.a() }",
            "SHK-E001",
        ),
    ] {
        assert_eq!(
            run(&format!("struct S {{}} {body}"), &[]).unwrap_err().code,
            code
        );
    }
}

#[test]
fn public_method_can_construct_self_and_use_private_fields() {
    let lib = "pub struct Box { n: Int }
       impl Box {
         pub fn add(self: Self, other: Self) -> Self { Self { n: self.n + other.n } }
         pub fn value(self: Self) -> Int { self.n }
       }
       pub fn make() -> Box { Box { n: 21 } }";
    let entry =
        "import a\nfn main() effects { Console } { println(a.make().add(a.make()).value()) }";
    assert_eq!(run(entry, &[("a", lib)]).unwrap(), "42\n");
}

#[test]
fn imports_do_not_hide_name_conflicts() {
    for decl in ["struct Int {}", "fn println() {}", "struct a {}"] {
        let entry = format!("import a\n{decl}");
        assert_eq!(run(&entry, &[("a", "")]).unwrap_err().code, "SHK-N002");
    }
    // A parameter may shadow a module alias in its own scope (#252).
    let entry =
        "import a\nfn f(a: Int) -> Int { a + 1 }\nfn main() effects { Console } { println(f(1)) }";
    assert_eq!(run(entry, &[("a", "")]).unwrap(), "2\n");
}

#[test]
fn checked_records_validate_across_modules_and_disallow_direct_construction() {
    let limit = "pub struct Range { pub lo: Int, pub hi: Int, invariant lo <= hi }";
    let source = r#"import rule
fn main() effects { Console } {
    match rule.Range.try_from(0, 5) {
        Ok(r)=>println((r.lo,r.hi)),
        Err(e)=>println(e),
    }
    println(rule.Range.try_from(8, 5))
}"#;
    assert_eq!(
        run(source, &[("rule", limit)]).unwrap(),
        "(0, 5)\nErr(\"Range invariant failed\")\n"
    );
    // A literal wherever the fields are visible runs the invariant when it
    // builds the value, in another module too (ADR 0166).
    for (src, out) in [
        (
            "import rule\nfn main() effects { Console } { println(rule.Range {lo: 1, hi: 2}.hi) }",
            Ok("2\n".to_string()),
        ),
        (
            "import rule\nfn f(lo: Int) -> rule.Range {rule.Range {lo, hi: 1}}\nfn main() { let _ = f(2) }",
            Err(("SHK-R004", "Range invariant failed")),
        ),
        (
            "struct A { n:Int, invariant n>0 } fn f(n: Int)->A { A { n } }\nfn main() { let _ = f(0) }",
            Err(("SHK-R004", "A invariant failed")),
        ),
        // Constant fields are checked at compile time.
        (
            "import rule\nfn f() -> rule.Range {rule.Range {lo: 2, hi: 1}}",
            Err((
                "SHK-T012",
                "this literal violates the invariant of rule.Range",
            )),
        ),
    ] {
        let result = run(src, &[("rule", limit)]);
        match out {
            Ok(text) => assert_eq!(result.unwrap(), text, "{src}"),
            Err((code, message)) => {
                let d = result.unwrap_err();
                assert_eq!((d.code, d.message.as_str()), (code, message), "{src}");
            }
        }
    }
    for (src, code) in [
        (
            "import rule\nfn f(s:String) -> Result[rule.Range,String] {Json.decode(s)}",
            "SHK-T011",
        ),
        ("struct A { n:Int, invariant n+1 }", "SHK-T001"),
        (
            "struct A { n:Int, invariant { println(n)\ntrue } }",
            "SHK-E001",
        ),
        (
            "struct A { n:Int, invariant { return Err(\"skip\") } }",
            "SHK-T005",
        ),
    ] {
        assert_eq!(
            run(src, &[("rule", limit)]).unwrap_err().code,
            code,
            "{src}"
        );
    }
}

#[test]
fn field_writes_and_updates_respect_module_privacy_and_invariants() {
    let geo = "pub struct Point { pub x: Int, pub y: Int }
pub struct Sealed { pub x: Int, secret: Int }
pub fn sealed() -> Sealed { Sealed { x: 1, secret: 2 } }
pub fn bump(s: Sealed) -> Sealed {
    let mut t = s
    t.secret += 10
    Sealed { x: t.secret, ..t }
}
pub fn reveal(s: Sealed) -> Int { s.secret }";
    let limit = "pub struct Range { pub lo: Int, pub hi: Int, invariant lo <= hi }";
    let modules = [("geo", geo), ("rule", limit)];
    let source = "import geo
fn main() effects { Console } {
    let mut p = geo.Point { x: 1, y: 2 }
    p.x += 4
    println(geo.Point { y: 9, ..p })
    let s = geo.bump(geo.sealed())
    println((s.x, geo.reveal(s)))
}";
    assert_eq!(
        run(source, &modules).unwrap(),
        "Point { x: 5, y: 9 }\n(12, 12)\n"
    );
    for (body, code, message) in [
        (
            "let mut s = geo.sealed(); s.x = 3",
            "SHK-N004",
            "only the module of geo.Sealed",
        ),
        (
            "let mut s = geo.sealed(); s.secret = 3",
            "SHK-N004",
            "private",
        ),
        (
            "let s = geo.Sealed { x: 3, ..geo.sealed() }",
            "SHK-N004",
            "cannot copy the private field",
        ),
        (
            "let mut r = match rule.Range.try_from(0, 5) { Ok(r) => r, Err(_) => return }; r.lo = 9",
            "SHK-T012",
            "try_from",
        ),
        // An update checks the invariant of the new value (ADR 0166).
        (
            "let r = match rule.Range.try_from(0, 5) { Ok(r) => rule.Range { lo: 9, ..r }, Err(_) => return }",
            "SHK-R004",
            "Range invariant failed",
        ),
    ] {
        let src = format!("import geo\nimport rule\nfn main() {{ {body} }}");
        let d = run(&src, &modules).unwrap_err();
        assert_eq!(d.code, code, "{body}");
        assert!(d.message.contains(message), "{body}: {d:?}");
    }
}

#[test]
fn selective_imports_and_positional_structs() {
    let shapes = "pub struct Pt(Int, Int)
        pub struct Origin
        pub enum Dir { North, South }
        pub const LIMIT: U8 = 3
        pub fn flip(d: Dir) -> Dir { match d { Dir.North => Dir.South, Dir.South => Dir.North } }
        fn hidden() {}";
    let entry = "import geo.{Pt, Origin, Dir, flip, LIMIT}
        import geo as g
        fn main() effects { Console } {
          let p: Pt = Pt(1, 2)
          let Pt(a, b) = p
          let q = g.Pt(3, 4)
          match q { g.Pt(x, _) => println(x) }
          println((p, a + b, Origin, flip(Dir.North), LIMIT, g.LIMIT))
        }";
    assert_eq!(
        run(entry, &[("geo", shapes)]).unwrap(),
        "3\n(Pt(1, 2), 3, Origin {}, South, 3, 3)\n"
    );
    for (entry, message) in [
        (
            "import geo.{Missing}\nfn main() {}",
            "unknown name 'geo.Missing'",
        ),
        (
            "import geo.{hidden}\nfn main() {}",
            "'geo.hidden' is private",
        ),
        (
            "import geo.{flip}\nfn flip() {}\nfn main() {}",
            "'flip' is imported or declared twice",
        ),
        ("import geo.{Pt as P}\nfn main() {}", "cannot be renamed"),
    ] {
        let error = run(entry, &[("geo", shapes)]).unwrap_err();
        assert!(error.message.contains(message), "{}", error.message);
    }
}

#[test]
fn selected_names_keep_variants_and_associated_functions() {
    let geo = "pub enum Shape { Rect { w: Int }, Dot }
        pub fn mk() -> Shape { Shape.Rect { w: 7 } }
        pub struct Holder { pub v: Int }
        impl Holder { pub fn new(v: Int) -> Holder { Holder { v } } }
        pub enum Dir { N, S }
        impl Dir { pub fn all() -> Array[Dir] { [Dir.N, Dir.S] } }";
    let other = "pub struct Pt(Int, Int)";
    // Struct-form variants, associated functions, two selections from one
    // module, and a selection over several lines with a trailing comma.
    let entry = "import geo.{Shape, mk}
        import geo.{
          Holder,
          Dir,
        }
        import a.b.{Pt}
        fn main() effects { Console } {
          let s = Shape.Rect { w: 5 }
          match mk() { Shape.Rect { w } => println(w), Shape.Dot => println(0) }
          println((s, Holder.new(3), Dir.all(), Pt(1, 2)))
        }";
    assert_eq!(
        run(entry, &[("geo", geo), ("a.b", other)]).unwrap(),
        "7\n(Rect { w: 5 }, Holder { v: 3 }, [N, S], Pt(1, 2))\n"
    );
}

/// A struct-like variant and a `pub macro` imported by name (#248) are
/// used as they are in their own module: `Rect { .. }` and `clamp!(x)`.
#[test]
fn selected_record_variants_and_macros() {
    let geo = "pub enum Shape { Rect { w: Int, h: Int }, Dot, Circle(Int) }
        pub struct Pair { pub a: Int, pub b: Int }
        pub macro clamp_u8(x: Int) -> Int {
          if x < 0 { 0 } else if x > 255 { 255 } else { x }
        }
        macro hidden(x: Int) -> Int { x }
        pub fn area(s: Shape) -> Int { match s { Shape.Rect { w, h } => w * h, _ => 0 } }";
    let entry = "import geo.{Rect, Dot, Circle, Pair, area, clamp_u8}
        fn main() effects { Console } {
          let r = Rect { w: 3, h: clamp_u8!(300) }
          let shapes = [r, Dot, Circle(2), Rect { h: 1, w: 2 }]
          for s in shapes {
            match s {
              Rect { w, h: 1 } => println(w)
              Rect { w, .. } => println(area(Rect { w: w, h: 2 }))
              Circle(n) => println(n)
              Dot => println(0)
            }
          }
          println((r, Pair { a: 1, b: 2 }))
          println(comptime { clamp_u8!(-3) })
        }";
    assert_eq!(
        run(entry, &[("geo", geo)]).unwrap(),
        "6\n0\n2\n2\n(Rect { h: 255, w: 3 }, Pair { a: 1, b: 2 })\n0\n"
    );
    for (entry, code, message) in [
        (
            "import geo.{hidden}\nfn main() effects { Console } { println(hidden!(1)) }",
            "SHK-N004",
            "macro 'geo.hidden!' is private",
        ),
        (
            "import geo.{hidden}\nfn main() {}",
            "SHK-N004",
            "'geo.hidden' is private",
        ),
        (
            "import geo.{clamp_u8}\nmacro clamp_u8(x: Int) -> Int { x }\nfn main() {}",
            "SHK-N002",
            "'clamp_u8' is imported or declared twice",
        ),
        (
            "pub import geo.{clamp_u8}\nfn main() {}",
            "SHK-P001",
            "`pub import` cannot re-export the macro 'clamp_u8'",
        ),
        (
            "import geo.{area}\nfn main() effects { Console } { println(area!(1)) }",
            "SHK-N001",
            "unknown macro 'geo.area!'",
        ),
        // Without the import, name what is missing (not a bare parse error).
        (
            "fn main() effects { Console } { println(geo.clamp_u8!(300)) }",
            "SHK-N001",
            "'geo' is not an imported module; add `import geo` to call geo.clamp_u8!(...), or `import geo.{clamp_u8}` to call clamp_u8!(...)",
        ),
    ] {
        let error = run(entry, &[("geo", geo)]).unwrap_err();
        assert_eq!(error.code, code, "{entry}: {error:?}");
        assert!(
            error.message.contains(message),
            "{entry}: {}",
            error.message
        );
    }
}

/// `pub import` (ADR 0167): a module re-exports names it selects, and the
/// re-exported name is the same item as the original.
const CORE: &str = "module geo.core
pub enum Dir { North, South }
pub enum Shape { Rect { w: Int, h: Int }, Dot }
pub struct Pt(Int, Int)
pub struct Marker
pub struct Holder { pub v: Int }
impl Holder {
  pub fn new(v: Int) -> Holder { Holder { v } }
  pub fn get(self: Self) -> Int { self.v }
}
pub trait Zero {
  fn zero() -> Self
}
impl Zero for Holder {
  fn zero() -> Self { Holder { v: 0 } }
}
impl Display for Dir {
  fn to_string(self: Self) -> String { match self { Dir.North => \"N\", Dir.South => \"S\" } }
}
pub const LIMIT: U8 = 7
pub const STEPS: Array[Int] = [3, 4]
pub fn flip(d: Dir) -> Dir { match d { Dir.North => Dir.South, Dir.South => Dir.North } }
fn hidden() -> Int { 1 }";

#[test]
fn reexported_names_are_the_original_items() {
    // A chain: `lib` re-exports from `geo`, which re-exports from `geo.core`.
    let geo = "module geo
pub import geo.core.{Dir, Shape, Pt, Marker, Holder, Zero, LIMIT, STEPS, flip}";
    let lib = "module lib
pub import geo.{Dir, Shape, Pt, Marker, Holder, Zero, LIMIT, STEPS, flip}
pub fn area(s: Shape) -> Int { match s { Shape.Rect { w, h } => w * h, Shape.Dot => 0 } }";
    let entry = "import lib
import lib.{Dir, Holder, Zero, Pt}
import geo.core
fn make[T: Zero]() -> T { T.zero() }
fn name(d: core.Dir) -> String { d.to_string() }
fn main() effects { Console } {
  let d: Dir = lib.Dir.North
  let same: core.Dir = d
  let e = lib.flip(same)
  let n = match e { Dir.North => 0, lib.Dir.South => 1 }
  let h: Holder = lib.Holder.new(4)
  let z: Holder = make()
  let Pt(a, b) = lib.Pt(1, 2)
  let s = lib.Shape.Rect { w: 2, h: 3 }
  let w = match s { lib.Shape.Rect { w, .. } => w, lib.Shape.Dot => 0 }
  println((d, e, n, name(e), h.get(), Holder.new(5).get(), z, a + b, Pt(3, 4)))
  println((lib.area(s), w, lib.LIMIT, core.LIMIT, lib.Marker, d == core.Dir.North))
  println((lib.STEPS, lib.STEPS[1] + core.STEPS[0]))
}";
    assert_eq!(
        run(entry, &[("lib", lib), ("geo", geo), ("geo.core", CORE)]).unwrap(),
        "(North, South, 1, \"S\", 4, 5, Holder { v: 0 }, 3, Pt(3, 4))\n(6, 2, 7, 7, Marker {}, true)\n([3, 4], 7)\n"
    );
}

#[test]
fn reexport_errors() {
    let modules = |lib: &'static str| {
        [
            ("lib", lib),
            ("geo.core", CORE),
            (
                "geo",
                "module geo\nimport geo.core.{Dir}\npub fn d() -> Dir { Dir.North }",
            ),
        ]
    };
    for (lib, code, message) in [
        (
            "pub import geo.core.{Dir}\npub enum Dir { A }",
            "SHK-N002",
            "'Dir' is imported or declared twice",
        ),
        (
            "pub import geo.core.{Dir}\npub import geo.core.{Dir}",
            "SHK-N002",
            "'Dir' is imported or declared twice",
        ),
        (
            "import geo.core.{flip}\npub import geo.core.{flip}",
            "SHK-N002",
            "'flip' is imported or declared twice",
        ),
        (
            "pub import geo.core.{hidden}",
            "SHK-N004",
            "'geo.core.hidden' is private",
        ),
        (
            "pub import geo.core.{Missing}",
            "SHK-N001",
            "unknown name 'geo.core.Missing'",
        ),
        (
            "pub import geo.{Dir}",
            "SHK-N001",
            "geo imports it without re-exporting it",
        ),
        (
            "pub import geo.core",
            "SHK-P001",
            "`pub import` re-exports selected names only, not a whole module",
        ),
        ("pub import geo.core as c", "SHK-P001", "not a whole module"),
        (
            "pub import geo.core.{Dir as D}",
            "SHK-P001",
            "`pub import` adds no new aliases",
        ),
        (
            "pub import geo.core.*",
            "SHK-P001",
            "`pub import` re-exports the names it lists",
        ),
        (
            "fn f() {}\npub import geo.core.{Dir}",
            "SHK-P001",
            "imports must come before other declarations",
        ),
    ] {
        let error = run("import lib\nfn main() {}", &modules(lib)).unwrap_err();
        assert_eq!(error.code, code, "{lib}: {error:?}");
        assert!(error.message.contains(message), "{lib}: {}", error.message);
    }
    // A name that is not re-exported stays unknown through the module.
    let error = run(
        "import lib\nfn main() { let d = lib.Shape.Dot }",
        &modules("pub import geo.core.{Dir}"),
    )
    .unwrap_err();
    assert_eq!(error.code, "SHK-N001", "{error:?}");
    // The re-exporting module uses the names it re-exports, too.
    let lib = "pub import geo.core.{Dir, flip}\npub fn back() -> Dir { flip(Dir.South) }";
    assert_eq!(
        run(
            "import lib\nfn main() effects { Console } { println(lib.back()) }",
            &modules(lib)
        )
        .unwrap(),
        "N\n"
    );
}

#[test]
fn traits_imported_by_name_take_their_witness() {
    // `T: Zero` after `import geo.{Zero}` names a trait with an associated
    // function, so the bound passes its witness as `T: geo.Zero` does.
    let entry = "import geo.core.{Zero, Holder}
fn make[T: Zero]() -> T { T.zero() }
fn main() effects { Console } { let h: Holder = make(); println(h) }";
    assert_eq!(
        run(entry, &[("geo.core", CORE)]).unwrap(),
        "Holder { v: 0 }\n"
    );
}

#[test]
fn local_shared_variants_leave_imported_enums_alone() {
    // `Red` is shared by two local enums, but `Remote.Red` and `Solo.Red`
    // name the imported enums' own variants: `Solo` does not scope `Red` in
    // its module, and `Remote` shares it with `Pal` there.
    let other = "pub enum Solo { Red, Gray }";
    let palette = "pub enum Remote { Red, Blue }
        pub enum Pal { Red, Green }";
    let entry = "import other.{Solo}
        import palette.{Remote}
        enum A { Red, X }
        enum B { Red, Y }
        fn main() effects { Console } {
          let s = Solo.Red
          let r = Remote.Red
          let n = match s { Solo.Red => 1, Solo.Gray => 2 }
          let m = match r { Remote.Red => 1, Remote.Blue => 2 }
          println((s, r, n, m, A.Red, B.Red))
        }";
    assert_eq!(
        run(entry, &[("other", other), ("palette", palette)]).unwrap(),
        "(Red, Red, 1, 1, Red, Red)\n"
    );
}

#[test]
fn imported_traits_with_associated_functions() {
    let geo = r#"module geo
pub trait Zero {
  fn zero() -> Self
  fn of(n: Int) -> Self
}
pub trait Group: Zero {
  fn inv(self: Self) -> Self
}
pub struct V { pub x: Int }
impl Zero for V {
  fn zero() -> Self { V { x: 0 } }
  fn of(n: Int) -> Self { V { x: n } }
}
impl Group for V {
  fn inv(self: Self) -> Self { V { x: -self.x } }
}
pub fn zeros[T: Zero](n: Int) -> Array[T] { (0..<n).map(fn(i: Int) { T.of(i) }).collect() }
"#;
    let entry = r#"import geo
struct W { s: String }
impl geo.Zero for W {
  fn zero() -> Self { W { s: "" } }
  fn of(n: Int) -> Self { W { s: n.to_string() } }
}
fn make[T: geo.Zero]() -> (T, T) { (T.zero(), T.of(7)) }
fn inv0[T: geo.Group]() -> T { T.zero().inv() }
fn main() effects { Console } {
  let a: (geo.V, geo.V) = make()
  let b: (W, W) = make()
  println((a, b))
  let zs: Array[W] = geo.zeros(3)
  println(zs)
  println(geo.V.of(4))
  let v: geo.V = inv0()
  println(v)
}
"#;
    assert_eq!(
        run(entry, &[("geo", geo)]).unwrap(),
        "((V { x: 0 }, V { x: 7 }), (W { s: \"\" }, W { s: \"7\" }))\n[W { s: \"0\" }, W { s: \"1\" }, W { s: \"2\" }]\nV { x: 4 }\nV { x: 0 }\n"
    );
}

#[test]
fn package_internal_visibility_allows_siblings_and_blocks_external_packages() {
    let internal = r#"
pub(pkg) const MAGIC: Int = 42

pub(pkg) trait Tag {
  fn tag(self: Self) -> String
}

pub(pkg) struct Token {
  pub(pkg) value: Int,
  secret: Int,
}

impl Token {
  pub(pkg) fn make(v: Int) -> Token { Token { value: v, secret: v + 1 } }
  pub(pkg) fn peek(self: Self) -> Int { self.secret }
}

impl Tag for Token {
  fn tag(self: Self) -> String { "tok:" + self.value.to_string() }
}

pub(pkg) enum Mode { Fast, Safe }

pub(pkg) fn helper(n: Int) -> Int { n + MAGIC }

pub(pkg) macro twice(x: Int) -> Int { x + x }

pub(pkg) trait PkgLimit {
  const PKG_CAP: Int
}

trait SecretLimit {
  const SECRET_CAP: Int
}

pub struct PublicBox {
  pub label: String,
  pub(pkg) inner: Int,
}

impl PublicBox {
  pub fn new(label: String, inner: Int) -> PublicBox { PublicBox { label, inner } }
  pub(pkg) fn raw(self: Self) -> Int { self.inner }
}

impl PkgLimit for PublicBox {
  const PKG_CAP: Int = 77
}

impl SecretLimit for PublicBox {
  const SECRET_CAP: Int = 99
}

pub fn api(n: Int) -> Int { helper(n) }
"#;
    // Same package (package 0): sibling module can use all pub(pkg) items,
    // fields, methods, traits, enums, and constants, while truly private
    // fields (`secret`) stay hidden.
    let sibling_entry = r#"
import internal

fn show_tag[T: internal.Tag](x: T) -> String { x.tag() }

fn main() effects { Console } {
  let t = internal.Token.make(10)
  let b = internal.PublicBox.new("hi", 7)
  let m = internal.Mode.Fast
  println((internal.MAGIC, internal.helper(1), t.value, t.peek(), show_tag(t), t.tag(), internal.twice!(5), b.inner, b.raw(), internal.PublicBox.PKG_CAP, m))
}
"#;
    assert_eq!(
        run(sibling_entry, &[("internal", internal)]).unwrap(),
        "(42, 43, 10, 11, \"tok:10\", \"tok:10\", 10, 7, 7, 77, Fast)\n"
    );

    // Private trait associated constant on a public struct stays private to sibling modules.
    let priv_trait_const = run(
        "import internal\nfn main() { let _ = internal.PublicBox.SECRET_CAP }\n",
        &[("internal", internal)],
    )
    .unwrap_err();
    assert_eq!(priv_trait_const.code, "SHK-N004");

    // Private field on a pub(pkg) struct is still private to sibling modules.
    let priv_field = run(
        "import internal\nfn main() { let t = internal.Token.make(1)\nlet _ = t.secret }\n",
        &[("internal", internal)],
    )
    .unwrap_err();
    assert_eq!(priv_field.code, "SHK-N004");

    // Re-exporting a pub(pkg) item as `pub import` is rejected.
    let bad_reexport = run(
        "pub import internal.{helper}\nfn main() {}\n",
        &[("internal", internal)],
    )
    .unwrap_err();
    assert_eq!(bad_reexport.code, "SHK-N004");
    assert!(
        bad_reexport
            .message
            .contains("cannot re-export package-internal"),
        "{}",
        bad_reexport.message
    );

    // External package (package 0 importing `dep` in package 1):
    // `dep.api` works, while every `pub(pkg)` item / field / method / const is blocked.
    let run_cross_pkg = |main_src: &str| -> Result<String, shiki_syntax::Diagnostic> {
        let program = shiki_syntax::load_package(
            main_src,
            |from, path| {
                if from == 0 && path == "dep" {
                    (1, "dep".into())
                } else {
                    (from, path.into())
                }
            },
            |pkg, path, _| {
                if pkg == 1 && path == "dep" {
                    Ok(internal.into())
                } else {
                    Err(std::io::ErrorKind::NotFound.into())
                }
            },
        )?;
        let checked = check(&program)?;
        let mut out = Vec::new();
        checked.run(&mut out)?;
        Ok(String::from_utf8(out).unwrap())
    };

    assert_eq!(
        run_cross_pkg("import dep\nfn main() effects { Console } { println(dep.api(8)) }\n")
            .unwrap(),
        "50\n"
    );

    for bad_src in [
        "import dep\nfn main() { let _ = dep.helper(1) }\n",
        "import dep.{helper}\nfn main() { let _ = helper(1) }\n",
        "import dep\nfn main() { let _ = dep.MAGIC }\n",
        "import dep\nfn main() { let _ = dep.Token.make(1) }\n",
        "import dep\nfn main() { let b = dep.PublicBox.new(\"x\", 1)\nlet _ = b.inner }\n",
        "import dep\nfn main() { let b = dep.PublicBox.new(\"x\", 1)\nlet _ = b.raw() }\n",
        "import dep\nfn main() { let _ = dep.PublicBox.PKG_CAP }\n",
        "import dep\nfn main() { let _ = dep.PublicBox.SECRET_CAP }\n",
        "import dep\nfn main() { let _ = dep.twice!(5) }\n",
        "import dep.{twice}\nfn main() { let _ = twice!(5) }\n",
    ] {
        let err = run_cross_pkg(bad_src).unwrap_err();
        assert_eq!(err.code, "SHK-N004", "{bad_src}: {}", err.message);
    }

    // Unsupported visibility scope and pub(pkg) on trait-impl members give SHK-P001.
    let bad_vis = shiki_syntax::parse("pub(super) fn f() {}").unwrap_err();
    assert_eq!(bad_vis.code, "SHK-P001");
    assert!(bad_vis.message.contains("pub(pkg)"), "{}", bad_vis.message);
    let bad_trait_member = shiki_syntax::parse(
        "trait T { fn f(self: Self) -> Int }\nstruct S {}\nimpl T for S { pub(pkg) fn f(self: Self) -> Int { 1 } }\n",
    )
    .unwrap_err();
    assert_eq!(bad_trait_member.code, "SHK-P001");
    assert!(
        bad_trait_member
            .message
            .contains("inherits the visibility of its trait"),
        "{}",
        bad_trait_member.message
    );
}

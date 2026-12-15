use shiki_interpreter::check;
use shiki_syntax::{Fallible, format_source, load};

fn run(src: &str, dependency: &str) -> Fallible<String> {
    let program = load(src, |name, _| {
        assert_eq!(name, "api");
        Ok(dependency.to_owned())
    })?;
    assert_eq!(program.cst.text(src), src);
    let mut output = Vec::new();
    check(&program)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

#[test]
fn explicit_arguments_nested_types_pipelines_and_shadowing() {
    let src = r#"
        fn none[T]() -> Option[T] { None }
        fn id[T](x: T) -> T { x }
        fn forward[U](x: U) -> U { id[U](x) }
        fn pair[A, B](x: A, y: B) -> (A, B) { (x, y) }
        fn twice(x: Int) -> Int { x + x }
        fn wrap(x:Int) -> Array[Int] { [x] }
        fn main() effects { Console } {
            println(none[Array[(Int, Bool)]]())
            println(forward[String]("alpha") |> pair[String, Int](4))
            println(id[fn(Int) -> Int](twice)(7))
            println(8 |> id[Int]())
            println(9 |> wrap[0])
            let Int = 0
            let id = [twice]
            println(id[Int](6))
            let (fs, i) = (id, 0)
            println(fs[i](3))
            println(fs[0](5))
        }
    "#;
    let formatted = format_source(src).unwrap();
    assert_eq!(formatted, format_source(&formatted).unwrap());
    for code in [src, &formatted] {
        assert_eq!(
            run(code, "").unwrap(),
            "None\n(\"alpha\", 4)\n14\n8\n9\n12\n6\n10\n"
        );
    }
}

#[test]
fn arguments_respect_arity_types_effects_and_affinity() {
    for (body, code) in [
        ("id[Int,Int](1)", "SHK-T002"),
        ("id[Int](false)", "SHK-T001"),
        ("id[Missing](1)", "SHK-N001"),
        ("id[Array](1)", "SHK-T002"),
        ("plain[Int](1)", "SHK-T002"),
        ("echo[Int](1)", "SHK-E001"),
        ("id[Handle](Handle {})", "SHK-T013"),
        ("Some[Int](1)", "SHK-T002"),
        ("id[](1)", "SHK-P001"),
    ] {
        let src = format!(
            "fn id[T](x:T)->T {{x}} fn plain(x:Int)->Int {{x}}
             fn echo[T](x:T) effects {{ Console }} {{ println(x) }}
             affine struct Handle {{}}
             fn main() {{ {body}; }}"
        );
        assert_eq!(run(&src, "").unwrap_err().code, code, "{body}");
    }
}

#[test]
fn generic_impl_specializes_methods_traits_and_contracts_in_imports() {
    let api = r#"
        pub trait Label { fn label(self: Self) -> String }
        pub trait Count { fn count(self: Self) -> Int }
        pub struct Batch[T] {
            name: String,
            values: Array[T],
            invariant !values.is_empty() && !name.is_empty()
        }
        impl[A] Batch[A] {
            pub fn first(self: Self) -> A
                requires self.values.len() > 0
            { self.values[0] }
            pub fn append(self: Self, x: A) -> Result[Self, String] {
                Batch.try_from[A](self.name, self.values.push(x))
            }
        }
        impl[V] Label for Batch[V] {
            fn label(self: Self) -> String { self.name }
        }
        impl[T] Count for Batch[T] {
            fn count(self: Self) -> Int { self.values.len() }
        }
        pub fn show[B: Label + Count](b: B) -> (String, Int) {
            (b.label(), b.count())
        }
        pub fn id[T](value:T) -> T { value }
    "#;
    let src = r#"
        import api
        fn describe[T: api.Count + api.Label](x:T) -> (String, Int) { api.show[T](x) }
        fn main() effects { Console } {
            let r = api.Batch.try_from[Int]("Q", [8, 9])
            match r {
                Ok(b) => {
                    let xs = api.id[api.Batch[Int]](b)
                    println(describe(xs))
                    match xs.append(10) {
                        Ok(ys) => println((ys.first(), ys.count())),
                        Err(e) => println(e),
                    }
                },
                Err(e) => println(e),
            }
            match api.Batch.try_from("P", ["apple"]) {
                Ok(s) => println(s.first()),
                Err(e) => println(e),
            }
            println(api.Batch.try_from[Bool]("R", []))
        }
    "#;
    assert_eq!(
        run(src, api).unwrap(),
        "(\"Q\", 2)\n(8, 3)\napple\nErr(\"Batch invariant failed\")\n"
    );
}

#[test]
fn generic_enum_and_multi_parameter_impl_keep_receiver_identity() {
    let src = r#"
        enum Choice[A, B] { Left(A), Right(B) }
        impl[X, Y] Choice[X, Y] {
            fn swap(self: Self) -> Choice[Y, X] {
                match self { Left(x) => Right(x), Right(y) => Left(y) }
            }
            fn other(self: Self, b: Self) -> Self { b }
        }
        struct Pair[A, B] { a:A, b:B }
        impl[T,U] Pair[T,U] {
            fn with_first(self: Self, a:T) -> Self { Self { a:a, b:self.b } }
        }
        fn main() effects { Console } {
            let x: Choice[Int, String] = Left(1)
            let y: Choice[String, Int] = x.other(Right("z")).swap()
            println(y)
            println(Pair { a:5, b:false }.with_first(3).a)
        }
    "#;
    assert_eq!(run(src, "").unwrap(), "Left(\"z\")\n3\n");
}

#[test]
fn check_every_bound_at_definition_and_use() {
    let api = r#"
        trait Size { fn size(self: Self) -> Int }
        trait Tag { fn tag(self: Self) -> String }
        trait Other { fn size(self: Self) -> Int }
        struct Sized {}
        impl Size for Sized { fn size(self: Self) -> Int { 1 } }
        fn show[T: Size + Tag](x:T) -> String { x.tag() }
    "#;
    for (bad, code) in [
        ("fn main() { show(Sized {}); }", "SHK-T007"),
        ("fn main() { show[Sized](Sized {}); }", "SHK-T007"),
        ("fn bad[X: Size](x:X) { show[X](x); }", "SHK-T007"),
        ("fn bad[X: Size + Size](x:X) {}", "SHK-T007"),
        ("fn bad[X: Size + Other](x:X) { x.size(); }", "SHK-T007"),
        ("fn bad[X: Size + Unknown](x:X) {}", "SHK-N001"),
        (
            "trait Echo { fn echo(self:Self) effects { Console } } fn bad[X: Size + Echo](x:X) { x.echo() }",
            "SHK-E001",
        ),
    ] {
        assert_eq!(
            run(&format!("{api} {bad}"), "").unwrap_err().code,
            code,
            "{bad}"
        );
    }
}

#[test]
fn reject_wrong_receiver_specialization_and_contract_bypasses() {
    for (src, code) in [
        ("struct X[T] { x:T } impl X {}", "SHK-T007"),
        // A specialized impl (ADR 0142) only serves its own instance.
        (
            "struct X[T] { x:T } impl X[Int] { fn get(self: Self) -> Int { self.x } } fn bad(x: X[Bool]) -> Int { x.get() }",
            "SHK-T001",
        ),
        ("struct X[T, U] { x:T, y:U } impl X[Int] {}", "SHK-T007"),
        ("struct X[T] { x:T } impl[A] X[T] {}", "SHK-T007"),
        (
            "struct X[T] { x:T } impl[A] X[A] { fn x(self: Self) -> A { self.x } }",
            "SHK-T007",
        ),
        (
            "struct X[T] { x:T } impl[A] X[A] { fn bad(self: X[Int]) {} }",
            "SHK-T007",
        ),
        (
            "struct X[T] { x:T } impl[A] X[A] { fn bad(self: Self) -> Int { self.x } }",
            "SHK-T001",
        ),
        (
            "struct X[T] { x:T } impl[A] X[A] { fn put(self: Self, y:A) {} } fn bad(x:X[Int]) { x.put(true) }",
            "SHK-T001",
        ),
        ("struct X[T] { x:T, invariant x }", "SHK-T001"),
        (
            "struct X[T] { x:T, invariant { println(x); true } }",
            "SHK-E001",
        ),
        (
            // A literal checks the invariant (ADR 0166); a field write cannot.
            "struct X[T] { x:T, invariant true } fn bad() -> X[Int] { let mut v = X { x:1 }; v.x = 2; v }",
            "SHK-T012",
        ),
        (
            "struct X[T] { x:T, invariant true } fn bad(s:String) -> Result[X[Int],String] { Json.decode(s) }",
            "SHK-T011",
        ),
    ] {
        assert_eq!(run(src, "").unwrap_err().code, code, "{src}");
    }
}

#[test]
fn generic_async_calls_use_the_same_constraints() {
    let src = r#"
        async fn echo[T](x:T) -> T effects { Async } { x }
        async fn main() effects { Async, Console } {
            println(await echo[Int](7))
        }
    "#;
    assert_eq!(run(src, "").unwrap(), "7\n");
    let bad = src.replace("echo[Int]", "echo[String]");
    assert_eq!(run(&bad, "").unwrap_err().code, "SHK-T001");
}

#[test]
fn generic_methods_cannot_copy_affine_payloads() {
    let src = r#"
        affine struct Handle {}
        affine struct Box[T] { inner:T }
        impl[T] Box[T] {
            fn twice(self: Self) -> (T, T) {
                let x = self.inner
                (x, x)
            }
        }
        fn main() {
            let x = Box { inner: Handle {} }
            let copies = x.twice()
        }
    "#;
    assert_eq!(run(src, "").unwrap_err().code, "SHK-T013");
}

#[test]
fn conditional_implementations_require_every_bound_recursively() {
    let api = r#"
        pub trait Size { fn size(self: Self) -> Int }
        pub trait Checked {}
        pub struct Wrapped[T] { pub item: T }
        impl[T: Checked] Checked for Wrapped[T] {}
        impl[T: Size + Checked] Size for Wrapped[T] {
            fn size(self: Self) -> Int { self.item.size() }
        }
        impl[T: Size + Checked] Wrapped[T] {
            pub fn twice(self: Self) -> Int { self.item.size() * 2 }
        }
        pub fn measure[S: Size](x: S) -> Int { x.size() }
    "#;
    let src = r#"
        import api
        struct Reading {}
        impl api.Size for Reading { fn size(self: Self) -> Int { 7 } }
        impl api.Checked for Reading {}
        fn forward[X: api.Size + api.Checked](x: X) -> Int {
            api.measure(api.Wrapped { item: x })
        }
        fn main() effects { Console } {
            let x = api.Wrapped { item: api.Wrapped { item: Reading {} } }
            println((x.twice(), api.measure(x), forward(x)))
        }
    "#;
    assert_eq!(run(src, api).unwrap(), "(14, 7, 7)\n");
    for call in ["x.twice()", "api.measure(x)", "x.size()"] {
        let bad = src
            .replace("impl api.Checked for Reading {}", "")
            .replace("(x.twice(), api.measure(x), forward(x))", call);
        assert_eq!(run(&bad, api).unwrap_err().code, "SHK-T007", "{bad}");
    }
}

#[test]
fn self_literal_preserves_the_current_type_arguments() {
    let src = "struct Box[T] { item:T }
        impl[U] Box[U] {
            fn wrong(self: Self) -> Box[Int] { Self { item: 1 } }
        }";
    assert_eq!(run(src, "").unwrap_err().code, "SHK-T001");
}

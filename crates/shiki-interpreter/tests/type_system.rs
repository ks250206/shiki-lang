use shiki_interpreter::check;
use shiki_syntax::{Fallible, format_source, load};

fn run(source: &str, library: &str) -> Fallible<String> {
    let p = load(source, |path, _| {
        assert_eq!(path, "api");
        Ok(library.to_owned())
    })?;
    assert_eq!(p.cst.text(source), source);
    let mut out = vec![];
    check(&p)?.run(&mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

fn reject(source: &str, code: &str) {
    let err = run(source, "").unwrap_err();
    assert_eq!(err.code, code, "{source}: {err:?}");
}

#[test]
fn type_system_example_and_formatting() {
    let source = include_str!("../../../examples/type_system.shiki");
    let formatted = format_source(source).unwrap();
    assert_eq!(formatted, format_source(&formatted).unwrap());
    assert_eq!(run(&formatted, "").unwrap(), "[7, 16]\n[2, 1]\n");
}

#[test]
fn aliases_are_transparent_and_follow_module_visibility() {
    let library = "pub type Samples[T] = Array[Entry[T]]
        type Entry[T] = (Int, T)
        pub type Mass = Quantity[F64, Kilogram]
        pub type Mapper[T] = fn(T) -> T
        pub fn apply[T](f: Mapper[T], x: T) -> T { f(x) }";
    let src = r#"import api
        type Values = api.Samples[String]
        fn main() effects { Console } {
            let xs: Values = [(7, "seven")]
            let mass: api.Mass = Quantity[F64, Kilogram](3.0)
            println((api.apply(fn(n:Int){n+1}, xs[0].0), xs[0].1, mass))
        }"#;
    assert_eq!(run(src, library).unwrap(), "(8, \"seven\", 3 Kilogram)\n");
    let err = run("import api\nfn bad(x:api.Entry[Int]) {}", library).unwrap_err();
    assert_eq!(err.code, "SHK-N004");
}

#[test]
fn alias_errors_are_checked_before_use_and_cannot_bypass_affinity() {
    for (src, code) in [
        ("type A = A", "SHK-T002"),
        (
            "type A[T] = B[Array[T]] type B[U] = Option[A[U]]",
            "SHK-T002",
        ),
        ("type A = Missing", "SHK-N001"),
        ("type A = Int struct A {}", "SHK-N002"),
        ("type A[T,T] = T", "SHK-N002"),
        ("type A = Int fn bad(x:A[Int]) {}", "SHK-T002"),
        ("type A = String fn bad(x:A)->Int { x }", "SHK-T001"),
        (
            "type A = Handle affine struct Handle {} fn bad(x:A) -> (A,A) { (x,x) }",
            "SHK-T013",
        ),
        (
            "type Data[T] = Array[T] affine struct Handle {} fn bad(x:Data[Handle]) {}",
            "SHK-T013",
        ),
        (
            "type A = Int newtype Count = Int fn bad(x:A)->Count { x }",
            "SHK-T001",
        ),
    ] {
        reject(src, code);
    }
    let mut src = "type Pair[T] = (T,T) type Big = ".to_owned();
    src.push_str(&"Pair[".repeat(15));
    src.push_str("Int");
    src.push_str(&"]".repeat(15));
    reject(&src, "SHK-T002");
}

#[test]
fn associated_types_are_resolved_after_owner_inference() {
    let library = "pub trait Source { type Item, fn read(self:Self)->Self.Item }
        pub struct Sample[T] { pub value:T }
        impl[U] Source for Sample[U] {
            type Item=U
            fn read(self:Self)->Self.Item { let a:Self.Item=self.value; a }
        }
        pub fn read[S:Source](item:S)->S.Item { item.read() }
        pub fn select[S:Source](other:S.Item, item:S)->(S.Item,S.Item) {
            (other,item.read())
        }";
    let src = r#"import api
        fn forward[S:api.Source](s:S)->Option[S.Item] {
            let x:S.Item=api.read(s)
            Some(x)
        }
        fn main() effects { Console } {
            let x = api.Sample { value:4 }
            let y = api.Sample { value:"z" }
            let read: fn(api.Sample[Int])->Int = api.read
            println((read(x),api.read(x)+2,forward(y)))
            println(api.select("a", y))
        }"#;
    assert_eq!(
        run(src, library).unwrap(),
        "(4, 6, Some(\"z\"))\n(\"a\", \"z\")\n"
    );
    let bad = src.replace("api.select(\"a\", y)", "api.select(4, y)");
    assert_eq!(run(&bad, library).unwrap_err().code, "SHK-T001");
}

#[test]
fn associated_types_require_a_unique_implementation_and_signature() {
    let prefix = "trait Source { type Item, fn read(self:Self)->Self.Item } struct X {} ";
    for (decl, code) in [
        (
            "impl Source for X { fn read(self:Self)->Int{1} }",
            "SHK-T007",
        ),
        (
            "impl Source for X { type Item=Int; fn read(self:Self)->Bool{true} }",
            "SHK-T007",
        ),
        (
            "impl Source for X { type Item=Int; type Item=Bool }",
            "SHK-T007",
        ),
        ("impl Source for X { type Wrong=Int }", "SHK-T007"),
        ("impl X { type Item=Int }", "SHK-T007"),
        ("fn f[S:Source](x:S)->S.Unknown {x.read()}", "SHK-T007"),
        ("fn f[S](x:S)->S.Item {x}", "SHK-T007"),
        (
            "trait Other {type Item} fn f[T:Other + Source](x:T)->T.Item {x.read()}",
            "SHK-T007",
        ),
        (
            "affine struct H {} impl Source for X {type Item = H; fn read(self:Self)->H { H{} }}",
            "SHK-T013",
        ),
    ] {
        reject(&format!("{prefix}{decl}"), code);
    }
}

#[test]
fn const_dimensions_propagate_through_records_methods_and_functions() {
    let src = r#"
        type Mat[const M: Nat,const N: Nat] = Tensor[F32,M,N]
        struct Frame[const R:Nat,const C:Nat] { values:Mat[R,C] }
        impl[const M:Nat,const N:Nat] Frame[M,N] {
            fn transpose(self:Self)->Frame[N,M] { Frame {values:self.values.transpose()} }
        }
        fn gram[const M:Nat,const N:Nat](x:Frame[M,N])->Mat[N,N] {
            x.transpose().values.matmul(x.values)
        }
        fn double[const M:Nat,const N:Nat](x:Mat[M,N])->Mat[M,N] { x+x }
        fn main() effects {Console} {
            let f:Frame[2,1]=Frame {values:Tensor[F32,2,1]([3.0,4.0])}
            println(gram(f).data())
            println(double[2,1](f.values).data())
        }
    "#;
    assert_eq!(run(src, "").unwrap(), "[25]\n[6, 8]\n");
}

#[test]
fn dimensions_are_rigid_and_bounded() {
    let example = include_str!("../../../examples/type_system.shiki");
    for bad in [
        example.replace("product[2, 3, 1]", "product[3, 2, 1]"),
        example.replace("product(a, col)", "product(a, a)"),
        example.replace("b: Matrix[K, N]", "b: Matrix[M, N]"),
        example.replace("product[2, 3, 1]", "product[2, Int, 1]"),
        example.replace("Matrix[2, 1]", "Matrix[0, 1]"),
        example.replace("Matrix[2, 1]", "Matrix[2048, 2048]"),
        example.replace("M: Nat", "M: String"),
    ] {
        assert!(run(&bad, "").is_err(), "{bad}");
    }
    for (src, code) in [
        ("fn f[T](x:Tensor[F64,T]) {}", "SHK-T002"),
        ("fn f[const N:Nat](x:N) {}", "SHK-T002"),
        ("fn f[const N:Nat](x:Tensor[F64,N,0]) {}", "SHK-T009"),
        ("struct X[const N:Nat]{} impl[T] X[T] {}", "SHK-T007"),
        (
            "type A[const N:Nat]=Tensor[F64,N] fn f(x:A[0]) {}",
            "SHK-T009",
        ),
        ("type A[T]=Array[T] fn f(x:A[2]) {}", "SHK-T002"),
    ] {
        reject(src, code);
    }
}

#[test]
fn aliases_preserve_copy_requirements_and_const_arguments_must_resolve() {
    let src = "type Slot[T] = Option[T]
        affine struct Ticket {}
        affine struct Holder[T] { slot: Slot[T] }
        fn main() {
            let e:Holder[Ticket] = Holder {slot: Some(Ticket {})}
            let v = e.slot
        }";
    run(src, "").unwrap();
    reject(
        "type Storage[T]=Array[T] affine struct H {} affine struct Box[T]{ xs:Storage[T] } type Bad=Box[H]",
        "SHK-T013",
    );
    reject("fn f[const N:Nat](){} fn main(){f()}", "SHK-T003");
}

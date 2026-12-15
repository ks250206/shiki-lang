//! Source traits implemented for built-in types and the orphan rule
//! (ADR 0174).
use shiki_interpreter::check;
use shiki_syntax::{Diagnostic, Fallible, load};

fn run_with(source: &str, module: &str) -> Fallible<String> {
    let program = load(source, |_, _| Ok(module.to_owned()))?;
    let mut output = vec![];
    check(&program)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

fn run(source: &str) -> Fallible<String> {
    run_with(source, "")
}

fn failure(source: &str) -> Diagnostic {
    run(source).unwrap_err()
}

const SHOW: &str = "trait Show {\n  fn show(self: Self) -> String\n}\n";

#[test]
fn a_module_implements_its_trait_for_built_in_types() {
    let source = format!(
        "{SHOW}impl Show for Int {{\n  fn show(self: Self) -> String {{ \"i\" + self.to_string() }}\n}}\n\
         impl[T: Show] Show for Array[T] {{\n  fn show(self: Self) -> String {{ self.iter().map(fn(x: T) {{ x.show() }}).collect().join(\",\") }}\n}}\n\
         impl[A: Show, B: Show] Show for (A, B) {{\n  fn show(self: Self) -> String {{ self.0.show() + \"/\" + self.1.show() }}\n}}\n\
         fn f[T: Show](x: T) -> String {{ x.show() }}\n\
         fn main() effects {{ Console }} {{\n  let d: dyn Show = [1, 2]\n  println((5.show(), f((1, [2])), d.show(), Show.show(3)))\n}}"
    );
    assert_eq!(
        run(&source).unwrap(),
        "(\"i5\", \"i1/i2\", \"i1,i2\", \"i3\")\n"
    );
}

#[test]
fn a_built_in_method_wins_over_a_trait_method_of_the_same_name() {
    let source = "trait Measure {\n  fn len(self: Self) -> Int\n}\n\
         impl Measure for String {\n  fn len(self: Self) -> Int { 100 }\n}\n\
         fn m[T: Measure](x: T) -> Int { x.len() }\n\
         fn main() effects { Console } { println((\"abc\".len(), Measure.len(\"abc\"), m(\"abc\"))) }";
    assert_eq!(run(source).unwrap(), "(3, 100, 100)\n");
}

#[test]
fn a_trait_of_this_module_is_implemented_for_another_modules_type() {
    let module = "module geo\npub struct Point { pub x: Int, pub y: Int }\npub trait Area {\n  fn area(self: Self) -> Int\n}\n";
    let source = format!(
        "import geo\n{SHOW}impl Show for geo.Point {{\n  fn show(self: Self) -> String {{ self.x.to_string() + \",\" + self.y.to_string() }}\n}}\n\
         fn main() effects {{ Console }} {{ println(geo.Point {{ x: 1, y: 2 }}.show()) }}"
    );
    assert_eq!(run_with(&source, module).unwrap(), "1,2\n");
    // Neither the trait nor the type belongs to this module.
    for target in ["Int", "geo.Point"] {
        let source = format!(
            "import geo\nimpl geo.Area for {target} {{\n  fn area(self: Self) -> Int {{ 1 }}\n}}\nfn main() {{}}"
        );
        let d = run_with(&source, module).unwrap_err();
        assert_eq!(d.code, "SHK-T007");
        assert!(
            d.message.contains("orphan rule, ADR 0174"),
            "{target}: {}",
            d.message
        );
    }
}

#[test]
fn the_orphan_rule_and_other_rejected_impls_explain_themselves() {
    for (source, needle) in [
        (
            "impl Int {\n  fn double(self: Self) -> Int { self * 2 }\n}\nfn main() {}".to_owned(),
            "an inherent impl cannot add methods to the built-in type Int",
        ),
        (
            "impl Display for Int {\n  fn to_string(self: Self) -> String { \"n\" }\n}\nfn main() {}"
                .to_owned(),
            "Display is a standard trait, so declare a trait in this module and implement that instead (orphan rule, ADR 0174)",
        ),
        (
            format!(
                "{SHOW}impl Show for Array {{\n  fn show(self: Self) -> String {{ \"a\" }}\n}}\nfn main() {{}}"
            ),
            "impl must bind all receiver type parameters: Array takes 1, as in impl[T] Trait for Array[T]",
        ),
        (
            format!(
                "{SHOW}impl Show for Deque {{\n  fn show(self: Self) -> String {{ \"a\" }}\n}}\nfn main() {{}}"
            ),
            "Show can be implemented for a struct or enum, or for a built-in type such as Int",
        ),
        (
            format!(
                "{SHOW}impl[T] Show for Option[T] {{\n  fn show(self: Self) -> String {{ \"a\" }}\n}}\nimpl[U] Show for Option[U] {{\n  fn show(self: Self) -> String {{ \"b\" }}\n}}\nfn main() {{}}"
            ),
            "duplicate trait implementation",
        ),
        (
            format!(
                "{SHOW}impl Show for I64 {{\n  fn show(self: Self) -> String {{ \"a\" }}\n}}\nimpl Show for Int {{\n  fn show(self: Self) -> String {{ \"b\" }}\n}}\nfn main() {{}}"
            ),
            "duplicate trait implementation",
        ),
    ] {
        let d = failure(&source);
        assert_eq!(d.code, "SHK-T007", "{source}");
        assert!(d.message.contains(needle), "{source}\n{}", d.message);
    }
}

#[test]
fn indistinct_built_in_implementers_are_called_only_on_known_types() {
    let both = format!(
        "{SHOW}trait Greet: Show {{\n  fn greet(self: Self) -> String {{ \"hi \" + self.show() }}\n}}\n\
         impl Show for Char {{\n  fn show(self: Self) -> String {{ \"c\" }}\n}}\n\
         impl Show for String {{\n  fn show(self: Self) -> String {{ \"s\" }}\n}}\n\
         impl Greet for String {{}}\n\
         impl[T: Show] Show for Array[T] {{\n  fn show(self: Self) -> String {{ \"a\" }}\n}}\n\
         fn f[T: Show](x: T) -> String {{ x.show() }}\n"
    );
    // Calls on values of known type pick each implementation everywhere.
    let fine = format!(
        "{both}fn main() effects {{ Console }} {{ println(('x'.show(), \"x\".show(), Show.show('y'))) }}"
    );
    assert_eq!(run(&fine).unwrap(), "(\"c\", \"s\", \"c\")\n");
    for body in [
        "println(f('x'))",
        "let d: dyn Show = \"x\"\n  println(d.show())",
        "println(['x'].show())",
        "println(\"x\".greet())",
        "let d: dyn Greet = \"x\"\n  println(d.greet())",
    ] {
        let source = format!("{both}fn main() effects {{ Console }} {{\n  {body}\n}}");
        let d = failure(&source);
        assert_eq!(d.code, "SHK-T007", "{body}");
        assert!(
            d.message.contains("both implement Show")
                && d.message.contains("which cannot tell")
                && d.message.contains("ADR 0174"),
            "{body}: {}",
            d.message
        );
    }
    // Integer widths share one representation in JavaScript too.
    let widths = format!(
        "{SHOW}impl Show for Int {{\n  fn show(self: Self) -> String {{ \"i\" }}\n}}\n\
         impl Show for U8 {{\n  fn show(self: Self) -> String {{ \"u\" }}\n}}\n\
         fn f[T: Show](x: T) -> String {{ x.show() }}\n"
    );
    let fine =
        format!("{widths}fn main() effects {{ Console }} {{ println((1.show(), 1u8.show())) }}");
    assert_eq!(run(&fine).unwrap(), "(\"i\", \"u\")\n");
    let d = failure(&format!(
        "{widths}fn main() effects {{ Console }} {{ println(f(1u8)) }}"
    ));
    assert!(
        d.message.starts_with("U8 and Int both implement Show"),
        "{}",
        d.message
    );
}

#[test]
fn rejected_built_in_targets_suggest_only_what_compiles() {
    // A built-in generic type takes no inherent impl, so the advice for a
    // concrete instance names only the generic trait impl.
    let array = failure(&format!(
        "{SHOW}impl Show for Array[Int] {{\n  fn show(self: Self) -> String {{ \"a\" }}\n}}\nfn main() {{}}"
    ));
    assert_eq!(
        array.message,
        "a trait is implemented for every instance of a generic type, not for one such as Array[Int]; write impl[T] Show for Array[T] (ADR 0162)"
    );
    let tuple = failure(&format!(
        "{SHOW}impl Show for (Int, String) {{\n  fn show(self: Self) -> String {{ \"t\" }}\n}}\nfn main() {{}}"
    ));
    assert_eq!(
        tuple.message,
        "a trait is implemented for every instance of a generic type, not for one such as (Int, String); write impl[T, U] Show for (T, U) (ADR 0162)"
    );
    // A specialized inherent impl never shows its synthetic parameters.
    let inherent =
        failure("impl Array[Int] {\n  fn total(self: Self) -> Int { 0 }\n}\nfn main() {}");
    assert_eq!(
        inherent.message,
        "an inherent impl cannot add methods to the built-in type Array; declare a trait in this module and implement it for Array (ADR 0174)"
    );
}

//! The built-in namespaces written in Shiki (ADR 0291) need no Cargo
//! feature: their byte and text conversions (`Bytes.utf8`,
//! `Bytes.from_utf8`, `Bytes.from_latin1`, `Bytes.to_latin1`) and Digest
//! are runtime modules without dependencies, so such programs build
//! offline for native and WASI. A name that shadows a namespace never
//! links its module.
use shiki_interpreter::{Session, check};
use shiki_syntax::load;
use std::io::ErrorKind;

fn features(source: &str) -> Vec<&'static str> {
    let source = source.to_owned();
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            let program = load(&source, |_, _| Err(ErrorKind::NotFound.into()))
                .unwrap_or_else(|d| panic!("{}", d.message));
            let checked = check(&program).unwrap_or_else(|d| panic!("{}", d.message));
            let mut out = vec![];
            checked
                .run(&mut out)
                .unwrap_or_else(|d| panic!("{}", d.message));
            checked.runtime_features()
        })
        .unwrap()
        .join()
        .unwrap()
}

#[test]
fn builtin_namespaces_in_shiki_need_no_runtime_feature() {
    for source in [
        r#"fn main() { assert WebFormat.cookie("a", "b").unwrap() == "a=b" }"#,
        r#"fn main() {
  assert WebFormat.encode("a b").unwrap() == "a%20b"
  assert WebFormat.decode("a%20b").unwrap() == "a b"
  assert WebFormat.query("a=1").unwrap().len() == 1
  assert WebFormat.form("application/x-www-form-urlencoded", [97, 61, 49], 64).unwrap().len() == 1
}"#,
        "import std.url\nfn main() { assert url.decode(url.encode(\"日本 語\").unwrap()).unwrap() == \"日本 語\" }",
        r#"fn main() {
  let id = Ident.ulid_new(1, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]).unwrap()
  assert Ident.ulid_encode(Ident.ulid_decode(id).unwrap()).unwrap() == id
  assert Ident.ulid_next(id, 1, Array.filled(10, 0)).is_ok()
  assert Ident.uuid_stamp(Array.filled(16, 0), 4).unwrap()[6] == 64
  assert Ident.uuid_name(5, Array.filled(16, 0), [97]).unwrap().len() == 16
  assert Ident.nanoid_step("ab", 4).unwrap() == 4
  assert Ident.nanoid("ab", 2, [0, 1, 0, 1]).unwrap().is_some()
}"#,
        r#"fn main() {
  assert Bytes.from_utf8(Bytes.utf8("é").unwrap()).unwrap() == "é"
  assert Bytes.from_latin1(Bytes.to_latin1("é").unwrap()).unwrap() == "é"
}"#,
    ] {
        assert_eq!(features(source), Vec::<&str>::new(), "{source}");
    }
    // The other byte codecs still need the `binary` feature.
    assert_eq!(
        features(r#"fn main() { assert Bytes.hex([1]).unwrap() == "01" }"#),
        ["binary"]
    );
}

#[test]
fn a_local_named_like_a_namespace_links_no_module() {
    let program = load(
        "struct Box { x: Int }\nfn main() effects { Console } {\n  let WebFormat = Box { x: 42 }\n  println(WebFormat.x)\n}\n",
        |_, _| Err(ErrorKind::NotFound.into()),
    )
    .unwrap();
    assert!(program.implicit.is_empty());
    assert!(
        program
            .functions
            .iter()
            .all(|f| !f.name.text.starts_with("std::")),
        "{:?}",
        program
            .functions
            .iter()
            .map(|f| &f.name.text)
            .collect::<Vec<_>>()
    );
    let used = load(
        "fn main() effects { Console } { println(WebFormat.encode(\"a\")) }",
        |_, _| Err(ErrorKind::NotFound.into()),
    )
    .unwrap();
    assert_eq!(used.implicit, ["WebFormat"]);
    let selected = load(
        "import a.{WebFormat}\nfn main() effects { Console } { println(WebFormat()) }",
        |path, _| {
            assert_eq!(path, "a");
            Ok("module a\npub fn WebFormat() -> Int { 7 }\n".into())
        },
    )
    .unwrap();
    assert!(selected.implicit.is_empty());
}

#[test]
fn earlier_repl_definitions_shadow_namespaces() {
    let value = |repl: &mut Session, input: &str| {
        repl.submit(input, false, &mut vec![])
            .map(|v| v.unwrap_or_default())
            .unwrap_or_else(|d| panic!("{input}: {}", d.message))
    };
    let mut repl = Session::default();
    value(&mut repl, "struct WebFormat { x: Int }");
    value(
        &mut repl,
        "impl WebFormat { fn zero() -> WebFormat { WebFormat { x: 0 } } }",
    );
    assert_eq!(value(&mut repl, "WebFormat.zero().x"), "0");
    let mut repl = Session::default();
    value(&mut repl, "struct Box { x: Int }");
    value(&mut repl, "let WebFormat = Box { x: 42 }");
    assert_eq!(value(&mut repl, "WebFormat.x"), "42");
    assert_eq!(value(&mut repl, "Ident.nanoid_step(\"ab\", 4)"), "Ok(4)");
}

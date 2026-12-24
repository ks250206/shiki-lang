use super::*;
use std::fs;

fn parse(text: &str, world: Option<&str>) -> Schema {
    Schema::parse("app.wit", text, world, &Limits::CONTRACT).unwrap_or_else(|e| panic!("{e}"))
}

fn error(text: &str, world: Option<&str>) -> String {
    match Schema::parse("app.wit", text, world, &Limits::CONTRACT) {
        Ok(_) => panic!("resolved: {text}"),
        Err(e) => e.to_string(),
    }
}

#[track_caller]
fn contains(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(text.contains(part), "expected {part:?} in:\n{text}");
    }
}

/// A directory with the given files.
fn package(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    dir
}

fn load(dir: &tempfile::TempDir, world: Option<&str>) -> Result<Schema, Error> {
    Schema::load(dir.path(), world, &Limits::CONTRACT)
}

fn load_error(dir: &tempfile::TempDir) -> String {
    load(dir, None).err().expect("an error").to_string()
}

fn keys(schema: &Schema) -> Vec<String> {
    schema.functions.iter().map(|f| f.key.to_string()).collect()
}

fn key(direction: Direction, item: Item, function: &str) -> Key {
    Key {
        direction,
        item,
        function: function.into(),
    }
}

/// The nominal identity of a parameter's type.
fn param_type<'a>(schema: &'a Schema, key: &Key) -> &'a TypeName {
    let TypeRef::Id(id) = schema.function(key).unwrap().params[0].ty else {
        panic!("expected a definition")
    };
    let id = match schema.types[id].kind {
        Kind::Own(TypeRef::Id(id)) | Kind::Borrow(TypeRef::Id(id)) => id,
        _ => id,
    };
    schema.types[id].name.as_ref().unwrap()
}

const KV: &str = "acme:store/kv@1.2.0";

#[test]
fn a_world_is_selected_explicitly_or_must_be_unique() {
    let text = "package acme:app@1.0.0;
world first { export f: func(); }
world second { export g: func(); }";
    assert_eq!(parse(text, Some("second")).world, "acme:app/second@1.0.0");
    let qualified = parse(text, Some("acme:app/first@1.0.0"));
    assert_eq!(keys(&qualified), ["export f"]);
    contains(
        &error(text, None),
        &[
            "has 2; select one with --world",
            "acme:app/first@1.0.0 (app.wit:2:7)",
            "acme:app/second@1.0.0 (app.wit:3:7)",
        ],
    );
    contains(
        &error(text, Some("third")),
        &["unknown WIT world 'third'", "acme:app/first@1.0.0"],
    );
    // The version is part of the name and is never inferred.
    for name in ["acme:app/first", "acme:app/first@1.0.1", "acme:app/first@1"] {
        contains(
            &error(text, Some(name)),
            &["unknown WIT world", "acme:app/first@1.0.0"],
        );
    }
    contains(
        &error("package a:b; interface i {}", None),
        &["package 'a:b' has none"],
    );
}

#[test]
fn a_world_of_a_dependency_needs_its_qualified_name() {
    let dir = package(&[
        (
            "app.wit",
            "package acme:app; world app { export f: func(); }",
        ),
        (
            "deps/lib.wit",
            "package acme:lib; world lib { export g: func(); }",
        ),
    ]);
    assert_eq!(load(&dir, None).unwrap().world, "acme:app/app");
    assert_eq!(
        load(&dir, Some("acme:lib/lib")).unwrap().world,
        "acme:lib/lib"
    );
    let e = load(&dir, Some("lib")).err().unwrap().to_string();
    contains(&e, &["needs its qualified name", "acme:lib/lib"]);
}

#[test]
fn named_inline_and_world_level_items_are_distinct() {
    let schema = parse(
        "package acme:store@1.2.0;
interface kv { get: func(k: string) -> s64; }
world app {
  import now: func() -> s64;
  import ops: interface { get: func(k: string) -> s64; }
  import kv;
  export kv;
  export %get: func(k: string) -> s64;
  export run: interface { run: func(); }
}",
        None,
    );
    let mut names = keys(&schema);
    names.sort();
    assert_eq!(
        names,
        [
            "export acme:store/kv@1.2.0#get",
            "export get",
            "export run#run",
            "import acme:store/kv@1.2.0#get",
            "import now",
            "import ops#get",
        ]
    );
    let named = Item::Interface(KV.into());
    for (direction, item) in [
        (Direction::Export, named.clone()),
        (Direction::Import, named),
        (Direction::Export, Item::World),
        (Direction::Import, Item::Inline("ops".into())),
    ] {
        assert!(schema.function(&key(direction, item, "get")).is_some());
    }
    // An inline interface and a function with its name are not confused.
    let run = Item::Inline("run".into());
    assert!(
        schema
            .function(&key(Direction::Export, run, "run"))
            .is_some()
    );
    assert!(
        schema
            .function(&key(Direction::Export, Item::World, "run"))
            .is_none()
    );
    // A name in one direction does not exist in the other.
    assert!(
        schema
            .function(&key(Direction::Export, Item::World, "now"))
            .is_none()
    );
    for row in &schema.functions {
        assert!(row.location.as_ref().unwrap().starts_with("app.wit:"));
        schema.signature(row, wit_parser::abi::AbiVariant::GuestExport);
    }
}

#[test]
fn use_and_aliases_keep_the_original_owner() {
    let schema = parse(
        "package acme:app;
interface types { record entry { n: s64 } type count = s64; type again = entry; }
interface api { use types.{entry as item, again, count}; type list-of = list<item>;
  put: func(e: item); put-again: func(e: again); many: func(e: list-of, n: count); }
world app { use types.{entry as mine}; import types; export api; export f: func(e: mine); }",
        None,
    );
    let api = || Item::Interface("acme:app/api".into());
    let owner = Item::Interface("acme:app/types".into());
    for k in [
        key(Direction::Export, api(), "put"),
        key(Direction::Export, api(), "put-again"),
        key(Direction::Export, Item::World, "f"),
    ] {
        let name = param_type(&schema, &k);
        assert_eq!((&name.owner, name.name.as_str()), (&owner, "entry"), "{k}");
        // `types` is only imported, so an exported interface uses that one.
        assert_eq!(name.direction, Direction::Import);
    }
    let many = schema
        .function(&key(Direction::Export, api(), "many"))
        .unwrap();
    assert_eq!(many.params[1].ty, TypeRef::Primitive(Type::S64));
    assert_eq!(
        schema
            .types
            .iter()
            .filter(|t| matches!(t.kind, Kind::Record(_)))
            .count(),
        1
    );
}

#[test]
fn an_imported_and_exported_interface_has_two_sets_of_types() {
    let schema = parse(
        "package acme:app;
interface x { resource r; record rec { n: s64 } take: func(v: r); put: func(v: rec); }
interface y { use x.{r, rec as renamed}; take: func(v: r); put: func(v: renamed); }
world app { import x; export y; export x; import f: func(v: rec); use x.{rec}; }",
        None,
    );
    let interface = |name: &str| Item::Interface(format!("acme:app/{name}"));
    let direction = |d, item, f| param_type(&schema, &key(d, item, f)).direction;
    for f in ["take", "put"] {
        assert_eq!(
            direction(Direction::Import, interface("x"), f),
            Direction::Import
        );
        assert_eq!(
            direction(Direction::Export, interface("x"), f),
            Direction::Export
        );
        // The alias follows the exported owner, whatever the order in WIT.
        assert_eq!(
            direction(Direction::Export, interface("y"), f),
            Direction::Export
        );
    }
    assert_eq!(
        direction(Direction::Import, Item::World, "f"),
        Direction::Import
    );
    let id = |d, item| schema.function(&key(d, item, "put")).unwrap().params[0].ty;
    assert_ne!(
        id(Direction::Import, interface("x")),
        id(Direction::Export, interface("x"))
    );
    assert_eq!(
        id(Direction::Export, interface("y")),
        id(Direction::Export, interface("x"))
    );
    let resources = schema
        .types
        .iter()
        .filter(|t| matches!(t.kind, Kind::Resource));
    let mut directions = resources
        .map(|t| t.name.as_ref().unwrap().direction)
        .collect::<Vec<_>>();
    directions.sort();
    assert_eq!(directions, [Direction::Import, Direction::Export]);
    // The separation does not change the WIT that is embedded.
    let (resolve, _) = schema.original();
    assert_eq!(resolve.interfaces.len(), 2);
}

#[test]
fn two_versions_of_one_interface_coexist() {
    let kv = |v: &str, ty: &str| {
        format!(
            "package acme:store@{v}; interface kv {{ record entry {{ n: {ty} }} get: func(e: entry); }}"
        )
    };
    let dir = package(&[
        (
            "app.wit",
            "package acme:app; world app { export acme:store/kv@1.2.0; export acme:store/kv@2.0.0; import acme:store/kv@2.0.0; }",
        ),
        ("deps/one/kv.wit", &kv("1.2.0", "s64")),
        ("deps/two/kv.wit", &kv("2.0.0", "u8")),
    ]);
    let schema = load(&dir, None).unwrap();
    let get = |d, v: &str| {
        let item = Item::Interface(format!("acme:store/kv@{v}"));
        schema.function(&key(d, item, "get")).unwrap().params[0].ty
    };
    let ids = [
        get(Direction::Export, "1.2.0"),
        get(Direction::Export, "2.0.0"),
        get(Direction::Import, "2.0.0"),
    ];
    assert!(ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2]);
    let modules = schema.modules(Direction::Export).unwrap();
    assert_eq!(
        modules.into_values().collect::<Vec<_>>(),
        ["kv_v1_2_0", "kv_v2_0_0"]
    );
    let modules = schema.modules(Direction::Import).unwrap();
    assert_eq!(
        modules.into_values().collect::<Vec<_>>(),
        ["wit.acme.store.kv"]
    );
}

/// The table of ADR 0364, section 2, in both orders.
#[test]
fn module_names_do_not_depend_on_order() {
    let packages = "package acme:app;
package acme:store@1.2.0 { interface kv { f: func(); } }
package acme:store@2.0.0 { interface kv { f: func(); } }
package other:cache@1.0.0 { interface kv { f: func(); } }
package other:store { interface kv { f: func(); } }
package acme:plain { interface kv { f: func(); } }
package acme:plain@1.0.0-rc.1 { interface kv { f: func(); } interface %type { f: func(); } }
";
    let (a1, a2, c) = (KV, "acme:store/kv@2.0.0", "other:cache/kv@1.0.0");
    let inline = "kv: interface { f: func(); }";
    for exports in [
        vec![(a1, "kv")],
        vec![(a1, "kv_v1_2_0"), (a2, "kv_v2_0_0")],
        vec![(a1, "store_kv"), (c, "cache_kv")],
        vec![(inline, "kv"), (a1, "store_kv")],
        vec![
            (a1, "store_kv_v1_2_0"),
            (a2, "store_kv_v2_0_0"),
            (c, "cache_kv"),
        ],
        vec![(a1, "acme_store_kv"), ("other:store/kv", "other_store_kv")],
        vec![
            ("acme:plain/kv", "kv_unversioned"),
            ("acme:plain/kv@1.0.0-rc.1", "kv_v1_0_0_rc_1"),
        ],
        vec![("acme:plain/%type@1.0.0-rc.1", "wit_type")],
    ] {
        let mut order = exports.clone();
        for _ in 0..2 {
            let body = order
                .iter()
                .map(|(e, _)| format!("export {};", e.trim_end_matches(';')))
                .collect::<String>()
                .replace("};", "}");
            let schema = parse(&format!("{packages}world app {{ {body} }}"), None);
            let modules = schema.modules(Direction::Export).unwrap();
            for (item, module) in &exports {
                let item = if *item == inline {
                    Item::Inline("kv".into())
                } else {
                    Item::Interface(item.replace('%', ""))
                };
                assert_eq!(&modules[&item], module, "{body}");
            }
            order.reverse();
        }
    }
    let schema = parse(
        &format!("{packages}world app {{ import {a1}; import {a2}; import {c}; import {inline} }}"),
        None,
    );
    assert_eq!(
        schema
            .modules(Direction::Import)
            .unwrap()
            .into_values()
            .collect::<Vec<_>>(),
        [
            "wit.acme.store.kv_v1_2_0",
            "wit.acme.store.kv_v2_0_0",
            "wit.other.cache.kv",
            "wit.world.kv"
        ]
    );
}

#[test]
fn equal_final_module_names_are_an_error() {
    let schema = parse(
        "package acme:app;
package a:b { interface kv { f: func(); } }
package c:d { interface kv { f: func(); } }
package e:f { interface b-kv { f: func(); } }
world app { export a:b/kv; export c:d/kv; export e:f/b-kv; }",
        None,
    );
    let e = schema.modules(Direction::Export).unwrap_err().to_string();
    contains(&e, &["a:b/kv", "e:f/b-kv", "'b_kv'", "app.wit:"]);
}

#[test]
fn name_collisions_have_both_positions() {
    let e = error(
        "package acme:app;
interface api {
  record %for { n: s64 }
  record wit-for { %if: s64, wit-if: s64 }
  %match: func();
  wit-match: func(%else: s64, wit-else: s64);
  variant v { some, case-some }
}
world app { export api; }",
        None,
    );
    contains(
        &e,
        &[
            "app.wit:6:3: 'wit-match' and 'match' (app.wit:5:3) in export acme:app/api both become 'wit_match'",
            "both become 'wit_if'",
            "both become 'wit_else'",
            "both become 'CaseSome'",
        ],
    );
    // The same names in different scopes are fine.
    parse(
        "package a:b; interface x { f: func(); } interface y { f: func(); } world w { import x; export x; export y; export f: func(); }",
        None,
    );
}

#[test]
fn directories_use_exact_versions_and_report_the_search() {
    let app = "package acme:app;\nworld app { import acme:dep/api@1.0.0; }";
    let dep = "package acme:dep@1.0.0;\n// use acme:leaf/l@2.0.0 in a comment\ninterface api { use acme:leaf/l@2.0.0.{t}; f: func(x: t); }";
    let dir = package(&[
        ("app.wit", app),
        ("more.wit", "interface more {}"),
        ("notes.txt", "not WIT"),
        ("deps/dep.wit", dep),
        (
            "deps/leaf/a.wit",
            "package acme:leaf@2.0.0; interface l { type t = s64; }",
        ),
        ("deps/leaf/deps/ignored.wit", "not WIT either"),
    ]);
    let schema = load(&dir, None).unwrap();
    assert_eq!(
        schema
            .files
            .iter()
            .map(|f| f.path.as_str())
            .collect::<Vec<_>>(),
        ["app.wit", "deps/dep.wit", "deps/leaf/a.wit", "more.wit"]
    );
    fs::write(
        dir.path().join("deps/leaf/a.wit"),
        "package acme:leaf@2.1.0; interface l { type t = s64; }",
    )
    .unwrap();
    let e = load_error(&dir);
    contains(
        &e,
        &[
            "dep.wit:3:21: package 'acme:leaf@2.0.0' was not found",
            "'acme:app' (",
            "app.wit:2:20) -> 'acme:dep@1.0.0' (",
            "-> 'acme:leaf@2.0.0'",
            "found 'acme:leaf@2.1.0'",
            "*.wit",
        ],
    );
    fs::remove_dir_all(dir.path().join("deps")).unwrap();
    contains(
        &load_error(&dir),
        &[
            "app.wit:2:20: package 'acme:dep@1.0.0' was not found",
            "deps",
        ],
    );
    // One file has no deps, even if a directory is next to it.
    contains(
        &error(app, None),
        &["app.wit:2:20", "a single WIT file has no deps"],
    );
}

#[test]
fn package_interface_and_type_cycles_are_reported() {
    let dir = package(&[
        ("app.wit", "package a:a;\nworld app { import b:b/i; }"),
        ("deps/b.wit", "package b:b;\ninterface i { use c:c/i.{t}; }"),
        ("deps/c.wit", "package c:c;\ninterface i { use b:b/i.{t}; }"),
    ]);
    contains(
        &load_error(&dir),
        &[
            "c.wit:2:19: packages depend on each other: 'b:b' (",
            "b.wit:2:19) -> 'c:c' (",
            "c.wit:2:19) -> 'b:b'",
        ],
    );
    let e = error(
        "package a:b;\ninterface x { use y.{t}; }\ninterface y { use x.{t}; }\nworld w { export x; }",
        None,
    );
    contains(&e, &["app.wit:3:11: invalid WIT:", "depends on itself"]);
    let e = error(
        "package a:b;\nworld w {\n  record r { x: option<r> }\n  export f: func(x: r);\n}",
        None,
    );
    contains(&e, &["app.wit:3:24: invalid WIT:", "depends on itself"]);
}

#[test]
fn unresolved_names_have_positions() {
    for (text, parts) in [
        (
            "package a:b;\ninterface x { record r { n: s64 } }\nworld w { use x.{missing}; }",
            ["app.wit:3:18", "missing"],
        ),
        (
            "package a:b;\nworld w {\n  use absent.{t};\n}",
            ["app.wit:3:7", "absent"],
        ),
        (
            "package a:b;\nworld w { export f: func(x: nope); }",
            ["app.wit:2:29", "nope"],
        ),
        (
            "package a:b;\nworld w { export f func(); }",
            ["app.wit:2:20", "expected"],
        ),
    ] {
        contains(&error(text, None), &parts);
    }
    let dir = package(&[
        ("app.wit", "package a:a;\nworld app { import b:b/absent; }"),
        ("deps/b.wit", "package b:b; interface i {}"),
    ]);
    contains(&load_error(&dir), &["app.wit:2:24", "absent"]);
}

#[test]
fn a_package_is_defined_once() {
    let dir = package(&[
        ("app.wit", "package a:a; world app {}"),
        ("deps/one.wit", "package b:b@1.0.0;"),
        ("deps/two.wit", "// copy\npackage b:b@1.0.0;"),
    ]);
    contains(
        &load_error(&dir),
        &[
            "two.wit:2:9: package 'b:b@1.0.0' is already defined at ",
            "one.wit:1:9",
        ],
    );
}

#[test]
fn unsupported_features_name_their_issue() {
    let world = |body: &str| format!("package a:b;\nworld w {{\n{body}\n}}");
    let labels = |n: usize| (0..n).map(|i| format!("l{i}, ")).collect::<String>();
    for (body, parts) in [
        (
            "export f: async func();",
            vec!["app.wit:3:8", "export f is an 'async'", "#650"],
        ),
        (
            "export f: func(x: stream<u8>);",
            vec!["app.wit:3:19", "'stream'", "#650"],
        ),
        (
            "export f: func() -> future<u8>;",
            vec!["app.wit:3:21", "'future'", "#650"],
        ),
        (
            "export f: func(x: error-context);",
            vec!["app.wit:3:16", "'error-context'", "#650"],
        ),
        (
            "type e = error-context; record r { x: e }",
            vec!["app.wit:3:", "'error-context'", "#650"],
        ),
        ("flags none {}", vec!["app.wit:3:7", "0 labels"]),
        (
            &format!("flags many {{ {} }}", labels(33)),
            vec!["app.wit:3:7", "33 labels"],
        ),
    ] {
        contains(&error(&world(body), None), &parts);
    }
    for n in [1, 8, 9, 16, 17, 32] {
        let text = world(&format!(
            "flags f {{ {} }} export g: func(x: f);",
            labels(n)
        ));
        let schema = parse(&text, None);
        let row = schema
            .types
            .iter()
            .find(|t| matches!(t.kind, Kind::Flags(_)))
            .unwrap();
        let size = if n <= 8 {
            1
        } else if n <= 16 {
            2
        } else {
            4
        };
        assert_eq!((row.size, row.align, row.flat), (size, size, Some(1)));
    }
    // An existing file for `Wit.call` can define a type that nothing uses.
    let unused = world("flags none {}\nexport f: func();");
    Schema::parse("a.wit", &unused, None, &Limits::CALL).unwrap();
}

#[test]
fn wasi_0_3_is_rejected_only_if_the_world_uses_it() {
    let text = |version: &str| {
        format!(
            "package a:b;
package wasi:clocks@0.3.0 {{ interface t {{ now: func() -> u64; }} }}
package wasi:clocks@0.2.8 {{ interface t {{ now: func() -> u64; }} }}
world w {{ import wasi:clocks/t@{version}; }}"
        )
    };
    parse(&text("0.2.8"), None);
    contains(
        &error(&text("0.3.0"), None),
        &["wasi:clocks/t@0.3.0", "WASI 0.3", "#650"],
    );
}

#[test]
fn unstable_items_are_absent() {
    let schema = parse(
        "package a:b@1.0.0; interface i { @unstable(feature = x) hidden: func(); @since(version = 1.0.0) shown: func(); } world w { export i; }",
        None,
    );
    assert_eq!(keys(&schema), ["export a:b/i@1.0.0#shown"]);
}

#[test]
fn depth_type_and_function_limits() {
    let nested = |levels: usize| {
        let lists = levels - 1;
        format!(
            "package a:b;\nworld w {{ export f: func(x: {}s64{}); }}",
            "list<".repeat(lists),
            ">".repeat(lists)
        )
    };
    parse(&nested(24), None);
    contains(
        &error(&nested(25), None),
        &["app.wit:2:", "exceeds 24 levels"],
    );
    // Named types reach the limit without any nested brackets.
    let chain = |levels: usize| {
        let records = (1..levels)
            .map(|i| {
                let inner = if i == 1 {
                    "s64".into()
                } else {
                    format!("r{}", i - 1)
                };
                format!("record r{i} {{ x: {inner} }}\n")
            })
            .collect::<String>();
        format!(
            "package a:b;\nworld w {{\n{records}export f: func(x: r{}); }}",
            levels - 1
        )
    };
    parse(&chain(24), None);
    // Only the innermost offender is reported.
    let e = error(&chain(40), None);
    contains(&e, &["app.wit:26:8: type nesting exceeds 24 levels"]);
    assert_eq!(e.lines().count(), 1, "{e}");
    // The parser itself must not recurse this far.
    contains(&error(&nested(60_000), None), &["exceeds 24 levels"]);
    let deep = Schema::parse("a.wit", &nested(10_000), None, &Limits::CALL);
    contains(&deep.err().unwrap().to_string(), &["a.wit:2:", "exceeds"]);

    let types = |n: usize| {
        let types = (0..n)
            .map(|i| format!("type a{i} = s64;"))
            .collect::<String>();
        format!("package a:b; world w {{ {types} }}")
    };
    parse(&types(4096), None);
    contains(&error(&types(4097), None), &["4097 types", "4096"]);
    let functions = |n: usize| {
        let f = (0..n)
            .map(|i| format!("export g{i}: func();"))
            .collect::<String>();
        format!("package a:b; world w {{ {f} }}")
    };
    parse(&functions(1024), None);
    // A long source line has no snippet, but still a position.
    let long = format!(
        "package a:b; world w {{ {}export f: nope(); }}",
        " ".repeat(600)
    );
    assert!(
        error(&long, None).starts_with("app.wit:1:"),
        "{}",
        error(&long, None)
    );
    contains(&error(&functions(1025), None), &["1025 functions", "1024"]);
}

#[test]
fn file_limits() {
    let limits = Limits {
        files: 3,
        file_bytes: 1024,
        total_bytes: 2048,
        ..Limits::CONTRACT
    };
    let load = |files: &[(&str, &str)]| {
        let dir = package(files);
        Schema::load(dir.path(), None, &limits)
            .map(|s| s.files.len())
            .map_err(|e| e.to_string())
    };
    let app = ("a.wit", "package a:b; world w {}");
    assert_eq!(
        load(&[app, ("b.wit", ""), ("deps/c.wit", "package c:c;")]),
        Ok(3)
    );
    contains(
        &load(&[
            app,
            ("b.wit", ""),
            ("c.wit", ""),
            ("deps/d.wit", "package d:d;"),
        ])
        .unwrap_err(),
        &["d.wit: more than 3 WIT files"],
    );
    let (fits, exceeds) = (" ".repeat(1024), " ".repeat(1025));
    assert_eq!(load(&[app, ("b.wit", &fits)]), Ok(2));
    contains(
        &load(&[app, ("b.wit", &exceeds)]).unwrap_err(),
        &["b.wit: WIT file exceeds 1 KiB"],
    );
    contains(
        &load(&[app, ("b.wit", &fits), ("c.wit", &fits)]).unwrap_err(),
        &["c.wit: WIT source exceeds 2 KiB"],
    );
    let contract = &Limits::CONTRACT;
    assert_eq!(
        (contract.files, contract.file_bytes, contract.total_bytes),
        (256, 1024 * 1024, 8 * 1024 * 1024)
    );
}

/// Sizes and expansions that would overflow or never finish.
#[test]
fn exponential_types_are_rejected_quickly() {
    let chain = |definition: fn(usize) -> String| {
        let types = (1..=20).map(definition).collect::<String>();
        format!("package a:b; world w {{ type t0 = s64; {types} export f: func(x: t20); }}")
    };
    let wide = chain(|i| {
        let fields = (0..20)
            .map(|f| format!("f{f}: t{}, ", i - 1))
            .collect::<String>();
        format!("record t{i} {{ {fields} }}\n")
    });
    contains(&error(&wide, None), &["larger than the memory"]);
    Schema::parse(
        "a.wit",
        &wide.replace("export f: func(x: t20);", ""),
        None,
        &Limits::CALL,
    )
    .unwrap();
    let cases = chain(|i| {
        let cases = (0..20)
            .map(|c| format!("c{c}(t{}), ", i - 1))
            .collect::<String>();
        format!("variant t{i} {{ {cases} }}\n")
    });
    contains(&error(&cases, None), &["expands to more than"]);
}

#[test]
fn long_interface_chains_do_not_exhaust_the_stack() {
    let mut text = String::from("package a:b;\ninterface i0 { type t = s64; }\n");
    for i in 1..2000 {
        text.push_str(&format!("interface i{i} {{ use i{}.{{t}}; }}\n", i - 1));
    }
    text.push_str("world w { export i1999; export f: func(); }");
    // A small stack stands for a chain as long as the file limits allow.
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(move || Schema::parse("a.wit", &text, None, &Limits::GENERATED).map(|_| ()))
        .unwrap()
        .join()
        .unwrap()
        .unwrap();
}

#[cfg(unix)]
#[test]
fn links_stay_inside_the_root() {
    use std::os::unix::fs::symlink;
    let outside = package(&[("x.wit", "package x:x;"), ("dir/y.wit", "package y:y;")]);
    let app = [
        ("app.wit", "package a:a; world app {}"),
        ("deps/real.wit", "package r:r;"),
    ];
    for (target, link) in [
        ("x.wit", "deps/x.wit"),
        ("dir", "deps/dir"),
        ("x.wit", "x.wit"),
    ] {
        let dir = package(&app);
        symlink(outside.path().join(target), dir.path().join(link)).unwrap();
        contains(&load_error(&dir), &[link, "leaves the WIT root"]);
    }
    let dir = package(&[app[0]]);
    symlink(outside.path(), dir.path().join("deps")).unwrap();
    contains(&load_error(&dir), &["deps", "leaves the WIT root"]);
    // A link inside the root is an ordinary file, and so is a linked root.
    let dir = package(&[app[0], ("shared.txt", "package s:s;")]);
    fs::create_dir(dir.path().join("deps")).unwrap();
    symlink("../shared.txt", dir.path().join("deps/s.wit")).unwrap();
    let root = outside.path().join("root");
    symlink(dir.path(), &root).unwrap();
    let schema = Schema::load(&root, None, &Limits::CONTRACT).unwrap();
    assert_eq!(schema.files.len(), 2);
}

#[test]
fn missing_paths_are_io_errors() {
    let dir = package(&[("empty/readme", "")]);
    let e = Schema::load(&dir.path().join("absent.wit"), None, &Limits::CONTRACT)
        .err()
        .unwrap();
    assert!(e.io);
    let e = Schema::load(&dir.path().join("empty"), None, &Limits::CONTRACT)
        .err()
        .unwrap();
    assert!(!e.io);
    contains(&e.to_string(), &["contains no .wit file"]);
}

#[test]
fn layouts_match_the_locked_parser() {
    let schema = parse(
        "package a:b; world w {
record r { a: u8, b: u64, c: string }
variant v { x, y(r), z(tuple<u8, f32>) }
enum e { a, b }
export f: func(a: v, b: option<option<s64>>, c: e, d: result<_, string>, l: list<r>);
}",
        None,
    );
    let (resolve, world) = schema.original();
    let mut sizes = wit_parser::SizeAlign::default();
    sizes.fill(resolve);
    assert_eq!(schema.types.len(), resolve.types.len());
    for (row, (id, _)) in schema.types.iter().zip(resolve.types.iter()) {
        let ty = Type::Id(id);
        assert_eq!(row.size, sizes.size(&ty).size_wasm32());
        assert_eq!(row.align, sizes.align(&ty).align_wasm32());
        let mut storage = [wit_parser::abi::WasmType::I32; Resolve::MAX_FLAT_PARAMS];
        let mut flat = wit_parser::abi::FlatTypes::new(&mut storage);
        let fits = resolve.push_flat(&ty, &mut flat);
        assert_eq!(row.flat, fits.then(|| flat.to_vec().len()));
    }
    let row = &schema.functions[0];
    let signature = schema.signature(row, wit_parser::abi::AbiVariant::GuestExport);
    let WorldItem::Function(f) = &resolve.worlds[world].exports[0] else {
        panic!()
    };
    assert_eq!(
        signature,
        resolve.wasm_signature(wit_parser::abi::AbiVariant::GuestExport, f)
    );
}

#[test]
fn conformance_reports_every_difference_by_name() {
    let schema = |body: &str| parse(&format!("package a:b; world w {{ {body} }}"), None);
    let expected = schema(
        "record r { a: s64, b: list<u8> } enum e { x, y }
export one: func(v: r); export two: func(n: s64) -> string; export three: func(v: e); export four: func(a: s64, b: s64);",
    );
    let same = schema(
        "enum e { x, y } record r { a: s64, b: list<u8> }
export four: func(a: s64, b: s64); export three: func(v: e); export two: func(n: s64) -> string; export one: func(v: r);",
    );
    expected.conform(&same, Direction::Export).unwrap();
    expected.conform(&same, Direction::Import).unwrap();
    let other = schema(
        "record r { a: s64, b: list<s8> } enum e { y, x }
export one: func(v: r); export two: func(n: s64); export three: func(v: e); export four: func(b: s64, a: s64); export five: func();",
    );
    let e = expected.conform(&other, Direction::Export).unwrap_err();
    assert_eq!(e.problems.len(), 5, "{e}");
    contains(
        &e.to_string(),
        &[
            "export one: parameter 'v': type 'r', field 'b': expected u8, found s8",
            "export two: result: expected string, found no value",
            "export three: parameter 'v': type 'e' has the cases x, y, found y, x",
            "export four: expected the parameters (a, b), found (b, a)",
            "unexpected export five",
        ],
    );
    contains(
        &other
            .conform(&expected, Direction::Export)
            .unwrap_err()
            .to_string(),
        &["missing export five"],
    );
}

/// The encoder drops an import without a caller. It must not change or add one.
#[test]
fn conformance_of_imports_allows_only_missing_ones() {
    let schema = |body: &str| parse(&format!("package a:b; world w {{ {body} }}"), None);
    let expected = schema("import one: func(x: u8) -> bool; import two: func();");
    expected.conform_imports(&expected).unwrap();
    expected
        .conform_imports(&schema("import two: func();"))
        .unwrap();
    expected.conform_imports(&schema("")).unwrap();
    for (body, message) in [
        (
            "import one: func(x: s8) -> bool;",
            "import one: parameter 'x': expected u8, found s8",
        ),
        ("import three: func();", "unexpected import three"),
    ] {
        let e = expected.conform_imports(&schema(body)).unwrap_err();
        assert_eq!(e.problems.len(), 1, "{e}");
        contains(&e.to_string(), &[message]);
    }
}

/// The rows contain only the scalar. A refinement needs its original name.
#[test]
fn spellings_keep_every_name_and_lead_to_its_origin() {
    let s = parse(
        "package a:b@1.0.0;
interface base { type percent = u8; type shares = list<percent>; record row { at: percent } }
interface user {
  use base.{percent as share, shares as all, row};
  type part = share;
  f: func(p: part, q: u8, r: option<all>) -> result<share, tuple<row, bool>>;
}
world w { import user; type local = s8; import g: func(x: local); export user; }",
        Some("w"),
    );
    fn show(s: &Schema, ty: &Spelling) -> String {
        match ty {
            Spelling::Named(named) => {
                let origin = s.origin(*named);
                let name = |d: Definition| format!("{} {}:{}", d.direction, d.owner, d.name);
                let own = name(s.definition(*named));
                if origin == *named {
                    own
                } else {
                    format!("{own} = {}", name(s.definition(origin)))
                }
            }
            Spelling::Primitive(ty) => format!("{ty:?}"),
            ty => {
                let parts = ty.parts().into_iter().map(|ty| show(s, ty));
                format!("[{}]", parts.collect::<Vec<_>>().join(", "))
            }
        }
    }
    for direction in [Direction::Import, Direction::Export] {
        let user = Item::Interface("a:b/user@1.0.0".into());
        let row = s.function(&key(direction, user.clone(), "f")).unwrap();
        assert_eq!(row.params[0].ty, TypeRef::Primitive(Type::U8));
        let (params, result) = s.spelled(row);
        let shown = params.iter().chain(&result).map(|ty| show(&s, ty));
        // `base` is only imported, so both directions of `user` share it.
        let (own, base) = (format!("{direction} {user}"), "import a:b/base@1.0.0");
        assert_eq!(
            shown.collect::<Vec<_>>(),
            [
                format!("{own}:part = {base}:percent"),
                "U8".into(),
                format!("[{own}:all = {base}:shares]"),
                format!("[{own}:share = {base}:percent, [{own}:row = {base}:row, Bool]]"),
            ]
        );
    }
    let world = s
        .function(&key(Direction::Import, Item::World, "g"))
        .unwrap();
    let (params, result) = s.spelled(world);
    assert_eq!(show(&s, &params[0]), "import world:local");
    assert!(result.is_none());
    let types = |item: &Item| {
        let types = s.imported_types(item).into_iter();
        types.map(|t| s.definition(t).name).collect::<Vec<_>>()
    };
    assert_eq!(types(&Item::World), ["local"]);
    let base = Item::Interface("a:b/base@1.0.0".into());
    assert_eq!(types(&base), ["percent", "shares", "row"]);
}

fn conform_error(expected: &str, actual: &str) -> Error {
    let load = |text: &str| Schema::parse("app.wit", text, Some("w"), &Limits::CONTRACT).unwrap();
    let (x, y) = (load(expected), load(actual));
    x.conform(&x, Direction::Export).unwrap();
    y.conform(&y, Direction::Export).unwrap();
    x.conform(&y, Direction::Export).unwrap_err()
}

/// The definitions agree in every case here. Only the identity differs.
#[test]
fn conformance_compares_the_direction_owner_and_version_of_a_type() {
    for definition in [
        "record r { n: s64 }",
        "variant r { a, b(s64) }",
        "enum r { a, b }",
        "flags r { a, b }",
        "resource r;",
    ] {
        let direction = |exports: &str| {
            format!(
                "package a:b; interface x {{ {definition} }} interface y {{ use x.{{r}}; put: func(v: list<r>); }}
world w {{ import x; {exports} export y; }}"
            )
        };
        let e = conform_error(&direction(""), &direction("export x;"));
        assert_eq!(e.problems.len(), 1, "{e}");
        contains(
            &e.to_string(),
            &[
                "app.wit:1:",
                "export a:b/y#put: parameter 'v': expected 'r' of import a:b/x, found 'r' of export a:b/x",
            ],
        );
        let owner = |from: &str| {
            format!(
                "package a:b; interface x {{ {definition} }} interface z {{ {definition} }}
interface y {{ use {from}.{{r}}; put: func(v: r); }} world w {{ export y; }}"
            )
        };
        contains(
            &conform_error(&owner("x"), &owner("z")).to_string(),
            &["expected 'r' of import a:b/x, found 'r' of import a:b/z"],
        );
        let version = |v: &str| {
            format!(
                "package a:b; package c:d@1.0.0 {{ interface x {{ {definition} }} }} package c:d@2.0.0 {{ interface x {{ {definition} }} }}
world w {{ use c:d/x@{v}.{{r}}; export put: func(v: r); }}"
            )
        };
        contains(
            &conform_error(&version("1.0.0"), &version("2.0.0")).to_string(),
            &["expected 'r' of import c:d/x@1.0.0, found 'r' of import c:d/x@2.0.0"],
        );
        let world = format!("package a:b; world w {{ {definition} export put: func(v: r); }}");
        contains(
            &conform_error(&world, &version("1.0.0")).to_string(),
            &["expected 'r' of import world a:b/w, found 'r' of import c:d/x@1.0.0"],
        );
    }
    // The types of a world belong to that world, its package and version.
    let store = |package: &str, body: &str| {
        format!("package {package}; world w {{ record entry {{ n: s64 }} {body} }}")
    };
    let put = "export put: func(e: entry);";
    let first = store("acme:store@1.0.0", put);
    for other in ["acme:store@2.0.0", "acme:store", "other:store@1.0.0"] {
        let id = other.replacen("store", "store/w", 1);
        contains(
            &conform_error(&first, &store(other, put)).to_string(),
            &[&format!(
                "expected 'entry' of import world acme:store/w@1.0.0, found 'entry' of import world {id}"
            )],
        );
    }
    // `include` copies a type into the including world.
    let included = format!(
        "{} world v {{ include w; }}",
        store("acme:store@1.0.0", put)
    );
    let schema = parse(&included, Some("v"));
    let put = key(Direction::Export, Item::World, "put");
    assert_eq!(
        param_type(&schema, &put).world.as_deref(),
        Some("acme:store/v@1.0.0")
    );
    // A name for a structural type is only an alias.
    let list = |body: &str| parse(&format!("package a:b; world w {{ {body} }}"), None);
    list("type l = list<s64>; export f: func(v: l);")
        .conform(&list("export f: func(v: list<s64>);"), Direction::Export)
        .unwrap();
}

#[test]
fn conformance_reports_independent_differences_together() {
    let world = |body: &str| format!("package a:b; world w {{ {body} }}");
    let lines = |x: &str, y: &str| {
        let e = conform_error(&world(x), &world(y));
        e.problems
            .into_iter()
            .map(|p| p.message)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        lines(
            "record r { a: s64, b: string } export f: func(v: r); export g: func(v: r);",
            "record r { a: string, b: s64 } export f: func(v: r); export g: func(v: r);",
        ),
        [
            "export f: parameter 'v': type 'r', field 'a': expected s64, found string",
            "export f: parameter 'v': type 'r', field 'b': expected string, found s64",
            "export g: parameter 'v': type 'r' differs as reported above",
        ]
    );
    assert_eq!(
        lines(
            "export f: func() -> result<s64, string>;",
            "export f: func() -> result<string, s64>;",
        ),
        [
            "export f: result: ok value: expected s64, found string",
            "export f: result: error value: expected string, found s64",
        ]
    );
    // A renamed parameter does not hide its type or the next one.
    assert_eq!(
        lines(
            "export f: func(a: s64, b: tuple<s64, u8>);",
            "export f: func(c: string, b: tuple<u64, s8>);",
        ),
        [
            "export f: expected the parameters (a, b), found (c, b)",
            "export f: parameter 'a': expected s64, found string",
            "export f: parameter 'b': element 1: expected s64, found u64",
            "export f: parameter 'b': element 2: expected u8, found s8",
        ]
    );
    // Fields are paired by name, and a renamed one by its position.
    assert_eq!(
        lines(
            "record r { a: s64, b: string, c: bool } export f: func(v: r);",
            "record r { b: s64, a: s64, d: char } export f: func(v: r);",
        ),
        [
            "export f: parameter 'v': type 'r' has the fields a, b, c, found b, a, d",
            "export f: parameter 'v': type 'r', field 'b': expected string, found s64",
            "export f: parameter 'v': type 'r', field 'c': expected bool, found char",
        ]
    );
}

#[test]
fn limits_and_versions_have_positions() {
    let functions = (0..1025)
        .map(|i| format!("export g{i}: func();\n"))
        .collect::<String>();
    // The first declaration past the limit is g1024.
    let e = error(&format!("package a:b; world w {{\n{functions}}}"), None);
    contains(&e, &["app.wit:1026:8: ", "1025 functions"]);
    let types = (0..4097)
        .map(|i| format!("type a{i} = s64;\n"))
        .collect::<String>();
    let e = error(&format!("package a:b; world w {{\n{types}}}"), None);
    contains(&e, &["app.wit:4098:6: ", "4097 types"]);

    let clocks = "package wasi:clocks@0.3.0 { interface t { now: func() -> u64; } world c {} }\n";
    let e = error(
        &format!("package a:b;\n{clocks}world w {{\n  import wasi:clocks/t@0.3.0;\n}}"),
        None,
    );
    contains(&e, &["app.wit:2:39: import 'wasi:clocks/t@0.3.0' uses"]);
    let e = error(
        &format!("package a:b;\n{clocks}"),
        Some("wasi:clocks/c@0.3.0"),
    );
    contains(&e, &["app.wit:2:71: world 'c' uses"]);
}

#[test]
fn all_parameters_of_a_function_together_have_a_size_limit() {
    // About 800 KB, so 6000 of them are more than wasm32 can address.
    let record = |name: &str, inner: &str, n: usize| {
        let fields = (0..n)
            .map(|i| format!("m{i}: {inner}, "))
            .collect::<String>();
        format!("record {name} {{ {fields} }}\n")
    };
    let text = |params: usize| {
        let params = (0..params)
            .map(|i| format!("p{i}: b, "))
            .collect::<String>();
        format!(
            "package a:b; world w {{\n{}{}export f: func({params}); }}",
            record("a", "s64", 100),
            record("b", "a", 1000)
        )
    };
    let generated = |n| Schema::parse("app.wit", &text(n), None, &Limits::GENERATED);
    // Every profile needs this one, because the layout code would overflow.
    let e = generated(6000).err().unwrap().to_string();
    contains(
        &e,
        &["app.wit:4:8: export f: its 6000 parameters are together larger than the memory"],
    );
    let schema = generated(1000).unwrap();
    assert_eq!(schema.functions[0].params_size, 800_000 * 1000);
    assert_eq!(schema.functions[0].params[999].offset, 800_000 * 999);

    // A contract also limits the expanded types of all functions together.
    let e = error(&text(6000), None);
    contains(&e, &["together larger", "more than 1048576 nested types"]);
    let split = (0..30)
        .map(|i| format!("export f{i}: func(p: b) -> b;\n"))
        .collect::<String>();
    let split = text(1).replace("export f: func(p0: b, );", &split);
    contains(
        &error(&split, None),
        &["app.wit:9:8: export f5: the functions of the world up to this one expand"],
    );
    Schema::parse("app.wit", &split, None, &Limits::CALL).unwrap();
}

#[test]
fn repeated_includes_are_counted_before_they_are_copied() {
    let functions = (0..1000)
        .map(|i| format!("import g{i}: func();\n"))
        .collect::<String>();
    let worlds = |n: usize| {
        let worlds = (0..n)
            .map(|i| format!("world w{i} {{ include base; }}\n"))
            .collect::<String>();
        format!("package a:b; world base {{\n{functions}}}\n{worlds}")
    };
    // Resolved, this would have 20 million functions.
    let start = std::time::Instant::now();
    let e = error(&worlds(20_000), Some("base"));
    contains(
        &e,
        &["app.wit:21002:7: resolving 40001 worlds and includes"],
    );
    // A few copies pass this check and fail the exact count.
    let e = error(&worlds(2), Some("base"));
    contains(&e, &["app.wit:", "3000 functions, and the limit is 1024"]);
    // A renamed item is a new item.
    let renames = (0..1000)
        .map(|i| format!("g{i} as h{i}, "))
        .collect::<String>();
    let text = format!(
        "package a:b; world base {{\n{functions}}} world w {{ include base; include base with {{ {renames} }} }}"
    );
    contains(&error(&text, Some("w")), &["3000 functions"]);
    // Each world doubles the copies of `g0`, and each copy has all parameters.
    let params = (0..5000)
        .map(|i| format!("p{i}: s64, "))
        .collect::<String>();
    let mut text = format!("package a:b; world w0 {{ import g0: func({params}); }}\n");
    for i in 0..9 {
        let n = 1 << i;
        let renames = (0..n)
            .map(|f| format!("g{f} as g{}, ", f + n))
            .collect::<String>();
        text.push_str(&format!(
            "world w{} {{ include w{i}; include w{i} with {{ {renames} }} }}\n",
            i + 1
        ));
    }
    contains(&error(&text, Some("w9")), &["app.wit:10:7: resolving 28"]);
    // One type of a world is one item, but each copy has all its members.
    let list = |member: &str, n: usize| {
        (0..n)
            .map(|i| format!("{}, ", member.replace('#', &i.to_string())))
            .collect::<String>()
    };
    for body in [
        format!("record r {{ {} }}", list("m#: s64", 10_000)),
        format!("variant r {{ {} }}", list("m#(s64)", 10_000)),
        format!("enum r {{ {} }}", list("m#", 10_000)),
        format!("flags r {{ {} }}", list("m#", 10_000)),
        format!("type r = tuple<{}>;", list("s64", 10_000)),
    ] {
        let includes = list("world w#", 1000).replace(", ", " { include base; }\n");
        let text = format!("package a:b; world base {{\n{body}\n}}\n{includes}");
        let e = error(&text, Some("base"));
        contains(
            &e,
            &["app.wit:1003:7: resolving 2001 worlds and includes with 1000"],
        );
    }
    // An inline interface is one item, but each renamed copy has all its
    // functions, types and members.
    let functions = list("g#: func()", 1024).replace(", ", "; ");
    for body in [
        functions,
        list("type t# = u8", 1024).replace(", ", "; "),
        format!("f: func(x: tuple<{}>);", list("s64", 1024)),
        format!("record r {{ {} }}", list("m#: s64", 1024)),
    ] {
        let base = format!("world base {{ import api: interface {{ {body} }} }}");
        let includes = (0..200)
            .map(|i| format!("world w{i} {{ include base with {{ api as x{i} }} }}\n"))
            .collect::<String>();
        let text = format!("package a:b; {base}\n{includes}");
        let e = error(&text, Some("base"));
        contains(
            &e,
            &["app.wit:201:7: resolving 401 worlds and includes with 20"],
        );
        // A few copies are within the limit.
        let text = format!("package a:b; {base}\nworld w {{ include base with {{ api as x }} }}");
        let few = Schema::parse("a.wit", &text, Some("w"), &Limits::CALL);
        let few = few.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(!few.contains("worlds and includes"), "{few}");
    }
    assert!(start.elapsed().as_secs() < 30);
}

#[test]
fn an_unused_error_context_follows_the_same_rule_as_other_types() {
    let unused = "package a:b; world w { type e = error-context; export f: func(); }";
    Schema::parse("a.wit", unused, None, &Limits::CALL).unwrap();
    contains(&error(unused, None), &["app.wit:1:", "'error-context'"]);
    for body in [
        "type e = error-context; export f: func(x: e);",
        "type e = error-context; export f: func() -> option<e>;",
        "export f: func(x: error-context);",
    ] {
        let text = format!("package a:b; world w {{ {body} }}");
        let e = Schema::parse("a.wit", &text, None, &Limits::CALL).err();
        contains(&e.expect(body).to_string(), &["a.wit:1:", "#650"]);
    }
}

#[test]
fn a_granted_world_needs_its_exact_id() {
    let dir = package(&[(
        "app.wit",
        "package acme:store@2.0.0; world service { export f: func(); }",
    )]);
    let load = |world: &str| Schema::load_exact(dir.path(), world, &Limits::CALL);
    assert_eq!(
        load("acme:store/service@2.0.0").unwrap().world,
        "acme:store/service@2.0.0"
    );
    for world in [
        "service",
        "",
        "acme:store/service",
        "acme:store/service@2",
        "acme:store/service@1.0.0",
        "store/service@2.0.0",
        "acme:store/service@2.0.0 ",
    ] {
        let e = load(world).err().expect(world).to_string();
        contains(&e, &[&format!("unknown WIT world '{world}'")]);
    }
}

#[cfg(unix)]
#[test]
fn paths_that_are_not_utf_8_are_rejected() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let name = |bytes: &'static [u8]| OsStr::from_bytes(bytes);
    let message = "must be valid UTF-8";
    // This check comes before opening the file. macOS cannot create one.
    let dir = package(&[("app.wit", "package a:b; world w {}")]);
    let single = |path: &Path| Schema::load(path, None, &Limits::CONTRACT);
    let e = single(&dir.path().join(name(b"a\xff.wit"))).err().unwrap();
    assert!(!e.io, "{e}");
    contains(&e.to_string(), &[message]);
    single(&dir.path().join("app.wit")).unwrap();
    // The helper that directories use.
    let e = source::utf8(dir.path(), name(b"\xfe.wit")).unwrap_err();
    contains(&e.to_string(), &[message]);
    fs::create_dir(dir.path().join("deps")).unwrap();
    for (path, file) in [
        (name(b"b\xff.wit"), true),
        (name(b"deps/b\xff.wit"), true),
        (name(b"deps/b\xff"), false),
    ] {
        let path = dir.path().join(path);
        let created = if file {
            fs::write(&path, "")
        } else {
            fs::create_dir(&path)
        };
        if created.is_ok() {
            contains(&load_error(&dir), &[message]);
            if file {
                fs::remove_file(&path).unwrap();
            } else {
                fs::remove_dir(&path).unwrap();
            }
        }
    }
    load(&dir, None).unwrap();
}

#[test]
fn conformance_of_an_unknown_function_is_an_error() {
    let schema = parse("package a:b; world w { export f: func(); }", None);
    let mut key = schema.functions[0].key.clone();
    schema.conform_function(&schema, &key).unwrap();
    key.function = "g".into();
    let e = schema.conform_function(&schema, &key).unwrap_err();
    assert_eq!(e.to_string(), "the expected WIT has no export g");
}

#[test]
fn only_regular_files_are_opened() {
    let dir = package(&[("a.wit", "")]);
    assert!(open_regular(&dir.path().join("a.wit")).unwrap().is_some());
    assert!(open_regular(dir.path()).unwrap().is_none());
    assert!(open_regular(&dir.path().join("none")).is_err());
    #[cfg(unix)]
    {
        let fifo = dir.path().join("fifo");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        assert!(made.unwrap().success());
        assert!(open_regular(&fifo).unwrap().is_none());
    }
}

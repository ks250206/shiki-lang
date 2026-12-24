//! Real `--target component` output, called with typed values.
mod common;
use common::{client::*, *};
use std::path::Path;

fn helper() -> Client {
    Client::start(Path::new(HELPER), None)
}

#[test]
fn shiki_values_round_trip() {
    let mut h = helper();
    assert_eq!(h.hello(), component_helper_eval::HANDSHAKE);
    let id = h.load(&shapes(), SHAPES).unwrap();
    for (export, args, want) in [
        ("scale", &["{x: 1.5, y: -2}", "2"][..], "{x: 3, y: -4}"),
        ("sum", &["[1, 2, 39]"], "42"),
        ("sum", &["[]"], "0"),
        ("divide", &["84", "2"], "ok(42)"),
        ("divide", &["1", "0"], "err(\"division by zero\")"),
        ("grow", &["dot", "2"], "dot"),
        ("grow", &["circle(1.5)", "2"], "circle(3)"),
        (
            "grow",
            &["path([{x: 1, y: 2}, {x: 3, y: 4}])", "10"],
            "path([{x: 10, y: 20}, {x: 30, y: 40}])",
        ),
        ("first", &["[{x: 7, y: 8}]"], "some({x: 7, y: 8})"),
        ("first", &["[]"], "none"),
        ("count-up", &["4"], "[0, 1, 2, 3]"),
        ("caption", &["\"north\"", "\"🌙\""], "\"north🌙\""),
        ("depth", &["100"], "100"),
    ] {
        assert_eq!(h.value(id, export, args), want, "{export} {args:?}");
    }
    // The GC heap really was used.
    assert!(h.call(id, "count-up", &["100"]).unwrap().stat("gc_heap") > 0);
}

#[test]
fn both_collectors_run_shiki_code() {
    use component_helper_eval::{Options, Runtime, wasmtime::Collector};
    for collector in [Collector::Copying, Collector::DeferredReferenceCounting] {
        let r = Runtime::new(Options {
            collector,
            ..Options::default()
        })
        .unwrap();
        let c = r.compile(&shapes()).unwrap();
        let limit = std::time::Duration::from_secs(5);
        let done = r.call(
            &c,
            1,
            "grow",
            &["path([{x: 1, y: 2}])".into(), "3".into()],
            limit,
        );
        assert_eq!(
            done.result.unwrap().unwrap(),
            "path([{x: 3, y: 6}])",
            "{collector:?}"
        );
    }
}

#[test]
fn arguments_are_checked_against_the_component_type() {
    let mut h = helper();
    let id = h.load(&shapes(), SHAPES).unwrap();
    for args in [
        &["{x: 1.5}", "2"][..],
        &["{x: 1, y: true}", "2"],
        &["[1]", "2"],
        &["{x: 1, y: 2}"],
    ] {
        let e = h.call(id, "scale", args).err().unwrap();
        assert!(e.starts_with("argument: "), "{args:?}: {e}");
    }
    assert_eq!(h.value(id, "sum", &["[1]"]), "1", "the session continues");
}

/// ADR 0364: both kinds of type-only import instantiate with an empty linker.
#[test]
fn type_only_imports_need_nothing_from_the_linker() {
    use wasmparser::{ComponentTypeRef, Parser, Payload, TypeBounds};
    let imports = |bytes: &[u8]| {
        let mut depth = 0;
        let mut found = Vec::new();
        for p in Parser::new(0).parse_all(bytes) {
            match p.unwrap() {
                Payload::Version { .. } => depth += 1,
                Payload::End(_) => depth -= 1,
                Payload::ComponentImportSection(s) if depth == 1 => {
                    found.extend(s.into_iter().map(|i| {
                        let i = i.unwrap();
                        let kind = match i.ty {
                            ComponentTypeRef::Type(TypeBounds::Eq(_)) => "eq",
                            ComponentTypeRef::Instance(_) => "instance",
                            _ => "other",
                        };
                        (i.name.name.to_string(), kind)
                    }))
                }
                _ => {}
            }
        }
        found
    };
    let world = shapes();
    assert_eq!(
        imports(&world),
        [("point".to_string(), "eq"), ("shape".to_string(), "eq")]
    );
    let used = used_type();
    assert_eq!(
        imports(&used),
        [
            ("eval:used/types@0.1.0".to_string(), "instance"),
            ("point".to_string(), "eq")
        ]
    );
    let mut h = helper();
    let id = h.load(&used, &["scale", "first"]).unwrap();
    assert_eq!(h.value(id, "scale", &["{x: 1, y: 2}", "3"]), "{x: 3, y: 6}");
    assert_eq!(
        h.value(id, "first", &["[{x: 1, y: 2}]"]),
        "some({x: 1, y: 2})"
    );
}

#[test]
fn interface_export() {
    let mut h = helper();
    let scale = format!("{INTERFACE}#scale");
    let id = h
        .load(
            &interface(),
            &[&scale, "scale", "eval:geometry/shapes#scale"],
        )
        .unwrap();
    assert_eq!(h.value(id, &scale, &["{x: 1, y: 2}", "3"]), "{x: 3, y: 6}");
    // Neither a bare name nor a missing version finds it, even when granted.
    for other in ["scale", "eval:geometry/shapes#scale"] {
        let e = h.call(id, other, &["{x: 1, y: 2}", "3"]).err().unwrap();
        assert!(e.starts_with("export: "), "{e}");
    }
}

/// A grant names one version. Wasmtime alone would accept a compatible one.
#[test]
fn grants_name_one_exact_version() {
    use component_helper_eval::wasmtime::{Engine, component::Component};
    let bytes = interface_named("acme:store/kv@1.2.0");
    let raw = Component::from_binary(&Engine::default(), &bytes).unwrap();
    let mut h = helper();
    let args = ["{x: 1, y: 2}", "3"];
    for version in ["1.0.0", "1.2.1", "1.9.0"] {
        let interface = format!("acme:store/kv@{version}");
        assert!(
            raw.get_export_index(None, interface.as_str()).is_some(),
            "Wasmtime no longer falls back from {version}"
        );
        let export = format!("{interface}#scale");
        let id = h.load(&bytes, &[&export]).unwrap();
        let e = h
            .call(id, &export, &args)
            .err()
            .expect("wrong version accepted");
        assert_eq!(e, format!("export: no function `{export}`"));
    }
    let exact = "acme:store/kv@1.2.0#scale";
    let id = h.load(&bytes, &[exact]).unwrap();
    assert_eq!(h.value(id, exact, &args), "{x: 3, y: 6}");
    // The grant itself is compared literally too.
    let e = h
        .call(id, "acme:store/kv@1.0.0#scale", &args)
        .err()
        .unwrap();
    assert!(e.starts_with("denied: "), "{e}");
}

#[test]
fn composed_component() {
    let mut h = helper();
    let id = h.load(&composed(), &["run"]).unwrap();
    // 40 + 2 + (1.5 + 2.5) * 10
    assert_eq!(h.value(id, "run", &["10"]), "82");
}

/// `wac plug` fails on the same two components: it instantiates the consumer
/// first, whose `point` then no longer names the one inside `shape`. A newer
/// `wac-graph` may fix this; then remove the test.
#[test]
fn wac_plug_loses_a_nested_record_name() {
    let e = compose_with_plug().unwrap_err();
    println!("plug: {e}");
    assert!(e.contains("not valid to be used as import"), "{e}");
}

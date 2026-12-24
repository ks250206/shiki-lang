#![allow(dead_code)]
pub mod client;

use wac_graph::{CompositionGraph, EncodeOptions, types::Package};
use wit_component::{ComponentEncoder, StringEncoding, embed_component_metadata};
use wit_parser::Resolve;

/// The output of `shiki build fixtures/shapes.shiki --target component`.
/// `run.py` makes it, so that the repository contains no binaries.
pub fn shapes() -> Vec<u8> {
    let built = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/target/fixtures/shapes.component.wasm"
    );
    let path = std::env::var_os("SHIKI_SHAPES").unwrap_or(built.into());
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}. Use run.py first.", path.display()))
}

pub const SHAPES: &[&str] = &[
    "scale", "sum", "divide", "grow", "first", "count-up", "caption", "spin", "depth", "hoard",
    "overflow", "twice",
];

pub fn wat(text: &str) -> Vec<u8> {
    wat::parse_str(text).unwrap()
}

/// A component around one Core module, all of it written here.
pub fn core(module: &str, lifts: &str) -> Vec<u8> {
    wat(&format!(
        "(component (core module $m {module}) (core instance $i (instantiate $m)) {lifts})"
    ))
}

pub fn encode(mut module: Vec<u8>, wit: &str) -> Vec<u8> {
    let mut resolve = Resolve::default();
    let package = resolve.push_str("eval.wit", wit).unwrap();
    let world = resolve.select_world(&[package], None).unwrap();
    embed_component_metadata(&mut module, &resolve, world, StringEncoding::UTF8, false).unwrap();
    ComponentEncoder::default()
        .module(&module)
        .unwrap()
        .encode()
        .unwrap()
}

/// The Core module that the Shiki compiler generated.
pub fn shiki_core() -> Vec<u8> {
    let component = shapes();
    for payload in wasmparser::Parser::new(0).parse_all(&component) {
        if let wasmparser::Payload::ModuleSection {
            unchecked_range, ..
        } = payload.unwrap()
        {
            return component[unchecked_range.start as usize..unchecked_range.end as usize]
                .to_vec();
        }
    }
    panic!("no Core module");
}

/// Shiki code whose record comes from an interface. `use` turns into an
/// import of an instance that contains only an equality-bound type.
pub fn used_type() -> Vec<u8> {
    encode(
        shiki_core(),
        "package eval:used@0.1.0;
        interface types { record point { x: f64, y: f64 } }
        world w {
            use types.{point};
            export scale: func(p: point, k: f64) -> point;
            export first: func(ps: list<point>) -> option<point>;
        }",
    )
}

fn compose(
    parts: &[(&str, &[u8])],
    build: impl FnOnce(&mut CompositionGraph, &[wac_graph::PackageId]),
) -> Vec<u8> {
    let mut graph = CompositionGraph::new();
    let ids: Vec<_> = parts
        .iter()
        .map(|(name, bytes)| {
            let package =
                Package::from_bytes(name, None, bytes.to_vec(), graph.types_mut()).unwrap();
            graph.register_package(package).unwrap()
        })
        .collect();
    build(&mut graph, &ids);
    graph.encode(EncodeOptions::default()).unwrap()
}

pub const INTERFACE: &str = "eval:geometry/shapes@0.1.0";

/// The Shiki component, exported as one interface. Shiki cannot generate
/// interface exports before #673.
pub fn interface() -> Vec<u8> {
    interface_named(INTERFACE)
}

pub fn interface_named(name: &str) -> Vec<u8> {
    compose(&[("shiki:library", &shapes())], |g, ids| {
        let instance = g.instantiate(ids[0]);
        g.export(instance, name).unwrap();
    })
}

fn consumer() -> Vec<u8> {
    encode(
        wat(r#"(module
        (import "$root" "sum" (func $sum (param i32 i32) (result i64)))
        (import "$root" "scale" (func $scale (param f64 f64 f64 i32)))
        (memory (export "memory") 1)
        (func (export "run") (param $k f64) (result f64)
            (i64.store (i32.const 64) (i64.const 40))
            (i64.store (i32.const 72) (i64.const 2))
            (call $scale (f64.const 1.5) (f64.const 2.5) (local.get $k) (i32.const 128))
            (f64.add
                (f64.convert_i64_s (call $sum (i32.const 64) (i32.const 2)))
                (f64.add (f64.load (i32.const 128)) (f64.load (i32.const 136)))))
        (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32) unreachable))"#),
        "package eval:consumer;
        world consumer {
            record point { x: f64, y: f64 }
            import sum: func(xs: list<s64>) -> s64;
            import scale: func(p: point, k: f64) -> point;
            export run: func(k: f64) -> f64;
        }",
    )
}

/// A hand-written consumer that `wac` connects to the Shiki component. It
/// passes a list and a record, so both Core modules and the GC path take part.
pub fn composed() -> Vec<u8> {
    compose(
        &[("shiki:library", &shapes()), ("eval:consumer", &consumer())],
        |g, ids| {
            let (library, consumer) = (g.instantiate(ids[0]), g.instantiate(ids[1]));
            for name in ["sum", "scale"] {
                let f = g.alias_instance_export(library, name).unwrap();
                g.set_instantiation_argument(consumer, name, f).unwrap();
            }
            let run = g.alias_instance_export(consumer, "run").unwrap();
            g.export(run, "run").unwrap();
        },
    )
}

pub fn compose_with_plug() -> Result<Vec<u8>, String> {
    let mut g = CompositionGraph::new();
    let [library, consumer] =
        [("shiki:library", shapes()), ("eval:consumer", consumer())].map(|(name, bytes)| {
            let package = Package::from_bytes(name, None, bytes, g.types_mut()).unwrap();
            g.register_package(package).unwrap()
        });
    wac_graph::plug(&mut g, vec![library], consumer).unwrap();
    g.encode(EncodeOptions::default())
        .map_err(|e| format!("{e:?}"))
}

/// A valid component with `functions` functions of `operations` steps each.
pub fn bulky(functions: usize, operations: usize) -> Vec<u8> {
    let mut body = String::new();
    for i in 0..operations {
        body += &format!(
            "(local.set $x (i64.add (i64.mul (local.get $x) (i64.const {})) (local.get $y))) (local.set $y (i64.xor (local.get $y) (local.get $x)))",
            i + 3
        );
    }
    let mut module = String::new();
    for i in 0..functions {
        module += &format!(
            "(func (export \"f{i}\") (param $x i64) (param $y i64) (result i64) {body} (local.get $x))"
        );
    }
    core(
        &module,
        r#"(func (export "f") (param "x" s64) (param "y" s64) (result s64) (canon lift (core func $i "f0")))"#,
    )
}

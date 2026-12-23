//! ADR 0364, #669. Core imports, the arena they share with exports and the
//! call states. `--wit` accepts only scalar imports before #677, so these tests
//! hand the internal `emit-component` stage the rows of every other shape.
use super::*;
use shiki_compiler::compiler_host::PRELUDE;
use shiki_interpreter::wit_schema::{Direction, Item, Kind, Limits, Schema, TypeRef, TypeRow};
use std::{fmt::Write as _, io::Write as _, process::Stdio};
use wit_parser::{
    Resolve,
    abi::{AbiVariant, WasmType},
};

const WIT: &str = r#"package shiki:library;
world library {
  record entry { key: string, marks: list<string>, weight: option<s64> }
  variant reply {
    missing, found(entry), pair(tuple<s64, string>), voltage(f64),
    current(f32), unicode(char), signal(bool), small(s8),
  }
  variant choice { nested(option<u32>), large(s64) }
  variant shade { light, dark }
  variant deep { shade(shade), outcome(result<u32, string>), ratio(option<f32>), large(f64) }
  import unused: func(e: entry) -> list<entry>;
  import now: func() -> s64;
  import note: func(s: string);
  import join: func(xs: list<string>, sep: string) -> string;
  import swap: func(e: entry) -> entry;
  import pick: func(r: reply) -> reply;
  import mix: func(a: bool, b: char, c: s8, d: f32, e: u64) -> bool;
  import wide: func(a: string, b: string, c: string, d: string, e: string, f: string, g: string, h: string, i: string) -> string;
  import accept: func(x: choice) -> choice;
  import dive: func(x: deep) -> deep;
  import ops: interface { get: func(key: string) -> string; }

  export clock: func() -> s64;
  export note: func(s: string);
  export relay: func(outer: list<string>, n: s64) -> list<string>;
  export swap: func(e: entry) -> entry;
  export pick: func(r: reply) -> reply;
  export mix: func(a: bool, b: char, c: s8, d: f32, e: u64) -> bool;
  export wide: func(a: string, b: string, c: string, d: string, e: string, f: string, g: string, h: string, i: string) -> string;
  export accept: func(x: choice) -> choice;
  export dive: func(x: deep) -> deep;
  export values: func(key: string) -> string;
  export both: func(key: string) -> string;
  export twice: func(x: string) -> string;
  export fail: func(n: s64) -> s64;
}
"#;

const WORLD: &str = r#"module wit.world
pub struct Entry {
  pub key: String
  pub marks: Array[String]
  pub weight: Option[Int]
}
pub enum Reply {
  Missing
  Found(Entry)
  Pair(Int, String)
  Voltage(F64)
  Current(F32)
  Unicode(Char)
  Signal(Bool)
  Small(I8)
}
pub enum Choice {
  Nested(Option[U32])
  Large(Int)
}
pub enum Shade {
  Light
  Dark
}
pub enum Deep {
  Shade(Shade)
  Outcome(Result[U32, String])
  Ratio(Option[F32])
  Large(F64)
}
pub fn unused(e: Entry) -> Array[Entry] effects { Unsafe } { panic("import") }
pub fn now() -> Int effects { Unsafe } { panic("import") }
pub fn note(s: String) -> Unit effects { Unsafe } { panic("import") }
pub fn join(xs: Array[String], sep: String) -> String effects { Unsafe } { panic("import") }
pub fn swap(e: Entry) -> Entry effects { Unsafe } { panic("import") }
pub fn pick(r: Reply) -> Reply effects { Unsafe } { panic("import") }
pub fn mix(a: Bool, b: Char, c: I8, d: F32, e: U64) -> Bool effects { Unsafe } { panic("import") }
pub fn wide(a: String, b: String, c: String, d: String, e: String, f: String, g: String, h: String, i: String) -> String effects { Unsafe } { panic("import") }
pub fn accept(x: Choice) -> Choice effects { Unsafe } { panic("import") }
pub fn dive(x: Deep) -> Deep effects { Unsafe } { panic("import") }
"#;

const OPS: &str = r#"module wit.world.ops
pub fn get(key: String) -> String effects { Unsafe } { panic("import") }
"#;

const ENTRY: &str = r#"import wit.world
import wit.world.ops

trait Source { fn read(self: Self, key: String) -> String }
struct Prefix { text: String }
impl Source for Prefix {
  fn read(self: Self, key: String) -> String { self.text + key }
}
fn apply(f: fn(String) -> String effects { Unsafe }, key: String) -> String effects { Unsafe } { f(key) }
fn through(s: dyn Source, key: String) -> String { s.read(key) }

pub fn clock() -> Int effects { Unsafe } { world.now() }
pub fn note(s: String) effects { Unsafe } { world.note(s) }
pub fn relay(outer: Array[String], n: Int) -> Array[String] effects { Unsafe } {
  let mut last = ""
  let mut i = 0
  while i < n {
    last = world.join(outer, "-")
    i += 1
  }
  outer.push(last).push(ops.get(last))
}
pub fn swap(e: world.Entry) -> world.Entry effects { Unsafe } {
  let first = world.swap(e)
  let second = world.swap(first)
  world.Entry { key: e.key + first.key + second.key, marks: second.marks, weight: first.weight }
}
pub fn pick(r: world.Reply) -> world.Reply effects { Unsafe } { world.pick(r) }
pub fn mix(a: Bool, b: Char, c: I8, d: F32, e: U64) -> Bool effects { Unsafe } { world.mix(a, b, c, d, e) }
pub fn wide(a: String, b: String, c: String, d: String, e: String, f: String, g: String, h: String, i: String) -> String effects { Unsafe } {
  world.wide(a, b, c, d, e, f, g, h, i) + a
}
pub fn accept(x: world.Choice) -> world.Choice effects { Unsafe } { world.accept(x) }
pub fn dive(x: world.Deep) -> world.Deep effects { Unsafe } { world.dive(x) }
pub fn values(key: String) -> String effects { Unsafe } {
  let suffix = "!"
  let lambda = fn(k: String) effects { Unsafe } { ops.get(k + suffix) }
  apply(ops.get, key) + apply(lambda, key) + ops.get(through(Prefix { text: ">" }, key))
}
pub fn both(key: String) -> String effects { Unsafe } { ops.get(ops.get(key)) + twice(key) }
pub fn twice(x: String) -> String { x + x }
pub fn fail(n: Int) -> Int effects { Unsafe } {
  assert n > 0
  world.now()
}
"#;

fn parse(wit: &str) -> (Resolve, wit_parser::WorldId) {
    let mut resolve = Resolve::default();
    let package = resolve.push_str("library.wit", wit).unwrap();
    let world = resolve.select_world(&[package], None).unwrap();
    (resolve, world)
}

fn token(ty: TypeRef) -> String {
    match ty {
        TypeRef::Id(id) => id.to_string(),
        TypeRef::Primitive(ty) => format!("{ty:?}").to_ascii_lowercase(),
    }
}

fn slot(ty: &WasmType) -> &'static str {
    match ty {
        WasmType::I64 | WasmType::PointerOrI64 => "i64",
        WasmType::F32 => "f32",
        WasmType::F64 => "f64",
        _ => "i32",
    }
}

fn type_row(row: &TypeRow) -> String {
    let optional = |ty: &Option<TypeRef>| ty.map_or("-".into(), token);
    let (tag, payload, items) = match &row.kind {
        Kind::List(item) => (0, 0, vec![(0, token(*item))]),
        Kind::Record(fields) => {
            let fields = fields.iter().map(|f| (f.offset, token(f.ty)));
            (0, 0, fields.collect())
        }
        Kind::Tuple(items) => {
            let items = items.iter().map(|(offset, ty)| (*offset, token(*ty)));
            (0, 0, items.collect())
        }
        Kind::Option { payload, some } => {
            let some = token(*some);
            (1, *payload, vec![(*payload, "-".into()), (*payload, some)])
        }
        Kind::Result { payload, ok, err } => {
            let arms = [ok, err].map(|ty| (*payload, optional(ty)));
            (1, *payload, arms.to_vec())
        }
        Kind::Variant {
            tag_bytes,
            payload,
            cases,
        } => {
            let cases = cases.iter().map(|c| (*payload, optional(&c.ty)));
            (*tag_bytes, *payload, cases.collect())
        }
        kind => panic!("{kind:?}"),
    };
    let flat = row.flat.unwrap_or(0);
    let mut out = format!("{} {} {flat} {tag} {payload}", row.size, row.align);
    for (offset, ty) in items {
        write!(out, " {offset} {ty}").unwrap();
    }
    out
}

/// The rows that `component.bind` reads, for every type and function.
fn rows(schema: &Schema, imports: bool) -> String {
    let mut out = String::new();
    for row in &schema.types {
        writeln!(out, "{}", type_row(row)).unwrap();
    }
    for f in &schema.functions {
        let import = f.key.direction == Direction::Import;
        if import && !imports {
            continue;
        }
        let name = f.key.function.replace('-', "_");
        let (head, variant) = match &f.key.item {
            _ if !import => (format!("fn {name}"), AbiVariant::GuestExport),
            Item::World => (
                format!("import $root wit.world.{name}"),
                AbiVariant::GuestImport,
            ),
            Item::Interface(item) | Item::Inline(item) => (
                format!("import {item} wit.world.{item}.{name}"),
                AbiVariant::GuestImport,
            ),
        };
        let signature = schema.signature(f, variant);
        let slots: Vec<_> = signature.params.iter().map(slot).collect();
        write!(
            out,
            "{head} {} {} {} {} {} {} {}",
            f.key.function,
            f.params_size,
            if signature.indirect_params {
                f.params_align
            } else {
                0
            },
            signature.retptr,
            f.result.map_or("-".into(), token),
            signature.results.first().map_or("-", slot),
            if slots.is_empty() {
                "-".into()
            } else {
                slots.join(",")
            },
        )
        .unwrap();
        for p in &f.params {
            write!(out, " {} {}", p.offset, token(p.ty)).unwrap();
        }
        out.push('\n');
    }
    out
}

/// The Core module of the internal stage, with or without the import rows.
fn emit(wit: &str, entry: &str, imports: bool) -> Vec<u8> {
    let schema = Schema::parse("library.wit", wit, None, &Limits::GENERATED).unwrap();
    let layout = rows(&schema, imports);
    let mut input = format!("{layout}\0{PRELUDE}\0@\0\0{entry}");
    for (path, source) in [("wit.world", WORLD), ("wit.world.ops", OPS)] {
        write!(input, "\0{path}\0\0{source}").unwrap();
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
    // The CLI answers this stage itself only with an embedded Stage 2.
    if option_env!("SHIKI_STAGE2_DIR").is_none() {
        command
            .arg("run")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../compiler/main.shiki"))
            .args(["--target", "interpreter", "--stdin", "--"]);
    }
    let mut child = command
        .arg("emit-component")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let hex = String::from_utf8(success(child.wait_with_output().unwrap())).unwrap();
    let hex = hex.trim().as_bytes();
    hex.chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

#[test]
#[ignore = "requires Node.js 24"]
fn core_imports_shift_every_index_and_keep_arena_lifetimes_apart() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("imports.wasm"), emit(WIT, ENTRY, true)).unwrap();
    fs::write(dir.join("imports.mjs"), include_str!("imports.mjs")).unwrap();
    run(dir, "node", &["imports.mjs"]);
}

/// C1. An import without a caller must not select the 256-byte layout, nor
/// may its types reach the module.
#[test]
fn unused_core_imports_leave_the_module_unchanged() {
    for (export, source) in [
        // The path without a GC heap, and the ordinary one.
        (
            "export twice: func(x: string) -> string;",
            "import wit.world\npub fn twice(x: String) -> String { x + x }",
        ),
        (
            "export twice: func(x: list<string>) -> list<string>;",
            "import wit.world\npub fn twice(x: Array[String]) -> Array[String] { x.push(\"end\") }",
        ),
    ] {
        let (imports, _) = WIT.split_once("  export clock").unwrap();
        let wit = format!("{imports}{export}\n}}\n");
        let plain = emit(&wit, source, false);
        assert!(plain.starts_with(b"\0asm"));
        assert!(plain == emit(&wit, source, true), "{export}");
    }
}

#[test]
#[ignore = "requires wasmtime Python component bindings"]
fn wasmtime_exchanges_values_through_core_imports() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let mut core = emit(WIT, ENTRY, true);
    fs::write(dir.join("imports.wasm"), &core).unwrap();
    let (resolve, world) = parse(WIT);
    let utf8 = wit_component::StringEncoding::UTF8;
    wit_component::embed_component_metadata(&mut core, &resolve, world, utf8).unwrap();
    let bytes = wit_component::ComponentEncoder::default()
        .module(&core)
        .unwrap()
        .validate(true)
        .encode()
        .unwrap();
    fs::write(dir.join("imports.component.wasm"), bytes).unwrap();
    fs::write(dir.join("imports.py"), include_str!("imports.py")).unwrap();
    run(dir, "python3", &["-B", "imports.py"]);
}

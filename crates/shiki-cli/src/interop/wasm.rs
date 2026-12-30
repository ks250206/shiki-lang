//! ADR 0336. Resolve the compiler's WIT, supply canonical layouts and
//! validate the freestanding core module before publishing either artifact.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use shiki_interpreter::wit_schema::{
    Direction, FunctionRow, Item, Key, Kind, Limits, Schema, TypeRef, TypeRow,
};
use std::{collections::BTreeMap, fmt::Write, io, path::Path};
use wasmparser::{Parser, Payload};
use wit_parser::abi::{AbiVariant, WasmType};

pub mod contract;
pub mod declared;

// Keep the ordinary array iterator and ordered collection paths small.
// Select whole declarations from the same trusted Shiki prelude used by
// other targets. Any missing dependency triggers the full-prelude retry.
pub fn collection_prelude(trees: bool) -> String {
    let mut source = String::from("module std.wasmgc_prelude\n");
    let mut include = false;
    for line in super::PRELUDE.lines() {
        if !line.starts_with(' ') && !line.starts_with('}') {
            let item = line.strip_prefix("pub ").unwrap_or(line);
            include = item.split_once(' ').is_some_and(|(kind, rest)| {
                if !matches!(kind, "fn" | "enum" | "struct") {
                    return false;
                }
                match rest.split(['[', '(', ' ']).next().unwrap_or("") {
                    "WgOr" | "WgIter" | "WgState" | "WgStep" | "range_of" | "array_reverse"
                    | "array_iter" | "int_min" | "iter_from" | "iter_pull" | "iter_map"
                    | "iter_collect" => true,
                    "WgTree"
                    | "WgMap"
                    | "WgSet"
                    | "intrinsic_value_cmp"
                    | "intrinsic_value_key"
                    | "height"
                    | "size"
                    | "node"
                    | "balance"
                    | "tree_put"
                    | "tree_items"
                    | "tree_keys"
                    | "sorted_keys"
                    | "map_new"
                    | "map_put"
                    | "map_items"
                    | "set_new"
                    | "set_insert"
                    | "set_items" => trees,
                    _ => false,
                }
            });
        }
        if include {
            source.push_str(line);
            source.push('\n');
        }
    }
    source
}

fn slot(ty: WasmType) -> &'static str {
    match ty {
        WasmType::I32 | WasmType::Pointer | WasmType::Length => "i32",
        WasmType::I64 | WasmType::PointerOrI64 => "i64",
        WasmType::F32 => "f32",
        WasmType::F64 => "f64",
    }
}

// Keep references to named types instead of duplicating their definitions
// for each field, case and function. All offsets are canonical wasm32 offsets.
fn reference(ty: &TypeRef) -> Value {
    match ty {
        TypeRef::Id(id) => json!(id),
        TypeRef::Primitive(ty) => json!(format!("{ty:?}").to_ascii_lowercase()),
    }
}

fn type_layout(row: &TypeRow) -> io::Result<Value> {
    let variant =
        |kind: &str, tag: usize, payload: usize, cases: Vec<(String, Option<TypeRef>)>| {
            let cases = cases
                .into_iter()
                .map(|(name, ty)| json!([name, ty.as_ref().map(reference)]))
                .collect::<Vec<_>>();
            json!({"kind":kind, "tagBytes":tag, "payload":payload, "cases":cases})
        };
    let mut layout = match &row.kind {
        Kind::List(element) => json!({"kind":"list", "element":reference(element)}),
        Kind::Record(fields) => json!({
            "kind":"record",
            "names":fields.iter().map(|f| f.name.replace('-', "_")).collect::<Vec<_>>(),
            "fields":fields.iter().map(|f| json!([f.offset, reference(&f.ty)])).collect::<Vec<_>>(),
        }),
        Kind::Tuple(items) => json!({
            "kind":"tuple",
            "fields":items.iter().map(|(offset, ty)| json!([offset, reference(ty)])).collect::<Vec<_>>(),
        }),
        Kind::Option { payload, some } => variant(
            "option",
            1,
            *payload,
            vec![("none".into(), None), ("some".into(), Some(*some))],
        ),
        Kind::Result { payload, ok, err } => variant(
            "result",
            1,
            *payload,
            vec![("ok".into(), *ok), ("err".into(), *err)],
        ),
        Kind::Variant {
            tag_bytes,
            payload,
            cases,
        } => variant(
            "variant",
            *tag_bytes,
            *payload,
            cases.iter().map(|c| (shiki_case(&c.name), c.ty)).collect(),
        ),
        // The accessors of the browser loader read `data`.
        Kind::Flags(names) => json!({
            "kind":"flags",
            "names":names.iter().map(|n| shiki_case(n)).collect::<Vec<_>>(),
            "data":format!("Uint{}", 8 * row.size),
        }),
        _ => return Err(io::Error::other("unsupported canonical type")),
    };
    if let Some(width) = row.flat {
        // Variants with shorter cases require padding in a flat call.
        layout["width"] = json!(width);
    }
    layout["size"] = json!(row.size);
    layout["align"] = json!(row.align);
    Ok(layout)
}

/// The case names of `browser.mjs`. Generated bindings add prefixes to some
/// names, but a value here has the exact Shiki spelling.
fn shiki_case(name: &str) -> String {
    let mut out = String::new();
    for part in name.split('-') {
        out.push(part.as_bytes()[0].to_ascii_uppercase() as char);
        out.push_str(&part[1..]);
    }
    out
}

/// The export that a code-first build declares for a Shiki function. This is
/// the conversion of `kebab` in `component.shiki`.
fn export_key(name: &str) -> Key {
    Key {
        direction: Direction::Export,
        item: Item::World,
        function: name
            .split('_')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("-")
            .to_ascii_lowercase(),
    }
}

/// Pair every Shiki function with its row by direction, item and name. This
/// says nothing about types: a code-first build sends names and the WIT it
/// derived from the same declarations. [`declared::check`] compares the types
/// in a source checkout, and [`contract`] compares them for `--wit`. The
/// order of neither list matters. All missing, extra and duplicate items are
/// reported together. The rows keep the order of the WIT world.
fn link<'a>(schema: &'a Schema, names: &[&'a str]) -> io::Result<Vec<Pair<'a>>> {
    let (pairs, problems) = pair(schema, names);
    if problems.is_empty() {
        return Ok(pairs);
    }
    let messages = problems.into_iter().map(|(_, message)| message);
    Err(io::Error::other(messages.collect::<Vec<_>>().join("\n")))
}

type Pair<'a> = (&'a str, &'a FunctionRow);

/// The pairs that are certain, and the problems of the other functions, each
/// with the Shiki function if it has one.
fn pair<'a>(
    schema: &'a Schema,
    names: &[&'a str],
) -> (Vec<Pair<'a>>, Vec<(Option<&'a str>, String)>) {
    let mut problems = Vec::new();
    let mut declared: BTreeMap<Key, Vec<&str>> = BTreeMap::new();
    for name in names {
        let key = export_key(name);
        if schema.function(&key).is_none() {
            problems.push((
                Some(*name),
                format!(
                    "Shiki function '{name}' has no {key} in WIT world '{}'",
                    schema.world
                ),
            ));
        }
        let same = declared.entry(key.clone()).or_default();
        if let Some(other) = same.last() {
            problems.push((
                Some(*name),
                format!("Shiki functions '{other}' and '{name}' both implement {key}"),
            ));
        }
        same.push(name);
    }
    let mut pairs = Vec::new();
    for row in &schema.functions {
        match declared.get(&row.key).map(Vec::as_slice) {
            Some([name]) => pairs.push((*name, row)),
            // Reported above. Nothing says which of them is meant.
            Some(_) => {}
            None => {
                let at = row
                    .location
                    .as_ref()
                    .map_or(String::new(), |at| format!("{at}: "));
                let message = if row.key.direction == Direction::Import {
                    "a library cannot implement the WIT"
                } else {
                    "no Shiki function implements the WIT"
                };
                problems.push((None, format!("{at}{message} {}", row.key)));
            }
        }
    }
    (pairs, problems)
}

// Use a single resolver for the browser and guest parameter area, return
// pointer and variant slot joins. Large argument lists pass indirectly.
fn schema(schema: &Schema, names: &[&str]) -> io::Result<Value> {
    let types = schema
        .types
        .iter()
        .map(type_layout)
        .collect::<io::Result<Vec<_>>>()?;
    let mut functions = Vec::new();
    for (key, row) in link(schema, names)? {
        let signature = schema.signature(row, AbiVariant::GuestExport);
        let slots = signature.params.into_iter().map(slot).collect::<Vec<_>>();
        let results = signature.results.into_iter().map(slot).collect::<Vec<_>>();
        let area = signature
            .indirect_params
            .then(|| json!({"size": row.params_size, "align": row.params_align}));
        let fields = row
            .params
            .iter()
            .map(|p| json!([p.offset, reference(&p.ty)]))
            .collect::<Vec<_>>();
        functions.push(json!({
            "name": row.key.canonical(), "key": key, "results":results, "size":row.params_size, "fields":fields, "area":area,
            "slots":slots, "result":row.result.as_ref().map(reference), "retptr":signature.retptr
        }));
    }
    Ok(json!({"types":types,"functions":functions}))
}

/// The browser loader for a schema. Libraries without flags keep the exact
/// text of the loader before #672.
fn loader(schema: &Value) -> String {
    let base = include_str!("browser.mjs");
    let types = schema["types"].as_array().into_iter().flatten();
    if !types.into_iter().any(|t| t["kind"] == "flags") {
        return base.into();
    }
    const SNAPSHOT: &str = "function snapshot(t, v) {\n  switch (t.kind) {\n";
    const LIFT: &str = "      if (t.kind === \"u64\") return BigInt.asUintN(64, v);\n";
    let snapshot = format!("{SNAPSHOT}    case \"flags\": return mask(t, v);\n");
    let lift = format!("{LIFT}      if (t.kind === \"flags\") return labels(t, v);\n");
    let code = base.replacen(SNAPSHOT, &snapshot, 1);
    code.replacen(LIFT, &lift, 1) + "\n" + include_str!("browser_flags.mjs").trim_end() + "\n"
}

fn resolve(description: &str) -> io::Result<(Schema, Vec<&str>)> {
    let (names, wit) = description
        .split_once('\n')
        .ok_or_else(|| io::Error::other("missing library WIT"))?;
    let schema = Schema::parse("library.wit", wit, None, &Limits::GENERATED)?;
    Ok((schema, names.split_whitespace().collect()))
}

/// Compare the types of the encoded component with the WIT it was built from.
/// The metadata comes from the same WIT, so this checks the encoder. It does
/// not check that the WIT describes the Shiki declarations.
fn check_component(expected: &Schema, component: &[u8]) -> io::Result<()> {
    let decoded = wit_parser::decoding::decode(component)
        .map_err(|e| io::Error::other(format!("component validation failed: {e:#}")))?;
    let wit_parser::decoding::DecodedWasm::Component(resolve, world) = decoded else {
        return Err(io::Error::other("expected a component"));
    };
    let actual = Schema::decoded(resolve, world)?;
    expected
        .conform(&actual, Direction::Export)
        .and_then(|()| expected.conform_imports(&actual))
        .map_err(|e| io::Error::other(format!("component does not match its WIT: {e}")))
}

/// The names of all imports of a component.
fn imported(component: &[u8]) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    let mut depth = 0;
    for part in Parser::new(0).parse_all(component) {
        match part.map_err(io::Error::other)? {
            Payload::ModuleSection { .. } | Payload::ComponentSection { .. } => depth += 1,
            Payload::End(_) if depth > 0 => depth -= 1,
            Payload::ComponentImportSection(section) if depth == 0 => {
                for item in section {
                    names.push(item.map_err(io::Error::other)?.name.0.to_owned());
                }
            }
            _ => {}
        }
    }
    Ok(names)
}

fn token(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "-".into(),
        _ => value.to_string(),
    }
}

// Stage 2 sends one line of function names and the WIT it wrote.
// A line per resolved type and function avoids requiring a JSON provider
// inside the bootstrapping compiler. Type references are indices or atoms.
pub fn layout(description: &str) -> io::Result<String> {
    let (resolved, names) = resolve(description)?;
    let schema = schema(&resolved, &names)?;
    let mut text = String::new();
    let fields = |out: &mut String, node: &Value| {
        if let Some(fields) = node["fields"].as_array() {
            for f in fields {
                write!(out, " {} {}", f[0], token(&f[1])).unwrap();
            }
        }
    };
    for t in schema["types"].as_array().unwrap() {
        write!(
            text,
            "{} {} {} {} {}",
            t["size"],
            t["align"],
            t["width"].as_u64().unwrap_or(0),
            t["tagBytes"].as_u64().unwrap_or(0),
            t["payload"].as_u64().unwrap_or(0)
        )
        .unwrap();
        fields(&mut text, t);
        if let Some(cases) = t["cases"].as_array() {
            for case in cases {
                write!(text, " {} {}", t["payload"], token(&case[1])).unwrap();
            }
        }
        if !t["element"].is_null() {
            write!(text, " 0 {}", token(&t["element"])).unwrap();
        }
        text.push('\n');
    }
    for f in schema["functions"].as_array().unwrap() {
        let slots = f["slots"]
            .as_array()
            .unwrap()
            .iter()
            .map(token)
            .collect::<Vec<_>>()
            .join(",");
        write!(
            text,
            "fn {} {} {} {} {} {} {} {}",
            token(&f["key"]),
            token(&f["name"]),
            f["size"],
            f["area"]["align"].as_u64().unwrap_or(0),
            f["retptr"],
            token(&f["result"]),
            token(&f["results"][0]),
            if slots.is_empty() { "-" } else { &slots }
        )
        .unwrap();
        fields(&mut text, f);
        text.push('\n');
    }
    Ok(text)
}

/// The core module with its embedded WIT, and the validated component.
fn encode(
    schema: &Schema,
    mut core: Vec<u8>,
    adapter: Option<&[u8]>,
) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let (resolve, world) = schema.original();
    wit_component::embed_component_metadata(
        &mut core,
        resolve,
        world,
        wit_component::StringEncoding::UTF8,
    )
    .map_err(io::Error::other)?;
    let component = wit_component::ComponentEncoder::default()
        .module(&core)
        .and_then(|encoder| match adapter {
            Some(adapter) => encoder.adapter("wasi_snapshot_preview1", adapter),
            None => Ok(encoder),
        })
        .and_then(|encoder| encoder.validate(true).encode())
        .map_err(|e| io::Error::other(format!("component validation failed: {e:#}")))?;
    check_component(schema, &component)?;
    Ok((core, component))
}

pub fn publish_library(
    target: &str,
    out: &str,
    description: &str,
    hex: &str,
    json: bool,
) -> io::Result<String> {
    let (resolved, names) = resolve(description)?;
    link(&resolved, &names)?;
    let (resolve, world) = resolved.original();
    let path = Path::new(out);
    super::check_output(path)?;
    let mut library = None;
    let bytes = if target == "wit" {
        let mut printer = wit_component::WitPrinter::default();
        printer
            .print(resolve, resolve.worlds[world].package.unwrap(), &[])
            .map_err(io::Error::other)?;
        String::from(printer.output).into_bytes()
    } else {
        let (core, component) = encode(&resolved, super::decode_guest(hex)?, None)?;
        if target == "component" {
            component
        } else {
            let schema = schema(&resolved, &names)?;
            let name = format!("shiki-{:x}.wasm", Sha256::digest(&core));
            let binary = path.with_file_name(&name);
            if binary == path {
                return Err(io::Error::other("output would overwrite library binary"));
            }
            super::publish(&binary, &core)?;
            library = Some(binary);
            format!("export const url = new URL({name:?}, import.meta.url);\nconst schema = {schema};\n{}",loader(&schema)).into_bytes()
        }
    };
    super::publish(path, &bytes)?;
    Ok(if json {
        format!(
            "{}\n",
            json!({"schemaVersion":1,"backend":target,"bindings":null,
        "compilerVersion":env!("CARGO_PKG_VERSION"),"path":path,"library":library,
        "exports":names,"sha256":format!("{:x}",Sha256::digest(&bytes))})
        )
    } else {
        format!("{}\n", path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIT: &str = "package shiki:library;\nworld library {
record pair { left: s64, right: string }
export %add-one: func(x: s64) -> s64;
export %name-of: func(p: pair) -> string;
}\n";

    fn error(names: &str, wit: &str) -> String {
        layout(&format!("{names}\n{wit}")).unwrap_err().to_string()
    }

    #[test]
    fn functions_are_linked_by_name_in_any_order() {
        let forward = layout(&format!("add_one name_of\n{WIT}")).unwrap();
        // The old `zip` gave `add_one` the string signature of `name-of`.
        let reversed = layout(&format!("name_of add_one\n{WIT}")).unwrap();
        assert_eq!(forward, reversed);
        assert!(forward.contains("\nfn add_one add-one 8 0 false s64 i64 i64 0 s64\n"));
        assert!(forward.contains("\nfn name_of name-of 16 0 true string i32 i64,i32,i32 0 0\n"));
        // Spellings that differ from the reversed WIT name also link.
        let camel = WIT.replace("add-one", "addone");
        assert!(
            layout(&format!("name_of addOne\n{camel}"))
                .unwrap()
                .contains("fn addOne addone ")
        );
    }

    #[test]
    fn only_a_library_with_flags_has_their_loader() {
        let base = include_str!("browser.mjs");
        assert_eq!(loader(&json!({"types":[{"kind":"list"}]})), base);
        let flags = loader(&json!({"types":[{"kind":"flags"}]}));
        assert!(flags.contains("case \"flags\": return mask(t, v);"));
        assert!(flags.contains("return labels(t, v);"));
    }

    #[test]
    fn every_missing_extra_and_duplicate_function_is_reported() {
        let e = error("add_one other", WIT);
        assert!(
            e.contains(
                "Shiki function 'other' has no export other in WIT world 'shiki:library/library'"
            ),
            "{e}"
        );
        assert!(
            e.contains("library.wit:5:8: no Shiki function implements the WIT export name-of"),
            "{e}"
        );
        // The count agrees, so the old check accepted this.
        let e = error("add_one add__one", WIT);
        assert!(
            e.contains("'add_one' and 'add__one' both implement export add-one"),
            "{e}"
        );
        assert!(e.contains("export name-of"), "{e}");
        let e = error(
            "run",
            "package a:b; world w { export run: interface { run: func(); } }",
        );
        assert!(e.contains("Shiki function 'run' has no export run"), "{e}");
        assert!(e.contains("implements the WIT export run#run"), "{e}");
        let e = error(
            "run",
            "package a:b; world w { import now: func(); export run: func(); }",
        );
        assert!(e.contains("cannot implement the WIT import now"), "{e}");
    }

    #[test]
    fn a_component_with_other_types_is_rejected() {
        let encode = |wit: &str, params: &str| {
            let mut core = wat::parse_str(format!(
                "(module (func (export \"f\") (param {params}) (result i64) (i64.const 0)))"
            ))
            .unwrap();
            let (schema, _) = resolve(&format!("f\n{wit}")).unwrap();
            let (resolve, world) = schema.original();
            wit_component::embed_component_metadata(
                &mut core,
                resolve,
                world,
                wit_component::StringEncoding::UTF8,
            )
            .unwrap();
            let component = wit_component::ComponentEncoder::default()
                .module(&core)
                .unwrap()
                .encode()
                .unwrap();
            (schema, component)
        };
        let world = |body: &str| format!("package shiki:library; world library {{ {body} }}");
        let (first, a) = encode(
            &world("record p { x: s64, y: u8 } export f: func(p: p) -> s64;"),
            "i64 i32",
        );
        let (_, b) = encode(
            &world("record p { x: s64, y: s8 } export f: func(p: p) -> s64;"),
            "i64 i32",
        );
        check_component(&first, &a).unwrap();
        // Both have the same core signature. Only the WIT types differ.
        let e = check_component(&first, &b).unwrap_err().to_string();
        assert!(
            e.contains("export f: parameter 'p': type 'p', field 'y': expected u8, found s8"),
            "{e}"
        );
    }

    /// Decoding renames the world to `root:component/root`, and must keep the
    /// direction and owner of every type.
    #[test]
    fn a_decoded_component_keeps_nominal_identities() {
        let build = |exports: &str, names: &[&str]| {
            let wit = format!(
                "package a:b@1.0.0;
interface x {{ record r {{ n: s64 }} get: func() -> s64; }}
interface y {{ use x.{{r}}; put: func(v: r); }}
world w {{ import x; {exports} export y; record local {{ n: s64 }} export f: func(v: local); }}"
            );
            let schema = Schema::parse("w.wit", &wit, None, &Limits::CONTRACT).unwrap();
            let functions = names
                .iter()
                .map(|name| format!("(func (export {name:?}) (result i64) i64.const 0)"))
                .collect::<String>();
            let mut core = wat::parse_str(format!(
                r#"(module {functions}
                    (func (export "a:b/y@1.0.0#put") (param i64))
                    (func (export "f") (param i64)))"#
            ))
            .unwrap();
            let (resolve, world) = schema.original();
            wit_component::embed_component_metadata(
                &mut core,
                resolve,
                world,
                wit_component::StringEncoding::UTF8,
            )
            .unwrap();
            let component = wit_component::ComponentEncoder::default()
                .module(&core)
                .unwrap()
                .encode()
                .unwrap();
            (schema, component)
        };
        let (imported, a) = build("", &[]);
        let (exported, b) = build("export x;", &["a:b/x@1.0.0#get"]);
        check_component(&imported, &a).unwrap();
        check_component(&exported, &b).unwrap();
        let e = check_component(&imported, &b).unwrap_err().to_string();
        assert!(
            e.contains("expected 'r' of import a:b/x@1.0.0, found 'r' of export a:b/x@1.0.0"),
            "{e}"
        );
    }
}

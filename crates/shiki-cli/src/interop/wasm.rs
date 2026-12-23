//! ADR 0336. Resolve the compiler's WIT, supply canonical layouts and
//! validate the freestanding core module before publishing either artifact.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fmt::Write, io, path::Path};
use wit_parser::{
    Int, Resolve, SizeAlign, Type, TypeDefKind, WorldId, WorldItem,
    abi::{AbiVariant, FlatTypes, WasmType},
};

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
                    "WgOr" | "WgIter" | "range_of" | "array_reverse" | "array_iter"
                    | "iter_from" | "iter_pull" | "iter_map" | "iter_collect" => true,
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
fn reference(ty: &Type) -> Value {
    match ty {
        Type::Id(id) => json!(id.index()),
        Type::String => json!("string"),
        Type::Bool => json!("bool"),
        Type::Char => json!("char"),
        Type::S8
        | Type::S16
        | Type::S32
        | Type::S64
        | Type::U8
        | Type::U16
        | Type::U32
        | Type::U64 => json!(format!("{ty:?}").to_ascii_lowercase()),
        Type::F32 => json!("f32"),
        Type::F64 => json!("f64"),
        _ => unreachable!("checked WIT primitive"),
    }
}

fn variant_layout(
    sizes: &SizeAlign,
    kind: &str,
    tag: Int,
    cases: Vec<(String, Option<&Type>)>,
) -> Value {
    let payload = sizes.payload_offset(tag, cases.iter().map(|(_, ty)| *ty));
    let width = match tag {
        Int::U8 => 1,
        Int::U16 => 2,
        Int::U32 => 4,
        Int::U64 => unreachable!("WIT variant tag"),
    };
    let cases = cases
        .into_iter()
        .map(|(name, ty)| json!([name, ty.map(reference)]))
        .collect::<Vec<_>>();
    json!({"kind":kind, "tagBytes":width, "payload":payload.size_wasm32(), "cases":cases})
}

fn type_layout(resolve: &Resolve, sizes: &SizeAlign, id: wit_parser::TypeId) -> io::Result<Value> {
    let ty = Type::Id(id);
    let fields = |types: Vec<&Type>| {
        sizes
            .field_offsets(types)
            .into_iter()
            .map(|(offset, ty)| json!([offset.size_wasm32(), reference(ty)]))
            .collect::<Vec<_>>()
    };
    let mut layout = match &resolve.types[id].kind {
        TypeDefKind::List(element) => json!({"kind":"list", "element":reference(element)}),
        TypeDefKind::Record(record) => {
            let names = record
                .fields
                .iter()
                .map(|f| f.name.replace('-', "_"))
                .collect::<Vec<_>>();
            let fields = fields(record.fields.iter().map(|f| &f.ty).collect());
            json!({"kind":"record", "names":names, "fields":fields})
        }
        TypeDefKind::Tuple(tuple) => {
            json!({"kind":"tuple", "fields":fields(tuple.types.iter().collect())})
        }
        TypeDefKind::Option(element) => variant_layout(
            sizes,
            "option",
            Int::U8,
            vec![("none".into(), None), ("some".into(), Some(element))],
        ),
        TypeDefKind::Result(result) => variant_layout(
            sizes,
            "result",
            Int::U8,
            vec![
                ("ok".into(), result.ok.as_ref()),
                ("err".into(), result.err.as_ref()),
            ],
        ),
        TypeDefKind::Variant(variant) => {
            let cases = variant
                .cases
                .iter()
                .map(|case| {
                    let mut name = String::new();
                    for part in case.name.split('-') {
                        name.push(part.as_bytes()[0].to_ascii_uppercase() as char);
                        name.push_str(&part[1..]);
                    }
                    (name, case.ty.as_ref())
                })
                .collect();
            variant_layout(sizes, "variant", variant.tag(), cases)
        }
        _ => return Err(io::Error::other("unsupported canonical type")),
    };
    let mut storage = [WasmType::I32; Resolve::MAX_FLAT_PARAMS];
    let mut flat = FlatTypes::new(&mut storage);
    if resolve.push_flat(&ty, &mut flat) {
        // Variants with shorter cases require padding in a flat call.
        layout["width"] = json!(flat.to_vec().len());
    }
    layout["size"] = json!(sizes.size(&ty).size_wasm32());
    layout["align"] = json!(sizes.align(&ty).align_wasm32());
    Ok(layout)
}

// Use a single resolver for the browser and guest parameter area, return
// pointer and variant slot joins. Large argument lists pass indirectly.
fn schema(resolve: &Resolve, world: WorldId, api: &[&str]) -> io::Result<Value> {
    let mut sizes = SizeAlign::default();
    sizes.fill(resolve);
    let types = resolve
        .types
        .iter()
        .map(|(id, _)| type_layout(resolve, &sizes, id))
        .collect::<io::Result<Vec<_>>>()?;
    let mut functions = Vec::new();
    for (key, (name, function)) in
        api.iter().zip(
            resolve.worlds[world]
                .exports
                .iter()
                .filter_map(|(key, item)| match item {
                    WorldItem::Function(function) => Some((resolve.name_world_key(key), function)),
                    _ => None,
                }),
        )
    {
        let signature = resolve.wasm_signature(AbiVariant::GuestExport, function);
        let slots = signature.params.into_iter().map(slot).collect::<Vec<_>>();
        let results = signature.results.into_iter().map(slot).collect::<Vec<_>>();
        let params = function.params.iter().map(|p| &p.ty);
        let area = signature.indirect_params.then(|| {
            let layout = sizes.params(params.clone());
            json!({"size": layout.size.size_wasm32(), "align": layout.align.align_wasm32()})
        });
        let fields = sizes
            .field_offsets(params)
            .into_iter()
            .map(|(offset, ty)| json!([offset.size_wasm32(), reference(ty)]))
            .collect::<Vec<_>>();
        functions.push(json!({
            "name": name, "key": key, "results":results, "size":sizes.params(function.params.iter().map(|p| &p.ty)).size.size_wasm32(), "fields":fields, "area":area,
            "slots":slots, "result":function.result.as_ref().map(reference), "retptr":signature.retptr
        }));
    }
    if functions.len() != api.len() {
        return Err(io::Error::other("missing canonical export"));
    }
    Ok(json!({"types":types,"functions":functions}))
}

fn resolve(description: &str) -> io::Result<(Resolve, WorldId, Vec<&str>)> {
    let (names, wit) = description
        .split_once('\n')
        .ok_or_else(|| io::Error::other("missing library WIT"))?;
    let mut resolve = Resolve::default();
    let package = resolve
        .push_str("library.wit", wit)
        .map_err(|e| io::Error::other(format!("invalid WIT export: {e:#}")))?;
    let world = resolve
        .select_world(&[package], None)
        .map_err(io::Error::other)?;
    Ok((resolve, world, names.split_whitespace().collect()))
}

fn token(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "-".into(),
        _ => value.to_string(),
    }
}

// A line per resolved type and function avoids requiring a JSON provider
// inside the bootstrapping compiler. Type references are indices or atoms.
pub fn layout(description: &str) -> io::Result<String> {
    let (resolve, world, names) = resolve(description)?;
    let schema = schema(&resolve, world, &names)?;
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

pub fn publish_library(
    target: &str,
    out: &str,
    description: &str,
    hex: &str,
    json: bool,
) -> io::Result<String> {
    let (resolve, world, names) = resolve(description)?;
    let path = Path::new(out);
    super::check_output(path)?;
    let mut library = None;
    let bytes = if target == "wit" {
        let mut printer = wit_component::WitPrinter::default();
        printer
            .print(&resolve, resolve.worlds[world].package.unwrap(), &[])
            .map_err(io::Error::other)?;
        String::from(printer.output).into_bytes()
    } else {
        let mut core = super::decode_hex(hex)?;
        wit_component::embed_component_metadata(
            &mut core,
            &resolve,
            world,
            wit_component::StringEncoding::UTF8,
        )
        .map_err(io::Error::other)?;
        let component = wit_component::ComponentEncoder::default()
            .module(&core)
            .and_then(|encoder| encoder.validate(true).encode())
            .map_err(|e| io::Error::other(format!("component validation failed: {e:#}")))?;
        if target == "component" {
            component
        } else {
            let schema = schema(&resolve, world, &names)?;
            let name = format!("shiki-{:x}.wasm", Sha256::digest(&core));
            let binary = path.with_file_name(&name);
            if binary == path {
                return Err(io::Error::other("output would overwrite library binary"));
            }
            super::publish(&binary, &core)?;
            library = Some(binary);
            format!("export const url = new URL({name:?}, import.meta.url);\nconst schema = {schema};\n{}",include_str!("browser.mjs")).into_bytes()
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

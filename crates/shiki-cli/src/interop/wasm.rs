use super::*;
use serde_json::Value;
use wit_bindgen_core::{
    Files, WorldGenerator,
    wit_parser::{
        Int, Resolve, SizeAlign, Type, TypeDefKind, WorldId, WorldItem, WorldKey,
        abi::{AbiVariant, FlatTypes, WasmType},
    },
};
use wit_bindgen_rust::{Opts, to_rust_ident};

fn wit_type(ty: &Ty) -> Option<String> {
    Some(match ty {
        Ty::Int => "s64".into(),
        Ty::Bool => "bool".into(),
        Ty::F64 => "f64".into(),
        Ty::Fixed(Width::I128 | Width::U128) => "tuple<u64, u64>".into(),
        Ty::Fixed(w) => w.suffix().replace('i', "s"),
        Ty::Named(n, ts) if n == TUPLE => format!(
            "tuple<{}>",
            ts.iter()
                .map(wit_type)
                .collect::<Option<Vec<_>>>()?
                .join(", ")
        ),
        Ty::Map(k, v) => format!("list<tuple<{}, {}>>", wit_type(k)?, wit_type(v)?),
        Ty::Narrow(_) => "f32".into(),
        Ty::String => "string".into(),
        Ty::Char => "char".into(),
        Ty::Set(t) | Ty::Array(t) => {
            format!("list<{}>", wit_type(t)?)
        }
        Ty::Option(t) => format!("option<{}>", wit_type(t)?),
        Ty::Result(t, e) => match (&**t, &**e) {
            (Ty::Unit, Ty::Unit) => "result".into(),
            (Ty::Unit, _) => format!("result<_, {}>", wit_type(e)?),
            (_, Ty::Unit) => format!("result<{}>", wit_type(t)?),
            _ => format!("result<{}, {}>", wit_type(t)?, wit_type(e)?),
        },
        Ty::Named(name, _) => format!("%{}", type_name(&local(name))),
        _ => return None,
    })
}

/// Sanitize a Shiki snake_case identifier into a valid WIT kebab-case identifier,
/// collapsing/stripping leading, trailing, or consecutive underscores (#424).
fn kebab(name: &str) -> String {
    let mut out = String::new();
    for part in name.split('_').filter(|s| !s.is_empty()) {
        if !out.is_empty() {
            out.push('-');
        }
        out.push_str(&part.to_ascii_lowercase());
    }
    if out.is_empty() || out.as_bytes()[0].is_ascii_digit() {
        if out.is_empty() {
            "item".into()
        } else {
            format!("p-{out}")
        }
    } else {
        out
    }
}

// Split every capital, including acronyms, so wit-bindgen's CamelCase
// spelling is identical to the source identifier used by the shared bridge.
fn type_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() && !out.is_empty() {
            out.push('-');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

fn world(api: &[Export<'_>], defs: &[Adt]) -> Fallible<String> {
    let mut wit = String::from("package shiki:library;\n\nworld library {\n");
    let invalid = |name: &str| api[0].invalid(format!("unsupported WIT type or member '{name}'"));
    let ty = |t: &Ty| wit_type(t).ok_or_else(|| invalid(&t.to_string()));
    for def in defs {
        let name = type_name(&def.name);
        if def.name.contains('_') || def.name == "Guest" {
            return Err(invalid(&def.name));
        }
        match &def.kind {
            AdtKind::Record(fields) => {
                if fields.is_empty() {
                    return Err(invalid(&def.name));
                }
                writeln!(wit, "  record %{name} {{").unwrap();
                for (key, field) in fields {
                    let label = kebab(key);
                    if to_rust_ident(&label) != *key || key == "gen" {
                        return Err(invalid(key));
                    }
                    writeln!(wit, "    %{label}: {},", ty(field)?).unwrap();
                }
            }
            AdtKind::Enum(cases) => {
                writeln!(wit, "  variant %{name} {{").unwrap();
                for (tag, payload) in cases {
                    if tag.contains('_') {
                        return Err(invalid(tag));
                    }
                    let label = type_name(tag);
                    let fields = match payload.as_slice() {
                        [] => String::new(),
                        [t] => format!("({})", ty(t)?),
                        list => format!(
                            "(tuple<{}>)",
                            list.iter()
                                .map(ty)
                                .collect::<Fallible<Vec<_>>>()?
                                .join(", ")
                        ),
                    };
                    writeln!(wit, "    %{label}{fields},").unwrap();
                }
            }
        }
        wit.push_str("  }\n");
    }
    let mut names = std::collections::HashSet::new();
    for f in api {
        let name = kebab(f.name);
        let ident = to_rust_ident(&name);
        if matches!(ident.as_str(), "gen" | "cabi_realloc" | "memory") || !names.insert(ident) {
            return Err(f.invalid("reserved or colliding Wasm name"));
        }
        let ty = |t: &Ty| {
            wit_type(t).ok_or_else(|| f.invalid(format!("unsupported Wasm boundary type {t}")))
        };
        write!(wit, "  export %{name}: func(").unwrap();
        // Reserve sanitized explicit parameter names first so wildcard `_`
        // placeholders never collide with explicit parameters like `arg0` (#424).
        let mut used_params = std::collections::HashSet::new();
        let mut param_labels = vec![String::new(); f.params.len()];
        for i in 0..f.params.len() {
            let param = &f.function.params[i].0.text;
            if param != "_" {
                let base = kebab(param);
                let mut label = base.clone();
                let mut n = 2usize;
                while !used_params.insert(label.clone()) {
                    label = format!("{base}-{n}");
                    n += 1;
                }
                param_labels[i] = label;
            }
        }
        for (i, slot) in param_labels.iter_mut().enumerate() {
            if slot.is_empty() {
                let mut idx = i;
                let mut label = format!("arg{idx}");
                while !used_params.insert(label.clone()) {
                    idx += 1;
                    label = format!("arg{idx}");
                }
                *slot = label;
            }
        }
        for (i, t) in f.params.iter().enumerate() {
            if i > 0 {
                wit.push_str(", ");
            }
            write!(wit, "%{}: {}", param_labels[i], ty(t)?).unwrap();
        }
        wit.push(')');
        if !matches!(f.result, Ty::Unit) {
            write!(wit, " -> {}", ty(f.result)?).unwrap();
        }
        wit.push_str(";\n");
    }
    wit.push_str("}\n");
    Ok(wit)
}

pub(super) fn build(checked: &Checked<'_>, api: &[Export<'_>], target: &str) -> Fallible<Artifact> {
    let browser = target == "browser";
    let defs = adts(checked, api)?;
    let wit = world(api, &defs)?;
    let mut resolve = Resolve::default();
    let package = resolve.push_str("library.wit", &wit).map_err(|e| {
        unsupported(
            Span::default(),
            format!("invalid WIT export (use snake_case names): {e:#}"),
        )
    })?;
    if target == "wit" {
        let mut printer = wit_component::WitPrinter::default();
        printer.print(&resolve, package, &[]).map_err(error)?;
        return Ok((String::from(printer.output).into_bytes(), None));
    }
    let id = resolve.select_world(&[package], None).map_err(error)?;
    let mut files = Files::default();
    Opts {
        disable_run_ctors_once_workaround: true,
        runtime_path: Some("crate::canonical".into()),
        disable_custom_section_link_helpers: true,
        ..Default::default()
    }
    .build()
    .generate(&mut resolve, id, &mut files)
    .map_err(error)?;
    let mut source = library(checked)?;
    source.push_str(include_str!("wasm.rs.in"));
    source.push_str("pub type HostHalf = f32;\n");
    tuples(&mut source, api, &defs, false);
    source.push_str("\nmod bindings {\n");
    for (_, bytes) in files.iter() {
        source.push_str(std::str::from_utf8(bytes).map_err(error)?);
    }
    for adt in &defs {
        emit_bridge(&mut source, adt, true);
    }
    source.push_str("\nstruct __ShikiGuest;\nimpl Guest for __ShikiGuest {\n");
    for f in api {
        writeln!(
            source,
            "fn {}({}) -> {} {{ use super::dispatch; {} }}",
            to_rust_ident(&kebab(f.name)),
            f.signature(),
            rust_type(f.result),
            f.call()
        )
        .unwrap();
    }
    source.push_str("}\nexport!(__ShikiGuest);\n}\n");
    let core = compile(&source, true)?;
    // Also check canonical signatures and absence of unresolved core imports
    // before giving a browser access to the underlying core module.
    let component = wit_component::ComponentEncoder::default()
        .module(&core)
        .and_then(|encoder| encoder.validate(true).encode())
        .map_err(|e| error(format!("component validation failed: {e:#}")))?;
    if !browser {
        return Ok((component, None));
    }
    let name = binary_name(&core, "wasm");
    let schema = browser_schema(&resolve, id, api)?;
    let module = format!(
        "export const url = new URL({name:?}, import.meta.url);\nconst schema = {schema};\n{}",
        include_str!("browser.mjs")
    );
    Ok((module.into_bytes(), Some((name, core))))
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

fn type_layout(
    resolve: &Resolve,
    sizes: &SizeAlign,
    id: wit_bindgen_core::wit_parser::TypeId,
) -> Fallible<Value> {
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
        _ => return Err(error("unsupported canonical type")),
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

// Use the same resolver as wit-bindgen for the parameter area, return
// pointer and variant slot joins. Large argument lists pass indirectly.
fn browser_schema(resolve: &Resolve, world: WorldId, api: &[Export<'_>]) -> Fallible<Value> {
    let mut sizes = SizeAlign::default();
    sizes.fill(resolve);
    let types = resolve
        .types
        .iter()
        .map(|(id, _)| type_layout(resolve, &sizes, id))
        .collect::<Fallible<Vec<_>>>()?;
    let mut functions = Vec::new();
    for export in api {
        let name = kebab(export.name);
        let Some(WorldItem::Function(function)) = resolve.worlds[world]
            .exports
            .get(&WorldKey::Name(name.clone()))
        else {
            return Err(export.invalid("missing canonical export"));
        };
        let signature = resolve.wasm_signature(AbiVariant::GuestExport, function);
        let slots = signature
            .params
            .into_iter()
            .map(|slot| match slot {
                WasmType::I32 | WasmType::Pointer | WasmType::Length => "i32",
                WasmType::I64 | WasmType::PointerOrI64 => "i64",
                WasmType::F32 => "f32",
                WasmType::F64 => "f64",
            })
            .collect::<Vec<_>>();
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
            "name": name, "key": export.name, "fields":fields, "area":area,
            "slots":slots, "result":function.result.as_ref().map(reference), "retptr":signature.retptr
        }));
    }
    Ok(json!({"types":types,"functions":functions}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use shiki_syntax::load;
    use std::io::ErrorKind;

    #[test]
    fn world_sanitizes_underscores_and_avoids_param_collisions_424() {
        let src = r#"
pub fn foo__bar(_x: Int, _: Int, arg0: Int) -> Int {
  _x + arg0
}

pub fn foo_(a_: Int) -> Int {
  a_
}
"#;
        let program = load(src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
        let checked = shiki_interpreter::check(&program).unwrap();
        let api = super::super::exports(&program, &checked).unwrap();
        let wit = world(&api, &[]).unwrap();
        assert!(
            !wit.contains("--"),
            "WIT must not contain double hyphens:\n{wit}"
        );
        assert!(
            !wit.contains("(-"),
            "WIT param must not start with hyphen:\n{wit}"
        );
        assert!(
            !wit.contains("-:"),
            "WIT ident must not end with hyphen:\n{wit}"
        );
        let mut resolve = Resolve::default();
        resolve
            .push_str("world.wit", &wit)
            .unwrap_or_else(|e| panic!("wit-parser rejected generated WIT:\n{wit}\nerror: {e:?}"));
    }
}

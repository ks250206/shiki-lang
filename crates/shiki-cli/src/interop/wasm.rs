use super::*;
use wit_bindgen_core::{Files, WorldGenerator, wit_parser::Resolve};
use wit_bindgen_rust::{Opts, to_rust_ident};

fn wit_type(ty: &Ty, browser: bool) -> Option<String> {
    Some(match ty {
        Ty::Int => "s64".into(),
        Ty::Bool => "bool".into(),
        Ty::F64 => "f64".into(),
        Ty::Narrow(Dtype::F32) => "f32".into(),
        Ty::String => "string".into(),
        Ty::Char if !browser => "char".into(),
        Ty::Array(t) if !browser || matches!(**t, Ty::F64 | Ty::Narrow(Dtype::F32) | Ty::Int) => {
            format!("list<{}>", wit_type(t, browser)?)
        }
        Ty::Option(t) if !browser => format!("option<{}>", wit_type(t, browser)?),
        Ty::Result(t, e) if !browser => match (&**t, &**e) {
            (Ty::Unit, Ty::Unit) => "result".into(),
            (Ty::Unit, _) => format!("result<_, {}>", wit_type(e, false)?),
            (_, Ty::Unit) => format!("result<{}>", wit_type(t, false)?),
            _ => format!("result<{}, {}>", wit_type(t, false)?, wit_type(e, false)?),
        },
        _ => return None,
    })
}

fn kebab(name: &str) -> String {
    name.replace('_', "-")
}

fn world(api: &[Export<'_>], browser: bool) -> Fallible<String> {
    let mut wit = String::from("package shiki:library;\n\nworld library {\n");
    let mut names = std::collections::HashSet::new();
    for f in api {
        let name = kebab(f.name);
        let ident = to_rust_ident(&name);
        if matches!(ident.as_str(), "gen" | "cabi_realloc" | "memory") || !names.insert(ident) {
            return Err(f.invalid("reserved or colliding Wasm name"));
        }
        let ty = |t: &Ty| {
            wit_type(t, browser)
                .ok_or_else(|| f.invalid(format!("unsupported Wasm boundary type {t}")))
        };
        write!(wit, "  export %{name}: func(").unwrap();
        let mut flat = 0;
        for (i, t) in f.params.iter().enumerate() {
            if i > 0 {
                wit.push_str(", ");
            }
            let param = &f.function.params[i].0.text;
            let label = if param == "_" {
                format!("arg{i}")
            } else {
                kebab(param)
            };
            write!(wit, "%{label}: {}", ty(t)?).unwrap();
            flat += if matches!(t, Ty::Array(_) | Ty::String) {
                2
            } else {
                1
            };
        }
        if browser && flat > 16 {
            return Err(f.invalid("browser exports support at most 16 flat arguments"));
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
    let wit = world(api, browser)?;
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
    source.push_str("\nmod bindings {\n");
    for (_, bytes) in files.iter() {
        source.push_str(std::str::from_utf8(bytes).map_err(error)?);
    }
    source.push_str("\nstruct Library;\nimpl Guest for Library {\n");
    for f in api {
        writeln!(
            source,
            "fn {}({}) -> {} {{ use super::{{Bridge, dispatch}}; {} }}",
            to_rust_ident(&kebab(f.name)),
            f.signature(),
            rust_type(f.result),
            f.call()
        )
        .unwrap();
    }
    source.push_str("}\nexport!(Library);\n}\n");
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
    let mut signatures = serde_json::Map::new();
    for f in api {
        let params = f
            .params
            .iter()
            .map(|t| wit_type(t, true).unwrap())
            .collect::<Vec<_>>();
        signatures.insert(
            f.name.into(),
            json!([kebab(f.name), params, wit_type(f.result, true)]),
        );
    }
    let module = format!(
        "export const url = new URL({name:?}, import.meta.url);\nconst api = {};\n{}",
        serde_json::Value::Object(signatures),
        include_str!("browser.mjs")
    );
    Ok((module.into_bytes(), Some((name, core))))
}

use super::*;

fn scalar_or_collection(t: &Ty) -> bool {
    match t {
        Ty::Unit
        | Ty::Int
        | Ty::F64
        | Ty::Bool
        | Ty::Narrow(Dtype::F32)
        | Ty::Char
        | Ty::String => true,
        Ty::Array(t) | Ty::Option(t) => scalar_or_collection(t),
        Ty::Result(t, e) => scalar_or_collection(t) && scalar_or_collection(e),
        _ => false,
    }
}

fn python_type(ty: &Ty) -> Option<&'static str> {
    Some(match ty {
        Ty::Int => "i64",
        Ty::Bool => "bool",
        Ty::F64 => "f64",
        Ty::Narrow(Dtype::F32) => "f32",
        Ty::Unit => "unit",
        Ty::Numeric(Numeric::Tensor(Dtype::F32 | Dtype::F64, _)) => "tensor",
        _ => return None,
    })
}

fn validate(f: &Export<'_>, python: bool) -> Fallible<()> {
    if matches!(f.name, "self" | "crate" | "super") {
        return Err(f.invalid("reserved Rust name"));
    }
    const PYTHON_KEYWORDS: &str =
        "and as assert async await break class continue def del elif else except finally for from
        global if import in is lambda nonlocal not or pass raise return try while with yield";
    if python && PYTHON_KEYWORDS.split_whitespace().any(|s| s == f.name) {
        return Err(f.invalid("reserved Python name"));
    }
    if python && f.params.iter().any(|t| matches!(t, Ty::Unit)) {
        return Err(f.invalid("Unit parameters are not supported by Python"));
    }
    for ty in f.params.iter().chain([f.result]) {
        if python_type(ty).is_none() && (python || !scalar_or_collection(ty)) {
            return Err(f.invalid(format!("unsupported native boundary type {ty}")));
        }
    }
    Ok(())
}

fn rust_api(source: &mut String, api: &[Export<'_>]) {
    source.push_str("pub mod api {\nuse super::{dlpack, Bridge, Dtype};\n");
    for f in api {
        writeln!(
            source,
            "pub fn r#{}({}) -> Result<{}, String> {{\n super::boundary(|| {{",
            f.name,
            f.signature(),
            rust_type(f.result)
        )
        .unwrap();
        for (i, t) in f.params.iter().enumerate() {
            if let Ty::Numeric(Numeric::Tensor(dt, shape)) = t {
                writeln!(source, "a{i}.check(Dtype::{dt:?}, &{shape:?})?;").unwrap();
            }
        }
        source.push_str("use super::dispatch;\n");
        writeln!(source, "Ok({})\n}})\n}}", f.call()).unwrap();
    }
    source.push_str("}\n");
}

fn ffi_type(t: &Ty) -> String {
    match t {
        Ty::Numeric(_) => "*mut DLManagedTensor".into(),
        Ty::Unit => "u8".into(),
        _ => rust_type(t),
    }
}

fn python_ffi(source: &mut String, module: &mut String, api: &[Export<'_>]) {
    source.push_str(include_str!("foreign.rs.in"));
    source.push_str(include_str!("python.rs.in"));
    for (index, f) in api.iter().enumerate() {
        let symbol = format!("shiki_call_{index}");
        writeln!(
            source,
            "#[unsafe(no_mangle)]\nunsafe extern \"C\" fn {symbol}("
        )
        .unwrap();
        for (i, t) in f.params.iter().enumerate() {
            if matches!(t, Ty::Numeric(_)) {
                writeln!(source, "a{i}: *const dlpack::DLTensor,").unwrap();
            } else {
                writeln!(source, "a{i}: {},", ffi_type(t)).unwrap();
            }
        }
        writeln!(
            source,
            "out: *mut {}) -> *mut c_char {{ unsafe {{ foreign(out, || {{",
            ffi_type(f.result)
        )
        .unwrap();
        for (i, t) in f.params.iter().enumerate() {
            if matches!(t, Ty::Numeric(_)) {
                writeln!(
                    source,
                    "let a{i} = dlpack::Tensor::copy_from_dlpack(&*a{i})?;"
                )
                .unwrap();
            }
        }
        let arguments = (0..f.params.len())
            .map(|i| format!("a{i}"))
            .collect::<Vec<_>>()
            .join(",");
        let output = match f.result {
            Ty::Unit => "0u8",
            Ty::Numeric(_) => "result.into_dlpack()",
            _ => "result",
        };
        writeln!(
            source,
            "let result = api::r#{}({arguments})?;\nOk({output})\n}}) }} }}",
            f.name
        )
        .unwrap();
        let params = f
            .params
            .iter()
            .map(|t| python_type(t).unwrap())
            .collect::<Vec<_>>();
        writeln!(
            module,
            "{} = _bind({:?}, {symbol:?}, {params:?}, {:?})",
            f.name,
            f.name,
            python_type(f.result).unwrap()
        )
        .unwrap();
    }
}

pub(super) fn build(checked: &Checked<'_>, api: &[Export<'_>], python: bool) -> Fallible<Artifact> {
    for f in api {
        validate(f, python)?;
    }
    let mut source = library(checked)?;
    source.push_str(include_str!("native.rs.in"));
    source.push_str(include_str!("dlpack.rs.in"));
    rust_api(&mut source, api);
    if !python {
        return Ok((source.into_bytes(), None));
    }
    let mut module = String::from(include_str!("python.py.in"));
    python_ffi(&mut source, &mut module, api);
    let binary = compile(&source, false)?;
    let name = binary_name(&binary, std::env::consts::DLL_EXTENSION);
    let module = module.replace("__LIBRARY__", &name);
    Ok((module.into_bytes(), Some((name, binary))))
}

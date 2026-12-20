use super::*;

fn python_type(ty: &Ty) -> serde_json::Value {
    match ty {
        Ty::Fixed(w) => json!(["fixed", w.suffix()]),
        Ty::Narrow(Dtype::F16 | Dtype::BF16) => json!(["half"]),
        Ty::Named(n, ts) if n == TUPLE => {
            json!(["tuple", ts.iter().map(python_type).collect::<Vec<_>>()])
        }
        Ty::Map(k, v) => json!(["array", ["tuple", [python_type(k), python_type(v)]]]),
        Ty::Set(t) => json!(["array", python_type(t)]),
        Ty::Int => json!("i64"),
        Ty::Bool => json!("bool"),
        Ty::F64 => json!("f64"),
        Ty::Narrow(Dtype::F32) => json!("f32"),
        Ty::Unit => json!("unit"),
        Ty::Numeric(_) => json!("tensor"),
        Ty::Char => json!("char"),
        Ty::String => json!("str"),
        Ty::Array(t) => json!(["array", python_type(t)]),
        Ty::Option(t) => json!(["option", python_type(t)]),
        Ty::Result(ok, err) => json!(["result", python_type(ok), python_type(err)]),
        Ty::Named(name, _) => json!(["named", local(name)]),
        _ => unreachable!("validated boundary"),
    }
}

fn python_annotation(ty: &Ty) -> String {
    match ty {
        Ty::Named(n, ts) if n == TUPLE => format!(
            "_b.tuple[{}]",
            ts.iter()
                .map(python_annotation)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Ty::Map(k, v) => format!(
            "_b.list[_b.tuple[{}, {}]]",
            python_annotation(k),
            python_annotation(v)
        ),
        Ty::Int | Ty::Fixed(_) => "_b.int".into(),
        Ty::Bool => "_b.bool".into(),
        Ty::F64 | Ty::Narrow(_) => "_b.float".into(),
        Ty::Unit => "None".into(),
        Ty::Numeric(_) => "_b.object".into(),
        Ty::Char | Ty::String => "_b.str".into(),
        Ty::Set(t) | Ty::Array(t) => format!("_b.list[{}]", python_annotation(t)),
        Ty::Option(t) => format!("_Optional[Some[{}]]", python_annotation(t)),
        Ty::Result(ok, err) => format!(
            "_Union[Ok[{}], Err[{}]]",
            python_annotation(ok),
            python_annotation(err)
        ),
        Ty::Named(name, _) => local(name),
        _ => unreachable!("validated field"),
    }
}

fn python_keyword(name: &str) -> bool {
    const KEYWORDS: &str =
        "and as assert async await break class continue def del elif else except finally for from
        global if import in is lambda nonlocal not or pass raise return try while with yield
        False True None";
    KEYWORDS.split_whitespace().any(|s| s == name)
}

fn python_types(module: &mut String, defs: &[Adt]) -> Fallible<()> {
    let invalid = |name: &str| {
        unsupported(
            Span::default(),
            format!("reserved Python identifier {name}"),
        )
    };
    for adt in defs {
        let name = &adt.name;
        if python_keyword(name) {
            return Err(invalid(name));
        }
        match &adt.kind {
            AdtKind::Record(fields) => {
                writeln!(module, "\n@_dataclass(frozen=True)\nclass {name}:").unwrap();
                if fields.is_empty() {
                    module.push_str("    pass\n");
                }
                let mut schema = Vec::new();
                for (key, t) in fields {
                    if python_keyword(key) {
                        return Err(invalid(key));
                    }
                    writeln!(module, "    {key}: {}", python_annotation(t)).unwrap();
                    schema.push(json!([key, python_type(t)]));
                }
                writeln!(
                    module,
                    "_schema[{name:?}] = ({name}, 'record', {})",
                    json!(schema)
                )
                .unwrap();
            }
            AdtKind::Enum(cases) => {
                writeln!(module, "\nclass {name}(_Variant):").unwrap();
                let mut schema = Vec::new();
                for (tag, fields) in cases {
                    if python_keyword(tag) {
                        return Err(invalid(tag));
                    }
                    let mut args = String::new();
                    let mut values = String::new();
                    for (i, t) in fields.iter().enumerate() {
                        write!(args, ", a{i}: {}", python_annotation(t)).unwrap();
                        write!(values, "a{i},").unwrap();
                    }
                    writeln!(module,"    @_b.classmethod\n    def {tag}(cls{args}):\n        return cls({tag:?}, ({values}))").unwrap();
                    schema.push(json!([
                        tag,
                        fields.iter().map(python_type).collect::<Vec<_>>()
                    ]));
                }
                writeln!(
                    module,
                    "_schema[{name:?}] = ({name}, 'enum', {})",
                    json!(schema)
                )
                .unwrap();
            }
        }
    }
    Ok(())
}

fn encoded(t: &Ty) -> bool {
    matches!(
        t,
        Ty::Fixed(_)
            | Ty::Narrow(Dtype::F16 | Dtype::BF16)
            | Ty::Set(_)
            | Ty::Map(..)
            | Ty::Named(..)
            | Ty::Char
            | Ty::Array(_)
            | Ty::String
            | Ty::Option(_)
            | Ty::Result(..)
    )
}

fn validate(f: &Export<'_>, python: bool) -> Fallible<()> {
    if matches!(f.name, "self" | "crate" | "super") {
        return Err(f.invalid("reserved Rust name"));
    }
    if python && python_keyword(f.name) {
        return Err(f.invalid("reserved Python name"));
    }
    Ok(())
}

fn rust_api(source: &mut String, api: &[Export<'_>], defs: &[Adt], python: bool) {
    source.push_str("pub mod api {\nuse super::{dlpack, Dtype};\n");
    native_types(source, defs, python);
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
        _ if encoded(t) => "OwnedBuffer<u8>".into(),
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
            if encoded(t) {
                writeln!(
                    source,
                    "let a{i} = wire_decode(&copy_input(a{i}.data, a{i}.len)?)?;"
                )
                .unwrap();
            } else if *t == Ty::Unit {
                writeln!(source, "let a{i} = ();").unwrap();
            } else if matches!(t, Ty::Numeric(_)) {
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
            _ if encoded(f.result) => "wire_encode(&result)?",
            _ => "result",
        };
        writeln!(
            source,
            "let result = api::r#{}({arguments})?;\nOk({output})\n}}) }} }}",
            f.name
        )
        .unwrap();
        let params = f.params.iter().map(python_type).collect::<Vec<_>>();
        let inputs = f
            .params
            .iter()
            .map(python_annotation)
            .collect::<Vec<_>>()
            .join(", ");
        let output = python_annotation(f.result);
        writeln!(
            module,
            "{}: _Callable[[{inputs}], {output}] = _bind({:?}, {symbol:?}, {}, {})",
            f.name,
            f.name,
            json!(params),
            python_type(f.result)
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
    let defs = adts(checked, api)?;
    source.push_str(if python {
        "pub type HostHalf = f64;\n"
    } else {
        "pub type HostHalf = f32;\n"
    });
    if python {
        source.push_str(include_str!("wire.rs.in"));
    }
    tuples(&mut source, api, &defs, python);
    rust_api(&mut source, api, &defs, python);
    if !python {
        return Ok((source.into_bytes(), None));
    }
    let mut module = String::from(include_str!("python.py.in"));
    module.push_str(include_str!("python_wire.py.in"));
    python_types(&mut module, &defs)?;
    python_ffi(&mut source, &mut module, api);
    let binary = direct::compile_library(api, &defs, false, &source)?;
    let name = binary_name(&binary, std::env::consts::DLL_EXTENSION);
    let module = module.replace("__LIBRARY__", &name);
    Ok((module.into_bytes(), Some((name, binary))))
}

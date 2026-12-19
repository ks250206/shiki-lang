//! Direct C ABI adapters for pure projections and checked integer arithmetic.
//! The managed loaders already serialize records. Forward the encoded bytes
//! when a value is returned unchanged, or read fixed-width fields by offset.
use super::*;
use shiki_syntax::{Expr, ExprKind, Literal};

fn scalar(ty: &Ty) -> Option<(&'static str, usize)> {
    Some(match ty {
        Ty::Int => ("int64_t", 8),
        Ty::F64 => ("double", 8),
        Ty::Narrow(Dtype::F32) => ("float", 4),
        Ty::Bool => ("uint8_t", 1),
        Ty::Unit => ("uint8_t", 0),
        _ => return None,
    })
}

fn parameter(f: &Export<'_>, e: &Expr) -> Option<usize> {
    let ExprKind::Var(name) = &e.kind else {
        return None;
    };
    f.function
        .params
        .iter()
        .position(|(n, _)| n.text == name.text)
}

fn integer(f: &Export<'_>, e: &Expr, defs: &[Adt], body: &mut String) -> Option<String> {
    let id = format!("v{}", body.len());
    match &e.kind {
        ExprKind::Var(_) => {
            let i = parameter(f, e)?;
            (f.params[i] == Ty::Int).then(|| format!("a{i}"))
        }
        ExprKind::Lit(Literal::Int(n)) => Some(format!("((int64_t)UINT64_C({}))", *n as u64)),
        ExprKind::Field(base, field) => {
            let i = parameter(f, base)?;
            let Ty::Named(name, _) = &f.params[i] else {
                return None;
            };
            let AdtKind::Record(fields) = &defs.iter().find(|d| d.name == local(name))?.kind else {
                return None;
            };
            let mut offset = 0;
            for (key, ty) in fields {
                if *key == field.text && *ty == Ty::Int {
                    writeln!(body,"if(!a{i}.data || a{i}.len < {}) return error(\"invalid managed buffer\");\nint64_t {id}; memcpy(&{id}, a{i}.data+{offset}, 8);",offset+8).unwrap();
                    return Some(id);
                }
                offset += scalar(ty)?.1;
            }
            None
        }
        ExprKind::Binary(op, l, r) => {
            let op = match op.as_str() {
                "+" => "add",
                "-" => "sub",
                "*" => "mul",
                _ => return None,
            };
            let a = integer(f, l, defs, body)?;
            let b = integer(f, r, defs, body)?;
            let id = format!("v{}", body.len());
            writeln!(body,"int64_t {id}; if(__builtin_{op}_overflow({a},{b},&{id})) return error(\"integer overflow\");").unwrap();
            Some(id)
        }
        _ => None,
    }
}

fn adapter(f: &Export<'_>, index: usize, defs: &[Adt], cs: bool) -> Option<String> {
    if !f.function.requires.is_empty() || !f.function.ensures.is_empty() {
        return None;
    }
    let ExprKind::Block(stmts, Some(tail)) = &f.function.body.kind else {
        return None;
    };
    if !stmts.is_empty() {
        return None;
    }
    let prefix = if cs { "cs_" } else { "" };
    let mut source = format!("API char *shiki_{prefix}call_{index}(");
    let mut body = String::new();
    for (i, t) in f.params.iter().enumerate() {
        if let Some((ty, _)) = scalar(t) {
            write!(source, "{ty} a{i},").unwrap();
        } else if matches!(t, Ty::Named(..) | Ty::String) {
            if cs {
                write!(source, "uint8_t *p{i},size_t n{i},").unwrap();
                writeln!(body, "Buffer a{i}={{p{i},n{i}}};").unwrap();
            } else {
                write!(source, "Buffer a{i},").unwrap();
            }
        } else {
            return None;
        }
    }
    if let Some((ty, _)) = scalar(f.result) {
        writeln!(source, "{ty} *out) {{").unwrap();
        let expr = if *f.result == Ty::Int {
            integer(f, tail, defs, &mut body)?
        } else {
            let i = parameter(f, tail)?;
            if &f.params[i] != f.result {
                return None;
            }
            format!("a{i}")
        };
        writeln!(body, "*out={expr};").unwrap();
    } else {
        let i = parameter(f, tail)?;
        if &f.params[i] != f.result {
            return None;
        }
        writeln!(source, "Buffer *out) {{").unwrap();
        writeln!(body, "return copy_buffer(a{i},out);").unwrap();
    }
    Some(format!("{source}{body}return NULL;\n}}\n"))
}

pub(super) fn compile_library(
    api: &[Export<'_>],
    defs: &[Adt],
    cs: bool,
    rust: &str,
) -> Fallible<Vec<u8>> {
    // Checked constructors must validate the incoming record before use.
    if defs.iter().any(|d| d.checked) || cfg!(target_endian = "big") {
        return compile(rust, false);
    }
    let mut source = String::from(include_str!("direct.c"));
    for (i, f) in api.iter().enumerate() {
        let Some(code) = adapter(f, i, defs, cs) else {
            return compile(rust, false);
        };
        source.push_str(&code);
    }
    let dir = tempfile::tempdir().map_err(error)?;
    let input = dir.path().join("adapter.c");
    let out = dir
        .path()
        .join("adapter")
        .with_extension(std::env::consts::DLL_EXTENSION);
    fs::write(&input, source).map_err(error)?;
    let driver = std::env::var_os("CC").unwrap_or_else(|| {
        if cfg!(windows) {
            "clang".into()
        } else {
            "cc".into()
        }
    });
    let result = Command::new(driver)
        .current_dir(dir.path())
        .args(["-std=c99", "-shared"])
        .args((!cfg!(windows)).then_some("-fPIC"))
        .arg(input)
        .arg("-o")
        .arg(&out)
        .output()
        .map_err(error)?;
    if !result.status.success() {
        return Err(error(String::from_utf8_lossy(&result.stderr)));
    }
    fs::read(out).map_err(error)
}

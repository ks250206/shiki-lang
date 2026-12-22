//! Typed user imports for the C99 runtime. Only verified, surviving calls
//! select a library. The build process never loads or runs guest libraries.
use super::{ir, native_codegen, write};
use ir::{IrTy, core::Op};
use object::read::archive::ArchiveFile;
use shiki_syntax::Span;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    fs,
    path::{Path, PathBuf},
};

type Failure = (Span, String);

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    library: PathBuf,
    params: Vec<String>,
    result: String,
}

// (policy spelling, C type, private runtime kind)
fn scalar(t: &IrTy) -> (&'static str, &'static str, &'static str) {
    match t {
        IrTy::Int => ("Int", "int64_t", "INTEGER"),
        IrTy::F64 => ("F64", "double", "FLOAT64"),
        IrTy::F32 => ("F32", "float", "FLOAT32"),
        IrTy::Bool => ("Bool", "uint8_t", "BOOLEAN"),
        _ => unreachable!("validated C signature"),
    }
}

fn exports(bytes: &[u8]) -> Option<BTreeSet<Vec<u8>>> {
    let file = ArchiveFile::parse(bytes).ok()?;
    if file.is_thin() {
        return None;
    }
    file.symbols()
        .ok()??
        .map(|s| Some(s.ok()?.name().to_vec()))
        .collect()
}

#[derive(serde::Deserialize)]
struct BuildPolicy {
    #[serde(default)]
    c_functions: BTreeMap<String, Grant>,
}

#[derive(Default)]
struct Archives {
    policy: Option<BuildPolicy>,
    indices: BTreeMap<PathBuf, BTreeSet<Vec<u8>>>,
    flags: Vec<String>,
}

impl Archives {
    fn select(
        &mut self,
        dir: &Path,
        policy: &Path,
        name: &str,
        params: &[String],
        result: &str,
    ) -> Result<String, String> {
        if !cfg!(any(target_os = "linux", target_os = "macos")) {
            return Err("static C imports require Linux or macOS".into());
        }
        if self.policy.is_none() {
            let data = fs::read(policy).map_err(|e| e.to_string())?;
            self.policy = Some(serde_json::from_slice(&data).map_err(|e| e.to_string())?);
        }
        let grant = self
            .policy
            .as_ref()
            .unwrap()
            .c_functions
            .get(name)
            .ok_or_else(|| format!("permission denied: C.{name}"))?;
        if grant.params != params || grant.result != result {
            return Err("C signature does not match the host grant".into());
        }
        let path = std::path::absolute(policy.parent().unwrap().join(&grant.library))
            .map_err(|e| e.to_string())?;
        if !self.indices.contains_key(&path) {
            let bytes = fs::read(&path).map_err(|_| format!("cannot read archive for C.{name}"))?;
            let index =
                exports(&bytes).ok_or("expected indexed static archive for build --policy")?;
            let reserved = symbol("shiki_");
            if index.iter().any(|s| s.starts_with(reserved.as_bytes())) {
                return Err("C archive exports a reserved shiki_ symbol".into());
            }
            if self
                .indices
                .values()
                .any(|previous| !previous.is_disjoint(&index))
            {
                return Err("duplicate exports in C archives".into());
            }
            let file = format!("user-c-{}.a", self.flags.len());
            write(dir, &file, &bytes).map_err(|(_, e)| e)?;
            self.flags.push(file);
            self.indices.insert(path.clone(), index);
        }
        if !self.indices[&path].contains(symbol(name).as_bytes()) {
            return Err(format!("missing approved C symbol: {name}"));
        }
        // Escape all bytes, including quotes, newlines and trigraphs.
        let mut literal = String::new();
        for b in path.to_str().ok_or("expected UTF-8 archive path")?.bytes() {
            write!(literal, "\\{b:03o}").unwrap();
        }
        Ok(literal)
    }
}

fn symbol(name: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("_{name}")
    } else {
        name.to_owned()
    }
}

fn static_trampoline(
    imports: &mut String,
    id: usize,
    name: &str,
    ret: &str,
    abi: &[String],
    prototype: &str,
) -> String {
    // The assembler must see the foreign name only in a separate
    // translation unit. A runtime-local function or data symbol
    // with the same spelling would bind before archive resolution.
    let symbol = symbol(name);
    let alias = format!("shiki_import_{}", id);
    let trampoline = format!("shiki_user_c_trampoline_{}", id);
    let names: Vec<_> = (0..abi.len()).map(|n| format!("a{n}")).collect();
    let formals = if abi.is_empty() {
        "void".into()
    } else {
        abi.iter()
            .zip(&names)
            .map(|(ty, arg)| format!("{ty} {arg}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    writeln!(
        imports,
        "extern {ret} {alias}({prototype}) __asm__(\"{symbol}\");"
    )
    .unwrap();
    writeln!(
        imports,
        "{ret} {trampoline}({formals}) {{ return {alias}({}); }}",
        names.join(", ")
    )
    .unwrap();
    trampoline
}

pub(super) fn stage(
    dir: &Path,
    p: &ir::Program<ir::core::Function>,
    policy: &str,
) -> Result<String, Failure> {
    // Reserve runtime and bridge names even in unused declarations. The
    // compiler bootstrap uses its own operations, never user C imports.
    for op in &p.operations {
        if let Some(name) = native_codegen::c_import(p, op)
            && name.starts_with("shiki_")
        {
            return Err((op.item.span, format!("reserved C symbol: {name}")));
        }
    }
    let mut calls = String::new();
    let mut imports = String::from("#include <stddef.h>\n#include <stdint.h>\n");
    let mut seen = BTreeSet::new();
    let mut archives = Archives::default();
    for i in p
        .functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.instructions)
    {
        let Op::Perform(id, _) = i.op else { continue };
        let op = &p.operations[id.0];
        if !op.item.name.starts_with("$c.") || !seen.insert(id) {
            continue;
        }
        let span = op.item.span;
        let name =
            native_codegen::c_import(p, op).ok_or_else(|| (span, "invalid C signature".into()))?;
        let Some((params, IrTy::Adt(_, types))) = &op.signature else {
            unreachable!()
        };
        let (result, ret, kind) = scalar(&types[0]);
        let mut signature = Vec::new();
        let mut abi = Vec::new();
        let mut args = Vec::new();
        let mut oversized = String::from("0");
        let mut prepare = String::new();
        for (j, t) in params.iter().enumerate() {
            if let IrTy::Array(element) = t {
                let (label, c, k) = scalar(element);
                signature.push(format!("Array[{label}]"));
                abi.push(format!("const {c} *"));
                abi.push("size_t".into());
                args.push(format!("copy[{j}], args[{j}].u.len"));
                write!(oversized, " || args[{j}].u.len > 65536").unwrap();
                writeln!(
                    prepare,
                    "    if (!(copy[{j}] = user_c_array(args[{j}], {k}))) goto oom;"
                )
                .unwrap();
            } else {
                let (label, c, _) = scalar(t);
                signature.push(label.to_owned());
                abi.push(c.to_owned());
                args.push(match t {
                    IrTy::F64 | IrTy::F32 => format!("({c})ad_float(args[{j}])"),
                    _ => format!("({c})args[{j}].word"),
                });
            }
        }
        let prototype = if abi.is_empty() {
            "void".into()
        } else {
            abi.join(", ")
        };
        let mut archive = String::new();
        writeln!(calls, "  case {}: {{", id.0).unwrap();
        let target = if policy.is_empty() {
            format!("(({ret} (*)({prototype}))address)")
        } else {
            archive = archives
                .select(dir, Path::new(policy), name, &signature, result)
                .map_err(|e| (span, e))?;
            let trampoline = static_trampoline(&mut imports, id.0, name, ret, &abi, &prototype);
            writeln!(calls, "    extern {ret} {trampoline}({prototype});").unwrap();
            trampoline
        };
        let descriptor = [vec![name.to_owned(), result.to_owned()], signature]
            .concat()
            .join(",");
        writeln!(calls, r#"    error = shiki_user_c_resolve("{descriptor}", "{archive}", "permission denied: C.{name}", {oversized}, &address);
    if (error) break;
{prepare}    {ret} value = {target}({args});
    result.kind = {kind};"#, args = args.join(", ")).unwrap();
        match types[0] {
            IrTy::F32 | IrTy::F64 => {
                calls.push_str("    result.word = (int64_t)fmBits((double)value);\n")
            }
            IrTy::Bool => calls.push_str(
                "    if (value > 1) error = \"invalid C Bool result\";\n    result.word = value;\n",
            ),
            _ => calls.push_str("    result.word = value;\n"),
        }
        calls.push_str("    break;\n  }\n");
    }
    if calls.is_empty() {
        return Ok(String::new());
    }
    let flags = if archives.flags.is_empty() {
        String::new()
    } else {
        write(dir, "user_c_imports.c", imports.as_bytes())
            .map_err(|(_, e)| (Span::default(), e))?;
        // The C driver compiles this source independently during the link.
        format!(
            "-std=c99 -O3 -g0 -fno-ident user_c_imports.c {}",
            archives.flags.join(" ")
        )
    };
    write(dir, "user-c.flags", flags.as_bytes()).map_err(|(_, e)| (Span::default(), e))?;
    Ok(include_str!("user_c.c").replace("    /* GENERATED CALLS */", &calls))
}

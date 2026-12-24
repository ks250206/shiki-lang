//! Typed user imports for the C99 runtime. Only verified, surviving calls
//! select a library. The build process never loads or runs guest libraries.
use super::{ir, native_codegen, write};
use ir::{IrTy, core::Op};
use object::read::archive::ArchiveFile;
use shiki_interpreter::c_import::{Param, Scalar};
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
    // The interpreter's loader has validated it. Only the executable, with
    // the policy of its own run, applies the limit (ADR 0375).
    #[serde(default, rename = "array_limit")]
    _array_limit: Option<u64>,
}

// (C type, private runtime kind)
fn scalar(t: Scalar) -> (&'static str, &'static str) {
    match t {
        Scalar::Int => ("int64_t", "INTEGER"),
        Scalar::CInt => ("int", "INTEGER"),
        Scalar::F64 => ("double", "FLOAT64"),
        Scalar::F32 => ("float", "FLOAT32"),
        Scalar::Bool => ("uint8_t", "BOOLEAN"),
    }
}

// Escape all bytes, including quotes, newlines and trigraphs.
fn literal(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        write!(out, "\\{b:03o}").unwrap();
        out
    })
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
        Ok(literal(
            path.to_str()
                .ok_or("expected UTF-8 archive path")?
                .as_bytes(),
        ))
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
        if let Some((name, ..)) = native_codegen::c_import(p, op)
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
        let (name, params, result) =
            native_codegen::c_import(p, op).ok_or_else(|| (span, "invalid C signature".into()))?;
        let Some((types, IrTy::Adt(_, answer))) = &op.signature else {
            unreachable!("validated C signature")
        };
        let descriptor = |t: &IrTy| {
            let IrTy::Adt(id, _) = t else {
                unreachable!("validated C signature")
            };
            literal(&native_codegen::record_descriptor(&p.adts[id.0]))
        };
        let (ret, kind) = scalar(result);
        let mut signature = Vec::new();
        let mut abi = Vec::new();
        let mut args = Vec::new();
        let mut validate = String::new();
        let mut prepare = String::new();
        let mut outputs = 0;
        for (j, param) in params.iter().enumerate() {
            signature.push(param.label());
            match *param {
                Param::Scalar(t) => {
                    abi.push(scalar(t).0.to_owned());
                    args.push(match t {
                        Scalar::F64 | Scalar::F32 => {
                            format!("({})ad_float(args[{j}])", scalar(t).0)
                        }
                        Scalar::CInt => format!("(int)project(args[{j}], 0).word"),
                        _ => format!("({})args[{j}].word", scalar(t).0),
                    });
                    if t == Scalar::CInt {
                        writeln!(validate, "    user_c_int(args[{j}], &invalid);").unwrap();
                    }
                }
                Param::Array(t) => {
                    let (c, k) = scalar(t);
                    abi.extend([format!("const {c} *"), "size_t".into()]);
                    args.push(format!("copy[{j}], args[{j}].u.len"));
                    writeln!(
                        validate,
                        "    if (args[{j}].u.len > longest) longest = args[{j}].u.len;"
                    )
                    .unwrap();
                    writeln!(
                        prepare,
                        "    if (!(copy[{j}] = user_c_array(args[{j}], {k}))) goto oom;"
                    )
                    .unwrap();
                }
                Param::Out(t) => {
                    let (c, k) = scalar(t);
                    outputs += 1;
                    abi.extend([format!("{c} *"), "size_t".into()]);
                    args.push(format!(
                        "({c} *)out[{outputs}].owner->fields, out[{outputs}].u.len"
                    ));
                    writeln!(
                        validate,
                        "    user_c_length(args[{j}], &longest, &invalid);"
                    )
                    .unwrap();
                    writeln!(
                        prepare,
                        "    if (!user_c_output(f, args[{j}], {k}, &out[{outputs}])) goto oom;"
                    )
                    .unwrap();
                }
            }
        }
        debug_assert_eq!(types.len(), params.len());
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
                .select(dir, Path::new(policy), name, &signature, result.label())
                .map_err(|e| (span, e))?;
            let trampoline = static_trampoline(&mut imports, id.0, name, ret, &abi, &prototype);
            writeln!(calls, "    extern {ret} {trampoline}({prototype});").unwrap();
            trampoline
        };
        let request = [vec![name.to_owned(), result.label().to_owned()], signature]
            .concat()
            .join(",");
        writeln!(calls, r#"{validate}    error = shiki_user_c_resolve("{request}", "{archive}", "permission denied: C.{name}", invalid, longest, &address);
    if (error) break;
{prepare}    {ret} value = {target}({args});
    result.kind = {kind};"#, args = args.join(", ")).unwrap();
        calls.push_str(match result {
            Scalar::F32 | Scalar::F64 => "    result.word = (int64_t)fmBits((double)value);\n",
            Scalar::Bool => "    if (value > 1) error = user_c_bool;\n    result.word = value;\n",
            Scalar::Int | Scalar::CInt => "    result.word = value;\n",
        });
        let status = match &answer[0] {
            IrTy::Adt(_, fields) if outputs > 0 => &fields[0],
            t => t,
        };
        if result == Scalar::CInt {
            writeln!(
                calls,
                "    if (!user_c_record(f, &result, 1, RECORD, \"{}\")) goto oom;",
                descriptor(status)
            )
            .unwrap();
        }
        if outputs > 0 {
            writeln!(
                calls,
                "    if (!error) error = user_c_check(out + 1, {outputs});\n    out[0] = result;\n    result = (Slot){{0}};\n    if (error) break;\n    if (!user_c_record(f, out, {}, VARIANT, \"{}\")) goto oom;\n    result = out[0];\n    out[0] = (Slot){{0}};",
                outputs + 1,
                descriptor(&answer[0])
            )
            .unwrap();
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

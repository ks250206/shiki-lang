//! One checked type walk produces the validator descriptor and its two TS
//! views. A callback reverses the direction of conversion for its parameters.
use super::*;
use serde_json::Value;
use shiki_interpreter::Ty;
use shiki_syntax::{Function, Numeric, TUPLE};
use std::fmt::Write;

pub(super) const TYPES: &str = r#"export type Option<T> = { readonly tag: "None" } | { readonly tag: "Some", readonly value: T };
export type Result<T, E> = { readonly tag: "Ok", readonly value: T } | { readonly tag: "Err", readonly error: E };
"#;

struct Binding {
    shape: Value,
    input: String,
    output: String,
}

/// The Shiki name of parameter `i`, unless TypeScript reserves it or it is
/// not an ASCII identifier.
fn parameter_name(names: &[&str], i: usize) -> Option<String> {
    const RESERVED: &[&str] = &[
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "debugger",
        "default",
        "delete",
        "do",
        "else",
        "enum",
        "export",
        "extends",
        "false",
        "finally",
        "for",
        "function",
        "if",
        "import",
        "in",
        "instanceof",
        "new",
        "null",
        "return",
        "super",
        "switch",
        "this",
        "throw",
        "true",
        "try",
        "typeof",
        "var",
        "void",
        "while",
        "with",
        "yield",
        "let",
        "static",
        "implements",
        "interface",
        "package",
        "private",
        "protected",
        "public",
        "await",
        "arguments",
        "eval",
        "host",
    ];
    match names.get(i) {
        Some(name)
            if !RESERVED.contains(name)
                && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') =>
        {
            Some((*name).to_owned())
        }
        _ => None,
    }
}

fn params(args: &[Binding], names: &[&str], input: bool, promise: bool) -> String {
    // A parameter without a usable name is `argN`, then `argN_`, ... until
    // it differs from every other parameter's name.
    let kept: Vec<Option<String>> = (0..args.len()).map(|i| parameter_name(names, i)).collect();
    let mut taken: Vec<String> = kept.iter().flatten().cloned().collect();
    args.iter()
        .enumerate()
        .map(|(i, b)| {
            let ty = if input { &b.input } else { &b.output };
            let name = kept[i].clone().unwrap_or_else(|| {
                let mut name = format!("arg{i}");
                while taken.contains(&name) {
                    name.push('_');
                }
                taken.push(name.clone());
                name
            });
            if promise {
                format!("{name}: ({ty}) | PromiseLike<{ty}>")
            } else {
                format!("{name}: {ty}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn scientific(spec: &Numeric, _span: Span) -> Fallible<Value> {
    match spec {
        Numeric::Quantity(unit) => Ok(json!(["quantity", unit.to_string()])),
        Numeric::Tensor(dtype, shape) => Ok(json!(["tensor", format!("{dtype:?}"), shape])),
        Numeric::Complex(unit) => Ok(json!(["complex", unit.map(|u| u.to_string())])),
    }
}

pub(super) fn has_host(f: &Function) -> bool {
    f.asynchronous
        && f.effects.labels.iter().any(|s| {
            matches!(s.as_str(), "FileSystem" | "Network")
                || s == "Console" && matches!(f.name.text.as_str(), "main" | "@::main")
        })
}

fn binding(ty: &Ty, span: Span) -> Fallible<Binding> {
    let scalar = |shape: &str, ty: &str| Binding {
        shape: json!(shape),
        input: ty.into(),
        output: ty.into(),
    };
    Ok(match ty {
        Ty::Unit => scalar("Unit", "undefined"),
        Ty::String => scalar("String", "string"),
        Ty::Char => scalar("Char", "string"),
        Ty::Bool => scalar("Bool", "boolean"),
        Ty::F64 => scalar("F64", "number"),
        Ty::Narrow(dtype) => scalar(&format!("{dtype:?}"), "number"),
        Ty::Int | Ty::Fixed(_) => Binding {
            shape: json!(lower::width(Some(ty))),
            input: "bigint | number".into(),
            output: "bigint".into(),
        },
        Ty::Numeric(spec) => {
            let shape = scientific(spec, span)?;
            let ty = match spec {
                Numeric::Quantity(_) => {
                    format!("{{ readonly unit: {}, readonly value: number }}", shape[1])
                }
                Numeric::Complex(Some(_)) => format!(
                    "{{ readonly unit: {}, readonly re: number, readonly im: number }}",
                    shape[1]
                ),
                Numeric::Complex(None) => "{ readonly re: number, readonly im: number }".into(),
                Numeric::Tensor(..) => format!(
                    "{{ readonly dtype: {}, readonly shape: readonly {}, readonly data: ReadonlyArray<number> }}",
                    shape[1], shape[2]
                ),
            };
            Binding {
                shape,
                input: ty.clone(),
                output: ty,
            }
        }
        Ty::Iterator(elem) => {
            let elem = binding(elem, span)?;
            Binding {
                shape: json!(["iterator", elem.shape]),
                input: format!("ReadonlyArray<{}>", elem.input),
                output: format!("Iterable<{}>", elem.output),
            }
        }
        Ty::Array(elem) => {
            let elem = binding(elem, span)?;
            Binding {
                shape: json!(["array", elem.shape]),
                input: format!("ReadonlyArray<{}>", elem.input),
                output: format!("ReadonlyArray<{}>", elem.output),
            }
        }
        Ty::Option(elem) => {
            let elem = binding(elem, span)?;
            Binding {
                shape: json!(["option", elem.shape]),
                input: format!("Option<{}> | null | undefined", elem.input),
                output: format!("Option<{}>", elem.output),
            }
        }
        Ty::Result(ok, error) => {
            let a = binding(ok, span)?;
            let b = binding(error, span)?;
            Binding {
                shape: json!(["result", a.shape, b.shape]),
                input: format!("Result<{}, {}>", a.input, b.input),
                output: format!("Result<{}, {}>", a.output, b.output),
            }
        }
        Ty::Named(n, parts) if n == TUPLE => {
            let fields = parts
                .iter()
                .map(|t| binding(t, span))
                .collect::<Fallible<Vec<_>>>()?;
            let shapes = fields.iter().map(|b| &b.shape).collect::<Vec<_>>();
            let tuple = |input| {
                let fields = fields
                    .iter()
                    .map(|b| (if input { &b.input } else { &b.output }).as_str())
                    .collect::<Vec<_>>();
                format!("readonly [{}]", fields.join(", "))
            };
            Binding {
                shape: json!(["tuple", shapes]),
                input: tuple(true),
                output: tuple(false),
            }
        }
        Ty::Function(parts, result, row) if row.is_empty() => {
            let args = parts
                .iter()
                .map(|t| binding(t, span))
                .collect::<Fallible<Vec<_>>>()?;
            let shapes = args.iter().map(|b| &b.shape).collect::<Vec<_>>();
            let result = binding(result, span)?;
            Binding {
                shape: json!(["function", shapes, result.shape]),
                input: format!(
                    "(({}) => {})",
                    params(&args, &[], false, false),
                    result.input
                ),
                output: format!(
                    "(({}) => {})",
                    params(&args, &[], true, false),
                    result.output
                ),
            }
        }
        _ => return Err(unsupported(span, format!("public binding for {ty}"))),
    })
}

pub(super) fn export(
    module: &mut Module,
    checked: &Checked<'_>,
    f: &Function,
    id: &str,
    name: &str,
) -> Fallible<()> {
    let span = f.name.span;
    if name == "then" {
        return Err(unsupported(
            span,
            "the ESM export 'then' would be a thenable",
        ));
    }
    if !f.generics.is_empty() {
        return Err(unsupported(
            span,
            "generic export (use a concrete pub fn wrapper)",
        ));
    }
    if name == "main" && !f.params.is_empty() {
        return Err(Diagnostic::new(
            "SHK-T002",
            span,
            "main must take no arguments",
        ));
    }
    let Some(Ty::Function(parts, result, _)) = checked.type_at(span) else {
        return Err(unsupported(span, "missing export signature"));
    };
    let args = parts
        .iter()
        .map(|t| binding(t, span))
        .collect::<Fallible<Vec<_>>>()?;
    let shapes = args.iter().map(|b| &b.shape).collect::<Vec<_>>();
    if name == "main" {
        // Execution runs main itself, so any `Err` or `None` it returns fails
        // the process with the value as `println` renders it (ADR 0114).
        let host = has_host(f);
        let call = if host {
            format!("withHost(await cliHost(), async ctx => {id}(ctx))")
        } else {
            format!("{id}(root())")
        };
        let failure = match result.as_ref() {
            Ty::Result(..) => format!(
                " if (status?.tag === 'Err') fail({}, 'SHK-R011', display(status.fields[0]));",
                site(span)
            ),
            Ty::Option(_) => format!(
                " if (status?.tag === 'None') fail({}, 'SHK-R011', 'main returned None');",
                site(span)
            ),
            _ => String::new(),
        };
        module.main_async = host || f.asynchronous;
        let wait = if module.main_async { "await " } else { "" };
        module.main = Some(format!("const status = {wait}{call};{failure}"));
        // A result without a JavaScript view keeps main out of the exports.
        if binding(result, span).is_err() {
            return Ok(());
        }
    }
    let result = binding(result, span)?;
    let api = format!("$api{}", module.exports.len());
    let signature = json!([shapes, result.shape]);
    let asynchronous = f.asynchronous;
    let names: Vec<&str> = f.params.iter().map(|(n, _)| n.text.as_str()).collect();
    let mut parameters = params(&args, &names, true, asynchronous);
    let host = has_host(f);
    if host {
        if !parameters.is_empty() {
            parameters.push_str(", ");
        }
        parameters.push_str("host?: { readonly files?: { readonly root: string, readonly allow: readonly (\"read\" | \"create\" | \"modify\")[] }, readonly read_root?: string, readonly create_root?: string, readonly modify_root?: string, readonly file_limit?: number, readonly network?: ReadonlyArray<string>, readonly args?: ReadonlyArray<string>, readonly timeout_ms?: number }");
    }
    let returns = if asynchronous {
        format!("Promise<{}>", result.output)
    } else {
        result.output
    };
    let alias = quote(name);
    module.line(
        span,
        format!("const {api} = expose({id}, {signature}, {asynchronous}, {host});"),
    );
    module.line(span, format!("export {{ {api} as {alias} }};"));
    writeln!(
        module.declarations,
        "declare function {api}({parameters}): {returns};\nexport {{ {api} as {alias} }};"
    )
    .unwrap();
    module.exports.push(name.to_owned());
    module.export_spans.push(span);
    Ok(())
}

//! One checked type walk produces the validator descriptor and its two TS
//! views. A callback reverses the direction of conversion for its parameters.
use super::*;
use serde_json::Value;
use shiki_interpreter::Ty;
use shiki_syntax::{Function, TUPLE};
use std::fmt::Write;

pub(super) const TYPES: &str = r#"export type Option<T> = { readonly tag: "None" } | { readonly tag: "Some", readonly value: T };
export type Result<T, E> = { readonly tag: "Ok", readonly value: T } | { readonly tag: "Err", readonly error: E };
"#;

struct Binding {
    shape: Value,
    input: String,
    output: String,
}

fn params(args: &[Binding], input: bool, promise: bool) -> String {
    args.iter()
        .enumerate()
        .map(|(i, b)| {
            let ty = if input { &b.input } else { &b.output };
            if promise {
                format!("arg{i}: ({ty}) | PromiseLike<{ty}>")
            } else {
                format!("arg{i}: {ty}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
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
        Ty::Int | Ty::Fixed(_) => Binding {
            shape: json!(lower::width(Some(ty))),
            input: "bigint | number".into(),
            output: "bigint".into(),
        },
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
                input: format!("(({}) => {})", params(&args, false, false), result.input),
                output: format!("(({}) => {})", params(&args, true, false), result.output),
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
    let exit_status = f.asynchronous
        && matches!(result.as_ref(), Ty::Result(t,e) if **t == Ty::Unit && **e == Ty::String);
    let result = binding(result, span)?;
    let api = format!("$api{}", module.exports.len());
    let signature = json!([shapes, result.shape]);
    let asynchronous = f.asynchronous;
    let parameters = params(&args, true, asynchronous);
    let returns = if asynchronous {
        format!("Promise<{}>", result.output)
    } else {
        result.output
    };
    let alias = quote(name);
    module.line(
        span,
        format!("const {api} = expose({id}, {signature}, {asynchronous});"),
    );
    module.line(span, format!("export {{ {api} as {alias} }};"));
    writeln!(
        module.declarations,
        "declare function {api}({parameters}): {returns};\nexport {{ {api} as {alias} }};"
    )
    .unwrap();
    module.exports.push(name.to_owned());
    if name == "main" {
        // Only execution treats an async Result[Unit, String] error as
        // process failure. Imported functions return the ordinary result.
        module.main = Some(if exit_status {
            format!(
                "const status = await {api}(); if (status.tag === 'Err') fail({}, 'SHK-R011', status.error);",
                site(span)
            )
        } else {
            format!("await {api}();")
        });
    }
    Ok(())
}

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

/// What `std.js.Opaque` is to TypeScript: no field can be read, and no other
/// value or type name is assignable to it. Declared where a module needs it.
const OPAQUE: &str = r#"declare const opaque: unique symbol;
/** A Shiki value that only the module which made it can read. */
export interface Opaque<Name extends string> { readonly [opaque]: Name }
"#;

/// The runtime encodes signed integer widths as negative bit counts.
pub(super) fn width(ty: Option<&Ty>) -> i32 {
    match ty {
        Some(Ty::Int) => -64,
        Some(Ty::Fixed(w)) => {
            let suffix = w.suffix();
            let bits: i32 = suffix[1..].parse().unwrap();
            if suffix.starts_with('i') { -bits } else { bits }
        }
        _ => 0,
    }
}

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

fn scientific(spec: &Numeric) -> Value {
    match spec {
        Numeric::Quantity(unit) => json!(["coreQuantity", unit.to_string()]),
        Numeric::Tensor(dtype, shape) => json!(["tensor", format!("{dtype:?}"), shape]),
        Numeric::Complex(unit) => json!(["complex", unit.map(|u| u.to_string())]),
    }
}

pub(super) fn has_host(f: &Function) -> bool {
    f.asynchronous
        && f.effects.labels.iter().any(|s| {
            matches!(
                s.as_str(),
                "FileSystem" | "Network" | "Random" | "Environment" | "Clock"
            ) || s == "Console" && matches!(f.name.text.as_str(), "main" | "@::main")
        })
}

fn binding(module: &mut Module, checked: &Checked<'_>, ty: &Ty, span: Span) -> Fallible<Binding> {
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
            shape: json!(width(Some(ty))),
            input: "bigint | number".into(),
            output: "bigint".into(),
        },
        Ty::Numeric(spec) => {
            let shape = scientific(spec);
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
        Ty::Map(k, v) => {
            let k = binding(module, checked, k, span)?;
            let v = binding(module, checked, v, span)?;
            Binding {
                shape: json!(["map", k.shape, v.shape]),
                input: format!("ReadonlyMap<{}, {}>", k.input, v.input),
                output: format!("ReadonlyMap<{}, {}>", k.output, v.output),
            }
        }
        Ty::Set(t) => {
            let e = binding(module, checked, t, span)?;
            Binding {
                shape: json!(["set", e.shape]),
                input: format!("ReadonlySet<{}>", e.input),
                output: format!("ReadonlySet<{}>", e.output),
            }
        }
        Ty::Iterator(elem) => {
            let elem = binding(module, checked, elem, span)?;
            Binding {
                shape: if module.prelude_iterators {
                    json!(["coreIterator", elem.shape, "std::wasmgc_prelude::"])
                } else {
                    json!(["iterator", elem.shape])
                },
                input: format!("ReadonlyArray<{}>", elem.input),
                output: format!("Iterable<{}>", elem.output),
            }
        }
        Ty::Array(elem) => {
            let elem = binding(module, checked, elem, span)?;
            Binding {
                shape: json!(["array", elem.shape]),
                input: format!("ReadonlyArray<{}>", elem.input),
                output: format!("ReadonlyArray<{}>", elem.output),
            }
        }
        Ty::Option(elem) => {
            let elem = binding(module, checked, elem, span)?;
            Binding {
                shape: json!(["option", elem.shape]),
                input: format!("Option<{}> | null | undefined", elem.input),
                output: format!("Option<{}>", elem.output),
            }
        }
        Ty::Result(ok, error) => {
            let a = binding(module, checked, ok, span)?;
            let b = binding(module, checked, error, span)?;
            Binding {
                shape: json!(["result", a.shape, b.shape]),
                input: format!("Result<{}, {}>", a.input, b.input),
                output: format!("Result<{}, {}>", a.output, b.output),
            }
        }
        Ty::Named(n, parts) if n == TUPLE => {
            let fields = parts
                .iter()
                .map(|t| binding(module, checked, t, span))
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
        Ty::Named(path, args) if is_opaque(path) => opaque(module, &args[0], span)?,
        Ty::Named(path, _) => named(module, checked, ty, path, span)?,
        Ty::Function(parts, result, row) if row.is_empty() => {
            let args = parts
                .iter()
                .map(|t| binding(module, checked, t, span))
                .collect::<Fallible<Vec<_>>>()?;
            let shapes = args.iter().map(|b| &b.shape).collect::<Vec<_>>();
            let result = binding(module, checked, result, span)?;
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

/// A named type that a public signature reaches.
pub(super) struct BoundType {
    path: String,
    ty: Ty,
    span: Span,
}

/// The TypeScript name depends on every type that the module binds, so the
/// declarations refer to a type by its index until [`declarations`].
fn placeholder(index: usize) -> String {
    format!("\u{1}{index}\u{2}")
}

fn short_name(path: &str) -> String {
    path.rsplit("::").next().unwrap().replace('@', "$")
}

/// The name of a type after its module path: `x_Model` for `x.Model`. With
/// `$`, which no Shiki name has, `a_b.Model` differs from `a.b.Model`. A type
/// of the entry module has no path and always keeps its short name.
fn qualified_name(path: &str, separator: char) -> String {
    let short = short_name(path);
    let module = path
        .rsplit_once("::")
        .map_or("", |(module, _)| module.trim_matches('@'));
    if module.is_empty() {
        return short;
    }
    let mut name: String = module
        .replace("::", ".")
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' {
                c
            } else {
                separator
            }
        })
        .collect();
    if name.starts_with(|c: char| c.is_numeric()) {
        name.insert(0, '_');
    }
    name.push(separator);
    name + &short
}

/// The TypeScript name of each bound type. Only types whose names collide
/// take their module path (#1175). `NameInput` also belongs to `Name`.
fn type_names(types: &[BoundType]) -> Fallible<Vec<String>> {
    let clash = |a: &str, b: &str| {
        a == b || a.strip_suffix("Input") == Some(b) || b.strip_suffix("Input") == Some(a)
    };
    let mut levels = vec![0; types.len()];
    loop {
        let names: Vec<String> = types
            .iter()
            .zip(&levels)
            .map(|(t, level)| match level {
                0 => short_name(&t.path),
                1 => qualified_name(&t.path, '_'),
                _ => qualified_name(&t.path, '$'),
            })
            .collect();
        let other = |i: usize| (0..names.len()).find(|&j| i != j && clash(&names[i], &names[j]));
        let clashes: Vec<(usize, usize)> = (0..names.len())
            .filter_map(|i| Some((i, other(i)?)))
            .collect();
        let Some(&(first, second)) = clashes.first() else {
            return Ok(names);
        };
        let mut raised = false;
        for (i, _) in clashes {
            if levels[i] < 2 {
                levels[i] += 1;
                raised = true;
            }
        }
        if !raised {
            let shown = |i: usize| types[i].path.trim_start_matches("@::").replace("::", ".");
            return Err(unsupported(
                types[second].span,
                format!(
                    "ambiguous binding name {}: rename {} or {}",
                    names[second],
                    shown(first),
                    shown(second)
                ),
            ));
        }
    }
}

/// The TypeScript declarations with the final name of each type.
pub(super) fn declarations(module: &Module) -> Fallible<String> {
    let names = type_names(&module.binding_types)?;
    let mut parts = module.declarations.split('\u{1}');
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let (index, rest) = part.split_once('\u{2}').expect("closed placeholder");
        out.push_str(&names[index.parse::<usize>().expect("placeholder index")]);
        out.push_str(rest);
    }
    Ok(out)
}

/// The JavaScript name of a function in the public surface of the entry
/// module, whether or not JavaScript can call it.
pub(super) fn public_name(f: &Function) -> Option<&str> {
    let name = f.name.text.strip_prefix("@::").unwrap_or(&f.name.text);
    (!f.ghost && (name == "main" || f.name.span.file == 0 && f.name.public && !name.contains('@')))
        .then_some(name)
}

/// Whether a public function has a type or effect parameter. A JavaScript
/// caller cannot choose its instance, so the module leaves it out (#1176).
pub(super) fn generic(f: &Function) -> bool {
    !f.generics.is_empty() || f.effects.tail.is_some()
}

/// The public functions that the module leaves out.
pub(super) fn generic_exports(program: &Program) -> impl Iterator<Item = &Function> {
    program
        .functions
        .iter()
        .filter(|f| generic(f) && public_name(f).is_some_and(|name| name != "main"))
}

pub(super) fn generic_export(f: &Function) -> Diagnostic {
    unsupported(
        f.name.span,
        "generic export (use a concrete pub fn wrapper)",
    )
}

/// `std.js.Opaque` as the seed or the self-hosted compiler links it.
fn is_opaque(path: &str) -> bool {
    let path = path.strip_prefix("std").unwrap_or_default();
    matches!(path, "::js::Opaque" | ".js::Opaque" | ".js.Opaque")
}

/// A handle for a value of type `ty`, whose fields no binding has to describe
/// (ADR 0483). The runtime and TypeScript compare the name of the type.
fn opaque(module: &mut Module, ty: &Ty, span: Span) -> Fallible<Binding> {
    if module
        .binding_types
        .iter()
        .any(|b| short_name(&b.path) == "Opaque")
    {
        return Err(unsupported(span, "ambiguous binding name Opaque"));
    }
    if !module.opaque {
        module.opaque = true;
        module.declarations.push_str(OPAQUE);
    }
    let name = ty.to_string();
    let output = format!("Opaque<{}>", quote(&name));
    Ok(Binding {
        shape: json!(["opaque", name]),
        input: output.clone(),
        output,
    })
}

// Register the type before descending so recursive enums have finite schemas.
// Input and output differ for integer, option and callback fields.
fn named(
    module: &mut Module,
    checked: &Checked<'_>,
    ty: &Ty,
    path: &str,
    span: Span,
) -> Fallible<Binding> {
    let known = module.binding_types.iter().position(|b| &b.ty == ty);
    let name = placeholder(known.unwrap_or(module.binding_types.len()));
    let input = format!("{name}Input");
    let reference = Binding {
        shape: json!(["named", path]),
        input: input.clone(),
        output: name.clone(),
    };
    if known.is_some() {
        return Ok(reference);
    }
    let short = short_name(path);
    // The runtime finds a schema by its path alone.
    if let Some(prev) = module.binding_types.iter().find(|b| b.path == path) {
        return Err(unsupported(
            span,
            format!(
                "ambiguous binding name {short}: {} and {ty} are instances of one type",
                prev.ty
            ),
        ));
    }
    if module.opaque && short == "Opaque" {
        return Err(unsupported(span, "ambiguous binding name Opaque"));
    }
    if matches!(
        short.as_str(),
        "ReadonlyMap"
            | "ReadonlySet"
            | "ReadonlyArray"
            | "Iterable"
            | "Promise"
            | "PromiseLike"
            | "Option"
            | "Result"
    ) || !short.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        || !short
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$'))
    {
        return Err(unsupported(
            span,
            format!("unsupported binding name {short}"),
        ));
    }
    module.binding_types.push(BoundType {
        path: path.to_owned(),
        ty: ty.clone(),
        span,
    });
    let mut schema = vec![];
    if let Some((fields, guarded)) = checked.binding_record(ty) {
        if checked.record_has_private_fields(ty) {
            return Err(unsupported(
                span,
                format!("boundary record {short} has private fields"),
            ));
        }
        let mut inputs = String::new();
        let mut outputs = String::new();
        for (field, t) in fields {
            let field = written_field(&field);
            let key = if field == "@inner" { "value" } else { field };
            let b = binding(module, checked, &t, span)?;
            writeln!(inputs, "  readonly {key}: {};", b.input).unwrap();
            writeln!(outputs, "  readonly {key}: {};", b.output).unwrap();
            schema.push(json!([key, field, b.shape]));
        }
        if guarded {
            module.binding_ctors.push((path.into(), span));
        }
        writeln!(
            module.declarations,
            "export interface {name} {{\n{outputs}}}\nexport interface {input} {{\n{inputs}}}"
        )
        .unwrap();
        module.line(
            span,
            format!(
                "bindingTypes.set({}, {{ fields: {} }});",
                quote(path),
                json!(schema)
            ),
        );
    } else if let Some(cases) = checked.enum_variants(ty) {
        let mut inputs = vec![];
        let mut outputs = vec![];
        for (linked, ts) in cases {
            let tag = shiki_syntax::variant_name(&linked);
            let parts = ts
                .iter()
                .map(|t| binding(module, checked, t, span))
                .collect::<Fallible<Vec<_>>>()?;
            let case = |input: bool| {
                let types = parts
                    .iter()
                    .map(|b| {
                        if input {
                            b.input.as_str()
                        } else {
                            b.output.as_str()
                        }
                    })
                    .collect::<Vec<_>>();
                let payload = match types.as_slice() {
                    [] => String::new(),
                    [one] => format!("; readonly value: {one}"),
                    _ => format!("; readonly value: readonly [{}]", types.join(", ")),
                };
                format!("{{ readonly tag: {}{payload} }}", quote(tag))
            };
            inputs.push(case(true));
            outputs.push(case(false));
            schema.push(json!([
                tag,
                linked,
                parts.iter().map(|p| &p.shape).collect::<Vec<_>>()
            ]));
        }
        if schema.is_empty() {
            return Err(unsupported(span, "empty boundary enum"));
        }
        writeln!(
            module.declarations,
            "export type {name} = {};\nexport type {input} = {};",
            outputs.join(" | "),
            inputs.join(" | ")
        )
        .unwrap();
        module.line(
            span,
            format!(
                "bindingTypes.set({}, {{ cases: {} }});",
                quote(path),
                json!(schema)
            ),
        );
    } else {
        return Err(unsupported(span, format!("public binding for {ty}")));
    }
    Ok(reference)
}

pub(super) fn export(
    module: &mut Module,
    checked: &Checked<'_>,
    f: &Function,
    id: Option<&str>,
    name: &str,
    ast: &Program,
) -> Fallible<()> {
    let span = f.name.span;
    if name == "then" {
        return Err(unsupported(
            span,
            "the ESM export 'then' would be a thenable",
        ));
    }
    if !f.generics.is_empty() {
        return Err(generic_export(f));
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
        .map(|t| binding(module, checked, t, span))
        .collect::<Fallible<Vec<_>>>()?;
    let shapes = args.iter().map(|b| &b.shape).collect::<Vec<_>>();
    if name == "main"
        && let Some(id) = id
    {
        // Execution runs main itself, so any `Err` or `None` it returns fails
        // the process with the value as `println` renders it (ADR 0114).
        let host = has_host(f);
        let call = if host {
            format!("runHost(await cliHost(), async ctx => {id}(ctx), true)")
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
        module.main_host = host;
        module.main_async = host || f.asynchronous;
        let wait = if module.main_async { "await " } else { "" };
        module.main = Some(format!("const status = {wait}{call};{failure}"));
    }
    // An unsupported main result skips export. Roll back any declarations
    // registered while descending, including incomplete recursive schemas.
    let opaque = module.opaque;
    let checkpoint = (
        module.binding_types.len(),
        module.binding_ctors.len(),
        module.declarations.len(),
        module.code.len(),
        module.positions.len(),
    );
    let result = match binding(module, checked, result, span) {
        Ok(b) => b,
        Err(_) if name == "main" => {
            module.opaque = opaque;
            module.binding_types.truncate(checkpoint.0);
            module.binding_ctors.truncate(checkpoint.1);
            module.declarations.truncate(checkpoint.2);
            module.code.truncate(checkpoint.3);
            module.positions.truncate(checkpoint.4);
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    let api = format!("$api{}", module.exports.len());
    let signature = json!([shapes, result.shape]);
    let asynchronous = f.asynchronous;
    let names: Vec<&str> = f.params.iter().map(|(n, _)| n.text.as_str()).collect();
    let mut parameters = params(&args, &names, true, asynchronous);
    let typed = name == "main"
        && ast
            .functions
            .iter()
            .any(|f| f.name.text.rsplit("::").next() == Some("shikiCliScan"))
        && ast
            .functions
            .iter()
            .any(|f| f.name.text.rsplit("::").next() == Some("shikiCliCall0"));
    let host = typed || has_host(f);
    if typed {
        if !parameters.is_empty() {
            parameters.push_str(", ");
        }
        parameters.push_str("host: { args: ReadonlyArray<string>, stdout: (text: string) => void, stderr: (text: string) => void, exit: (code: number) => void }");
    } else if host {
        if !parameters.is_empty() {
            parameters.push_str(", ");
        }
        parameters.push_str("host?: { readonly files?: { readonly root: string, readonly allow: readonly (\"read\" | \"create\" | \"modify\")[] } | null, readonly read_root?: string | null, readonly create_root?: string | null, readonly modify_root?: string | null, readonly file_limit?: number, readonly random?: boolean, readonly clock?: boolean | null, readonly environment?: ReadonlyArray<string>, readonly network?: ReadonlyArray<string>, readonly body_limit?: number | null, readonly receive_limit?: number, readonly args?: ReadonlyArray<string>, readonly timeout_ms?: number }");
    }
    let returns = if asynchronous {
        format!("Promise<{}>", result.output)
    } else {
        result.output
    };
    let alias = quote(name);
    if let Some(id) = id {
        module.line(
            super::core_js::SYNTHETIC,
            format!(
                "const {api} = expose({id}, {signature}, {asynchronous}, {host}{});",
                if typed { ", true" } else { "" }
            ),
        );
        module.line(span, format!("export {{ {api} as {alias} }};"));
    }
    writeln!(
        module.declarations,
        "declare function {api}({parameters}): {returns};\nexport {{ {api} as {alias} }};"
    )
    .unwrap();
    module.exports.push(name.to_owned());
    module.export_spans.push(span);
    Ok(())
}

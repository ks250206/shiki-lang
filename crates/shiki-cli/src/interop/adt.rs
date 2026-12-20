//! A closed schema shared by the native and component adapters. Source
//! spellings are for the host, linked names are retained for dispatch.
use super::*;

pub(super) enum AdtKind {
    Record(Vec<(String, Ty)>),
    Enum(Vec<(String, Vec<Ty>)>),
}

pub(super) struct Adt {
    pub name: String,
    pub kind: AdtKind,
    ty: Ty,
    pub(super) checked: bool,
    inner: bool,
    tags: Vec<String>,
}

pub(super) fn local(name: &str) -> String {
    // A named enum payload is lowered to a hidden Owner@Case record.
    // Use OwnerCase and let the usual ambiguity check catch collisions.
    name.rsplit("::").next().unwrap().replace('@', "")
}

fn ident(name: &str, upper: bool) -> bool {
    name.starts_with(|c: char| {
        if upper {
            c.is_ascii_uppercase()
        } else {
            c.is_ascii_lowercase()
        }
    }) && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

pub(super) fn adts(checked: &Checked<'_>, api: &[Export<'_>]) -> Fallible<Vec<Adt>> {
    let mut defs = Vec::new();
    for f in api {
        for ty in f.params.iter().chain([f.result]) {
            if !matches!(ty, Ty::Numeric(Numeric::Tensor(Dtype::F32 | Dtype::F64, _))) {
                visit(checked, f, ty, &mut defs, &mut Vec::new(), 0)?;
            }
        }
    }
    Ok(defs)
}

fn visit(
    checked: &Checked<'_>,
    f: &Export<'_>,
    ty: &Ty,
    defs: &mut Vec<Adt>,
    stack: &mut Vec<String>,
    depth: usize,
) -> Fallible<()> {
    if depth >= 24 {
        return Err(f.invalid("boundary type nesting exceeds 24 levels"));
    }
    match ty {
        Ty::Int
        | Ty::Fixed(_)
        | Ty::Bool
        | Ty::String
        | Ty::Char
        | Ty::F64
        | Ty::Narrow(Dtype::F32 | Dtype::F16 | Dtype::BF16)
        | Ty::Unit => Ok(()),
        Ty::Named(n, ts) if n == TUPLE => ts
            .iter()
            .try_for_each(|t| visit(checked, f, t, defs, stack, depth + 1)),
        Ty::Set(t) | Ty::Array(t) | Ty::Option(t) => visit(checked, f, t, defs, stack, depth + 1),
        Ty::Map(ok, err) | Ty::Result(ok, err) => {
            visit(checked, f, ok, defs, stack, depth + 1)?;
            visit(checked, f, err, defs, stack, depth + 1)
        }
        Ty::Named(path, _) => {
            let name = local(path);
            let name = name.as_str();
            if let Some(prev) = defs.iter().find(|d| d.name == name) {
                return if prev.ty == *ty {
                    Ok(())
                } else {
                    Err(f.invalid(format!("ambiguous boundary type {name}")))
                };
            }
            if !ident(name, true)
                || matches!(
                    name,
                    "Vec" | "Dtype" | "Bridge" | "Wire" | "Self" | "Some" | "None" | "Ok" | "Err"
                )
            {
                return Err(f.invalid(format!("unsupported or reserved boundary name {name}")));
            }
            if stack.iter().any(|n| n == name) {
                return Err(f.invalid(format!("recursive boundary type {name}")));
            }
            stack.push(name.to_owned());
            let mut checked_ctor = false;
            let mut inner = false;
            let mut tags = vec![];
            let kind = if let Some((mut fields, checked_record)) = checked.binding_record(ty) {
                if checked.record_has_private_fields(ty) {
                    return Err(f.invalid(format!("boundary record {name} has private fields")));
                }
                checked_ctor = checked_record;
                for (key, t) in &mut fields {
                    if key == "@inner" {
                        inner = true;
                        *key = "value".into();
                    }
                    if !ident(key, false) || matches!(key.as_str(), "self" | "super" | "crate") {
                        return Err(f.invalid(format!("unsupported boundary field {key}")));
                    }
                    visit(checked, f, t, defs, stack, depth + 1)?;
                }
                AdtKind::Record(fields)
            } else if let Some(mut cases) = checked.enum_variants(ty) {
                if cases.is_empty() {
                    return Err(f.invalid("empty boundary enum"));
                }
                for (tag, fields) in &mut cases {
                    tags.push(tag.clone());
                    // `Color@Red` (#183) crosses the boundary as `Red`.
                    *tag = shiki_syntax::variant_name(tag).to_owned();
                    if !ident(tag, true) || tag == "Self" {
                        return Err(f.invalid(format!("unsupported boundary case {tag}")));
                    }
                    for t in fields {
                        visit(checked, f, t, defs, stack, depth + 1)?;
                    }
                }
                AdtKind::Enum(cases)
            } else {
                return Err(f.invalid(format!("unsupported boundary type {ty}")));
            };
            stack.pop();
            defs.push(Adt {
                name: name.into(),
                kind,
                ty: ty.clone(),
                checked: checked_ctor,
                inner,
                tags,
            });
            Ok(())
        }
        _ => Err(f.invalid(format!("unsupported boundary type {ty}"))),
    }
}

pub(super) fn enum_case(tag: &str, args: Vec<String>, wasm: bool) -> String {
    match args.len() {
        0 => tag.into(),
        1 => format!("{tag}({})", args[0]),
        _ if wasm => format!("{tag}(({}))", args.join(",")),
        _ => format!("{tag}({})", args.join(",")),
    }
}

pub(super) fn emit_bridge(source: &mut String, adt: &Adt, wasm: bool) {
    let Ty::Named(path, _) = &adt.ty else {
        unreachable!()
    };
    let name = &adt.name;
    let mut lower = String::new();
    let mut lift = String::new();
    match &adt.kind {
        AdtKind::Record(fields) => {
            let mut inputs = Vec::new();
            lift.push_str("Self {");
            for (key, t) in fields {
                let m = marker(t);
                let field = if adt.inner { "@inner" } else { key };
                let input = format!("crate::Bridge::<{m}>::into_value(self.r#{key})");
                inputs.push(if adt.checked {
                    input
                } else {
                    format!("({field:?}.into(),{input})")
                });
                write!(
                    lift,
                    "r#{key}: crate::Bridge::<{m}>::from_value(crate::field(value.clone(),{field:?})),"
                )
                .unwrap();
            }
            lift.push('}');
            let args = inputs.join(",");
            if adt.checked {
                // Invariants and refinements are ordinary checked Shiki
                // constructors. Even nested values must run them on input.
                let ctor = format!("{path}@try_from");
                write!(lower, "let v=crate::dispatch({ctor:?},vec![{args}],0);
                    if !crate::variant(&v,\"Ok\") {{
                        crate::fail(crate::Diagnostic::new(\"SHK-R004\",crate::Span::default(),\"{name} constructor rejected input\"));
                    }}
                    crate::part(&v,0).clone()").unwrap();
            } else {
                write!(
                    lower,
                    "crate::must(crate::V::record({path:?},[{args}].into(),crate::Span::default()))"
                )
                .unwrap();
            }
        }
        AdtKind::Enum(cases) => {
            lower.push_str("match self {");
            for ((tag, fields), linked) in cases.iter().zip(&adt.tags) {
                let args = (0..fields.len())
                    .map(|i| format!("x{i}"))
                    .collect::<Vec<_>>();
                let values = args
                    .iter()
                    .zip(fields)
                    .map(|(a, t)| format!("crate::Bridge::<{}>::into_value({a})", marker(t)))
                    .collect::<Vec<_>>()
                    .join(",");
                let pat = enum_case(tag, args, wasm);
                writeln!(lower,"Self::{pat} => crate::must(crate::V::variant({linked:?},vec![{values}],crate::Span::default())),").unwrap();
                let args = (0..fields.len())
                    .map(|i| {
                        format!(
                            "crate::Bridge::<{}>::from_value(crate::part(&value,{i}).clone())",
                            marker(&fields[i])
                        )
                    })
                    .collect();
                let ctor = enum_case(tag, args, wasm);
                writeln!(
                    lift,
                    "if crate::variant(&value,{linked:?}) {{ return Self::{ctor} }}"
                )
                .unwrap();
            }
            lower.push('}');
            lift.push_str("unreachable!()");
        }
    }
    writeln!(
        source,
        "impl crate::Bridge for {name} {{
        fn into_value(self) -> crate::V {{ {lower} }}
        fn from_value(value: crate::V) -> Self {{ {lift} }}
    }}"
    )
    .unwrap();
}

// Native Rust bindings expose ordinary owned data. Python and C# use the
// same types internally, with checked byte transport at the C boundary.
pub(super) fn native_types(source: &mut String, defs: &[Adt], wire: bool) {
    for adt in defs {
        let name = &adt.name;
        let mut read = String::new();
        let mut write = String::new();
        source.push_str("#[derive(Debug, Clone, PartialEq)]\n");
        match &adt.kind {
            AdtKind::Record(fields) => {
                writeln!(source, "pub struct {name} {{").unwrap();
                read.push_str("Ok(Self {");
                for (key, t) in fields {
                    writeln!(source, "pub r#{key}: {},", rust_type(t)).unwrap();
                    write!(read, "r#{key}: crate::Wire::read(input)?,").unwrap();
                    writeln!(write, "crate::Wire::write(&self.r#{key}, out)?;").unwrap();
                }
                read.push_str("})");
            }
            AdtKind::Enum(cases) => {
                writeln!(source, "pub enum {name} {{").unwrap();
                read.push_str("match <u32 as crate::Wire>::read(input)? {");
                write.push_str("match self {");
                for (i, (tag, fields)) in cases.iter().enumerate() {
                    let ty = enum_case(tag, fields.iter().map(rust_type).collect(), false);
                    writeln!(source, "{ty},").unwrap();
                    let decode = enum_case(
                        tag,
                        vec!["crate::Wire::read(input)?".into(); fields.len()],
                        false,
                    );
                    writeln!(read, "{i} => Ok(Self::{decode}),").unwrap();
                    let values = (0..fields.len())
                        .map(|j| format!("x{j}"))
                        .collect::<Vec<_>>();
                    let pat = enum_case(tag, values.clone(), false);
                    writeln!(write, "Self::{pat} => {{ crate::Wire::write(&{i}u32,out)?;").unwrap();
                    for value in values {
                        writeln!(write, "crate::Wire::write({value},out)?;").unwrap();
                    }
                    write.push('}');
                }
                read.push_str("_ => Err(\"invalid enum tag\".into()) }");
                write.push('}');
            }
        }
        source.push_str("}\n");
        emit_bridge(source, adt, false);
        if wire {
            writeln!(
                source,
                "impl crate::Wire for {name} {{
                fn read(input:&mut &[u8])->Result<Self,String>{{ {read} }}
                fn write(&self,out:&mut Vec<u8>)->Result<(),String>{{ {write} Ok(()) }}
            }}"
            )
            .unwrap();
        }
    }
}

// Generate only the tuple arities the schema actually uses. A map's wire
// representation is a list of pairs even when there are no explicit tuples.
pub(super) fn tuples(source: &mut String, api: &[Export<'_>], defs: &[Adt], wire: bool) {
    use std::collections::BTreeSet;
    fn collect(t: &Ty, arities: &mut BTreeSet<usize>) {
        match t {
            Ty::Named(n, ts) if n == TUPLE => {
                arities.insert(ts.len());
                for t in ts {
                    collect(t, arities);
                }
            }
            Ty::Array(x) | Ty::Set(x) | Ty::Option(x) => collect(x, arities),
            Ty::Map(x, y) | Ty::Result(x, y) => {
                if matches!(t, Ty::Map(..)) {
                    arities.insert(2);
                }
                collect(x, arities);
                collect(y, arities);
            }
            _ => (),
        }
    }
    let mut arities = BTreeSet::new();
    for f in api {
        for t in f.params.iter().chain([f.result]) {
            collect(t, &mut arities);
        }
    }
    for d in defs {
        match &d.kind {
            AdtKind::Record(fields) => {
                for (_, t) in fields {
                    collect(t, &mut arities);
                }
            }
            AdtKind::Enum(cases) => {
                for (_, ts) in cases {
                    for t in ts {
                        collect(t, &mut arities);
                    }
                }
            }
        }
    }
    for n in arities {
        let args = (0..n)
            .map(|i| format!("{i} T{i} M{i}"))
            .collect::<Vec<_>>()
            .join(",");
        writeln!(source, "tuple_bridge!({args});").unwrap();
        if wire {
            writeln!(source, "tuple_wire!({args});").unwrap();
        }
    }
}

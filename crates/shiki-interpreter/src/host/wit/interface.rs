//! One bounded, concrete projection of a WIT world drives both the generated
//! signatures and the runtime canonical ABI adapter.
use super::{LIMIT, Result, Shape};
use std::collections::BTreeMap;
use wit_parser::{FunctionKind, Resolve, Type, TypeDefKind, WorldItem};

pub(super) struct Interface {
    pub name: String,
    pub functions: Vec<Function>,
    records: BTreeMap<String, String>,
}

#[derive(PartialEq)]
pub(super) struct Function {
    pub name: String,
    pub params: Vec<Field>,
    pub output: Option<Layout>,
    pub area: (usize, usize),
}

#[derive(PartialEq)]
pub(super) struct Field {
    pub name: String,
    pub offset: usize,
    pub ty: Layout,
}

#[derive(PartialEq)]
pub(super) struct Layout {
    pub size: usize,
    pub align: usize,
    pub kind: Kind,
}

#[derive(PartialEq)]
pub(super) struct Case {
    pub name: String,
    pub ty: Option<Layout>,
}

#[derive(PartialEq)]
pub(super) enum Kind {
    Bool,
    Char,
    Int,
    Float,
    F32,
    Text,
    List(Box<Layout>),
    Maybe(Box<Layout>),
    Tuple(Vec<(usize, Layout)>),
    Result {
        ok: Option<Box<Layout>>,
        err: Option<Box<Layout>>,
        payload_offset: usize,
    },
    Record(String, Vec<Field>),
    Variant {
        name: String,
        disc_size: usize,
        payload_offset: usize,
        cases: Vec<Case>,
    },
}

fn ident(name: &str) -> String {
    let name = name.to_ascii_lowercase().replace('-', "_");
    if shiki_syntax::RESERVED.contains(&name.as_str()) || name == "main" {
        format!("wit_{name}")
    } else {
        name
    }
}

fn record_name(name: &str) -> String {
    let mut out = String::new();
    for word in name.split('-') {
        if word.is_empty() {
            continue;
        }
        out.push(word.as_bytes()[0].to_ascii_uppercase() as char);
        out.push_str(&word[1..].to_ascii_lowercase());
    }
    if crate::PRELUDE_TYPES.contains(&out.as_str())
        || shiki_syntax::RESERVED.contains(&out.as_str())
        || matches!(out.as_str(), "Self" | "Wit")
    {
        format!("Wit{out}")
    } else {
        out
    }
}

fn case_name(name: &str) -> String {
    let mut out = String::new();
    for word in name.split('-') {
        if word.is_empty() {
            continue;
        }
        out.push(word.as_bytes()[0].to_ascii_uppercase() as char);
        out.push_str(&word[1..].to_ascii_lowercase());
    }
    if out.is_empty()
        || crate::PRELUDE_TYPES.contains(&out.as_str())
        || shiki_syntax::RESERVED.contains(&out.as_str())
        || matches!(
            out.as_str(),
            "Self" | "Wit" | "Some" | "None" | "Ok" | "Err"
        )
    {
        format!("Case{out}")
    } else {
        out
    }
}

fn unique_case(base: String, used: &mut std::collections::HashSet<String>) -> String {
    if used.insert(base.clone()) {
        return base;
    }
    let mut n = 2usize;
    loop {
        let cand = format!("{base}{n}");
        if used.insert(cand.clone()) {
            return cand;
        }
        n += 1;
    }
}

fn unique_ident(base: String, used: &mut std::collections::HashSet<String>) -> String {
    if used.insert(base.clone()) {
        return base;
    }
    let mut n = 2usize;
    loop {
        let cand = format!("{base}_{n}");
        if used.insert(cand.clone()) {
            return cand;
        }
        n += 1;
    }
}

fn align(size: usize, alignment: usize) -> usize {
    size.next_multiple_of(alignment)
}

// Limit expansion of deeply nested or repeatedly aliased data independently
// of the byte length of the source file.
struct Builder<'a> {
    resolve: &'a Resolve,
    records: BTreeMap<String, String>,
    budget: usize,
}

impl Builder<'_> {
    fn function(&mut self, f: &wit_parser::Function) -> Result<Function> {
        let (params, area) = self.fields(f.params.iter().map(|p| (p.name.as_str(), &p.ty)), 0)?;
        let output = f.result.as_ref().map(|ty| self.layout(ty, 0)).transpose()?;
        Ok(Function {
            name: f.name.clone(),
            params,
            area,
            output,
        })
    }

    fn fields<'a>(
        &mut self,
        fields: impl Iterator<Item = (&'a str, &'a Type)>,
        depth: usize,
    ) -> Result<(Vec<Field>, (usize, usize))> {
        let items: Vec<(&'a str, &'a Type)> = fields.collect();
        let bases: Vec<String> = items.iter().map(|(key, _)| ident(key)).collect();
        // Reserve every exact sanitized name first so colliding names (e.g. `x`, `X`, `x-2`)
        // keep the literal `x_2` intact and suffix the collision instead (#430).
        let mut reserved: std::collections::HashSet<String> = bases.iter().cloned().collect();
        let mut seen = std::collections::HashSet::new();
        let (mut fields_out, mut size, mut alignment) = (Vec::new(), 0, 1);
        for ((_, ty), base) in items.into_iter().zip(bases) {
            let ty = self.layout(ty, depth + 1)?;
            let offset = align(size, ty.align);
            size = offset + ty.size;
            alignment = alignment.max(ty.align);
            let name = if seen.insert(base.clone()) {
                base
            } else {
                let disambiguated = unique_ident(base, &mut reserved);
                seen.insert(disambiguated.clone());
                disambiguated
            };
            fields_out.push(Field { name, offset, ty });
        }
        Ok((fields_out, (align(size, alignment), alignment)))
    }

    fn layout(&mut self, ty: &Type, depth: usize) -> Result<Layout> {
        if self.budget == 0 || depth > 20 {
            return Err("WIT schema exceeds expansion limits".into());
        }
        self.budget -= 1;
        let (kind, size, alignment) = match ty {
            Type::S64 => (Kind::Int, 8, 8),
            Type::F64 => (Kind::Float, 8, 8),
            Type::F32 => (Kind::F32, 4, 4),
            Type::Bool => (Kind::Bool, 1, 1),
            Type::Char => (Kind::Char, 4, 4),
            Type::String => (Kind::Text, 8, 4),
            Type::Id(id) => {
                let def = &self.resolve.types[*id];
                match &def.kind {
                    TypeDefKind::Type(t) => return self.layout(t, depth + 1),
                    TypeDefKind::List(t) => {
                        (Kind::List(Box::new(self.layout(t, depth + 1)?)), 8, 4)
                    }
                    TypeDefKind::Option(t) => {
                        let inner = self.layout(t, depth + 1)?;
                        let align = inner.align;
                        let size = align + inner.size;
                        (Kind::Maybe(Box::new(inner)), size, align)
                    }
                    TypeDefKind::Tuple(tuple) if (2..=12).contains(&tuple.types.len()) => {
                        let mut items = Vec::with_capacity(tuple.types.len());
                        let (mut size, mut alignment) = (0, 1);
                        for elem in &tuple.types {
                            let elem = self.layout(elem, depth + 1)?;
                            let offset = align(size, elem.align);
                            size = offset + elem.size;
                            alignment = alignment.max(elem.align);
                            items.push((offset, elem));
                        }
                        (Kind::Tuple(items), align(size, alignment), alignment)
                    }
                    TypeDefKind::Result(r) => {
                        let ok =
                            r.ok.as_ref()
                                .map(|t| self.layout(t, depth + 1))
                                .transpose()?
                                .map(Box::new);
                        let err = r
                            .err
                            .as_ref()
                            .map(|t| self.layout(t, depth + 1))
                            .transpose()?
                            .map(Box::new);
                        let payload_align = ok
                            .as_ref()
                            .map_or(1, |t| t.align)
                            .max(err.as_ref().map_or(1, |t| t.align));
                        let payload_size = ok
                            .as_ref()
                            .map_or(0, |t| t.size)
                            .max(err.as_ref().map_or(0, |t| t.size));
                        let payload_offset = align(1, payload_align);
                        let size = align(payload_offset + payload_size, payload_align);
                        (
                            Kind::Result {
                                ok,
                                err,
                                payload_offset,
                            },
                            size,
                            payload_align,
                        )
                    }
                    TypeDefKind::Record(record) if !record.fields.is_empty() => {
                        let name =
                            record_name(def.name.as_deref().ok_or("expected a named WIT record")?);
                        let (fields, (size, alignment)) = self.fields(
                            record.fields.iter().map(|f| (f.name.as_str(), &f.ty)),
                            depth,
                        )?;
                        let mut declaration = format!("pub struct {name} {{\n");
                        for f in &fields {
                            declaration.push_str(&format!(
                                "  pub {}: {},\n",
                                f.name,
                                f.ty.source()
                            ));
                        }
                        declaration.push_str("}\n\n");
                        if self
                            .records
                            .insert(name.clone(), declaration.clone())
                            .is_some_and(|old| old != declaration)
                        {
                            return Err("colliding WIT record names".into());
                        }
                        (Kind::Record(name, fields), size, alignment)
                    }
                    TypeDefKind::Variant(variant) if !variant.cases.is_empty() => {
                        let name =
                            record_name(def.name.as_deref().ok_or("expected a named WIT variant")?);
                        let (cases, disc_size, payload_offset, size, alignment) = self
                            .variant_layout(
                                &name,
                                variant
                                    .cases
                                    .iter()
                                    .map(|c| (c.name.as_str(), c.ty.as_ref())),
                                depth,
                            )?;
                        (
                            Kind::Variant {
                                name,
                                disc_size,
                                payload_offset,
                                cases,
                            },
                            size,
                            alignment,
                        )
                    }
                    TypeDefKind::Enum(wit_enum) if !wit_enum.cases.is_empty() => {
                        let name =
                            record_name(def.name.as_deref().ok_or("expected a named WIT enum")?);
                        let (cases, disc_size, payload_offset, size, alignment) = self
                            .variant_layout(
                                &name,
                                wit_enum.cases.iter().map(|c| (c.name.as_str(), None)),
                                depth,
                            )?;
                        (
                            Kind::Variant {
                                name,
                                disc_size,
                                payload_offset,
                                cases,
                            },
                            size,
                            alignment,
                        )
                    }
                    _ => {
                        return Err(
                            "expected a WIT record, variant, enum, list, option, result, tuple or scalar"
                                .into(),
                        );
                    }
                }
            }
            _ => return Err(format!("unsupported WIT type {ty:?}").into()),
        };
        Ok(Layout {
            kind,
            size,
            align: alignment,
        })
    }

    fn variant_layout<'a>(
        &mut self,
        name: &str,
        raw_cases: impl Iterator<Item = (&'a str, Option<&'a Type>)>,
        depth: usize,
    ) -> Result<(Vec<Case>, usize, usize, usize, usize)> {
        let items: Vec<(&'a str, Option<&'a Type>)> = raw_cases.collect();
        let bases: Vec<String> = items.iter().map(|(key, _)| case_name(key)).collect();
        let mut reserved: std::collections::HashSet<String> = bases.iter().cloned().collect();
        let mut seen = std::collections::HashSet::new();
        let mut cases = Vec::with_capacity(items.len());
        let (mut payload_size, mut payload_align) = (0usize, 1usize);
        for ((_, ty), base) in items.into_iter().zip(bases) {
            let cname = if seen.insert(base.clone()) {
                base
            } else {
                let disambiguated = unique_case(base, &mut reserved);
                seen.insert(disambiguated.clone());
                disambiguated
            };
            let layout = ty.map(|t| self.layout(t, depth + 1)).transpose()?;
            if let Some(ref l) = layout {
                payload_size = payload_size.max(l.size);
                payload_align = payload_align.max(l.align);
            }
            cases.push(Case {
                name: cname,
                ty: layout,
            });
        }
        let disc_size = if cases.len() <= 256 {
            1
        } else if cases.len() <= 65536 {
            2
        } else {
            4
        };
        let overall_align = disc_size.max(payload_align);
        let payload_offset = align(disc_size, payload_align);
        let size = align(payload_offset + payload_size, overall_align);
        let mut declaration = format!("pub enum {name} {{\n");
        for c in &cases {
            match &c.ty {
                Some(ty) => declaration.push_str(&format!("  {}({}),\n", c.name, ty.source())),
                None => declaration.push_str(&format!("  {},\n", c.name)),
            }
        }
        declaration.push_str("}\n\n");
        if self
            .records
            .insert(name.to_owned(), declaration.clone())
            .is_some_and(|old| old != declaration)
        {
            return Err("colliding WIT type names".into());
        }
        Ok((cases, disc_size, payload_offset, size, overall_align))
    }
}

impl Interface {
    pub fn parse(source: &str) -> Result<Self> {
        if source.len() > LIMIT {
            return Err("WIT file exceeds 64 KiB".into());
        }
        let mut resolve = Resolve::default();
        let package = resolve
            .push_str("library.wit", source)
            .map_err(|e| format!("invalid WIT: {e:#}"))?;
        let world = resolve
            .select_world(&[package], None)
            .map_err(|e| format!("expected one WIT world: {e}"))?;
        let world = &resolve.worlds[world];
        if world
            .imports
            .values()
            .any(|item| !matches!(item, WorldItem::Type { .. }))
        {
            return Err("WIT imports are not supported".into());
        }
        let mut builder = Builder {
            resolve: &resolve,
            records: BTreeMap::new(),
            budget: 2048,
        };
        let mut functions = Vec::new();
        for item in world.exports.values() {
            let WorldItem::Function(f) = item else {
                return Err("expected direct WIT function exports".into());
            };
            if !matches!(f.kind, FunctionKind::Freestanding)
                || f.params.len() > 64
                || functions.len() >= 256
            {
                return Err(
                    "expected at most 256 synchronous WIT functions with at most 64 parameters"
                        .into(),
                );
            }
            functions.push(builder.function(f)?);
        }
        if functions.is_empty() {
            return Err("expected a WIT function export".into());
        }
        Ok(Self {
            name: resolve.id_of_name(package, &world.name),
            functions,
            records: builder.records,
        })
    }

    pub fn source(&self) -> String {
        let mut out = format!("// Generated WIT bindings for {}\n", self.name);
        for record in self.records.values() {
            out.push_str(record);
        }
        let fn_bases: Vec<String> = self.functions.iter().map(|f| ident(&f.name)).collect();
        let mut reserved_fns: std::collections::HashSet<String> =
            fn_bases.iter().cloned().collect();
        let mut seen_fns = std::collections::HashSet::new();
        for (f, base) in self.functions.iter().zip(fn_bases) {
            let name = if seen_fns.insert(base.clone()) {
                base
            } else {
                let disambiguated = unique_ident(base, &mut reserved_fns);
                seen_fns.insert(disambiguated.clone());
                disambiguated
            };
            let params = f
                .params
                .iter()
                .map(|p| format!("{}: {}", p.name, p.ty.source()))
                .collect::<Vec<_>>()
                .join(", ");
            let (method, output) = match &f.output {
                Some(ty) => ("call", ty.source()),
                None => ("call_unit", "Unit".into()),
            };
            let mut args = format!("{:?}, {:?}", self.name, f.name);
            for p in &f.params {
                args.push_str(", ");
                args.push_str(&p.name);
            }
            out.push_str(&format!("pub async fn {name}({params}) -> Result[{output}, String] effects {{ Async, Unsafe }} {{\n  await Wit.{method}({args})\n}}\n\n"));
        }
        out.pop();
        out
    }
}

impl Layout {
    fn source(&self) -> String {
        match &self.kind {
            Kind::Int => "Int".into(),
            Kind::Float => "F64".into(),
            Kind::F32 => "F32".into(),
            Kind::Bool => "Bool".into(),
            Kind::Char => "Char".into(),
            Kind::Text => "String".into(),
            Kind::List(t) => format!("Array[{}]", t.source()),
            Kind::Maybe(t) => format!("Option[{}]", t.source()),
            Kind::Tuple(items) => format!(
                "({})",
                items
                    .iter()
                    .map(|(_, t)| t.source())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Kind::Result { ok, err, .. } => format!(
                "Result[{}, {}]",
                ok.as_deref().map_or_else(|| "Unit".into(), Layout::source),
                err.as_deref().map_or_else(|| "Unit".into(), Layout::source),
            ),
            Kind::Record(name, _) | Kind::Variant { name, .. } => name.clone(),
        }
    }

    pub fn matches(&self, shape: &Shape) -> bool {
        match (&self.kind, shape) {
            (Kind::Int, Shape::Int)
            | (Kind::Float, Shape::Float)
            | (Kind::F32, Shape::F32)
            | (Kind::Text, Shape::Text)
            | (Kind::Bool, Shape::Bool)
            | (Kind::Char, Shape::Char) => true,
            (Kind::List(t), Shape::Array(elem)) | (Kind::Maybe(t), Shape::Maybe(elem)) => {
                t.matches(elem)
            }
            (Kind::Tuple(items), Shape::Tuple(elems)) => {
                items.len() == elems.len()
                    && items.iter().zip(elems).all(|((_, t), s)| t.matches(s))
            }
            (Kind::Result { ok, err, .. }, Shape::Result(s_ok, s_err)) => {
                let ok_match = match ok {
                    Some(t) => t.matches(s_ok),
                    None => matches!(s_ok.as_ref(), Shape::Unit),
                };
                let err_match = match err {
                    Some(t) => t.matches(s_err),
                    None => matches!(s_err.as_ref(), Shape::Unit),
                };
                ok_match && err_match
            }
            (Kind::Record(name, fields), Shape::Record(path, members, _)) => {
                path.rsplit("::").next() == Some(name.as_str())
                    && fields.len() == members.len()
                    && fields
                        .iter()
                        .all(|f| members.get(&f.name).is_some_and(|ty| f.ty.matches(ty)))
            }
            (Kind::Variant { name, cases, .. }, Shape::Variants(path, tags, ewire)) => {
                path.rsplit("::").next() == Some(name.as_str())
                    && cases.len() == ewire.order.len()
                    && cases.iter().zip(&ewire.order).all(|(c, vtag)| {
                        crate::codec::short(vtag) == c.name
                            && match (&c.ty, tags.get(vtag).map(Vec::as_slice)) {
                                (None, Some([])) => true,
                                (Some(ty), Some([s])) => ty.matches(s),
                                _ => false,
                            }
                    })
            }
            _ => false,
        }
    }
}

impl Function {
    pub fn check_component(&self, resolve: &Resolve, id: wit_parser::WorldId) -> Result<()> {
        let key = wit_parser::WorldKey::Name(self.name.clone());
        let Some(WorldItem::Function(f)) = resolve.worlds[id].exports.get(&key) else {
            return Err("missing WIT component export".into());
        };
        let mut builder = Builder {
            resolve,
            records: BTreeMap::new(),
            budget: 2048,
        };
        if builder.function(f)? != *self {
            return Err("WIT component signature mismatch".into());
        }
        Ok(())
    }
}

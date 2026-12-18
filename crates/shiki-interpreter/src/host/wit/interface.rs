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
pub(super) enum Kind {
    Bool,
    Char,
    Int,
    Float,
    Text,
    List(Box<Layout>),
    Maybe(Box<Layout>),
    Record(String, Vec<Field>),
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
                        if matches!(inner.kind, Kind::Maybe(_)) {
                            return Err("nested WIT options are unsupported".into());
                        }
                        let align = inner.align;
                        let size = align + inner.size;
                        (Kind::Maybe(Box::new(inner)), size, align)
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
                    _ => return Err("expected a WIT record, list, option or scalar".into()),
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
            Kind::Bool => "Bool".into(),
            Kind::Char => "Char".into(),
            Kind::Text => "String".into(),
            Kind::List(t) => format!("Array[{}]", t.source()),
            Kind::Maybe(t) => format!("Option[{}]", t.source()),
            Kind::Record(name, _) => name.clone(),
        }
    }

    pub fn matches(&self, shape: &Shape) -> bool {
        match (&self.kind, shape) {
            (Kind::Int, Shape::Int)
            | (Kind::Float, Shape::Float)
            | (Kind::Text, Shape::Text)
            | (Kind::Bool, Shape::Bool)
            | (Kind::Char, Shape::Char) => true,
            (Kind::List(t), Shape::Array(elem)) | (Kind::Maybe(t), Shape::Maybe(elem)) => {
                t.matches(elem)
            }
            (Kind::Record(name, fields), Shape::Record(path, members, _)) => {
                path.rsplit("::").next() == Some(name.as_str())
                    && fields.len() == members.len()
                    && fields
                        .iter()
                        .all(|f| members.get(&f.name).is_some_and(|ty| f.ty.matches(ty)))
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

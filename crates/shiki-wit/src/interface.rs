//! One bounded, concrete projection of the shared WIT schema drives both the
//! generated signatures and the runtime canonical ABI adapter.
use super::{Result, Type as Data};
use crate::wit_schema::{
    self, Direction, FunctionRow, Item, Kind as WitKind, Limits, Schema, TypeName, TypeRef,
    TypeRow, callee, case_name, ident, resource_function, type_name,
};
use shiki_syntax::Width;
use std::collections::{BTreeMap, BTreeSet};
use wit_parser::Type;

pub struct Interface {
    pub name: String,
    pub(crate) functions: Vec<Function>,
    /// The identity and position of each function, for messages.
    origins: Vec<(String, Option<String>)>,
    records: BTreeMap<String, Declaration>,
    names: Names,
    /// What drops each resource, by the names of its functions.
    drops: Vec<Function>,
}

/// The Shiki name of each type that exported functions use.
type Names = BTreeMap<TypeName, String>;

/// Generated source of a named type, with the type that it belongs to.
struct Declaration {
    row: usize,
    source: String,
}

#[derive(PartialEq)]
pub(super) struct Function {
    /// `get`, or `acme:store/kv@1.2.0#get` for a function of an interface.
    /// The policy, `Wit.call` and the core module use this name.
    pub name: String,
    /// The Shiki name of a function of an interface.
    binding: Option<String>,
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
    /// Set for a record, variant, enum or flags. Several WIT types can share a
    /// Shiki name, so a component is compared by this identity.
    identity: Option<Identity>,
}

#[derive(PartialEq)]
struct Identity {
    direction: Direction,
    owner: Item,
    name: String,
    /// An `enum` and a `variant` without data have the same layout, but they
    /// are different types.
    form: std::mem::Discriminant<WitKind>,
    /// Fields, cases or flags as written in WIT.
    labels: Vec<String>,
}

impl Identity {
    /// Without the name of the world, which decoding a component loses.
    fn new(row: &TypeRow) -> Option<Self> {
        let labels = match &row.kind {
            WitKind::Record(fields) => fields.iter().map(|f| f.name.clone()).collect(),
            WitKind::Variant { cases, .. } => cases.iter().map(|c| c.name.clone()).collect(),
            WitKind::Enum { cases, .. } | WitKind::Flags(cases) => cases.clone(),
            _ => return None,
        };
        let name = row.name.as_ref()?;
        Some(Self {
            direction: name.direction,
            owner: name.owner.clone(),
            name: name.name.clone(),
            form: std::mem::discriminant(&row.kind),
            labels,
        })
    }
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
    /// Every width except the 128-bit ones, which WIT does not have.
    Fixed(Width),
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
    /// `EnumSet` of a generated enum. Bit `i` is case `i`.
    Flags(String, Vec<Case>),
    /// The Shiki name of the resource. Only a session has values of it.
    Resource {
        name: String,
        owned: bool,
    },
}

/// Where a type stands. The Component Model allows more places for `own`, but
/// Shiki has no name for an owner inside data that it can copy.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// A parameter itself.
    Param,
    /// A result, or an item of an `option`, `result` or `tuple`.
    Direct,
    Inside,
}

impl Place {
    fn item(self) -> Self {
        match self {
            Self::Param | Self::Direct => Self::Direct,
            Self::Inside => Self::Inside,
        }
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

fn at(location: &Option<String>, message: impl std::fmt::Display) -> super::Error {
    match location {
        Some(at) => format!("{at}: {message}").into(),
        None => message.to_string().into(),
    }
}

/// `kv_v1_2_0` and `entry` give `KvV1_2_0Entry`. An underscore stays between
/// digits, so versions 1.20.0 and 12.0.0 differ.
fn qualified(module: &str, name: &str) -> String {
    let mut out = String::new();
    for word in module.split(['.', '_']) {
        let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
        if digit(out.chars().last()) && digit(word.chars().next()) {
            out.push('_');
        }
        let mut chars = word.chars();
        out.extend(chars.next().map(|c| c.to_ascii_uppercase()));
        out.push_str(chars.as_str());
    }
    out + &type_name(name)
}

/// The module of each interface, for names that need a qualifier.
struct Modules {
    import: BTreeMap<Item, String>,
    export: BTreeMap<Item, String>,
}

// Limit expansion of deeply nested or repeatedly aliased data independently
// of the byte length of the source file.
struct Builder<'a> {
    schema: &'a Schema,
    records: BTreeMap<String, Declaration>,
    names: Names,
    modules: Modules,
    budget: usize,
}

impl<'a> Builder<'a> {
    fn new(schema: &'a Schema) -> Result<Self> {
        let modules = Modules {
            import: schema.modules(Direction::Import)?,
            export: schema.modules(Direction::Export)?,
        };
        Ok(Self {
            schema,
            records: BTreeMap::new(),
            names: names(schema, &modules),
            modules,
            budget: 2048,
        })
    }

    fn function(&mut self, f: &FunctionRow) -> Result<Function> {
        let params = f
            .params
            .iter()
            .map(|p| (p.name.as_str(), p.offset, p.ty, &p.location))
            .collect();
        Ok(Function {
            name: f.key.canonical(),
            binding: self.binding(&f.key.item, &f.key.function),
            params: self.fields(params, 0, Place::Param, &f.location)?,
            area: (f.params_size, f.params_align),
            output: f
                .result
                .map(|ty| self.layout(ty, 0, Place::Direct, &f.location))
                .transpose()?,
        })
    }

    /// `kv_get`, and `kv_bucket_new` or `kv_bucket_get` for functions of a
    /// resource. A resource of the world itself has no module in front.
    fn binding(&self, item: &Item, function: &str) -> Option<String> {
        let name = if function.starts_with('[') {
            let (kind, name) = function.split_once(']').expect("a WIT name");
            match name.split_once('.') {
                Some((resource, member)) => resource_function(resource, member),
                None if kind == "[constructor" => callee(function).1,
                None => resource_function(name, "drop"),
            }
        } else {
            ident(function)
        };
        match self.modules.export.get(item) {
            Some(module) => Some(format!("{module}_{name}")),
            None => function.starts_with('[').then_some(name),
        }
    }

    /// `[resource-drop]bucket`, for each resource that a function can return.
    fn drops(&mut self) -> Result<Vec<Function>> {
        let schema = self.schema;
        let mut all = Vec::new();
        for (id, row) in schema.types.iter().enumerate() {
            let (WitKind::Resource, Some(name)) = (&row.kind, &row.name) else {
                continue;
            };
            let Some(shiki) = self.names.get(name).cloned() else {
                continue;
            };
            // A resource of the world itself, too, is one that the host supplies.
            if name.direction == Direction::Import {
                return Err(at(
                    &row.location,
                    format!("WIT imports are not supported: resource {name}"),
                ));
            }
            let handle = borrowed(&shiki);
            let int = |name| format!("{name}: Int");
            let fields = super::data::RESOURCE.map(int).join(", ");
            self.declare(
                &handle,
                id,
                format!("pub struct {handle} {{ {fields} }}\n\n"),
            )?;
            let owner = format!("pub affine struct {shiki} {{ pub handle: {handle} }}\n\n");
            self.declare(&shiki, id, owner)?;
            let function = format!("{}{}", super::wire::DROP, name.name);
            let key = wit_schema::Key {
                direction: Direction::Export,
                item: name.owner.clone(),
                function,
            };
            all.push(Function {
                name: key.canonical(),
                binding: self.binding(&key.item, &key.function),
                params: vec![Field {
                    name: ident(&name.name),
                    offset: 0,
                    ty: Layout {
                        size: 4,
                        align: 4,
                        kind: Kind::Resource {
                            name: shiki,
                            owned: true,
                        },
                        identity: None,
                    },
                }],
                output: None,
                area: (4, 4),
            });
        }
        Ok(all)
    }

    fn fields(
        &mut self,
        items: Vec<(&str, usize, TypeRef, &Option<String>)>,
        depth: usize,
        place: Place,
        used: &Option<String>,
    ) -> Result<Vec<Field>> {
        // Reserve every exact sanitized name first so colliding names (e.g. `x`, `X`, `x-2`)
        // keep the literal `x_2` intact and suffix the collision instead (#430).
        let bases: Vec<String> = items.iter().map(|(key, ..)| ident(key)).collect();
        let mut reserved: std::collections::HashSet<String> = bases.iter().cloned().collect();
        let mut seen = std::collections::HashSet::new();
        let mut fields = Vec::new();
        for ((_, offset, ty, location), base) in items.into_iter().zip(bases) {
            let location = if location.is_some() { location } else { used };
            let ty = self.layout(ty, depth + 1, place, location)?;
            let name = if seen.insert(base.clone()) {
                base
            } else {
                let disambiguated = unique_ident(base, &mut reserved);
                seen.insert(disambiguated.clone());
                disambiguated
            };
            fields.push(Field { name, offset, ty });
        }
        Ok(fields)
    }

    fn declare(&mut self, name: &str, row: usize, source: String) -> Result<()> {
        let Some(old) = self.records.get(name) else {
            self.records
                .insert(name.to_owned(), Declaration { row, source });
            return Ok(());
        };
        let types = &self.schema.types;
        // Equal definitions in one world have always shared a declaration.
        let world = |row: usize| types[row].name.as_ref().map(|n| &n.owner) == Some(&Item::World);
        if old.row == row || world(old.row) && world(row) && old.source == source {
            return Ok(());
        }
        let identity = |row: usize| {
            types[row]
                .name
                .as_ref()
                .map_or("an unnamed type".into(), ToString::to_string)
        };
        let other_at = types[old.row]
            .location
            .as_ref()
            .map_or(String::new(), |at| format!(" ({at})"));
        Err(at(
            &types[row].location,
            format!(
                "colliding WIT type names: {} and {}{other_at} both become '{name}'",
                identity(row),
                identity(old.row)
            ),
        ))
    }

    fn layout(
        &mut self,
        ty: TypeRef,
        depth: usize,
        place: Place,
        used: &Option<String>,
    ) -> Result<Layout> {
        if self.budget == 0 || depth > 20 {
            return Err(at(used, "WIT schema exceeds expansion limits"));
        }
        self.budget -= 1;
        let id = match ty {
            TypeRef::Id(id) => id,
            TypeRef::Primitive(ty) => {
                let Some((kind, size)) = primitive(ty) else {
                    return Err(at(used, format!("unsupported WIT type {ty:?} in Wit.call")));
                };
                return Ok(Layout {
                    kind,
                    size,
                    align: if ty == Type::String { 4 } else { size },
                    identity: None,
                });
            }
        };
        let schema = self.schema;
        let row = &schema.types[id];
        let used = if row.location.is_some() {
            &row.location
        } else {
            used
        };
        let named = |this: &Self| {
            row.name
                .as_ref()
                .and_then(|n| this.names.get(n).cloned())
                .ok_or_else(|| at(used, "expected a named WIT type"))
        };
        let arm = |this: &mut Self, ty: &Option<TypeRef>| {
            ty.map(|t| this.layout(t, depth + 1, place.item(), used).map(Box::new))
                .transpose()
        };
        let kind = match &row.kind {
            WitKind::List(t) => {
                Kind::List(Box::new(self.layout(*t, depth + 1, Place::Inside, used)?))
            }
            WitKind::Option { some, .. } => Kind::Maybe(Box::new(self.layout(
                *some,
                depth + 1,
                place.item(),
                used,
            )?)),
            WitKind::Tuple(items) if (2..=12).contains(&items.len()) => Kind::Tuple(
                items
                    .iter()
                    .map(|(offset, t)| {
                        Ok((*offset, self.layout(*t, depth + 1, place.item(), used)?))
                    })
                    .collect::<Result<_>>()?,
            ),
            WitKind::Result { payload, ok, err } => Kind::Result {
                ok: arm(self, ok)?,
                err: arm(self, err)?,
                payload_offset: *payload,
            },
            WitKind::Record(fields) if !fields.is_empty() => {
                let name = named(self)?;
                let fields = self.fields(
                    fields
                        .iter()
                        .map(|f| (f.name.as_str(), f.offset, f.ty, &f.location))
                        .collect(),
                    depth,
                    Place::Inside,
                    used,
                )?;
                let mut declaration = format!("pub struct {name} {{\n");
                for f in &fields {
                    declaration.push_str(&format!("  pub {}: {},\n", f.name, f.ty.source()));
                }
                declaration.push_str("}\n\n");
                self.declare(&name, id, declaration)?;
                Kind::Record(name, fields)
            }
            WitKind::Variant {
                tag_bytes,
                payload,
                cases,
            } if !cases.is_empty() => {
                let name = named(self)?;
                let cases = self.cases(
                    &name,
                    id,
                    cases.iter().map(|c| (c.name.as_str(), c.ty)).collect(),
                    depth,
                    used,
                )?;
                Kind::Variant {
                    name,
                    disc_size: *tag_bytes,
                    payload_offset: *payload,
                    cases,
                }
            }
            WitKind::Enum { tag_bytes, cases } if !cases.is_empty() => {
                let name = named(self)?;
                let cases = self.cases(
                    &name,
                    id,
                    cases.iter().map(|c| (c.as_str(), None)).collect(),
                    depth,
                    used,
                )?;
                Kind::Variant {
                    name,
                    disc_size: *tag_bytes,
                    payload_offset: *tag_bytes,
                    cases,
                }
            }
            WitKind::Flags(labels) => {
                let name = named(self)?;
                let items = labels.iter().map(|l| (l.as_str(), None)).collect();
                let cases = self.cases(&name, id, items, depth, used)?;
                Kind::Flags(name, cases)
            }
            WitKind::Own(resource) | WitKind::Borrow(resource) => {
                let owned = matches!(row.kind, WitKind::Own(_));
                match (place, owned) {
                    (Place::Param, _) | (Place::Direct, true) => {}
                    (Place::Direct, false) => {
                        return Err(at(
                            used,
                            "unsupported 'borrow' in Wit.call: a borrowed resource must be a parameter itself",
                        ));
                    }
                    (Place::Inside, _) => {
                        return Err(at(
                            used,
                            "unsupported WIT resource inside a list, record or variant in Wit.call",
                        ));
                    }
                }
                let TypeRef::Id(id) = *resource else {
                    return Err(at(used, "expected a WIT resource"));
                };
                let name = schema.types[id].name.as_ref();
                let name = name.and_then(|n| self.names.get(n).cloned());
                let name = name.ok_or_else(|| at(used, "expected a named WIT resource"))?;
                Kind::Resource { name, owned }
            }
            WitKind::Unsupported(message) => return Err(at(used, message)),
            _ => {
                return Err(at(
                    used,
                    "expected a WIT record, variant, enum, flags, list, option, result, tuple or scalar",
                ));
            }
        };
        Ok(Layout {
            kind,
            size: row.size,
            align: row.align,
            identity: Identity::new(row),
        })
    }

    fn cases(
        &mut self,
        name: &str,
        row: usize,
        items: Vec<(&str, Option<TypeRef>)>,
        depth: usize,
        used: &Option<String>,
    ) -> Result<Vec<Case>> {
        let bases: Vec<String> = items.iter().map(|(key, _)| case_name(key)).collect();
        let mut reserved: std::collections::HashSet<String> = bases.iter().cloned().collect();
        let mut seen = std::collections::HashSet::new();
        let mut cases = Vec::with_capacity(items.len());
        for ((_, ty), base) in items.into_iter().zip(bases) {
            let name = if seen.insert(base.clone()) {
                base
            } else {
                let disambiguated = unique_case(base, &mut reserved);
                seen.insert(disambiguated.clone());
                disambiguated
            };
            let ty = ty
                .map(|t| self.layout(t, depth + 1, Place::Inside, used))
                .transpose()?;
            cases.push(Case { name, ty });
        }
        let mut declaration = format!("pub enum {name} {{\n");
        for c in &cases {
            match &c.ty {
                Some(ty) => declaration.push_str(&format!("  {}({}),\n", c.name, ty.source())),
                None => declaration.push_str(&format!("  {},\n", c.name)),
            }
        }
        declaration.push_str("}\n\n");
        self.declare(name, row, declaration)?;
        Ok(cases)
    }
}

fn primitive(ty: Type) -> Option<(Kind, usize)> {
    Some(match ty {
        Type::S64 => (Kind::Int, 8),
        Type::U8 => (Kind::Fixed(Width::U8), 1),
        Type::U16 => (Kind::Fixed(Width::U16), 2),
        Type::U32 => (Kind::Fixed(Width::U32), 4),
        Type::U64 => (Kind::Fixed(Width::U64), 8),
        Type::S8 => (Kind::Fixed(Width::I8), 1),
        Type::S16 => (Kind::Fixed(Width::I16), 2),
        Type::S32 => (Kind::Fixed(Width::I32), 4),
        Type::F64 => (Kind::Float, 8),
        Type::F32 => (Kind::F32, 4),
        Type::Bool => (Kind::Bool, 1),
        Type::Char => (Kind::Char, 4),
        Type::String => (Kind::Text, 8),
        Type::ErrorContext | Type::Id(_) => return None,
    })
}

/// If several types share a Shiki name, the types of interfaces add the name
/// of their module. Two versions of an interface therefore keep distinct
/// types.
///
/// Shiki lets a declaration hide a numeric type, so `record i32` is `I32`.
/// Only if the functions use `s32` does it give way and become `WitI32`, and
/// `EnumSet` likewise for `flags`. The prefix repeats while it is taken. This
/// never applies to `F32`: files with `f32` were accepted before #671, and
/// their generated code must not change.
fn names(schema: &Schema, modules: &Modules) -> Names {
    let (types, builtins) = used_types(schema);
    let mut seen = BTreeSet::new();
    let shared = types
        .iter()
        .map(|n| type_name(&n.name))
        .filter(|n| !seen.insert(n.clone()))
        .collect::<BTreeSet<_>>();
    let mut names = types
        .into_iter()
        .map(|n| {
            let short = type_name(&n.name);
            let modules = match n.direction {
                Direction::Import => &modules.import,
                Direction::Export => &modules.export,
            };
            let name = match modules.get(&n.owner) {
                Some(module) if shared.contains(&short) => qualified(module, &n.name),
                _ => short,
            };
            (n.clone(), name)
        })
        .collect::<Names>();
    let mut taken = names.values().cloned().collect::<BTreeSet<_>>();
    for name in names.values_mut().filter(|n| builtins.contains(n.as_str())) {
        while !taken.insert(name.clone()) {
            name.insert_str(0, "Wit");
        }
    }
    names
}

/// The named types that exported functions use, and the Shiki names of the
/// fixed-width integers and of `flags`. Other types need no name.
fn used_types(schema: &Schema) -> (Vec<&TypeName>, BTreeSet<&'static str>) {
    let mut stack = schema
        .functions
        .iter()
        .filter(|f| f.key.direction == Direction::Export)
        .flat_map(|f| f.params.iter().map(|p| p.ty).chain(f.result))
        .collect::<Vec<_>>();
    let mut seen = BTreeSet::new();
    let mut builtins = BTreeSet::new();
    while let Some(ty) = stack.pop() {
        match ty {
            TypeRef::Id(id) if seen.insert(id) => {
                let kind = &schema.types[id].kind;
                if matches!(kind, WitKind::Flags(_)) {
                    builtins.insert("EnumSet");
                }
                stack.extend(kind.children());
            }
            TypeRef::Id(_) => {}
            TypeRef::Primitive(ty) => {
                if let Some((Kind::Fixed(width), _)) = primitive(ty) {
                    builtins.insert(width.name());
                }
            }
        }
    }
    let types = seen
        .into_iter()
        .filter_map(|id| schema.types[id].name.as_ref())
        .collect();
    (types, builtins)
}

impl Interface {
    pub fn parse(source: &str) -> Result<Self> {
        Self::new(&Schema::parse("library.wit", source, None, &Limits::CALL)?)
    }

    pub fn new(schema: &Schema) -> Result<Self> {
        let mut builder = Builder::new(schema)?;
        let mut functions = Vec::new();
        let mut origins = Vec::new();
        for f in &schema.functions {
            // Interfaces that only supply types ask for nothing at run time.
            if f.key.direction == Direction::Import {
                return Err(at(
                    &f.location,
                    format!("WIT imports are not supported: {}", f.key),
                ));
            }
            if f.params.len() > 64 || functions.len() >= 256 {
                return Err(at(
                    &f.location,
                    "expected at most 256 synchronous WIT functions with at most 64 parameters",
                ));
            }
            functions.push(builder.function(f)?);
            origins.push((f.key.to_string(), f.location.clone()));
        }
        if functions.is_empty() {
            return Err("expected a WIT function export".into());
        }
        let drops = builder.drops()?;
        if let Some(i) = functions.iter().position(|f| f.params.len() > 63)
            && !drops.is_empty()
        {
            return Err(at(
                &origins[i].1,
                "expected at most 63 parameters beside the session of a WIT resource",
            ));
        }
        Ok(Self {
            name: schema.world.clone(),
            functions,
            origins,
            drops,
            records: builder.records,
            names: builder.names,
        })
    }

    /// A function of the world, or what drops one of its resources.
    pub(crate) fn function(&self, name: &str) -> Option<&Function> {
        self.functions
            .iter()
            .chain(&self.drops)
            .find(|f| f.name == name)
    }

    pub fn source(&self) -> Result<String> {
        let mut out = format!("// Generated WIT bindings for {}\n", self.name);
        for record in self.records.values() {
            out.push_str(&record.source);
        }
        if !self.drops.is_empty() {
            self.sessions(&mut out)?;
            return Ok(out);
        }
        let fn_bases: Vec<String> = self
            .functions
            .iter()
            .map(|f| f.binding.clone().unwrap_or_else(|| ident(&f.name)))
            .collect();
        let mut reserved_fns: std::collections::HashSet<String> =
            fn_bases.iter().cloned().collect();
        let mut seen_fns = std::collections::HashSet::new();
        for (index, (f, base)) in self.functions.iter().zip(fn_bases.clone()).enumerate() {
            let name = if seen_fns.insert(base.clone()) {
                base
            } else if self
                .functions
                .iter()
                .any(|f| f.binding.as_ref() == Some(&base))
            {
                // Only functions of the world have the older numeric suffixes.
                let first = fn_bases
                    .iter()
                    .position(|b| *b == base)
                    .expect("seen before");
                let ((other, other_at), (name, location)) =
                    (&self.origins[first], &self.origins[index]);
                let other_at = other_at
                    .as_ref()
                    .map_or(String::new(), |at| format!(" ({at})"));
                return Err(at(
                    location,
                    format!(
                        "colliding WIT function names: '{name}' and '{other}'{other_at} both become '{base}'"
                    ),
                ));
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
        Ok(out)
    }
}

/// Bindings of a world with resources. Every function takes a session, because
/// a resource and the state of its instance end with the instance.
impl Interface {
    fn sessions(&self, out: &mut String) -> Result<()> {
        let functions: Vec<_> = self.functions.iter().chain(&self.drops).collect();
        let bases: Vec<String> = functions
            .iter()
            .map(|f| f.binding.clone().unwrap_or_else(|| ident(&f.name)))
            .collect();
        let mut seen = BTreeMap::new();
        for (f, base) in functions.iter().zip(&bases) {
            if let Some(other) = seen.insert(base, &f.name) {
                return Err(format!(
                    "colliding WIT function names: '{}' and '{other}' both become '{base}'",
                    f.name
                )
                .into());
            }
        }
        let free = |name: &str, taken: &dyn Fn(&str) -> bool, prefix: &str| {
            let mut name = name.to_owned();
            while taken(&name) {
                name.insert_str(0, prefix);
            }
            name
        };
        let function = |name| free(name, &|n| bases.iter().any(|b| b == n), "wit_");
        let ty = |name| free(name, &|n| self.records.contains_key(n), "Wit");
        let (session, handle) = (ty("Session"), ty("SessionRef"));
        let (open, close, with) = (
            function("session_open"),
            function("session_close"),
            function("with_session"),
        );
        let world = &self.name;
        let (opening, closing) = (super::OPEN, super::CLOSE);
        out.push_str(&format!(
            "/// One instance of the component. It lives until `{close}`, a trap or the end of
/// the scope that owns it, and then drops the resources that are left. The end
/// of a scope neither waits for the destructors nor reports their errors.
pub affine struct {session} {{ pub handle: {handle} }}

pub struct {handle} {{ session: Int }}

pub async fn {open}() -> Result[{session}, String] effects {{ Async, Unsafe }} {{
  let opened: Result[{handle}, String] = await Wit.call({world:?}, {opening:?})
  match opened {{ Ok(handle) => Ok({session} {{ handle: handle }}), Err(e) => Err(e) }}
}}

pub async fn {close}(session: {session}) -> Result[Unit, String] effects {{ Async, Unsafe }} {{
  await Wit.call_unit({world:?}, {closing:?}, session.handle)
}}

/// Closes the session after `body`, whether or not it fails.
pub async fn {with}[T](body: async fn({handle}) -> Result[T, String] effects {{ Async, Unsafe }}) -> Result[T, String] effects {{ Async, Unsafe }} {{
  let session = (await {open}())?
  let result = await body(session.handle)
  match await {close}(session) {{
    Ok(_) => result,
    Err(e) => match result {{ Ok(_) => Err(e), Err(first) => Err(first) }},
  }}
}}

"
        ));
        for (f, name) in functions.iter().zip(&bases) {
            let taken = |n: &str| f.params.iter().any(|p| p.name == n);
            let session = free("session", &taken, "wit_");
            let mut params = format!("{session}: {handle}");
            let mut args = format!("{world:?}, {:?}, {session}", f.name);
            for p in &f.params {
                params.push_str(&format!(", {}: {}", p.name, p.ty.owners()));
                args.push_str(", ");
                args.push_str(&p.ty.convert(&p.name, false, 0));
            }
            let head = |output: &str| {
                format!(
                    "pub async fn {name}({params}) -> Result[{output}, String] effects {{ Async, Unsafe }} {{\n"
                )
            };
            match &f.output {
                None => {
                    out.push_str(&head("Unit"));
                    out.push_str(&format!("  await Wit.call_unit({args})\n}}\n\n"));
                }
                Some(ty) if ty.owns() => {
                    out.push_str(&head(&ty.owners()));
                    out.push_str(&format!(
                        "  let result: Result[{}, String] = await Wit.call({args})\n  match result {{ Ok(v) => Ok({}), Err(e) => Err(e) }}\n}}\n\n",
                        ty.source(),
                        ty.convert("v", true, 0)
                    ));
                }
                Some(ty) => {
                    out.push_str(&head(&ty.source()));
                    out.push_str(&format!("  await Wit.call({args})\n}}\n\n"));
                }
            }
        }
        out.pop();
        Ok(())
    }
}

impl Layout {
    /// Whether a value contains an `own`.
    fn owns(&self) -> bool {
        self.any(&|kind| matches!(kind, Kind::Resource { owned: true, .. }))
    }

    /// A resource inside data that Shiki can copy is refused before this.
    fn any(&self, found: &dyn Fn(&Kind) -> bool) -> bool {
        found(&self.kind)
            || match &self.kind {
                Kind::Maybe(t) => t.any(found),
                Kind::Tuple(items) => items.iter().any(|(_, t)| t.any(found)),
                Kind::Result { ok, err, .. } => {
                    [ok, err].into_iter().flatten().any(|t| t.any(found))
                }
                _ => false,
            }
    }

    /// The type of the bindings, with `Bucket` for an `own`. [`Layout::source`]
    /// has the type of `Wit.call`, which passes the handle.
    fn owners(&self) -> String {
        self.spell(true)
    }

    /// A value of `Wit.call` as one of the bindings, or the other way.
    fn convert(&self, value: &str, to_owner: bool, depth: usize) -> String {
        if !self.owns() {
            return value.into();
        }
        let inner = |t: &Self, value: &str| t.convert(value, to_owner, depth + 1);
        let v = format!("v{depth}");
        match &self.kind {
            Kind::Resource { name, .. } if to_owner => format!("{name} {{ handle: {value} }}"),
            Kind::Resource { .. } => format!("{value}.handle"),
            Kind::Maybe(t) => format!(
                "match {value} {{ Some({v}) => Some({}), None => None }}",
                inner(t, &v)
            ),
            Kind::Tuple(items) => {
                let names: Vec<_> = (0..items.len()).map(|i| format!("{v}_{i}")).collect();
                let values = items.iter().zip(&names).map(|((_, t), n)| inner(t, n));
                format!(
                    "match {value} {{ ({}) => ({}) }}",
                    names.join(", "),
                    values.collect::<Vec<_>>().join(", ")
                )
            }
            Kind::Result { ok, err, .. } => {
                let arm = |t: &Option<Box<Self>>| match t {
                    Some(t) => inner(t, &v),
                    None => v.clone(),
                };
                format!(
                    "match {value} {{ Ok({v}) => Ok({}), Err({v}) => Err({}) }}",
                    arm(ok),
                    arm(err)
                )
            }
            _ => value.into(),
        }
    }

    fn source(&self) -> String {
        self.spell(false)
    }

    fn spell(&self, owners: bool) -> String {
        match &self.kind {
            Kind::Int => "Int".into(),
            Kind::Float => "F64".into(),
            Kind::F32 => "F32".into(),
            Kind::Fixed(w) => w.name().into(),
            Kind::Bool => "Bool".into(),
            Kind::Char => "Char".into(),
            Kind::Text => "String".into(),
            Kind::List(t) => format!("Array[{}]", t.spell(owners)),
            Kind::Maybe(t) => format!("Option[{}]", t.spell(owners)),
            Kind::Tuple(items) => format!(
                "({})",
                items
                    .iter()
                    .map(|(_, t)| t.spell(owners))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Kind::Result { ok, err, .. } => format!(
                "Result[{}, {}]",
                ok.as_deref()
                    .map_or_else(|| "Unit".into(), |t| t.spell(owners)),
                err.as_deref()
                    .map_or_else(|| "Unit".into(), |t| t.spell(owners)),
            ),
            Kind::Record(name, _) | Kind::Variant { name, .. } => name.clone(),
            Kind::Flags(name, _) => format!("EnumSet[{name}]"),
            Kind::Resource { name, owned: true } if owners => name.clone(),
            Kind::Resource { name, .. } => borrowed(name),
        }
    }

    pub fn matches(&self, data: &Data) -> bool {
        let named = |path: &str, name: &str| path.rsplit("::").next() == Some(name);
        match (&self.kind, data) {
            (Kind::Int, Data::Int)
            | (Kind::Float, Data::Float)
            | (Kind::F32, Data::F32)
            | (Kind::Text, Data::Text)
            | (Kind::Bool, Data::Bool)
            | (Kind::Char, Data::Char) => true,
            // An `Int` never matches, even if its value would fit.
            (Kind::Fixed(w), Data::Fixed(d)) => w == d,
            (Kind::List(t), Data::List(item)) | (Kind::Maybe(t), Data::Maybe(item)) => {
                t.matches(item)
            }
            (Kind::Tuple(items), Data::Tuple(types)) => {
                items.len() == types.len()
                    && items.iter().zip(types).all(|((_, t), d)| t.matches(d))
            }
            (Kind::Result { ok, err, .. }, Data::Result(ok_data, err_data)) => {
                let arm = |t: &Option<Box<Layout>>, d: &Data| match t {
                    Some(t) => t.matches(d),
                    None => matches!(d, Data::Unit),
                };
                arm(ok, ok_data) && arm(err, err_data)
            }
            // The order of the fields may differ.
            (Kind::Record(name, fields), Data::Record(path, members)) => {
                named(path, name)
                    && fields.len() == members.len()
                    && fields.iter().all(|f| {
                        members
                            .iter()
                            .find(|(m, _)| *m == f.name)
                            .is_some_and(|(_, d)| f.ty.matches(d))
                    })
            }
            (Kind::Variant { name, cases, .. }, Data::Variant(path, tags)) => {
                named(path, name)
                    && cases.len() == tags.len()
                    && cases.iter().zip(tags).all(|(c, (tag, payload))| {
                        *tag == c.name
                            && match (&c.ty, payload) {
                                (None, None) => true,
                                (Some(t), Some(d)) => t.matches(d),
                                _ => false,
                            }
                    })
            }
            (Kind::Flags(name, cases), Data::Flags(path, tags)) => {
                named(path, name)
                    && cases.len() == tags.len()
                    && cases.iter().zip(tags).all(|(c, tag)| *tag == c.name)
            }
            (Kind::Resource { name, .. }, Data::Record(path, members)) => {
                let parts = super::data::RESOURCE;
                named(path, &borrowed(name))
                    && members.len() == parts.len()
                    && parts
                        .iter()
                        .all(|part| members.iter().any(|(m, d)| m == part && *d == Data::Int))
            }
            _ => false,
        }
    }
}

/// The Shiki type of a handle. `name` is already the Shiki name of the owner.
fn borrowed(name: &str) -> String {
    format!("{name}Ref")
}

impl Function {
    pub fn uses_resources(&self) -> bool {
        let resource = |ty: &Layout| ty.any(&|kind| matches!(kind, Kind::Resource { .. }));
        self.params.iter().any(|p| resource(&p.ty)) || self.output.as_ref().is_some_and(resource)
    }

    pub fn check_component(
        &self,
        interface: &Interface,
        resolve: wit_parser::Resolve,
        world: wit_parser::WorldId,
    ) -> Result<()> {
        if self.binding.is_some() {
            return Err("interface exports of a WIT component are unsupported in Wasmi; set \"engine\": \"wasmtime\" in the policy".into());
        }
        let schema = Schema::decoded(resolve, world)?;
        let key = wit_schema::Key {
            direction: Direction::Export,
            item: Item::World,
            function: self.name.clone(),
        };
        let Some(row) = schema.function(&key) else {
            return Err("missing WIT component export".into());
        };
        // The names depend on all functions, and a component can export more
        // than the definition. Use the names that the definition gives. They
        // do not decide whether a type matches: `Layout` compares identities.
        let mut builder = Builder::new(&schema)?;
        for (name, shiki) in &mut builder.names {
            if let Some((_, known)) = interface.names.iter().find(|(n, _)| {
                (n.direction, &n.owner, &n.name) == (name.direction, &name.owner, &name.name)
            }) {
                shiki.clone_from(known);
            }
        }
        if builder.function(row)? != *self {
            return Err("WIT component signature mismatch".into());
        }
        Ok(())
    }
}

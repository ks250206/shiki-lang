//! The types of a contract as the WIT writes them. Rows resolve every alias,
//! but a generated module declares each name, and a refinement belongs to the
//! name of an alias such as `type percent = u8`, at any depth.
use super::{Direction, FunctionRow, Item, Schema, position};
use wit_parser::{
    Handle, Resolve, Type, TypeDef, TypeDefKind, TypeId, TypeOwner, WorldItem, WorldKey,
};

/// A use of a type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Spelling {
    Primitive(Type),
    /// Anything that has a name in the WIT, also `use` and `type a = b`.
    Named(Named),
    List(Box<Self>),
    Option(Box<Self>),
    Result(Option<Box<Self>>, Option<Box<Self>>),
    Tuple(Vec<Self>),
    Own(Named),
    Borrow(Named),
    /// The schema reports it as an unsupported row.
    Unsupported,
}

impl Spelling {
    /// The types that this one mentions directly.
    pub fn parts(&self) -> Vec<&Self> {
        match self {
            Self::List(t) | Self::Option(t) => vec![t],
            Self::Result(ok, err) => [ok, err].into_iter().flatten().map(AsRef::as_ref).collect(),
            Self::Tuple(items) => items.iter().collect(),
            _ => Vec::new(),
        }
    }
}

/// See [`Schema::definition`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Named(TypeId);

/// The declaration of a named type.
#[derive(Clone, Debug)]
pub struct Definition {
    pub name: String,
    pub direction: Direction,
    /// Where it is declared. A type that came with `use` belongs to the
    /// interface that has the `use`.
    pub owner: Item,
    pub body: Body,
    pub location: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Body {
    /// `use`, `type a = b` and `type a = list<b>`.
    Alias(Spelling),
    Record(Vec<(String, Spelling)>),
    Variant(Vec<(String, Option<Spelling>)>),
    Enum(Vec<String>),
    Flags(Vec<String>),
    Resource,
}

impl Body {
    pub fn parts(&self) -> Vec<&Spelling> {
        match self {
            Self::Alias(t) => vec![t],
            Self::Record(fields) => fields.iter().map(|(_, t)| t).collect(),
            Self::Variant(cases) => cases.iter().filter_map(|(_, t)| t.as_ref()).collect(),
            Self::Enum(_) | Self::Flags(_) | Self::Resource => Vec::new(),
        }
    }
}

fn structural(resolve: &Resolve, kind: &TypeDefKind) -> Spelling {
    let of = |ty: &Type| spelling(resolve, ty);
    let boxed = |ty: &Type| Box::new(of(ty));
    match kind {
        TypeDefKind::Type(t) => of(t),
        TypeDefKind::List(t) => Spelling::List(boxed(t)),
        TypeDefKind::Option(t) => Spelling::Option(boxed(t)),
        TypeDefKind::Result(r) => {
            Spelling::Result(r.ok.as_ref().map(boxed), r.err.as_ref().map(boxed))
        }
        TypeDefKind::Tuple(t) => Spelling::Tuple(t.types.iter().map(of).collect()),
        TypeDefKind::Handle(Handle::Own(id)) => Spelling::Own(Named(*id)),
        TypeDefKind::Handle(Handle::Borrow(id)) => Spelling::Borrow(Named(*id)),
        _ => Spelling::Unsupported,
    }
}

fn spelling(resolve: &Resolve, ty: &Type) -> Spelling {
    let Type::Id(id) = ty else {
        return Spelling::Primitive(*ty);
    };
    let def = &resolve.types[*id];
    if def.name.is_some() {
        Spelling::Named(Named(*id))
    } else {
        structural(resolve, &def.kind)
    }
}

fn body(resolve: &Resolve, def: &TypeDef) -> Body {
    let of = |ty: &Type| spelling(resolve, ty);
    match &def.kind {
        TypeDefKind::Record(r) => Body::Record(
            r.fields
                .iter()
                .map(|f| (f.name.clone(), of(&f.ty)))
                .collect(),
        ),
        TypeDefKind::Variant(v) => {
            let cases = v.cases.iter();
            Body::Variant(
                cases
                    .map(|c| (c.name.clone(), c.ty.as_ref().map(of)))
                    .collect(),
            )
        }
        TypeDefKind::Enum(e) => Body::Enum(e.cases.iter().map(|c| c.name.clone()).collect()),
        TypeDefKind::Flags(f) => Body::Flags(f.flags.iter().map(|f| f.name.clone()).collect()),
        TypeDefKind::Resource => Body::Resource,
        kind => Body::Alias(structural(resolve, kind)),
    }
}

impl Schema {
    /// The parameters and the result of a function.
    pub fn spelled(&self, row: &FunctionRow) -> (Vec<Spelling>, Option<Spelling>) {
        let resolve = &self.separated.0;
        let function = self.function_of(row);
        let of = |ty: &Type| spelling(resolve, ty);
        (
            function.params.iter().map(|p| of(&p.ty)).collect(),
            function.result.as_ref().map(of),
        )
    }

    pub fn definition(&self, Named(id): Named) -> Definition {
        let (resolve, world) = &self.separated;
        let def = &resolve.types[id];
        let imported = &resolve.worlds[*world].imports;
        let exported = &resolve.worlds[*world].exports;
        let owner = |(key, item): (&WorldKey, &WorldItem)| match item {
            WorldItem::Interface { id, .. } if def.owner == TypeOwner::Interface(*id) => {
                Some(super::build::item(resolve, key))
            }
            _ => None,
        };
        let (direction, owner) = if let Some(item) = imported.iter().find_map(owner) {
            (Direction::Import, item)
        } else if let Some(item) = exported.iter().find_map(owner) {
            (Direction::Export, item)
        } else {
            // The types of a world are imports of the component.
            (Direction::Import, Item::World)
        };
        Definition {
            name: def.name.clone().unwrap_or_default(),
            direction,
            owner,
            body: body(resolve, def),
            location: position(resolve, def.span),
        }
    }

    /// The definition that a chain of `use` and `type a = b` leads to. An
    /// alias of a type without a name, such as `list<u8>`, is its own.
    pub fn origin(&self, mut named: Named) -> Named {
        while let Body::Alias(Spelling::Named(next)) =
            body(&self.separated.0, &self.separated.0.types[named.0])
        {
            named = next;
        }
        named
    }

    /// The type behind every `type a = b`.
    pub fn unaliased(&self, ty: &Spelling) -> Spelling {
        let mut ty = ty.clone();
        while let Spelling::Named(Named(id)) = ty {
            let Body::Alias(next) = body(&self.separated.0, &self.separated.0.types[id]) else {
                break;
            };
            ty = next;
        }
        ty
    }

    /// The named types of an imported item, in the order of the WIT.
    pub fn imported_types(&self, item: &Item) -> Vec<Named> {
        let (resolve, world) = &self.separated;
        let mut out = Vec::new();
        for (key, entry) in &resolve.worlds[*world].imports {
            match entry {
                WorldItem::Type { id, .. } if *item == Item::World => out.push(Named(*id)),
                WorldItem::Interface { id, .. } if super::build::item(resolve, key) == *item => {
                    out.extend(resolve.interfaces[*id].types.values().map(|id| Named(*id)));
                }
                _ => {}
            }
        }
        out
    }
}

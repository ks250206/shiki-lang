//! Turn one world of a separated `Resolve` into rows. Types are measured
//! before `SizeAlign` runs, because it neither checks for overflow nor stops
//! at a depth, and it visits types that the world does not use.
use super::{
    Case, Checks, Direction, Error, Field, FunctionRow, Item, Key, Kind, Limits, Problem, TypeName,
    TypeRef, TypeRow, position,
};
use std::collections::{BTreeMap, HashMap};
use wit_parser::{
    Function, Handle, Int, InterfaceId, PackageId, Resolve, SizeAlign, Type, TypeDefKind, TypeId,
    TypeOwner, WorldId, WorldItem, WorldKey,
};

pub(super) struct Tables {
    pub types: Vec<TypeRow>,
    pub functions: Vec<FunctionRow>,
    pub items: Vec<(Direction, Item, Option<String>)>,
}

/// A flattened signature visits every case of nested variants. Bound the
/// fully expanded type, which can be exponential in the depth.
const MAX_EXPANSION: u64 = 1 << 20;

/// `SizeAlign` adds sizes without checking for overflow. This also bounds the
/// indirect area of all parameters of one function.
const MAX_SIZE: u64 = i32::MAX as u64;

#[derive(Clone, Default)]
struct Measure {
    /// Levels of nesting, counting the innermost type.
    depth: usize,
    /// An upper bound of the size in bytes.
    size: u64,
    expansion: u64,
    flat: u64,
    /// `error-context` or an alias of it. It has no definition to report, so
    /// the type or function that uses it is the unsupported one.
    error_context: bool,
    unsupported: Option<String>,
}

pub(super) fn children(kind: &TypeDefKind) -> Vec<Type> {
    match kind {
        TypeDefKind::Record(r) => r.fields.iter().map(|f| f.ty).collect(),
        TypeDefKind::Tuple(t) => t.types.clone(),
        TypeDefKind::Variant(v) => v.cases.iter().filter_map(|c| c.ty).collect(),
        TypeDefKind::Result(r) => r.ok.into_iter().chain(r.err).collect(),
        TypeDefKind::Map(k, v) => vec![*k, *v],
        TypeDefKind::Option(t)
        | TypeDefKind::List(t)
        | TypeDefKind::FixedLengthList(t, _)
        | TypeDefKind::Type(t) => vec![*t],
        TypeDefKind::Future(t) | TypeDefKind::Stream(t) => t.iter().copied().collect(),
        TypeDefKind::Handle(Handle::Own(id) | Handle::Borrow(id)) => vec![Type::Id(*id)],
        TypeDefKind::Resource
        | TypeDefKind::Flags(_)
        | TypeDefKind::Enum(_)
        | TypeDefKind::Unknown => Vec::new(),
    }
}

const ASYNC: &str = "is an asynchronous WIT feature, which is deferred (#650)";

/// A named type is measured before the types that contain it.
fn measured(known: &[Measure], ty: &Type) -> Measure {
    match ty {
        Type::Id(id) => known[id.index()].clone(),
        _ => Measure {
            depth: 1,
            size: 8,
            expansion: 1,
            flat: if *ty == Type::String { 2 } else { 1 },
            error_context: *ty == Type::ErrorContext,
            unsupported: None,
        },
    }
}

/// The size of fields in sequence. Each can need padding for its alignment.
fn sequence(parts: &[Measure]) -> u64 {
    parts
        .iter()
        .fold(0, |n, p| n.saturating_add(p.size).saturating_add(8))
}

fn measure(known: &[Measure], kind: &TypeDefKind) -> Measure {
    const UNMAPPED: &str = "has no Shiki type (ADR 0364, section 3)";
    let parts = children(kind)
        .iter()
        .map(|ty| measured(known, ty))
        .collect::<Vec<_>>();
    if let TypeDefKind::Type(_) = kind {
        return parts[0].clone();
    }
    let sum = |f: fn(&Measure) -> u64| parts.iter().map(f).fold(0, u64::saturating_add);
    let max = |f: fn(&Measure) -> u64| parts.iter().map(f).max().unwrap_or(0);
    let (size, flat) = match kind {
        TypeDefKind::Record(_) | TypeDefKind::Tuple(_) => (sequence(&parts), sum(|p| p.flat)),
        TypeDefKind::Variant(_)
        | TypeDefKind::Enum(_)
        | TypeDefKind::Option(_)
        | TypeDefKind::Result(_) => (
            max(|p| p.size).saturating_add(16),
            max(|p| p.flat).saturating_add(1),
        ),
        TypeDefKind::FixedLengthList(_, n) => (
            sequence(&parts).saturating_mul((*n).into()),
            sum(|p| p.flat).saturating_mul((*n).into()),
        ),
        TypeDefKind::List(_) | TypeDefKind::Map(..) => (8, 2),
        _ => (8, 1),
    };
    let mut unsupported = match kind {
        TypeDefKind::Future(_) | TypeDefKind::Stream(_) => {
            Some(format!("'{}' {ASYNC}", kind.as_str()))
        }
        TypeDefKind::Map(..) | TypeDefKind::FixedLengthList(..) => {
            Some(format!("'{}' {UNMAPPED}", kind.as_str()))
        }
        TypeDefKind::Flags(f) if !(1..=32).contains(&f.flags.len()) => Some(format!(
            "'flags' with {} labels is invalid, expected 1 to 32",
            f.flags.len()
        )),
        _ => None,
    };
    if size > MAX_SIZE {
        unsupported = Some("this type is larger than the memory of a component".into());
    }
    if unsupported.is_none() && parts.iter().any(|p| p.error_context) {
        unsupported = Some(format!("'error-context' {ASYNC}"));
    }
    Measure {
        depth: parts.iter().map(|p| p.depth).max().unwrap_or(0) + 1,
        size,
        expansion: sum(|p| p.expansion).saturating_add(1),
        flat,
        error_context: false,
        unsupported,
    }
}

fn tag_bytes(tag: Int) -> usize {
    match tag {
        Int::U8 => 1,
        Int::U16 => 2,
        Int::U32 | Int::U64 => 4,
    }
}

struct Tabler<'a> {
    resolve: &'a Resolve,
    sizes: SizeAlign,
    owners: HashMap<InterfaceId, (Direction, Item)>,
    /// From the arena index of a definition to its row.
    rows: BTreeMap<usize, usize>,
}

/// Follow `type a = b` and `use` to the definition.
fn definition(resolve: &Resolve, mut ty: Type) -> Type {
    while let Type::Id(id) = ty {
        match resolve.types[id].kind {
            TypeDefKind::Type(next) => ty = next,
            _ => break,
        }
    }
    ty
}

impl Tabler<'_> {
    fn reference(&self, ty: &Type) -> TypeRef {
        match definition(self.resolve, *ty) {
            Type::Id(id) => TypeRef::Id(self.rows[&id.index()]),
            primitive => TypeRef::Primitive(primitive),
        }
    }

    fn fields<'a>(
        &self,
        fields: impl Iterator<Item = (&'a String, &'a Type, wit_parser::Span)>,
    ) -> Vec<Field> {
        let fields = fields.collect::<Vec<_>>();
        let offsets = self
            .sizes
            .field_offsets(fields.iter().map(|(_, ty, _)| *ty));
        fields
            .iter()
            .zip(offsets)
            .map(|((name, ty, span), (offset, _))| Field {
                name: (*name).clone(),
                offset: offset.size_wasm32(),
                ty: self.reference(ty),
                location: position(self.resolve, *span),
            })
            .collect()
    }

    fn row(&self, id: TypeId, measure: &Measure) -> TypeRow {
        let def = &self.resolve.types[id];
        let payload =
            |tag, cases: Vec<Option<&Type>>| self.sizes.payload_offset(tag, cases).size_wasm32();
        let kind = match &def.kind {
            _ if measure.unsupported.is_some() => {
                Kind::Unsupported(measure.unsupported.clone().unwrap())
            }
            TypeDefKind::Record(r) => {
                Kind::Record(self.fields(r.fields.iter().map(|f| (&f.name, &f.ty, f.span))))
            }
            TypeDefKind::Tuple(t) => Kind::Tuple(
                self.sizes
                    .field_offsets(&t.types)
                    .into_iter()
                    .map(|(offset, ty)| (offset.size_wasm32(), self.reference(ty)))
                    .collect(),
            ),
            TypeDefKind::List(t) => Kind::List(self.reference(t)),
            TypeDefKind::Option(t) => Kind::Option {
                payload: payload(Int::U8, vec![Some(t)]),
                some: self.reference(t),
            },
            TypeDefKind::Result(r) => Kind::Result {
                payload: payload(Int::U8, vec![r.ok.as_ref(), r.err.as_ref()]),
                ok: r.ok.as_ref().map(|t| self.reference(t)),
                err: r.err.as_ref().map(|t| self.reference(t)),
            },
            TypeDefKind::Variant(v) => Kind::Variant {
                tag_bytes: tag_bytes(v.tag()),
                payload: payload(v.tag(), v.cases.iter().map(|c| c.ty.as_ref()).collect()),
                cases: v
                    .cases
                    .iter()
                    .map(|c| Case {
                        name: c.name.clone(),
                        ty: c.ty.as_ref().map(|t| self.reference(t)),
                        location: position(self.resolve, c.span),
                    })
                    .collect(),
            },
            TypeDefKind::Enum(e) => Kind::Enum {
                tag_bytes: tag_bytes(e.tag()),
                cases: e.cases.iter().map(|c| c.name.clone()).collect(),
            },
            TypeDefKind::Flags(f) => Kind::Flags(f.flags.iter().map(|f| f.name.clone()).collect()),
            TypeDefKind::Resource => Kind::Resource,
            TypeDefKind::Handle(Handle::Own(id)) => Kind::Own(self.reference(&Type::Id(*id))),
            TypeDefKind::Handle(Handle::Borrow(id)) => Kind::Borrow(self.reference(&Type::Id(*id))),
            other => Kind::Unsupported(format!("unsupported WIT type {}", other.as_str())),
        };
        let owner = match def.owner {
            TypeOwner::Interface(id) => {
                let owner = self.owners.get(&id).cloned();
                owner.map(|(direction, item)| (direction, item, None))
            }
            // The types of a world are imports of the component.
            TypeOwner::World(id) => {
                let world = &self.resolve.worlds[id];
                let package = world.package.expect("resolved world");
                let id = self.resolve.id_of_name(package, &world.name);
                Some((Direction::Import, Item::World, Some(id)))
            }
            TypeOwner::None => None,
        };
        let sized = !matches!(kind, Kind::Resource);
        let ty = Type::Id(id);
        TypeRow {
            name: owner
                .zip(def.name.clone())
                .map(|((direction, owner, world), name)| TypeName {
                    direction,
                    owner,
                    world,
                    name,
                }),
            kind,
            size: if sized {
                self.sizes.size(&ty).size_wasm32()
            } else {
                0
            },
            align: if sized {
                self.sizes.align(&ty).align_wasm32()
            } else {
                1
            },
            flat: usize::try_from(measure.flat)
                .ok()
                .filter(|n| *n <= Resolve::MAX_FLAT_PARAMS),
            location: position(self.resolve, def.span),
        }
    }
}

type Row = (Direction, Item, WorldKey, Function);

/// The identity of an interface that a world imports or exports.
pub(super) fn item(resolve: &Resolve, key: &WorldKey) -> Item {
    match key {
        WorldKey::Name(name) => Item::Inline(name.clone()),
        WorldKey::Interface(id) => Item::Interface(resolve.id_of(*id).expect("named interface")),
    }
}

pub(super) fn tables(
    resolve: &mut Resolve,
    world: WorldId,
    limits: &Limits,
) -> Result<Tables, Error> {
    let mut problems = Vec::new();
    let mut items = Vec::new();
    let mut owners = HashMap::new();
    let mut functions: Vec<Row> = Vec::new();
    // Types to put in the table, each with the position of its use.
    let mut used: Vec<(Type, Option<String>)> = Vec::new();
    let mut named: Vec<(Type, Option<String>)> = Vec::new();
    let mut packages: Vec<(PackageId, String, Option<String>)> = Vec::new();

    let selected = &resolve.worlds[world];
    packages.push((
        selected.package.expect("resolved world"),
        format!("world '{}'", selected.name),
        position(resolve, selected.span),
    ));
    for (direction, entries) in [
        (Direction::Import, &selected.imports),
        (Direction::Export, &selected.exports),
    ] {
        for (key, entry) in entries {
            match entry {
                WorldItem::Function(f) => {
                    if !items.contains(&(direction, Item::World, None)) {
                        items.push((direction, Item::World, None));
                    }
                    functions.push((direction, Item::World, key.clone(), f.clone()));
                }
                WorldItem::Type { id, .. } => {
                    named.push((Type::Id(*id), position(resolve, resolve.types[*id].span)));
                }
                WorldItem::Interface { id, span, .. } => {
                    let interface = &resolve.interfaces[*id];
                    let item = item(resolve, key);
                    packages.push((
                        interface.package.expect("resolved interface"),
                        format!("{direction} '{item}'"),
                        // The parser drops the span of most import statements.
                        position(resolve, *span).or_else(|| position(resolve, interface.span)),
                    ));
                    owners.insert(*id, (direction, item.clone()));
                    items.push((direction, item.clone(), position(resolve, interface.span)));
                    functions.extend(
                        interface
                            .functions
                            .values()
                            .map(|f| (direction, item.clone(), key.clone(), f.clone())),
                    );
                    named.extend(
                        interface
                            .types
                            .values()
                            .map(|id| (Type::Id(*id), position(resolve, resolve.types[*id].span))),
                    );
                }
            }
        }
    }
    if limits.checks != Checks::None {
        for (package, what, location) in packages {
            let name = &resolve.packages[package].name;
            let preview = name.namespace == "wasi"
                && name
                    .version
                    .as_ref()
                    .is_some_and(|v| (v.major, v.minor) == (0, 3));
            if preview {
                problems.push(Problem {
                    location,
                    message: format!("{what} uses '{name}', but WASI 0.3 is deferred (#650)"),
                });
            }
        }
    }
    for (direction, item, _, f) in &functions {
        let at = position(resolve, f.span);
        if f.kind.is_async() && limits.checks != Checks::None {
            let key = Key {
                direction: *direction,
                item: item.clone(),
                function: f.name.clone(),
            };
            problems.push(Problem {
                location: at.clone(),
                message: format!("{key} is an 'async' function, which is deferred (#650)"),
            });
        }
        for p in &f.params {
            used.push((p.ty, position(resolve, p.span).or_else(|| at.clone())));
        }
        used.extend(f.result.map(|ty| (ty, at.clone())));
        used.extend(f.kind.resource().map(|id| (Type::Id(id), at.clone())));
    }

    // Types are in topological order, also after the separation.
    let mut measures = Vec::with_capacity(resolve.types.len());
    for (_, def) in resolve.types.iter() {
        measures.push(measure(&measures, &def.kind));
    }

    // Each type can be small enough while all parameters together are not.
    let mut expansion = 0u64;
    for (direction, item, _, f) in &functions {
        let params = f
            .params
            .iter()
            .map(|p| measured(&measures, &p.ty))
            .collect::<Vec<_>>();
        let mut report = |message: String| {
            let key = Key {
                direction: *direction,
                item: item.clone(),
                function: f.name.clone(),
            };
            problems.push(Problem {
                location: position(resolve, f.span),
                message: format!("{key}: {message}"),
            });
        };
        // A single type above a limit is reported at its definition below.
        if sequence(&params) > MAX_SIZE && params.iter().all(|p| p.size <= MAX_SIZE) {
            report(format!(
                "its {} parameters are together larger than the memory of a component",
                params.len()
            ));
        }
        if limits.checks == Checks::All {
            let result = f.result.map(|ty| measured(&measures, &ty));
            let mut parts = params.iter().chain(&result);
            let single = parts.clone().any(|p| p.expansion > MAX_EXPANSION);
            expansion = parts
                .by_ref()
                .fold(expansion, |n, p| n.saturating_add(p.expansion));
            if expansion > MAX_EXPANSION && !single {
                report(format!(
                    "the functions of the world up to this one expand to more than {MAX_EXPANSION} nested types"
                ));
                break;
            }
        }
    }

    let mut rows = BTreeMap::new();
    let checked = used.len();
    let mut stack = used
        .into_iter()
        .chain(named)
        .enumerate()
        .collect::<Vec<_>>();
    // Take the uses by functions first. Their positions are more specific.
    stack.reverse();
    while let Some((root, (ty, at))) = stack.pop() {
        let checks = match limits.checks {
            Checks::None => false,
            Checks::Used => root < checked,
            Checks::All => true,
        };
        let Type::Id(id) = definition(resolve, ty) else {
            if checks && definition(resolve, ty) == Type::ErrorContext {
                problems.push(Problem {
                    location: at,
                    message: format!("'error-context' {ASYNC}"),
                });
            }
            continue;
        };
        if rows.contains_key(&id.index()) {
            continue;
        }
        rows.insert(id.index(), id);
        let def = &resolve.types[id];
        let at = position(resolve, def.span).or(at);
        let measure = &measures[id.index()];
        let mut report = |message: String| {
            problems.push(Problem {
                location: at.clone(),
                message,
            });
        };
        if checks && let Some(message) = &measure.unsupported {
            report(message.clone());
        }
        // Report the innermost type that is too deep, not all around it.
        if checks && measure.depth == limits.depth.saturating_add(1) {
            report(format!("type nesting exceeds {} levels", limits.depth));
        }
        if limits.checks == Checks::All && measure.expansion > MAX_EXPANSION {
            report(format!(
                "this type expands to more than {MAX_EXPANSION} nested types"
            ));
            break;
        }
        for child in children(&def.kind) {
            if definition(resolve, child) != Type::ErrorContext {
                stack.push((root, (child, at.clone())));
            }
        }
    }
    problems.dedup();
    Error::unless_empty(problems)?;

    // `SizeAlign` would overflow on these. Their rows are unsupported, so
    // any small definition can stand in. An alias follows its definition.
    let oversized = resolve
        .types
        .iter()
        .map(|(id, _)| id)
        .filter(|id| {
            measures[id.index()].size > MAX_SIZE
                && !matches!(resolve.types[*id].kind, TypeDefKind::Type(_))
        })
        .collect::<Vec<_>>();
    for id in oversized {
        resolve.types[id].kind = TypeDefKind::Option(Type::U8);
    }
    let mut sizes = SizeAlign::default();
    sizes.fill(resolve);

    let ids = rows.into_values().collect::<Vec<_>>();
    let tabler = Tabler {
        resolve,
        sizes,
        owners,
        rows: ids
            .iter()
            .enumerate()
            .map(|(row, id)| (id.index(), row))
            .collect(),
    };
    let types = ids
        .iter()
        .map(|id| tabler.row(*id, &measures[id.index()]))
        .collect();
    let functions = functions
        .into_iter()
        .map(|(direction, item, world_key, f)| {
            let area = tabler.sizes.params(f.params.iter().map(|p| &p.ty));
            FunctionRow {
                key: Key {
                    direction,
                    item,
                    function: f.name.clone(),
                },
                params: tabler.fields(f.params.iter().map(|p| (&p.name, &p.ty, p.span))),
                params_size: area.size.size_wasm32(),
                params_align: area.align.align_wasm32(),
                result: f.result.as_ref().map(|t| tabler.reference(t)),
                resource: f.kind.resource().map(|id| tabler.reference(&Type::Id(id))),
                location: position(resolve, f.span),
                world_key,
            }
        })
        .collect();
    Ok(Tables {
        types,
        functions,
        items,
    })
}

//! ADR 0364. The one resolved WIT schema that the component generator,
//! `shiki wit-bindings` and `Wit.call` consume. Nothing else walks a
//! `wit_parser::Resolve`, except to print or embed the original WIT.
//!
//! Every function is a row with the key `(direction, item, name)`. An item is
//! a named interface, an inline interface or the world itself, and these never
//! compare equal. Rows and types are never paired by position.
mod build;
mod compare;
mod names;
mod source;
#[cfg(test)]
mod tests;

pub use names::{case_name, ident, type_name};
pub use source::SourceFile;

use std::{collections::BTreeMap, fmt, io, path::Path};
use wit_parser::{
    Function, Resolve, Span, Type, TypeDefKind, TypeOwner, WorldId, WorldItem, WorldKey,
    abi::{AbiVariant, WasmSignature},
};

/// Part of every cache key. Increase it when the same files resolve to a
/// different schema.
pub const VERSION: u32 = 1;

/// One error with a `file:line:column` position if there is one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub location: Option<String>,
    pub message: String,
}

/// All problems of one run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub problems: Vec<Problem>,
    /// The host could not read a file. ADR 0364 reports this as `SHK-B002`,
    /// and every other problem as `SHK-B001`.
    pub io: bool,
}

impl Error {
    fn one(location: Option<String>, message: impl Into<String>) -> Self {
        Self {
            problems: vec![Problem {
                location,
                message: message.into(),
            }],
            io: false,
        }
    }
    fn at(location: String, message: impl Into<String>) -> Self {
        Self::one(Some(location), message)
    }
    fn io(path: &Path, e: io::Error) -> Self {
        Self {
            io: true,
            ..Self::at(path.display().to_string(), e.to_string())
        }
    }
    fn unless_empty(problems: Vec<Problem>) -> Result<(), Self> {
        if problems.is_empty() {
            Ok(())
        } else {
            Err(Self {
                problems,
                io: false,
            })
        }
    }

    /// Move the position that `wit-parser` prints inside its message to the
    /// front. A few of its errors have none and use the given position.
    fn parser(message: &str, fallback: impl Fn() -> String) -> Self {
        const ARROW: &str = "\n     --> ";
        match message.split_once(ARROW) {
            Some((text, rest)) => {
                let (at, snippet) = rest.split_once('\n').unwrap_or((rest, ""));
                Self::at(at.into(), format!("invalid WIT: {text}\n{snippet}"))
            }
            // Without a snippet, for long lines: `context: file:3:5: text`.
            None => match short_position(message) {
                Some((at, text)) => Self::at(at.into(), format!("invalid WIT: {text}")),
                None => Self::at(fallback(), format!("invalid WIT: {message}")),
            },
        }
    }
}

fn short_position(message: &str) -> Option<(&str, &str)> {
    message.match_indices(": ").find_map(|(end, _)| {
        let mut parts = message[..end].rsplitn(3, ':');
        let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        if !(number(parts.next()?) && number(parts.next()?)) {
            return None;
        }
        let start = message[..end].rfind(": ").map_or(0, |i| i + 2);
        Some((&message[start..end], &message[end + 2..]))
    })
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, p) in self.problems.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            if let Some(at) = &p.location {
                write!(f, "{at}: ")?;
            }
            write!(f, "{}", p.message.trim_end())?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}

impl From<Error> for io::Error {
    fn from(e: Error) -> Self {
        io::Error::other(e)
    }
}

/// What the resolver rejects beyond invalid WIT.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Checks {
    /// Leave [`Kind::Unsupported`] rows to the consumer.
    None,
    /// Unsupported features that a function of the world uses.
    Used,
    /// Also named types that no function uses, and Shiki name collisions.
    All,
}

/// Resolver limits. They depend on where the WIT came from.
///
/// Two more limits protect the layout code and have no field here. A type, or
/// all parameters of a function together, can take up to 2 GiB by a
/// conservative estimate. The parameter limit applies to every function of
/// the world. The type limit applies to all named types of a contract, but
/// only to the types that functions use in [`Limits::CALL`]. A contract can
/// also expand to at most 2^20 nested types, for each named type whether used
/// or not, and for all functions of the world together.
#[derive(Clone, Debug)]
pub struct Limits {
    pub files: usize,
    pub file_bytes: u64,
    pub total_bytes: u64,
    pub types: usize,
    pub functions: usize,
    pub depth: usize,
    /// Nested `<`, checked before parsing, because the parser recurses.
    brackets: usize,
    /// Worlds and `include`s, times the items that each could copy with
    /// their parameters and members. Checked
    /// before resolving, because the parser copies every included item.
    work: u64,
    checks: Checks,
}

impl Limits {
    /// A WIT contract given to a build (ADR 0364, section 1).
    pub const CONTRACT: Self = Self {
        files: 256,
        file_bytes: 1 << 20,
        total_bytes: 8 << 20,
        types: 4096,
        functions: 1024,
        depth: 24,
        brackets: 24,
        work: 1 << 21,
        checks: Checks::All,
    };
    /// `wit-bindings`, and the policy path of `Wit.call`. Existing input can
    /// contain unused types that a contract cannot.
    pub const CALL: Self = Self {
        file_bytes: 64 << 10,
        total_bytes: 64 << 10,
        brackets: 256,
        checks: Checks::Used,
        ..Self::CONTRACT
    };
    /// WIT that this compiler wrote. The compiler already limits it.
    pub const GENERATED: Self = Self {
        files: 1,
        file_bytes: u32::MAX as u64 / 2,
        total_bytes: u32::MAX as u64 / 2,
        types: usize::MAX,
        functions: usize::MAX,
        depth: usize::MAX,
        brackets: usize::MAX,
        work: u64::MAX,
        checks: Checks::Used,
    };
    const DECODED: Self = Self {
        checks: Checks::None,
        ..Self::GENERATED
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Direction {
    Import,
    Export,
}

impl fmt::Display for Direction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Import => "import",
            Self::Export => "export",
        })
    }
}

/// The identity of an import or export of a world. An inline interface is
/// never equal to a named one with the same name and contents.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Item {
    /// The world itself: its functions and the types it defines.
    World,
    /// `ns:package/interface@version`, exactly as declared.
    Interface(String),
    /// `name: interface { … }`, unique within the world.
    Inline(String),
}

impl fmt::Display for Item {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::World => f.write_str("world"),
            Self::Interface(name) | Self::Inline(name) => f.write_str(name),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key {
    pub direction: Direction,
    pub item: Item,
    pub function: String,
}

impl Key {
    /// `get`, `ops#get` or `acme:store/kv@1.2.0#get`. Core export names,
    /// policy grants and `Wit.call` use this string.
    pub fn canonical(&self) -> String {
        match &self.item {
            Item::World => self.function.clone(),
            Item::Interface(name) | Item::Inline(name) => format!("{name}#{}", self.function),
        }
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.direction, self.canonical())
    }
}

/// The nominal identity of a named type. `use` and `type a = b` create none.
/// An interface that is both imported and exported has two sets of types.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TypeName {
    pub direction: Direction,
    pub owner: Item,
    /// The canonical ID of the world if the owner is [`Item::World`]. An
    /// interface already names its package and version.
    pub world: Option<String>,
    pub name: String,
}

impl fmt::Display for TypeName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "'{}' of {} {}", self.name, self.direction, self.owner)?;
        match &self.world {
            Some(world) => write!(f, " {world}"),
            None => Ok(()),
        }
    }
}

/// A primitive, or an index into [`Schema::types`]. Aliases are resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeRef {
    Primitive(Type),
    Id(usize),
}

#[derive(Clone, Debug)]
pub struct TypeRow {
    /// `None` for structural types such as lists and tuples.
    pub name: Option<TypeName>,
    pub kind: Kind,
    /// Canonical wasm32 layout.
    pub size: usize,
    pub align: usize,
    /// Number of flat values, if they fit in the parameters of a call.
    pub flat: Option<usize>,
    pub location: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Field {
    pub name: String,
    pub offset: usize,
    pub ty: TypeRef,
    pub location: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Case {
    pub name: String,
    pub ty: Option<TypeRef>,
    pub location: Option<String>,
}

/// A named definition that only stands for another type. The rows contain the
/// type itself, because `use` and `type a = b` create no identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alias {
    pub name: String,
    /// The canonical ID of the named interface that defines it.
    pub interface: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Kind {
    Record(Vec<Field>),
    Tuple(Vec<(usize, TypeRef)>),
    List(TypeRef),
    Option {
        payload: usize,
        some: TypeRef,
    },
    Result {
        payload: usize,
        ok: Option<TypeRef>,
        err: Option<TypeRef>,
    },
    Variant {
        tag_bytes: usize,
        payload: usize,
        cases: Vec<Case>,
    },
    Enum {
        tag_bytes: usize,
        cases: Vec<String>,
    },
    Flags(Vec<String>),
    Resource,
    Own(TypeRef),
    Borrow(TypeRef),
    /// Outside this phase. The message names the feature.
    Unsupported(String),
}

impl Kind {
    /// The types that a definition contains directly.
    pub fn children(&self) -> Vec<TypeRef> {
        match self {
            Self::Record(fields) => fields.iter().map(|f| f.ty).collect(),
            Self::Tuple(items) => items.iter().map(|(_, ty)| *ty).collect(),
            Self::List(ty) | Self::Option { some: ty, .. } | Self::Own(ty) | Self::Borrow(ty) => {
                vec![*ty]
            }
            Self::Result { ok, err, .. } => ok.iter().chain(err).copied().collect(),
            Self::Variant { cases, .. } => cases.iter().filter_map(|c| c.ty).collect(),
            Self::Enum { .. } | Self::Flags(_) | Self::Resource | Self::Unsupported(_) => {
                Vec::new()
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct FunctionRow {
    pub key: Key,
    /// `offset` is the position in the indirect parameter area.
    pub params: Vec<Field>,
    pub params_size: usize,
    pub params_align: usize,
    pub result: Option<TypeRef>,
    /// The resource of a constructor, method or static function.
    pub resource: Option<TypeRef>,
    pub location: Option<String>,
    world_key: WorldKey,
}

pub struct Schema {
    /// Canonical ID, such as `acme:app/service@1.2.0`.
    pub world: String,
    /// Rows in the order of the resolved world. This is an output order.
    /// Use [`Schema::function`] to look one up.
    pub functions: Vec<FunctionRow>,
    pub types: Vec<TypeRow>,
    /// Every file that was read, sorted by path. This includes files whose
    /// items were not selected.
    pub files: Vec<SourceFile>,
    /// The world is the placeholder `root:component/root` of the decoder. A
    /// component does not record the name of the world it was built from.
    synthetic: bool,
    items: Vec<(Direction, Item, Option<String>)>,
    keys: BTreeMap<Key, usize>,
    /// As parsed, for printing and embedding.
    original: (Resolve, WorldId),
    /// With imported and exported interfaces separated.
    separated: (Resolve, WorldId),
}

impl Schema {
    /// Resolve a `.wit` file, or a directory with an optional `deps`.
    pub fn load(path: &Path, world: Option<&str>, limits: &Limits) -> Result<Self, Error> {
        deep(|| Self::select(source::load(path, limits)?, world, limits))
    }

    /// The same for a world ID that grants something, such as the key of a
    /// policy. It must be the complete canonical ID with its version. The
    /// short names that [`Schema::load`] accepts would keep matching after
    /// the package or its version changes.
    pub fn load_exact(path: &Path, world: &str, limits: &Limits) -> Result<Self, Error> {
        let error = |found: &str| {
            Error::one(
                None,
                format!(
                    "unknown WIT world '{world}': a policy needs the full ID, such as 'ns:package/world@1.0.0'{found}"
                ),
            )
        };
        if !world.contains('/') {
            return Err(error(""));
        }
        let schema = Self::load(path, Some(world), limits)?;
        if schema.world != world {
            return Err(error(&format!("; found '{}'", schema.world)));
        }
        Ok(schema)
    }

    /// Resolve WIT text. The name is only used in diagnostics.
    pub fn parse(
        name: &str,
        text: &str,
        world: Option<&str>,
        limits: &Limits,
    ) -> Result<Self, Error> {
        deep(|| Self::select(source::text(name, text, limits)?, world, limits))
    }

    /// The types recovered from a component binary.
    pub fn decoded(resolve: Resolve, world: WorldId) -> Result<Self, Error> {
        let mut schema = deep(|| Self::build(resolve, world, Vec::new(), &Limits::DECODED))?;
        schema.synthetic = schema.world == "root:component/root";
        Ok(schema)
    }

    fn select(
        resolved: source::Resolved,
        requested: Option<&str>,
        limits: &Limits,
    ) -> Result<Self, Error> {
        let source::Resolved {
            resolve,
            main,
            files,
        } = resolved;
        let shown = |id: WorldId| {
            let world = &resolve.worlds[id];
            resolve.id_of_name(world.package.expect("resolved world"), &world.name)
        };
        let list = |ids: &mut dyn Iterator<Item = WorldId>| {
            let mut names = ids
                .map(|id| {
                    let at = position(&resolve, resolve.worlds[id].span);
                    let at = at.map_or(String::new(), |at| format!(" ({at})"));
                    format!("\n  {}{at}", shown(id))
                })
                .collect::<Vec<_>>();
            names.sort();
            names.concat()
        };
        let own = &resolve.packages[main].worlds;
        let all = || list(&mut resolve.worlds.iter().map(|(id, _)| id));
        let world = match requested {
            None => match own.len() {
                1 => own[0],
                0 => {
                    return Err(Error::one(
                        None,
                        format!(
                            "expected one WIT world: package '{}' has none",
                            resolve.packages[main].name
                        ),
                    ));
                }
                n => {
                    return Err(Error::one(
                        None,
                        format!(
                            "expected one WIT world, but package '{}' has {n}; select one with --world:{}",
                            resolve.packages[main].name,
                            list(&mut own.values().copied())
                        ),
                    ));
                }
            },
            // A qualified name includes the version. There is no matching of
            // version ranges, and a missing version means an unversioned one.
            Some(name) if name.contains('/') => resolve
                .worlds
                .iter()
                .map(|(id, _)| id)
                .find(|id| shown(*id) == name)
                .ok_or_else(|| {
                    Error::one(
                        None,
                        format!("unknown WIT world '{name}'; candidates:{}", all()),
                    )
                })?,
            Some(name) => match own.get(name) {
                Some(id) => *id,
                None => {
                    let note = if resolve.worlds.iter().any(|(_, w)| w.name == name) {
                        "; a world of a dependency needs its qualified name"
                    } else {
                        ""
                    };
                    return Err(Error::one(
                        None,
                        format!("unknown WIT world '{name}'{note}; candidates:{}", all()),
                    ));
                }
            },
        };
        Self::build(resolve, world, files, limits)
    }

    fn build(
        resolve: Resolve,
        world: WorldId,
        files: Vec<SourceFile>,
        limits: &Limits,
    ) -> Result<Self, Error> {
        // Count before copying the graph. The separation then adds at most
        // one copy of each exported interface, and those count as well.
        count(&resolve, limits)?;
        // This only changes internal IDs. The WIT that is printed or embedded
        // comes from the original.
        let mut separated = resolve.clone();
        separated.generate_nominal_type_ids(world);
        count(&separated, limits)?;
        let build::Tables {
            types,
            functions,
            items,
        } = build::tables(&mut separated, world, limits)?;
        let schema = Self {
            world: {
                let w = &resolve.worlds[world];
                resolve.id_of_name(w.package.expect("resolved world"), &w.name)
            },
            keys: functions
                .iter()
                .enumerate()
                .map(|(i, f)| (f.key.clone(), i))
                .collect(),
            functions,
            types,
            files,
            synthetic: false,
            items,
            original: (resolve, world),
            separated: (separated, world),
        };
        if limits.checks == Checks::All {
            Error::unless_empty(names::collisions(&schema))?;
        }
        Ok(schema)
    }

    pub fn function(&self, key: &Key) -> Option<&FunctionRow> {
        self.keys.get(key).map(|i| &self.functions[*i])
    }

    /// The core signature of a row for a direction of the Canonical ABI.
    pub fn signature(&self, row: &FunctionRow, variant: AbiVariant) -> WasmSignature {
        self.separated
            .0
            .wasm_signature(variant, self.definition(row))
    }

    /// The aliases between each parameter, then the result, and its type. The
    /// last one is the original definition.
    pub fn aliases(&self, row: &FunctionRow) -> (Vec<Vec<Alias>>, Vec<Alias>) {
        let resolve = &self.separated.0;
        let chain = |ty: &Type| {
            let mut out = Vec::new();
            let mut ty = *ty;
            while let Type::Id(id) = ty
                && let TypeDefKind::Type(target) = resolve.types[id].kind
            {
                let definition = &resolve.types[id];
                out.push(Alias {
                    name: definition.name.clone().unwrap_or_default(),
                    interface: match definition.owner {
                        TypeOwner::Interface(id) => resolve.id_of(id),
                        _ => None,
                    },
                });
                ty = target;
            }
            out
        };
        let function = self.definition(row);
        (
            function.params.iter().map(|p| chain(&p.ty)).collect(),
            function.result.iter().flat_map(chain).collect(),
        )
    }

    fn definition(&self, row: &FunctionRow) -> &Function {
        let (resolve, world) = &self.separated;
        let world = &resolve.worlds[*world];
        let items = match row.key.direction {
            Direction::Import => &world.imports,
            Direction::Export => &world.exports,
        };
        match &items[&row.world_key] {
            WorldItem::Function(f) => f,
            WorldItem::Interface { id, .. } => {
                &resolve.interfaces[*id].functions[&row.key.function]
            }
            WorldItem::Type { .. } => unreachable!("a row is a function"),
        }
    }

    /// The Shiki module of each interface in one direction (ADR 0364,
    /// section 2). Names do not depend on the order of the interfaces.
    pub fn modules(&self, direction: Direction) -> Result<BTreeMap<Item, String>, Error> {
        names::modules(self, direction)
    }

    /// Compare all functions of one direction with another schema by key,
    /// parameter names and types, and report every difference.
    pub fn conform(&self, actual: &Self, direction: Direction) -> Result<(), Error> {
        compare::conform(self, actual, direction, false)
    }

    /// The same for the imports of a component. The encoder removes those
    /// that the core module does not use.
    pub fn conform_imports(&self, actual: &Self) -> Result<(), Error> {
        compare::conform(self, actual, Direction::Import, true)
    }

    /// The WIT as written, for `wit-component`.
    pub fn original(&self) -> (&Resolve, WorldId) {
        (&self.original.0, self.original.1)
    }

    /// A type in WIT syntax, for messages.
    pub fn show(&self, ty: TypeRef) -> String {
        compare::show(self, ty)
    }

    fn item_location(&self, direction: Direction, item: &Item) -> Option<String> {
        self.items
            .iter()
            .find(|(d, i, _)| *d == direction && i == item)
            .and_then(|(_, _, at)| at.clone())
    }
}

/// Resolution recurses along chains of interfaces, whose length the file
/// limits bound but the thread's stack does not.
fn deep<T>(f: impl FnOnce() -> T) -> T {
    stacker::maybe_grow(48 << 20, 64 << 20, f)
}

fn position(resolve: &Resolve, span: Span) -> Option<String> {
    // A span from a component binary is unknown.
    span.is_known().then(|| resolve.render_location(span))
}

/// Report a count above its limit at the first declaration past the limit.
fn count(resolve: &Resolve, limits: &Limits) -> Result<(), Error> {
    let functions = || {
        let worlds = resolve
            .worlds
            .iter()
            .flat_map(|(_, w)| w.imports.values().chain(w.exports.values()));
        resolve
            .interfaces
            .iter()
            .flat_map(|(_, i)| i.functions.values())
            .chain(worlds.filter_map(|item| match item {
                WorldItem::Function(f) => Some(f),
                _ => None,
            }))
            .map(|f| f.span)
    };
    let types = || resolve.types.iter().map(|(_, t)| t.span);
    check_count(resolve, &types, limits.types, "types")?;
    check_count(resolve, &functions, limits.functions, "functions")
}

fn check_count<I: Iterator<Item = Span>>(
    resolve: &Resolve,
    spans: &dyn Fn() -> I,
    limit: usize,
    what: &str,
) -> Result<(), Error> {
    let n = spans().count();
    if n <= limit {
        return Ok(());
    }
    // Anonymous types can lack a span. Use the nearest declaration then.
    let at = spans()
        .skip(limit)
        .find_map(|span| position(resolve, span))
        .or_else(|| spans().filter_map(|span| position(resolve, span)).last());
    Err(Error::one(
        at,
        format!("the WIT packages define {n} {what}, and the limit is {limit}"),
    ))
}

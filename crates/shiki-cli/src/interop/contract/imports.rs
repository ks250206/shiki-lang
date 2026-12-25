//! The typed imports of a contract (ADR 0364, sections 2 to 4, #675, #677).
//! Each imported interface becomes a virtual module of ordinary Shiki source:
//! its named types, and functions that declare the effect `Unsafe` and panic.
//! Both frontends check calls against it without knowing about WIT, and
//! `component.generate` replaces the bodies with import wrappers.
use super::{Direction, FunctionRow, Interfaces, Item, Problem, Schema};
use crate::{imports::parse_imports, lines::line_column};
use shiki_interpreter::wit_schema::{
    Body, Definition, Named, Spelling, borrowed_name, callee, case_name, ident, resource_function,
    type_name,
};
use shiki_syntax::{Kind as Token, Span};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fmt::Write,
    io,
    path::{Path, PathBuf},
};
use wit_parser::{Type, WorldItem};

/// Everything below this name belongs to the contract.
pub const PREFIX: &str = "wit.";
/// The optional module that refines named types of imported interfaces.
const REFINED: &str = "wit_types";
/// Its name in a generated module. No WIT name gives `__`, so it differs from
/// every function there, such as `wit-types`. It does not begin with `_`,
/// because the compiler does not resolve a type behind such an alias.
const ALIAS: &str = "shiki__wit_types";

/// The Shiki module of every imported item, also of those without a source.
pub fn modules(schema: &Schema) -> Result<BTreeMap<Item, String>, super::wit_schema::Error> {
    let mut modules = schema.modules(Direction::Import)?;
    if rows(schema).any(|f| f.key.item == Item::World)
        || !schema.imported_types(&Item::World).is_empty()
    {
        modules.insert(Item::World, format!("{PREFIX}world"));
    }
    Ok(modules)
}

/// The typed imports. Functions of `wasi:*` supply standard operations.
pub fn rows(schema: &Schema) -> impl Iterator<Item = &FunctionRow> {
    let functions = schema.functions.iter();
    functions.filter(|f| {
        f.key.direction == Direction::Import
            && !matches!(&f.key.item, Item::Interface(id) if is_wasi(id))
    })
}

/// The Core module name of an import. The Canonical ABI reserves `$root` for
/// functions of the world itself.
pub fn core_module(item: &Item) -> &str {
    match item {
        Item::World => "$root",
        Item::Interface(name) | Item::Inline(name) => name,
    }
}

/// The resolved package decides, so no alias or `include` hides an interface.
pub fn is_wasi(interface: &str) -> bool {
    interface.starts_with("wasi:")
}

/// The `wasi:*` interfaces that the world imports, also those that only
/// supply the types of another one.
pub fn wasi(schema: &Schema) -> Result<Interfaces, Vec<Problem>> {
    let (resolve, world) = schema.original();
    let mut out = Interfaces::new();
    let mut problems = Vec::new();
    for item in resolve.worlds[world].imports.values() {
        let WorldItem::Interface { id, span, .. } = item else {
            continue;
        };
        let interface = &resolve.interfaces[*id];
        let (Some(package), Some(name)) = (interface.package, &interface.name) else {
            continue;
        };
        let package = &resolve.packages[package].name;
        if package.namespace != "wasi" {
            continue;
        }
        let supported = package
            .version
            .as_ref()
            .is_some_and(|v| (v.major, v.minor) == (0, 2) && v.pre.is_empty());
        if let Some(version) = package.version.as_ref().filter(|_| supported) {
            let versions = out.entry(format!("wasi:{}/{name}", package.name));
            versions.or_default().insert(version.to_string());
        } else {
            // The import itself can lack a position. The interface has one.
            let span = [*span, interface.span].into_iter().find(|s| s.is_known());
            let location = span.map(|span| resolve.render_location(span));
            problems.push(Problem::wit(
                location,
                format!(
                    "unsupported WIT import {}: a library can only import wasi:*@0.2.x",
                    resolve.id_of(*id).unwrap_or_else(|| name.clone())
                ),
            ));
        }
    }
    if problems.is_empty() {
        Ok(out)
    } else {
        Err(problems)
    }
}

fn primitive(ty: Type) -> Option<&'static str> {
    Some(match ty {
        Type::Bool => "Bool",
        Type::Char => "Char",
        Type::String => "String",
        Type::U8 => "U8",
        Type::U16 => "U16",
        Type::U32 => "U32",
        Type::U64 => "U64",
        Type::S8 => "I8",
        Type::S16 => "I16",
        Type::S32 => "I32",
        Type::S64 => "Int",
        Type::F32 => "F32",
        Type::F64 => "F64",
        Type::ErrorContext | Type::Id(_) => return None,
    })
}

/// Finds what this version cannot exchange, at any depth of a type.
struct Search<'a> {
    schema: &'a Schema,
    /// Named types without an obstacle. Types can share parts many times.
    clear: HashSet<Named>,
}

impl<'a> Search<'a> {
    fn new(schema: &'a Schema) -> Self {
        Self {
            schema,
            clear: HashSet::new(),
        }
    }

    /// The rest of a sentence about a parameter or result of the type `ty`.
    /// A chain of aliases can be long, so this does not recurse.
    fn obstacle(&mut self, ty: &Spelling) -> Option<String> {
        let mut seen = HashSet::new();
        let mut stack = vec![(ty.clone(), "has")];
        while let Some((ty, verb)) = stack.pop() {
            let parts = match &ty {
                Spelling::Named(named) => {
                    if self.clear.contains(named) || !seen.insert(*named) {
                        continue;
                    }
                    let definition = self.schema.definition(*named);
                    if let Some(reason) = foreign(verb, &definition) {
                        return Some(reason);
                    }
                    match &definition.body {
                        Body::Alias(ty) => {
                            stack.push((ty.clone(), verb));
                            continue;
                        }
                        Body::Record(fields) if fields.is_empty() => {
                            return Some(format!(
                                "{verb} the type '{}', and a record needs a field",
                                definition.name
                            ));
                        }
                        _ => {}
                    }
                    definition.body.parts().into_iter().cloned().collect()
                }
                // Its place in the signature is checked by `misplaced`.
                Spelling::Own(named) | Spelling::Borrow(named) => vec![Spelling::Named(*named)],
                Spelling::Tuple(items) if !(2..=12).contains(&items.len()) => {
                    return Some(format!(
                        "{verb} a tuple of size {}, and a Shiki tuple has 2 to 12 elements",
                        items.len()
                    ));
                }
                // The resolver has already rejected the rest.
                Spelling::Unsupported => return Some(format!("{verb} an unsupported type")),
                Spelling::Primitive(_) => continue,
                ty => ty.parts().into_iter().cloned().collect::<Vec<_>>(),
            };
            stack.extend(parts.into_iter().rev().map(|ty| (ty, "contains")));
        }
        self.clear.extend(seen);
        None
    }
}

/// ADR 0364, section 6. An owner can stand alone or directly inside an option,
/// a result or a tuple. A borrow can only be a parameter. The result is the
/// rest of a sentence about a parameter or result of the type `ty`.
pub fn misplaced(schema: &Schema, ty: &Spelling) -> Option<String> {
    let mut seen = HashSet::new();
    // The type, whether it is the parameter itself, and what encloses it.
    let mut stack = vec![(ty.clone(), true, None)];
    while let Some((ty, whole, within)) = stack.pop() {
        let (parts, within) = match &ty {
            Spelling::Own(named) => {
                let Some(within) = within else { continue };
                let name = schema.definition(*named).name;
                return Some(format!(
                    "contains an owned '{name}' in a {within}; a resource can only be inside option, result and tuple"
                ));
            }
            Spelling::Borrow(_) if whole => continue,
            Spelling::Borrow(named) => {
                let name = schema.definition(*named).name;
                return Some(format!(
                    "contains a borrowed '{name}' inside another type; a borrow can only be a parameter"
                ));
            }
            Spelling::Named(named) => {
                if !seen.insert((*named, whole, within)) {
                    continue;
                }
                let body = schema.definition(*named).body;
                if let Body::Alias(ty) = body {
                    stack.push((ty, whole, within));
                    continue;
                }
                let within = match &body {
                    Body::Record(_) => Some("record"),
                    _ => Some("variant"),
                };
                (body.parts().into_iter().cloned().collect(), within)
            }
            Spelling::List(ty) => (vec![(**ty).clone()], Some("list")),
            ty => (ty.parts().into_iter().cloned().collect::<Vec<_>>(), within),
        };
        stack.extend(parts.into_iter().rev().map(|ty| (ty, false, within)));
    }
    None
}

/// The rest of a sentence about a type that WASI declares.
fn foreign(verb: &str, definition: &Definition) -> Option<String> {
    let Item::Interface(id) = &definition.owner else {
        return None;
    };
    is_wasi(id).then(|| {
        format!(
            "{verb} the type '{}' of {id}, which only standard operations can use (#680)",
            definition.name
        )
    })
}

/// The same for the signature of an export, at any depth. The comparison with
/// the Shiki function reports everything else.
fn wasi_origin(schema: &Schema, ty: Spelling) -> Option<String> {
    let mut seen = HashSet::new();
    let mut stack = vec![(ty, "has")];
    while let Some((ty, verb)) = stack.pop() {
        let (parts, verb): (Vec<_>, _) = match &ty {
            Spelling::Named(named) | Spelling::Own(named) | Spelling::Borrow(named) => {
                if !seen.insert(*named) {
                    continue;
                }
                let definition = schema.definition(*named);
                if let Some(reason) = foreign(verb, &definition) {
                    return Some(reason);
                }
                let alias = matches!(definition.body, Body::Alias(_));
                let parts = definition.body.parts().into_iter().cloned().collect();
                (parts, if alias { verb } else { "contains" })
            }
            ty => (ty.parts().into_iter().cloned().collect(), "contains"),
        };
        stack.extend(parts.into_iter().rev().map(|ty| (ty, verb)));
    }
    None
}

/// Imports that this version cannot call, and exports with types of WASI. The
/// world is rejected even if the program does not use an import, so none is
/// ever dropped without a message.
pub fn unsupported(schema: &Schema) -> Vec<Problem> {
    let mut problems = Vec::new();
    let mut search = Search::new(schema);
    for f in rows(schema) {
        let mut report = |location: &Option<String>, text: String| {
            let location = location.clone().or_else(|| f.location.clone());
            let message = format!("unsupported WIT {}: {text}", f.key);
            problems.push(Problem::wit(location, message));
        };
        let (params, result) = schema.spelled(f);
        let mut obstacle = |ty: &Spelling| search.obstacle(ty).or_else(|| misplaced(schema, ty));
        for (p, ty) in f.params.iter().zip(&params) {
            if let Some(reason) = obstacle(ty) {
                report(&p.location, format!("parameter '{}' {reason}", p.name));
            }
        }
        if let Some(reason) = result.and_then(|ty| obstacle(&ty)) {
            report(&None, format!("the result {reason}"));
        }
        let own = |name: &str| f.params.iter().any(|p| ident(&p.name) == name);
        let (owner, name) = callee(&f.key.function);
        if owner.is_none() && own(&name) && (own("panic") || declares(schema, &f.key.item, "panic"))
        {
            report(
                &None,
                "a parameter with the name of the function cannot appear beside the name 'panic'"
                    .into(),
            );
        }
    }
    let exports = schema.functions.iter().filter(|f| {
        f.key.direction == Direction::Export
            && !matches!(&f.key.item, Item::Interface(id) if is_wasi(id))
    });
    for f in exports {
        let (params, result) = schema.spelled(f);
        let named = f.params.iter().zip(params);
        let params = named.map(|(p, ty)| (&p.location, format!("parameter '{}'", p.name), ty));
        for (location, what, ty) in params.chain(result.map(|ty| (&None, "the result".into(), ty)))
        {
            if let Some(reason) = wasi_origin(schema, ty) {
                let location = location.clone().or_else(|| f.location.clone());
                let message = format!("unsupported WIT {}: {what} {reason}", f.key);
                problems.push(Problem::wit(location, message));
            }
        }
    }
    problems
}

/// A file below the root, whose path is empty or ends with a slash in Stage 2.
fn place(root: &Path, file: &str) -> PathBuf {
    let text = root.display().to_string();
    if text.is_empty() || text.ends_with('/') {
        return format!("{text}{file}").into();
    }
    // A verbatim Windows path accepts no other separator than its own.
    let mut path = root.to_owned();
    path.extend(file.split('/'));
    path
}

/// The `wit_types` module of the root package.
pub struct Refinements {
    path: PathBuf,
    text: String,
}

impl Refinements {
    /// Both frontends find a module by the path of its import. A dependency
    /// with the alias `wit_types`, or a module of a dependency with that name,
    /// could therefore replace the refinements without a message. `files` are
    /// the same as in [`check`].
    pub fn check(
        &self,
        sources: &BTreeMap<String, String>,
        files: &[(&str, &str)],
    ) -> Option<Problem> {
        let import = format!("import {REFINED} as {ALIAS}\n");
        let refined = |key: &str| sources.get(key).is_some_and(|s| s.contains(&import));
        if !files.iter().any(|(key, _)| refined(key)) {
            return None;
        }
        // The key of a dependency's module also has its name in the package.
        let mut found = files.iter().filter(|(key, _)| {
            let (head, tail) = key.split_once('\0').unwrap_or((key, ""));
            head == REFINED
                || tail
                    .split_once('#')
                    .is_some_and(|(local, _)| local == REFINED)
        });
        let own = |(key, text): &(&str, &str)| *key == REFINED && *text == self.text;
        // The frontend reports a missing module.
        let first = found.next()?;
        if own(first) && found.next().is_none() {
            return None;
        }
        Some(Problem::wit(
            Some(self.path.display().to_string()),
            format!(
                "this file refines the types of WIT imports, but the program has another module '{REFINED}'; rename that dependency or module"
            ),
        ))
    }
}

/// A type of `wit_types.shiki`.
struct Refined {
    /// `struct` or `newtype`. This cannot be the enum of `flags`.
    solid: bool,
    /// The error if it is private, until it is reported.
    private: Option<Problem>,
}

type Declared = BTreeMap<String, Refined>;
/// The text of every module, and the refinements that it can refer to.
type Generated = (BTreeMap<String, String>, Option<Refinements>);

/// The types that `wit_types.shiki` declares.
fn refinements(root: &Path) -> Result<Option<(Refinements, Declared)>, Vec<Problem>> {
    let path = place(root, &format!("{REFINED}.shiki"));
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(vec![Problem::file(&path, &e)]),
    };
    // The frontend reports a syntax error.
    let (mut tokens, _) = shiki_syntax::lex_recovering(&text);
    tokens.retain(|t| !matches!(t.kind, Token::Trivia | Token::Newline));
    let mut types = BTreeMap::new();
    for (i, pair) in tokens.windows(2).enumerate() {
        let [keyword, name] = pair else { continue };
        if !matches!(keyword.text(&text), "newtype" | "struct" | "enum" | "type") {
            continue;
        }
        let Some(name_text) = name.identifier(&text) else {
            continue;
        };
        let public = i > 0 && tokens[i - 1].text(&text) == "pub";
        let private = (!public).then(|| {
            let (line, column) = line_column(&text, name.span.start);
            Problem::wit(
                Some(format!("{}:{line}:{column}", path.display())),
                format!("type {name_text} refines a WIT type of an import; declare it with 'pub'"),
            )
        });
        let solid = matches!(keyword.text(&text), "newtype" | "struct");
        types.insert(name_text, Refined { solid, private });
    }
    Ok(Some((Refinements { path, text }, types)))
}

fn declares(schema: &Schema, item: &Item, name: &str) -> bool {
    rows(schema).any(|f| f.key.item == *item && callee(&f.key.function) == (None, name.into()))
}

/// The source of each module that has functions or types, by its path. A local
/// file at such a path helps an editor, and must have the same text.
pub fn sources(
    schema: &Schema,
    modules: &BTreeMap<Item, String>,
    root: &Path,
) -> Result<Generated, Vec<Problem>> {
    let mut search = Search::new(schema);
    let mut types = BTreeMap::new();
    for item in modules.keys() {
        // A type that only a WASI interface explains has no declaration. No
        // imported function uses one.
        let mut own = schema.imported_types(item);
        own.retain(|ty| search.obstacle(&Spelling::Named(*ty)).is_none());
        if !own.is_empty() || rows(schema).any(|f| f.key.item == *item) {
            types.insert(item, own);
        }
    }
    let found = if types.is_empty() {
        None
    } else {
        refinements(root)?
    };
    let (own, refined) = found.unzip();
    let mut refined = refined.unwrap_or_default();
    let mut sources = BTreeMap::new();
    let mut problems = Vec::new();
    for (item, types) in types {
        let module = &modules[item];
        let mut writer = Writer {
            schema,
            modules,
            item,
            refined: &mut refined,
            imports: BTreeMap::new(),
            builtins: BTreeSet::new(),
            problems: Vec::new(),
        };
        let declarations = writer.types(&types);
        let functions = writer.functions(&types);
        writer.hidden(&types);
        let mut text = format!(
            "// Generated from the WIT world {}. Do not edit.\nmodule {module}\n\n",
            schema.world
        );
        for (path, alias) in &writer.imports {
            writeln!(text, "import {path} as {alias}").unwrap();
        }
        if !writer.imports.is_empty() {
            text.push('\n');
        }
        text.push_str(&declarations);
        if !declarations.is_empty() && !functions.is_empty() {
            text.push('\n');
        }
        text.push_str(&functions);
        problems.append(&mut writer.problems);
        stale(root, module, &text, &mut problems);
        sources.insert(module.clone(), text);
    }
    if problems.is_empty() {
        Ok((sources, own))
    } else {
        Err(problems)
    }
}

/// The text of one module.
struct Writer<'a> {
    schema: &'a Schema,
    modules: &'a BTreeMap<Item, String>,
    item: &'a Item,
    refined: &'a mut Declared,
    /// The modules that it needs, with their aliases.
    imports: BTreeMap<String, String>,
    /// The types of Shiki that it uses and that a declaration could hide.
    builtins: BTreeSet<&'static str>,
    problems: Vec<Problem>,
}

impl Writer<'_> {
    fn is_resource(&self, named: Named) -> bool {
        let origin = self.schema.origin(named);
        matches!(self.schema.definition(origin).body, Body::Resource)
    }

    /// The declared name of a type, seen from this module.
    fn place(&mut self, named: Named) -> String {
        let definition = self.schema.definition(named);
        let name = type_name(&definition.name);
        if definition.owner == *self.item {
            return name;
        }
        let next = self.imports.len();
        let alias = self
            .imports
            .entry(self.modules[&definition.owner].clone())
            .or_insert_with(|| format!("shiki__{next}"));
        format!("{alias}.{name}")
    }

    /// The type of `wit_types` that stands for a definition. The name is that
    /// of the original definition, because a renamed `use` keeps its identity.
    fn refinement(&mut self, origin: Named) -> Option<(String, bool)> {
        let name = type_name(&self.schema.definition(origin).name);
        let found = self.refined.get_mut(&name)?;
        self.problems.extend(found.private.take());
        Some((name, found.solid))
    }

    fn ty(&mut self, ty: &Spelling) -> String {
        let arm = |this: &mut Self, ty: &Option<Box<Spelling>>| {
            ty.as_ref().map_or("Unit".into(), |ty| this.ty(ty))
        };
        match ty {
            Spelling::Primitive(ty) => {
                let name = primitive(*ty).expect("rejected by the resolver");
                self.builtins.insert(name);
                name.into()
            }
            Spelling::Named(named) => {
                let place = self.place(*named);
                let origin = self.schema.origin(*named);
                let flags = matches!(self.schema.definition(origin).body, Body::Flags(_));
                // The linker reports a struct or newtype in place of flags.
                if flags && !self.refinement(origin).is_some_and(|(_, solid)| solid) {
                    self.builtins.insert("EnumSet");
                    return format!("EnumSet[{place}]");
                }
                place
            }
            Spelling::List(ty) => format!("Array[{}]", self.ty(ty)),
            Spelling::Option(ty) => format!("Option[{}]", self.ty(ty)),
            Spelling::Result(ok, err) => {
                format!("Result[{}, {}]", arm(self, ok), arm(self, err))
            }
            Spelling::Tuple(items) => {
                let items = items.iter().map(|ty| self.ty(ty)).collect::<Vec<_>>();
                format!("({})", items.join(", "))
            }
            Spelling::Own(named) => self.place(*named),
            Spelling::Borrow(named) => self.place(*named) + "Ref",
            Spelling::Unsupported => {
                unreachable!("an obstacle has no declaration")
            }
        }
    }

    fn types(&mut self, types: &[Named]) -> String {
        let mut out = String::new();
        for named in types {
            let definition = self.schema.definition(*named);
            let name = type_name(&definition.name);
            let origin = self.schema.origin(*named);
            // A resource has no value that a refinement could check.
            if self.is_resource(*named) {
                let reference = borrowed_name(&definition.name);
                if origin == *named {
                    self.builtins.insert("U32");
                    writeln!(out, "pub struct {reference} {{ cell: U32 }}").unwrap();
                    writeln!(
                        out,
                        "pub affine struct {name} {{ pub handle: {reference} }}"
                    )
                    .unwrap();
                } else {
                    let place = self.place(origin);
                    writeln!(out, "pub type {reference} = {place}Ref").unwrap();
                    writeln!(out, "pub type {name} = {place}").unwrap();
                }
                continue;
            }
            if let Some((refined, _)) = self.refinement(origin) {
                self.imports.insert(REFINED.into(), ALIAS.into());
                writeln!(out, "pub type {name} = {ALIAS}.{refined}").unwrap();
                continue;
            }
            // The name of flags is that of their enum, also behind an alias.
            if origin != *named {
                writeln!(out, "pub type {name} = {}", self.place(origin)).unwrap();
                continue;
            }
            let (keyword, members) = match &definition.body {
                Body::Alias(ty) => {
                    writeln!(out, "pub type {name} = {}", self.ty(ty)).unwrap();
                    continue;
                }
                Body::Record(fields) => {
                    let fields = fields.iter();
                    let fields = fields.map(|(f, ty)| format!("pub {}: {}", ident(f), self.ty(ty)));
                    ("struct", fields.collect::<Vec<_>>())
                }
                Body::Variant(cases) => {
                    let cases = cases.iter().map(|(case, ty)| {
                        let payload = ty.as_ref().map(|ty| format!("({})", self.ty(ty)));
                        case_name(case) + &payload.unwrap_or_default()
                    });
                    ("enum", cases.collect())
                }
                Body::Enum(cases) | Body::Flags(cases) => {
                    ("enum", cases.iter().map(|c| case_name(c)).collect())
                }
                Body::Resource => unreachable!("declared above"),
            };
            writeln!(out, "pub {keyword} {name} {{").unwrap();
            for member in members {
                writeln!(out, "  {member},").unwrap();
            }
            out.push_str("}\n");
        }
        out
    }

    fn functions(&mut self, types: &[Named]) -> String {
        let (schema, item) = (self.schema, self.item);
        let mut out = String::new();
        let mut methods = BTreeMap::<String, String>::new();
        let panics = !declares(schema, item, "panic");
        for f in rows(schema).filter(|f| f.key.item == *item) {
            let (mut params, result) = schema.spelled(f);
            let (owner, name) = callee(&f.key.function);
            let mut names = f.params.iter().map(|p| ident(&p.name)).collect::<Vec<_>>();
            if owner.is_some() {
                // The receiver.
                names.remove(0);
                params.remove(0);
            }
            // The body has the type of every result, and is never executed.
            // The WIT can hide the name that it needs.
            let hidden = |name: &str| names.iter().any(|n| n == name);
            let receiver = owner.as_ref().map_or("", |_| "self.");
            let body = if panics && !hidden("panic") {
                "panic(\"import\")".into()
            } else {
                format!("{receiver}{name}({})", names.join(", "))
            };
            let mut params = names
                .iter()
                .zip(&params)
                .map(|(name, ty)| {
                    let local = matches!(self.schema.unaliased(ty), Spelling::Borrow(_));
                    let local = if local { "local " } else { "" };
                    format!("{local}{name}: {}", self.ty(ty))
                })
                .collect::<Vec<_>>();
            if owner.is_some() {
                params.insert(0, "local self: Self".into());
            }
            let result = result.map_or("Unit".into(), |ty| self.ty(&ty));
            let text = format!(
                "pub fn {name}({}) -> {result} effects {{ Unsafe }} {{ {body} }}\n",
                params.join(", ")
            );
            match owner {
                Some(owner) => *methods.entry(owner).or_default() += &format!("  {text}"),
                None => out.push_str(&text),
            }
        }
        for named in types {
            let definition = self.schema.definition(*named);
            if !matches!(definition.body, Body::Resource) {
                continue;
            }
            let reference = borrowed_name(&definition.name);
            if let Some(methods) = methods.remove(&reference) {
                write!(out, "impl {reference} {{\n{methods}}}\n").unwrap();
            }
            let name = resource_function(&definition.name, "drop");
            let body = if panics {
                "panic(\"import\")".into()
            } else {
                format!("{name}(b)")
            };
            writeln!(
                out,
                "pub fn {name}(b: {}) -> Unit effects {{ Unsafe }} {{ {body} }}",
                type_name(&definition.name)
            )
            .unwrap();
        }
        out
    }

    /// Report names that would change the meaning of the module.
    fn hidden(&mut self, types: &[Named]) {
        let mut used = BTreeMap::<String, String>::new();
        for named in types {
            let definition = self.schema.definition(*named);
            let shiki = type_name(&definition.name);
            let at = format!("WIT type '{}' of import {}", definition.name, self.item);
            if self.builtins.contains(shiki.as_str()) {
                self.problems.push(Problem::wit(
                    definition.location.clone(),
                    format!("{at} becomes '{shiki}' in Shiki and hides the built-in type of that name, which the same module needs"),
                ));
            }
            if let Some(other) = used.insert(shiki.clone(), definition.name) {
                self.problems.push(Problem::wit(
                    definition.location,
                    format!("{at} and '{other}' both become '{shiki}' in Shiki"),
                ));
            }
        }
    }
}

fn stale(root: &Path, module: &str, text: &str, problems: &mut Vec<Problem>) {
    let base = module.replace('.', "/");
    for end in [".shiki", "/mod.shiki"] {
        let path = place(root, &format!("{base}{end}"));
        match std::fs::read_to_string(&path) {
            Ok(found) if found.replace("\r\n", "\n") == text => {}
            Ok(_) => problems.push(Problem::wit(
                Some(path.display().to_string()),
                format!("this file is stale: it differs from the module '{module}' that the WIT generates; delete it or generate it again"),
            )),
            // `wit` can also be a file, such as the contract.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) => {}
            Err(e) => problems.push(Problem::file(&path, &e)),
        }
    }
}

/// Why `module` cannot be imported.
fn missing(
    schema: &Schema,
    modules: &BTreeMap<Item, String>,
    sources: &BTreeMap<String, String>,
    module: &str,
) -> String {
    if let Some(name) = module.strip_prefix("wit.wasi.") {
        let operation = match name.split('.').next().unwrap_or(name) {
            "clocks" => "Clock.now_millis or Clock.monotonic_nanos",
            "random" => "Random.bytes or Uuid.v4",
            "http" => "Http.get, Http.post or Http.request",
            "filesystem" | "io" => "Fs.read_text or Fs.write_text",
            _ => "Clock.now_millis or Random.bytes",
        };
        return format!(
            "WASI interfaces are not callable modules; use a standard operation such as {operation}"
        );
    }
    if let Some((item, _)) = modules.iter().find(|(_, name)| *name == module) {
        return format!(
            "the imported WIT interface '{item}' has no functions or types that Shiki can use"
        );
    }
    let callable = sources.keys().map(|path| format!("'{path}'"));
    let callable = callable.collect::<Vec<_>>().join(", ");
    let world = &schema.world;
    if callable.is_empty() {
        return format!("WIT world '{world}' imports no functions");
    }
    format!("WIT world '{world}' has no such import; expected {callable}")
}

/// Check every import of a module below `wit`. `files` are the module keys and
/// sources of the graph, in the order of the spans. A local module there would
/// be shadowed by the contract, so it is an error too.
pub fn check(
    schema: &Schema,
    modules: &BTreeMap<Item, String>,
    sources: &BTreeMap<String, String>,
    files: &[(&str, &str)],
) -> Vec<Problem> {
    let mut problems = Vec::new();
    for (file, (key, source)) in files.iter().enumerate() {
        // The frontend reports a syntax error.
        let Ok(imports) = parse_imports(source) else {
            continue;
        };
        for import in imports {
            if !import.path.starts_with(PREFIX) {
                continue;
            }
            let reason = if *key == REFINED {
                format!("the module '{REFINED}' cannot depend on WIT imports")
            } else if sources.contains_key(&import.path) {
                continue;
            } else {
                missing(schema, modules, sources, &import.path)
            };
            let span = Span {
                file,
                ..import.alias.span
            };
            problems.push(Problem {
                code: "SHK-I002",
                ..Problem::shiki(span, format!("cannot import '{}': {reason}", import.path))
            });
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::super::Limits;
    use super::*;

    fn generate(wit: &str, types: Option<&str>) -> Result<BTreeMap<String, String>, Vec<Problem>> {
        let dir = tempfile::tempdir().unwrap();
        if let Some(text) = types {
            std::fs::write(dir.path().join("wit_types.shiki"), text).unwrap();
        }
        let schema = Schema::parse("a.wit", wit, None, &Limits::CONTRACT).unwrap();
        assert_eq!(unsupported(&schema), []);
        let modules = modules(&schema).unwrap();
        sources(&schema, &modules, dir.path()).map(|(sources, _)| sources)
    }

    const WIT: &str = "package a:b;
interface base {
  type percent = u8;
  type ids = list<u32>;
  record pair { left: percent, %type: option<ids> }
  variant choice { some(pair), none, both(tuple<s64, string>) }
  flags access { read, write-all }
  enum color { red }
}
interface store {
  use base.{pair as couple, access, percent as share};
  type rights = access;
  type loads = list<share>;
  get: func(key: string, may: rights) -> result<couple, access>;
  set: func(x: result<_, loads>) -> result;
}
world w {
  import store;
  use base.{color};
  record local { hue: color }
  import swap: func(x: local) -> local;
  export run: func();
}";

    #[test]
    fn every_name_of_the_wit_is_declared_once() {
        let sources = generate(WIT, None).unwrap();
        let expected = [
            (
                "wit.a.b.base",
                "pub type Percent = U8
pub type Ids = Array[U32]
pub struct Pair {
  pub left: Percent,
  pub wit_type: Option[Ids],
}
pub enum Choice {
  CaseSome(Pair),
  CaseNone,
  Both((Int, String)),
}
pub enum Access {
  Read,
  WriteAll,
}
pub enum Color {
  Red,
}
",
            ),
            (
                "wit.a.b.store",
                "import wit.a.b.base as shiki__0

pub type Couple = shiki__0.Pair
pub type Access = shiki__0.Access
pub type Share = shiki__0.Percent
pub type Rights = shiki__0.Access
pub type Loads = Array[Share]

pub fn get(key: String, may: EnumSet[Rights]) -> Result[Couple, EnumSet[Access]] effects { Unsafe } { panic(\"import\") }
pub fn set(x: Result[Unit, Loads]) -> Result[Unit, Unit] effects { Unsafe } { panic(\"import\") }
",
            ),
            (
                "wit.world",
                "import wit.a.b.base as shiki__0

pub type Color = shiki__0.Color
pub struct Local {
  pub hue: Color,
}

pub fn swap(x: Local) -> Local effects { Unsafe } { panic(\"import\") }
",
            ),
        ];
        assert_eq!(sources.len(), expected.len());
        for (module, text) in expected {
            let header =
                format!("// Generated from the WIT world a:b/w. Do not edit.\nmodule {module}\n\n");
            assert_eq!(sources[module], header + text);
        }
    }

    /// The name of the original definition selects a refinement, wherever the
    /// type is used.
    #[test]
    fn refinements_replace_the_declarations() {
        let types = "pub newtype Percent = U8 where self <= 100u8
pub struct Pair { pub left: Percent, pub wit_type: Option[Array[U32]] }
pub enum Access { Read, WriteAll }
";
        let sources = generate(WIT, Some(types)).unwrap();
        let alias = "import wit_types as shiki__wit_types\n";
        let base = &sources["wit.a.b.base"];
        for line in [
            alias,
            "pub type Percent = shiki__wit_types.Percent\n",
            "pub type Pair = shiki__wit_types.Pair\n",
            "pub type Access = shiki__wit_types.Access\n",
        ] {
            assert!(base.contains(line), "{line}{base}");
        }
        let store = &sources["wit.a.b.store"];
        for line in [
            alias,
            "pub type Couple = shiki__wit_types.Pair\n",
            "pub type Share = shiki__wit_types.Percent\n",
            "pub type Rights = shiki__wit_types.Access\n",
            "may: EnumSet[Rights]",
        ] {
            assert!(store.contains(line), "{line}{store}");
        }
        assert!(!sources["wit.world"].contains(alias));
        // A private one is reported once, although three modules need it.
        let private = types.replace("pub enum", "enum");
        let problems = generate(WIT, Some(&private)).unwrap_err();
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].message.starts_with("type Access refines"));
    }

    #[test]
    fn names_that_change_the_meaning_of_a_module_are_positioned() {
        let messages = |body: &str| {
            let wit = format!(
                "package a:b;\ninterface i {{\n{body} }}\nworld w {{ import i; export run: func(); }}"
            );
            let problems = generate(&wit, None).err().unwrap_or_default();
            problems
                .into_iter()
                .map(|p| format!("{}: {}", p.location.unwrap(), p.message))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            messages("record i32 { x: s32 }"),
            [
                "a.wit:3:8: WIT type 'i32' of import a:b/i becomes 'I32' in Shiki and hides the built-in type of that name, which the same module needs"
            ]
        );
        assert_eq!(messages("record i32 { x: s16 }").len(), 0);
        assert_eq!(
            messages("record enum-set { x: bool } flags f { a } g: func(x: f);").len(),
            1
        );
    }

    /// Such a type is declared nowhere, and the rest of its module is usable.
    #[test]
    fn types_of_wasi_interfaces_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "app.wit",
            "package a:b;
interface log { use wasi:clocks/wall@0.2.0.{instant}; record row { at: instant } record tag { n: u8 } }
interface timer { use log.{row}; wait: func(x: list<row>); }
world w { import log; export run: func(); }
world bad { import timer; export run: func(); }",
        );
        write(
            "deps/clocks/clocks.wit",
            "package wasi:clocks@0.2.0;\ninterface wall { type instant = u64; }\n",
        );
        let load = |world| Schema::load(dir.path(), Some(world), &Limits::CONTRACT).unwrap();
        let schema = load("w");
        assert_eq!(unsupported(&schema), []);
        let modules = modules(&schema).unwrap();
        let (sources, _) = sources(&schema, &modules, dir.path()).unwrap();
        let keys = sources.keys().collect::<Vec<_>>();
        assert_eq!(keys, ["wit.a.b.log"]);
        assert!(sources["wit.a.b.log"].ends_with("\n\npub struct Tag {\n  pub n: U8,\n}\n"));
        let problems = unsupported(&load("bad"));
        assert_eq!(problems.len(), 1);
        assert_eq!(
            problems[0].message,
            "unsupported WIT import a:b/timer#wait: parameter 'x' contains the type 'instant' of wasi:clocks/wall@0.2.0, which only standard operations can use (#680)"
        );
    }
}

//! WIT-first libraries (ADR 0364, #673). A contract is one world of a WIT
//! package. `compiler/component.shiki` sends every candidate function with
//! its checked types, and this module matches them by name and type. Both the
//! Stage 2 driver and a source checkout use it, so no build relies on names
//! alone.
//!
//! The result is the row format of [`super::layout`]. A row here belongs to a
//! pair of a Shiki type and a WIT type, and its members are in Shiki order. A
//! record can therefore declare its fields in another order than the WIT.
use super::super::{
    wasi_policy::Library,
    wasip2::library::{self, Interfaces},
};
use super::{Direction, FunctionRow, Item, Kind, Limits, Schema, TypeRef, slot};
use crate::lines::line_column;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use shiki_interpreter::wit_schema::{
    self, borrowed_name, callee, case_name, ident, resource_function, type_name,
};
use shiki_syntax::{Diagnostic, Span};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt::Write,
    io,
    path::{Path, PathBuf},
};
use wit_parser::{
    Type,
    abi::{AbiVariant, WasmSignature},
};

mod imports;
mod nested;

/// An error in a Shiki declaration, or only in the WIT.
#[derive(Debug, PartialEq)]
pub struct Problem {
    code: &'static str,
    span: Option<Span>,
    /// `file:line:column` or a path. Used if there is no span.
    location: Option<String>,
    message: String,
}

impl Problem {
    fn shiki(span: Span, message: String) -> Self {
        Self {
            code: "SHK-B001",
            span: Some(span),
            location: None,
            message,
        }
    }
    fn wit(location: Option<String>, message: String) -> Self {
        Self {
            code: "SHK-B001",
            span: None,
            location,
            message,
        }
    }
    /// The component could not be written.
    fn output(e: &io::Error) -> Self {
        Self {
            code: "SHK-B002",
            ..Self::wit(None, e.to_string())
        }
    }
    /// A file could not be read.
    fn file(path: &Path, e: &io::Error) -> Self {
        Self {
            code: "SHK-B002",
            ..Self::wit(Some(path.display().to_string()), e.to_string())
        }
    }
    /// For the route trace.
    pub fn diagnostic(&self) -> Diagnostic {
        Diagnostic::new(self.code, self.span.unwrap_or_default(), &self.message)
    }
}

/// All problems of a failed build as text, or as one JSON object. The files
/// are the paths and sources of the module graph, in the order of the spans.
pub fn report(problems: &[Problem], files: &[(&str, &str)], json: bool) -> String {
    let place = |p: &Problem| match (p.span, &p.location) {
        (Some(span), _) => {
            let (path, source) = files.get(span.file).copied().unwrap_or(("", ""));
            let (line, column) = line_column(source, span.start);
            Some(format!("{path}:{line}:{column}"))
        }
        (None, location) => location.clone(),
    };
    if !json {
        let mut out = String::new();
        for p in problems {
            let at = place(p).map_or(String::new(), |at| at + ": ");
            writeln!(out, "{at}error[{}]: {}", p.code, p.message.trim_end()).unwrap();
        }
        return out;
    }
    let Some(first) = problems.first() else {
        return String::new();
    };
    let mut message = first.message.trim_end().to_owned();
    for p in &problems[1..] {
        let at = place(p).map_or(String::new(), |at| at + ": ");
        write!(message, "\n{at}{}", p.message.trim_end()).unwrap();
    }
    let mut value = json!({"schemaVersion":1, "severity":"error", "code":first.code,
        "message":message, "suggestedFixes":[]});
    if let Some(span) = first.span {
        let (path, source) = files.get(span.file).copied().unwrap_or(("", ""));
        let (line, column) = line_column(source, span.start);
        let (end, last) = line_column(source, span.end);
        value["span"] = json!({"file":path, "startByte":span.start, "endByte":span.end});
        value["line"] = json!(line);
        value["column"] = json!(column);
        value["endLine"] = json!(end);
        value["endColumn"] = json!(last);
    } else {
        // The resolver keeps lines and columns, not byte offsets.
        let location = first.location.as_deref().unwrap_or("");
        let mut parts = location.rsplitn(3, ':');
        let number = |s: Option<&str>| s.and_then(|s| s.parse::<usize>().ok());
        let (column, line) = (number(parts.next()), number(parts.next()));
        let file = match (line, column, parts.next()) {
            (Some(line), Some(column), Some(file)) => {
                value["line"] = json!(line);
                value["column"] = json!(column);
                value["endLine"] = json!(line);
                value["endColumn"] = json!(column);
                file
            }
            _ => location,
        };
        value["span"] = json!({"file":file, "startByte":0, "endByte":0});
    }
    format!("{value}\n")
}

/// The number of a [`Row`], or a primitive type.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Ref<'a> {
    Atom(&'a str),
    Id(usize),
}

impl<'a> Ref<'a> {
    fn parse(text: &'a str) -> Self {
        text.parse().map_or(Self::Atom(text), Self::Id)
    }
}

/// A Shiki type. `component.outline` writes one line for each.
struct Row<'a> {
    shown: &'a str,
    shape: Shape<'a>,
}

enum Shape<'a> {
    /// `list`, `set`, `enumset`, `map`, `option`, `result` or `tuple`.
    Structural(&'a str, Vec<Ref<'a>>),
    Record {
        public: bool,
        affine: bool,
        name: &'a str,
        /// Key, visibility and type.
        fields: Vec<(&'a str, bool, Ref<'a>)>,
    },
    Enum {
        public: bool,
        name: &'a str,
        cases: Vec<(&'a str, Vec<Ref<'a>>)>,
    },
    /// Never part of a WIT contract.
    Other,
}

struct Declared<'a> {
    module: usize,
    key: &'a str,
    name: &'a str,
    span: Span,
    public: bool,
    generic: bool,
    asynchronous: bool,
    effects: Vec<&'a str>,
    params: Vec<(&'a str, Ref<'a>)>,
    result: Ref<'a>,
}

#[derive(Default)]
struct Outline<'a> {
    /// What precedes a name of each module in the names of the compiler.
    prefixes: HashMap<usize, &'a str>,
    /// The path of every import of the entry module, and the number of the
    /// module if a WIT interface could need it. The entry is not listed.
    imports: Vec<(&'a str, usize)>,
    /// The same for every generated module of the program, whoever imports it.
    stubs: Vec<(&'a str, usize)>,
    functions: Vec<Declared<'a>>,
    /// The affine structs with a field `handle`, by the module and the name
    /// that it has there.
    owners: HashMap<(usize, &'a str), Ref<'a>>,
    /// The types that `wit_types` declares, by name.
    refined: BTreeMap<&'a str, Ref<'a>>,
    types: Vec<Row<'a>>,
}

const MALFORMED: &str = "malformed library outline";

impl<'a> Outline<'a> {
    /// Tokens are separated by spaces. No name or path contains one.
    fn parse(text: &'a str) -> Option<Self> {
        let mut out = Self::default();
        for line in text.lines() {
            let (line, shown) = line.split_once('\t').unwrap_or((line, ""));
            let mut parts = line.split(' ');
            let mut next = || parts.next();
            match next()? {
                "import" => out.imports.push((next()?, next()?.parse().ok()?)),
                "prefix" => {
                    out.prefixes
                        .insert(next()?.parse().ok()?, next().unwrap_or(""));
                }
                "stub" => out.stubs.push((next()?, next()?.parse().ok()?)),
                "owner" => {
                    let key = (next()?.parse().ok()?, next()?);
                    out.owners.insert(key, Ref::parse(next()?));
                }
                "refined" => {
                    out.refined.insert(next()?, Ref::parse(next()?));
                }
                "fn" => {
                    let mut number = || next()?.parse::<usize>().ok();
                    let module = number()?;
                    let (file, start, end) = (number()?, number()?, number()?);
                    let (key, name, flags) = (next()?, next()?, next()?);
                    let effects = next()?.split(',').filter(|s| *s != "-").collect();
                    let result = Ref::parse(next()?);
                    let mut params = Vec::new();
                    while let Some(name) = next() {
                        params.push((name, Ref::parse(next()?)));
                    }
                    out.functions.push(Declared {
                        module,
                        key,
                        name,
                        span: Span { file, start, end },
                        public: flags.contains('p'),
                        generic: flags.contains('g'),
                        asynchronous: flags.contains('a'),
                        effects,
                        params,
                        result,
                    });
                }
                "type" => {
                    let shape = match next()? {
                        "other" => Shape::Other,
                        kind @ ("record" | "affine") => {
                            let (public, name) = (next()? == "1", next()?);
                            let mut fields = Vec::new();
                            while let Some(key) = next() {
                                fields.push((key, next()? == "1", Ref::parse(next()?)));
                            }
                            Shape::Record {
                                public,
                                affine: kind == "affine",
                                name,
                                fields,
                            }
                        }
                        "enum" => {
                            let (public, name) = (next()? == "1", next()?);
                            let mut cases = Vec::new();
                            while let Some(tag) = next() {
                                let count = next()?.parse::<usize>().ok()?;
                                let types = (0..count).map(|_| next().map(Ref::parse));
                                cases.push((tag, types.collect::<Option<_>>()?));
                            }
                            Shape::Enum {
                                public,
                                name,
                                cases,
                            }
                        }
                        kind => {
                            let mut parts = Vec::new();
                            while let Some(part) = next() {
                                parts.push(Ref::parse(part));
                            }
                            Shape::Structural(kind, parts)
                        }
                    };
                    out.types.push(Row { shown, shape });
                }
                _ => return None,
            }
        }
        let known = |r: &Ref<'_>| !matches!(r, Ref::Id(id) if *id >= out.types.len());
        let complete = out
            .functions
            .iter()
            .all(|f| known(&f.result) && f.params.iter().all(|p| known(&p.1)))
            && out.owners.values().chain(out.refined.values()).all(known)
            && out.types.iter().all(|t| match &t.shape {
                Shape::Structural(_, parts) => parts.iter().all(known),
                Shape::Record { fields, .. } => fields.iter().all(|f| known(&f.2)),
                Shape::Enum { cases, .. } => cases.iter().all(|c| c.1.iter().all(known)),
                Shape::Other => true,
            });
        complete.then_some(out)
    }

    /// The type of the field `handle` of an owner with the form that ADR 0364
    /// demands. Its name is the name of the owner with `Ref`.
    fn reference(&self, owner: Ref<'a>) -> Option<Ref<'a>> {
        let record = |ty: Ref<'a>| match ty {
            Ref::Id(id) => match &self.types[id].shape {
                Shape::Record {
                    affine,
                    name,
                    fields,
                    ..
                } => Some((*affine, *name, fields.as_slice())),
                _ => None,
            },
            Ref::Atom(_) => None,
        };
        let (true, name, [("handle", true, ty)]) = record(owner)? else {
            return None;
        };
        let (affine, reference, _) = record(*ty)?;
        (!affine && reference.strip_suffix("Ref") == Some(name)).then_some(*ty)
    }

    fn show(&self, ty: Ref<'a>) -> &'a str {
        match ty {
            Ref::Atom(name) => name,
            Ref::Id(id) => self.types[id].shown,
        }
    }
}

/// A resolved world that this version can build.
pub struct Contract {
    schema: Schema,
    /// The Shiki module of each exported interface.
    modules: BTreeMap<Item, String>,
    /// The Shiki module of each imported item, and the source of those that
    /// have functions.
    imported: BTreeMap<Item, String>,
    sources: BTreeMap<String, String>,
    /// The `wit_types` module that `sources` refer to.
    refinements: Option<imports::Refinements>,
    /// Every WIT file that was read, without symbolic links.
    inputs: Vec<PathBuf>,
    /// The `wasi:*` imports of the world. They supply standard operations.
    wasi: Interfaces,
    policy: Library,
}

impl Contract {
    /// `packages` is the directory of the program's root modules. `policy` is
    /// the value of `--policy`, which the component embeds.
    pub fn open(
        path: &str,
        world: Option<&str>,
        packages: &Path,
        policy: Option<&str>,
    ) -> Result<Self, Vec<Problem>> {
        let resolved = |e: wit_schema::Error| {
            let code = if e.io { "SHK-B002" } else { "SHK-B001" };
            let problems = e.problems.into_iter().map(|p| Problem {
                code,
                ..Problem::wit(p.location, p.message)
            });
            problems.collect::<Vec<_>>()
        };
        let schema = Schema::load(Path::new(path), world, &Limits::CONTRACT).map_err(resolved)?;
        let problems = unsupported(&schema);
        if !problems.is_empty() {
            return Err(problems);
        }
        let wasi = imports::wasi(&schema)?;
        let policy = match policy {
            None => Library::default(),
            Some(_) if wasi.is_empty() => {
                let message = format!(
                    "--policy needs a WIT world that imports wasi:*, and '{}' imports none",
                    schema.world
                );
                return Err(vec![Problem::wit(None, message)]);
            }
            Some(path) => Library::load(path).map_err(|message| {
                vec![Problem {
                    code: "SHK-I005",
                    ..Problem::wit(Some(path.to_owned()), message)
                }]
            })?,
        };
        let modules = schema.modules(Direction::Export).map_err(resolved)?;
        let imported = imports::modules(&schema).map_err(resolved)?;
        let (sources, refinements) = imports::sources(&schema, &imported, packages)?;
        let root = Path::new(path);
        let directory = root.is_dir();
        let inputs = schema.files.iter().map(|file| {
            let path = if directory {
                root.join(&file.path)
            } else {
                root.to_owned()
            };
            path.canonicalize()
                .map_err(|e| vec![Problem::file(&path, &e)])
        });
        let inputs = inputs.collect::<Result<_, _>>()?;
        Ok(Self {
            schema,
            modules,
            imported,
            sources,
            refinements,
            inputs,
            wasi,
            policy,
        })
    }

    /// The path and source of each generated module. Its functions are the
    /// imports of the world, and only their declarations matter.
    pub fn sources(&self) -> &BTreeMap<String, String> {
        &self.sources
    }

    /// Report every import of a module that the world does not have, and a
    /// `wit_types` module that is not the one of the program.
    pub fn check(&self, files: &[(&str, &str)]) -> Result<(), Vec<Problem>> {
        let mut problems = imports::check(&self.schema, &self.imported, &self.sources, files);
        if let Some(refinements) = &self.refinements {
            problems.extend(refinements.check(&self.sources, files));
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems)
        }
    }

    fn functions(&self, direction: Direction) -> impl Iterator<Item = &FunctionRow> {
        let functions = self.schema.functions.iter();
        functions.filter(move |f| f.key.direction == direction)
    }

    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    /// The last path segments of the modules that can implement an interface.
    pub fn modules(&self) -> impl Iterator<Item = &str> {
        self.modules.values().map(String::as_str)
    }

    /// Match all functions of the world, and write the layout rows for
    /// `component.shiki`. Every missing, extra and mismatched item is
    /// reported, those with a Shiki position first and in source order.
    pub fn link(&self, outline: &str) -> Result<String, Vec<Problem>> {
        let outline =
            Outline::parse(outline).ok_or_else(|| vec![Problem::wit(None, MALFORMED.into())])?;
        let schema = &self.schema;
        let mut problems = Vec::new();
        let homes = self.homes(&outline, &mut problems);
        let mut functions = HashMap::new();
        for f in &outline.functions {
            functions.insert((f.module, f.name), f);
        }
        let mut linker = Linker {
            schema,
            wasi: &self.wasi,
            outline: &outline,
            named: HashMap::new(),
            resources: Vec::new(),
            done: HashMap::new(),
            active: HashSet::new(),
            reported: HashSet::new(),
            failures: 0,
            limit: 0,
            rows: Vec::new(),
            problems: Vec::new(),
        };
        let mut rows = String::new();
        let mut implemented = HashMap::new();
        for (id, row) in schema.types.iter().enumerate() {
            let (Kind::Resource, Some(name)) = (&row.kind, &row.name) else {
                continue;
            };
            let module = match name.direction {
                Direction::Import => self.imported.get(&name.owner).and_then(|path| {
                    let found = outline.stubs.iter().find(|(stub, _)| stub == path)?;
                    Some(found.1)
                }),
                Direction::Export => homes.get(&name.owner).map(|home| home.0),
            };
            // Another name of the same resource has a row of its own.
            let used = schema.types.iter().any(|t| {
                matches!(t.kind, Kind::Own(TypeRef::Id(r)) | Kind::Borrow(TypeRef::Id(r)) if r == id)
            });
            let Some(module) = module.filter(|_| used) else {
                continue;
            };
            let drop = resource_function(&name.name, "drop");
            let found = functions.get(&(module, drop.as_str())).copied();
            implemented.insert((module, drop), ());
            linker.resource(id, module, found);
            problems.extend(linker.problems.drain(..).map(|m| match found {
                Some(f) => Problem::shiki(f.span, m),
                None => Problem::wit(row.location.clone(), m),
            }));
        }
        // Every import of a module that the program uses, in the order of the WIT.
        for row in self.functions(Direction::Import) {
            let module = &self.imported[&row.key.item];
            let Some((_, module)) = outline.stubs.iter().find(|(path, _)| path == module) else {
                continue;
            };
            let name = shiki_name(&row.key.function);
            let Some(f) = functions.get(&(*module, name.as_str())) else {
                return Err(vec![Problem::wit(None, MALFORMED.into())]);
            };
            let line = linker.import(f, row);
            let located = |m| Problem::wit(row.location.clone(), m);
            problems.extend(linker.problems.drain(..).map(located));
            rows.push_str(&line);
        }
        // Its messages are only clear for types that otherwise match.
        if problems.is_empty() {
            problems = nested::check(schema, self.imported.keys(), &outline);
        }
        for row in self.functions(Direction::Export) {
            let Some((module, shown)) = homes.get(&row.key.item) else {
                continue;
            };
            let name = shiki_name(&row.key.function);
            if row.key.item == Item::World && reserved(&row.key.function) {
                problems.push(Problem::wit(
                    row.location.clone(),
                    format!(
                        "unsupported WIT {}: the component needs this name for itself; export the function from an interface",
                        row.key
                    ),
                ));
            }
            implemented.insert((*module, name.clone()), ());
            let Some(f) = functions.get(&(*module, name.as_str())) else {
                problems.push(Problem::wit(
                    row.location.clone(),
                    format!(
                        "no Shiki function implements the WIT {}; expected 'pub fn {}' in {shown}",
                        row.key,
                        match name.split_once('.') {
                            Some((owner, name)) => format!("{name}' in 'impl {owner}"),
                            None => name.clone(),
                        }
                    ),
                ));
                continue;
            };
            let line = linker.function(f, row);
            problems.extend(linker.problems.drain(..).map(|m| Problem::shiki(f.span, m)));
            rows.push_str(&line);
        }
        for (item, (module, shown)) in &homes {
            for f in outline.functions.iter().filter(|f| f.module == *module) {
                // Only the methods of an exported resource belong to the WIT.
                let foreign = f.name.split_once('.').is_some_and(|(owner, _)| {
                    !schema.types.iter().any(|t| {
                        matches!((&t.kind, &t.name), (Kind::Resource, Some(n))
                            if n.direction == Direction::Export
                                && n.owner == *item
                                && borrowed_name(&n.name) == owner)
                    })
                });
                if f.public && !foreign && !implemented.contains_key(&(*module, f.name.to_owned()))
                {
                    let place = match item {
                        Item::World => format!("WIT world '{}'", schema.world),
                        _ => format!("WIT interface '{item}'"),
                    };
                    problems.push(Problem::shiki(
                        f.span,
                        format!(
                            "public function '{}' of {shown} is not an export of {place}; remove 'pub' or add it to the WIT",
                            f.name
                        ),
                    ));
                }
            }
        }
        // Shiki positions first, then WIT positions.
        problems.sort_by_cached_key(|p| match p.span {
            Some(span) => (0, String::new(), span.file, span.start),
            None => {
                let mut parts = p.location.as_deref().unwrap_or("").rsplitn(3, ':');
                let mut number = || parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
                let (column, line) = (number(), number());
                (1, parts.next().unwrap_or("").to_owned(), line, column)
            }
        });
        if !problems.is_empty() {
            return Err(problems);
        }
        // The first line selects WIT-first linking in `component.bind`.
        let mut text = String::from("wit\n");
        // Its second line is the policy. The compiler checks each standard
        // operation against the interfaces.
        if !self.wasi.is_empty() {
            let interfaces = self.wasi.keys().map(String::as_str).collect::<Vec<_>>();
            writeln!(
                text,
                "wasi {} {}",
                self.policy.settings(),
                interfaces.join(" ")
            )
            .unwrap();
        }
        for resource in linker.resources {
            text.push_str(&resource.row);
        }
        for row in linker.rows {
            text.push_str(&row);
            text.push('\n');
        }
        Ok(text + &rows)
    }

    /// The Shiki module that implements each item of the world, with its
    /// description for messages.
    fn homes(
        &self,
        outline: &Outline<'_>,
        problems: &mut Vec<Problem>,
    ) -> BTreeMap<Item, (usize, String)> {
        let schema = &self.schema;
        let mut homes = BTreeMap::new();
        let mut needed = BTreeMap::<&Item, Vec<&FunctionRow>>::new();
        for f in self.functions(Direction::Export) {
            needed.entry(&f.key.item).or_default().push(f);
        }
        if needed.is_empty() {
            problems.push(Problem::wit(
                None,
                format!("WIT world '{}' exports no functions", schema.world),
            ));
        }
        if needed.contains_key(&Item::World) {
            homes.insert(Item::World, (0, "the entry module".into()));
        }
        self.ambiguous(outline, problems);
        for (item, name) in &self.modules {
            let found = outline
                .imports
                .iter()
                .filter(|(path, _)| !is_std(path) && segment(path) == *name)
                .collect::<Vec<_>>();
            match (found.as_slice(), needed.get(item)) {
                ([(path, module)], _) => {
                    homes.insert(item.clone(), (*module, format!("module '{path}'")));
                }
                // An interface with only types needs no implementation.
                (_, None) => {}
                ([], Some(_)) if needed.len() == 1 => {
                    homes.insert(item.clone(), (0, "the entry module".into()));
                }
                ([], Some(functions)) => {
                    let message = format!(
                        "the entry module imports no module '{name}' to implement the WIT export '{item}' with {}",
                        functions
                            .iter()
                            .map(|f| format!("'{}'", f.key.function))
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                    problems.push(Problem::wit(functions[0].location.clone(), message));
                }
                (several, Some(functions)) => problems.push(Problem::wit(
                    functions[0].location.clone(),
                    format!(
                        "several modules could implement the WIT export '{item}': {}",
                        several
                            .iter()
                            .map(|(path, _)| format!("'{path}'"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                )),
            }
        }
        homes
    }

    /// An imported module whose name could stand for several interfaces is an
    /// error even if every interface also has its own module.
    fn ambiguous(&self, outline: &Outline<'_>, problems: &mut Vec<Problem>) {
        for (path, _) in &outline.imports {
            let short = segment(path);
            // An inline interface can own the short name.
            if is_std(path) || self.modules.values().any(|name| name == short) {
                continue;
            }
            let meant = self.modules.iter().filter(|(item, name)| match item {
                Item::Interface(id) => short_names(id, name).iter().any(|n| n == short),
                _ => false,
            });
            let meant = meant.collect::<Vec<_>>();
            if meant.len() < 2 {
                continue;
            }
            let mut functions = self.functions(Direction::Export);
            let first = functions.find(|f| meant.iter().any(|(item, _)| **item == f.key.item));
            let list = |names: Vec<String>| names.join(" and ");
            problems.push(Problem::wit(
                first.and_then(|f| f.location.clone()),
                format!(
                    "module '{path}' is ambiguous for the WIT exports {}; expected {}",
                    list(meant.iter().map(|(i, _)| format!("'{i}'")).collect()),
                    list(meant.iter().map(|(_, n)| format!("'{n}'")).collect()),
                ),
            ));
        }
    }

    /// The canonical names of the exported functions.
    fn exports(&self) -> Vec<String> {
        let functions = self.functions(Direction::Export);
        functions.map(|f| f.key.canonical()).collect()
    }

    /// Encode, validate and write the component. The result is the text for
    /// standard output.
    pub fn publish(&self, out: &str, hex: &str, json: bool) -> Result<String, Vec<Problem>> {
        let output = |e| vec![Problem::output(&e)];
        let core = super::super::decode_guest(hex).map_err(output)?;
        let adapter = library::adapter(&core, &self.schema, &self.wasi, &self.policy)
            .map_err(|message| vec![Problem::wit(None, message)])?;
        self.write(out, core, adapter.as_deref(), json)
            .map_err(output)
    }

    /// The part of the cache key that the policy decides.
    fn policy_key(&self) -> [String; 2] {
        let records = self.policy.records.iter();
        [
            self.policy.settings(),
            records.map(|b| format!("{b:02x}")).collect(),
        ]
    }

    /// Only the adapter imports `wasi:*`, and only what the world has.
    fn check_imports(&self, component: &[u8]) -> io::Result<()> {
        for name in super::imported(component)? {
            let (interface, version) = name.split_once('@').unwrap_or((&name, ""));
            let known = self
                .wasi
                .get(interface)
                .is_some_and(|versions| versions.contains(version));
            if imports::is_wasi(&name) && !(known && library::supports(interface)) {
                return Err(io::Error::other(format!(
                    "the component imports {name}, which the WIT world or the WASI adapter does not have"
                )));
            }
        }
        Ok(())
    }

    /// The suffix of a WIT file is not enough. `--wit` accepts any name, and a
    /// link can lead to one.
    fn check_output(&self, path: &Path) -> io::Result<()> {
        super::super::check_output(path)?;
        let suffix = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("wit"));
        if suffix || self.inputs.iter().any(|input| same_file(input, path)) {
            return Err(io::Error::other("refusing to overwrite a WIT file"));
        }
        Ok(())
    }

    fn write(
        &self,
        out: &str,
        core: Vec<u8>,
        adapter: Option<&[u8]>,
        json: bool,
    ) -> io::Result<String> {
        let path = Path::new(out);
        self.check_output(path)?;
        let (_, component) = super::encode(&self.schema, core, adapter)?;
        self.check_imports(&component)?;
        super::super::publish(path, &component)?;
        Ok(if json {
            format!(
                "{}\n",
                json!({"schemaVersion":1, "backend":"component", "bindings":Value::Null,
                    "compilerVersion":env!("CARGO_PKG_VERSION"), "path":path, "library":Value::Null,
                    "world":self.schema.world, "exports":self.exports(),
                    "sha256":format!("{:x}", Sha256::digest(&component))})
            )
        } else {
            format!("{}\n", path.display())
        })
    }
}

/// Whether both paths lead to one existing file. `input` has no links. The
/// file number also finds another spelling of a name if case is ignored.
fn same_file(input: &Path, path: &Path) -> bool {
    if path.canonicalize().is_ok_and(|p| p == input) {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(a), Ok(b)) = (input.metadata(), path.metadata()) {
            return (a.dev(), a.ino()) == (b.dev(), b.ino());
        }
    }
    #[cfg(windows)]
    if let (Some(a), Some(b)) = (file_id(input), file_id(path)) {
        return a == b;
    }
    false
}

/// The volume serial number and the two halves of the file index. The standard
/// library has no stable way to read them.
#[cfg(windows)]
fn file_id(path: &Path) -> Option<[u32; 3]> {
    use std::{ffi::c_void, os::windows::io::AsRawHandle};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(file: *mut c_void, information: *mut [u32; 13]) -> i32;
    }
    let file = std::fs::File::open(path).ok()?;
    // BY_HANDLE_FILE_INFORMATION is 13 DWORDs: attributes, three times of two
    // each, volume, size (2), links and index (2).
    let mut information = [0; 13];
    // SAFETY: the handle is open during the call, and the buffer has the size
    // and alignment of the structure.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) };
    (ok != 0).then(|| [information[7], information[11], information[12]])
}

fn segment(path: &str) -> &str {
    path.rsplit(['.', '/']).next().unwrap_or(path)
}

/// A module of the standard library never implements an interface.
fn is_std(path: &str) -> bool {
    path.split(['.', '/', ':']).next() == Some("std")
}

/// The shorter forms of a module name for `acme:store/kv@1.2.0`: `kv`,
/// `store_kv`, `acme_store_kv`, and the same with the version if `name` has it.
fn short_names(id: &str, name: &str) -> Vec<String> {
    let path = id.split('@').next().unwrap_or(id).to_ascii_lowercase();
    let path = path.replace('-', "_");
    let mut bases = vec![String::new()];
    for part in path.rsplit(['/', ':']) {
        let last = &bases[bases.len() - 1];
        bases.push(if last.is_empty() {
            part.to_owned()
        } else {
            format!("{part}_{last}")
        });
    }
    bases.remove(0);
    let suffix = bases.iter().find_map(|base| {
        let suffix = name.strip_prefix(base.as_str())?;
        (suffix.starts_with("_v") || suffix == "_unversioned").then_some(suffix)
    });
    let mut names = Vec::new();
    for base in &bases {
        names.push(ident(base));
        if let Some(suffix) = suffix {
            names.push(ident(&format!("{base}{suffix}")));
        }
    }
    names.retain(|n| n != name);
    names
}

/// The names that the generated core module exports for itself. Functions of an
/// interface have a prefix, so they never collide.
fn reserved(name: &str) -> bool {
    matches!(name, "memory" | "cabi_realloc") || name.starts_with("cabi_post_")
}

/// The name of a WIT function in the outline. A method follows its type.
fn shiki_name(function: &str) -> String {
    match callee(function) {
        (Some(owner), name) => format!("{owner}.{name}"),
        (None, name) => name,
    }
}

/// What a world can contain and this version cannot build.
fn unsupported(schema: &Schema) -> Vec<Problem> {
    let mut problems = imports::unsupported(schema);
    let functions = schema.functions.iter();
    for f in functions.filter(|f| f.key.direction == Direction::Export) {
        let (params, result) = schema.spelled(f);
        let mut report = |location: &Option<String>, text: String| {
            let location = location.clone().or_else(|| f.location.clone());
            let message = format!("unsupported WIT {}: {text}", f.key);
            problems.push(Problem::wit(location, message));
        };
        for (p, ty) in f.params.iter().zip(&params) {
            if let Some(reason) = imports::misplaced(schema, ty) {
                report(&p.location, format!("parameter '{}' {reason}", p.name));
            }
        }
        if let Some(reason) = result.and_then(|ty| imports::misplaced(schema, &ty)) {
            report(&None, format!("the result {reason}"));
        }
    }
    problems
}

struct Linker<'a> {
    schema: &'a Schema,
    wasi: &'a Interfaces,
    outline: &'a Outline<'a>,
    /// One WIT type stands for one Shiki type in the whole build.
    named: HashMap<usize, Ref<'a>>,
    /// The resources of the program with their WIT types. A handle row refers
    /// to one by its position.
    resources: Vec<Resource<'a>>,
    /// The reference to the row of each pair that matches.
    done: HashMap<(Ref<'a>, String), String>,
    /// The pairs that contain the current one. Only a newtype keeps the WIT
    /// type, so only a recursive newtype can meet itself.
    active: HashSet<(Ref<'a>, String)>,
    /// Named types whose differences the current parameter or result already
    /// reported.
    reported: HashSet<(Ref<'a>, usize)>,
    /// Counts all differences, also those that are not repeated.
    failures: usize,
    /// The value of `failures` that ends the current function.
    limit: usize,
    rows: Vec<String>,
    /// Of the current function.
    problems: Vec<String>,
}

/// A WIT resource and the declarations that stand for it in Shiki.
struct Resource<'a> {
    wit: usize,
    /// The full name that the owner has in its module.
    expected: String,
    /// The affine struct. It is missing if the module has none of that name.
    owner: Option<Ref<'a>>,
    /// The type of its one field `handle`, if it has the required form.
    reference: Option<Ref<'a>>,
    /// The line for `component.bind`.
    row: String,
}

/// The WASI interfaces that supply the operations of an effect. Each operation
/// is checked again with its own interface (`wasi_host.interfaces`).
fn supplies(effect: &str) -> &'static [&'static str] {
    match effect {
        "Clock" => &["wasi:clocks/wall-clock", "wasi:clocks/monotonic-clock"],
        "Random" => &["wasi:random/random"],
        "FileSystem" => &["wasi:filesystem/preopens"],
        "Network" => &["wasi:http/outgoing-handler"],
        _ => &[],
    }
}

/// The most differences in one function. Comparing a failed pair again counts
/// at least one, so this also bounds the work for types that share many parts.
const MAX_FAILURES: usize = 1024;

/// Size, alignment, flat values, discriminant bytes and payload offset.
type Area = (usize, usize, usize, usize, usize);

/// The alignment of the memory that holds all parameters, or 0 if they are flat.
fn alignment(row: &FunctionRow, signature: &WasmSignature) -> usize {
    if signature.indirect_params {
        row.params_align
    } else {
        0
    }
}

impl<'a> Linker<'a> {
    fn problem(&mut self, message: String) {
        if !self.full() {
            self.problems.push(message);
        }
        self.failures += 1;
    }

    /// No more differences of this function are reported. Loops stop here.
    fn full(&self) -> bool {
        self.failures >= self.limit
    }

    /// A line that `component.bind` reads: `resource`, whether this component
    /// defines it, the Core module of its intrinsics, the WIT name, the owner,
    /// the borrowed type, and the function that ends it or `-`. A row with an
    /// `own` or a `borrow` names the resource by the number of its line.
    fn resource(&mut self, id: usize, module: usize, drop: Option<&Declared<'a>>) {
        let row = &self.schema.types[id];
        let name = row.name.as_ref().expect("a resource has a name");
        let export = name.direction == Direction::Export;
        self.limit = self.failures + MAX_FAILURES;
        let owner = type_name(&name.name);
        let outline = self.outline;
        let prefix = outline.prefixes.get(&module).copied().unwrap_or("");
        let expected = format!("{prefix}{owner}");
        let declared = outline.owners.get(&(module, owner.as_str())).copied();
        let reference = declared.and_then(|ty| outline.reference(ty));
        let twin = self
            .resources
            .iter()
            .find(|other| other.owner.is_some() && other.owner == declared);
        if let (Some(ty), Some(twin)) = (declared, twin) {
            self.problem(format!(
                "Shiki type {} is already the resource {}; {name} needs a type of its own",
                outline.show(ty),
                self.schema.types[twin.wit]
                    .name
                    .as_ref()
                    .expect("a named resource"),
            ));
        }
        if let Some(f) = drop.filter(|_| export) {
            let at = format!("Shiki function '{}', cleanup of {name}", f.name);
            let own = match f.params.as_slice() {
                [(_, ty)] => declared == Some(*ty),
                _ => false,
            };
            if !own || f.result != Ref::Atom("Unit") {
                self.problem(format!(
                    "{at}: expected 'fn {}(value: {expected}) -> Unit'",
                    f.name
                ));
            }
            if f.generic || f.asynchronous || f.effects.contains(&"Async") {
                self.problem(format!("{at}: a cleanup cannot be generic or async"));
            }
            self.effects(&at, f);
        }
        let module = imports::core_module(&name.owner);
        // `handle` refuses every use of a resource without these types.
        let shown = |ty: Option<Ref<'a>>| ty.map_or("-", |ty| outline.show(ty));
        let row = format!(
            "resource {} {}{module} {} {} {} {}\n",
            u8::from(export),
            if export { "[export]" } else { "" },
            name.name,
            shown(declared),
            shown(reference),
            drop.map_or("-", |f| f.key),
        );
        self.resources.push(Resource {
            wit: id,
            expected,
            owner: declared,
            reference,
            row,
        });
    }

    fn effects(&mut self, at: &str, f: &Declared<'a>) {
        // ADR 0364, section 4. Host effects need a WASI import of the world.
        // `State` belongs to the values of the component.
        let mut host = Vec::new();
        for effect in f.effects.iter().copied() {
            if ["Async", "Unsafe", "State"].contains(&effect) {
                continue;
            }
            let interfaces = supplies(effect);
            if interfaces.is_empty() {
                host.push(effect);
            } else if !interfaces.iter().any(|i| self.wasi.contains_key(*i)) {
                self.problem(format!(
                    "{at}: the effect {effect} needs the WASI interface {}, which the WIT world does not import",
                    interfaces.join(" or ")
                ));
            }
        }
        if !host.is_empty() {
            self.problem(format!(
                "{at}: an export of this world cannot declare the effects {}",
                host.join(", ")
            ));
        }
    }

    /// A handle. The Shiki type is the owner with its one field `handle`, or
    /// the type of that field. Another module can have a type with the same
    /// name and form, so only the declaration counts.
    fn handle(&mut self, at: &str, ty: Ref<'a>, wit: TypeRef, id: usize, own: bool) -> String {
        let (schema, outline) = (self.schema, self.outline);
        let name = schema.types[id].name.as_ref().expect("a named resource");
        let Some(k) = self.resources.iter().position(|r| r.wit == id) else {
            self.problem(format!(
                "{at}: no module of the program has the resource '{}'",
                name.name
            ));
            return "-".into();
        };
        let resource = &self.resources[k];
        let (declared, reference) = (resource.owner, resource.reference);
        let expected = match (own, declared, reference) {
            (true, Some(ty), _) | (false, _, Some(ty)) => outline.show(ty).to_owned(),
            (true, None, _) => resource.expected.clone(),
            (false, _, None) => format!("{}Ref", resource.expected),
        };
        // An owner with a wrong form has no reference that could match.
        let malformed = declared.is_some() && reference.is_none();
        if (own || !malformed) && Some(ty) != if own { declared } else { reference } {
            self.problem(format!(
                "{at}: Shiki type {} does not match WIT type {}, which is '{expected}' in Shiki",
                outline.show(ty),
                schema.show(wit)
            ));
            return "-".into();
        }
        if malformed {
            let owner = type_name(&name.name);
            self.problem(format!(
                "{at}: the owner of a resource must be 'pub affine struct {owner} {{ pub handle: {} }}'",
                borrowed_name(&name.name)
            ));
        }
        if let Ref::Id(id) = ty
            && let Shape::Record {
                public: false,
                name,
                ..
            } = &outline.types[id].shape
        {
            self.problem(format!(
                "{at}: Shiki type {name} is private; declare it with 'pub'"
            ));
        }
        self.rows
            .push(format!("{} {k}", if own { "own" } else { "borrow" }));
        (self.rows.len() - 1).to_string()
    }

    fn function(&mut self, f: &Declared<'a>, row: &FunctionRow) -> String {
        let at = format!("Shiki function '{}', WIT {}", f.name, row.key);
        self.limit = self.failures + MAX_FAILURES;
        if !f.public {
            self.problem(format!(
                "{at}: the function is private; declare it with 'pub fn'"
            ));
        }
        if f.generic {
            self.problem(format!("{at}: an export cannot have type parameters"));
        }
        // Stage 2 checks what such an export awaits (`component.qualified`).
        if self.wasi.is_empty() && (f.asynchronous || f.effects.contains(&"Async")) {
            self.problem(format!(
                "{at}: an export cannot be async or declare the effect Async, because the world imports no WASI interface"
            ));
        }
        self.effects(&at, f);
        let (values, signature) = self.values(&at, f, row, AbiVariant::GuestExport);
        format!(
            "fn {} {} {} {} {values}\n",
            f.key,
            row.key.canonical(),
            row.params_size,
            alignment(row, &signature),
        )
    }

    /// The generated function has the names and types of the WIT. Only a type
    /// of `wit_types` can differ.
    fn import(&mut self, f: &Declared<'a>, row: &FunctionRow) -> String {
        self.limit = self.failures + MAX_FAILURES;
        let at = format!("WIT {}", row.key);
        let (values, signature) = self.values(&at, f, row, AbiVariant::GuestImport);
        format!(
            "import {} {} {} {} {} {values}\n",
            imports::core_module(&row.key.item),
            f.key,
            row.key.function,
            row.params_size,
            alignment(row, &signature),
        )
    }

    /// The end of a row: whether the result needs a pointer, the result, the
    /// core result and parameters, and the offset and type of each parameter.
    fn values(
        &mut self,
        at: &str,
        f: &Declared<'a>,
        row: &FunctionRow,
        variant: AbiVariant,
    ) -> (String, WasmSignature) {
        if f.params.len() != row.params.len() {
            self.problem(format!(
                "{at}: the WIT has {} parameters, and the Shiki function has {}",
                row.params.len(),
                f.params.len()
            ));
        }
        let mut fields = String::new();
        for ((name, ty), field) in f.params.iter().zip(&row.params) {
            if self.full() {
                break;
            }
            let at = format!("{at}, parameter '{}'", field.name);
            let expected = ident(&field.name);
            if *name != "_" && *name != expected {
                self.problem(format!(
                    "{at}: the Shiki parameter is named '{name}', expected '{expected}'"
                ));
            }
            self.reported.clear();
            let item = self.ty(&at, *ty, field.ty);
            write!(fields, " {} {item}", field.offset).unwrap();
        }
        self.reported.clear();
        let result = self.optional(&format!("{at}, result"), f.result, row.result);
        if self.full() {
            // This line comes after the limit.
            self.problems
                .push(format!("{at}: there can be more differences"));
        }
        let signature = self.schema.signature(row, variant);
        let slots = signature
            .params
            .iter()
            .map(|s| slot(*s))
            .collect::<Vec<_>>();
        let values = format!(
            "{} {result} {} {}{fields}",
            signature.retptr,
            signature.results.first().map_or("-", |s| slot(*s)),
            if slots.is_empty() {
                "-".into()
            } else {
                slots.join(",")
            },
        );
        (values, signature)
    }

    fn mismatch(&mut self, at: &str, ty: Ref<'a>, wit: Option<TypeRef>) -> String {
        let wit = wit.map_or("no value".into(), |t| self.schema.show(t));
        self.problem(format!(
            "{at}: Shiki type {} does not match WIT type {wit}",
            self.outline.show(ty)
        ));
        "-".into()
    }

    /// `Unit` is a missing value in WIT.
    fn optional(&mut self, at: &str, ty: Ref<'a>, wit: Option<TypeRef>) -> String {
        match (ty, wit) {
            (Ref::Atom("Unit"), None) => "-".into(),
            (Ref::Atom("Unit"), Some(_)) | (_, None) => self.mismatch(at, ty, wit),
            (ty, Some(wit)) => self.ty(at, ty, wit),
        }
    }

    fn area(&self, wit: TypeRef) -> Area {
        match wit {
            TypeRef::Id(id) => {
                let row = &self.schema.types[id];
                let (tag, payload) = match &row.kind {
                    Kind::Option { payload, .. } | Kind::Result { payload, .. } => (1, *payload),
                    Kind::Variant {
                        tag_bytes, payload, ..
                    } => (*tag_bytes, *payload),
                    Kind::Enum { tag_bytes, .. } => (*tag_bytes, *tag_bytes),
                    _ => (0, 0),
                };
                (row.size, row.align, row.flat.unwrap_or(0), tag, payload)
            }
            // Only for a newtype, whose row has the area of its base type.
            TypeRef::Primitive(ty) => match ty {
                Type::Bool | Type::U8 | Type::S8 => (1, 1, 1, 0, 0),
                Type::U16 | Type::S16 => (2, 2, 1, 0, 0),
                Type::U64 | Type::S64 | Type::F64 => (8, 8, 1, 0, 0),
                Type::String => (8, 4, 2, 0, 0),
                _ => (4, 4, 1, 0, 0),
            },
        }
    }

    fn row(&mut self, area: Area, fields: impl IntoIterator<Item = (usize, String)>) -> String {
        let (size, align, width, tag, payload) = area;
        let mut row = format!("{size} {align} {width} {tag} {payload}");
        for (offset, item) in fields {
            write!(row, " {offset} {item}").unwrap();
        }
        self.rows.push(row);
        (self.rows.len() - 1).to_string()
    }

    /// The reference to a row for this pair of types, or an unusable one
    /// after a problem.
    fn ty(&mut self, at: &str, ty: Ref<'a>, wit: TypeRef) -> String {
        let key = (ty, format!("{wit:?}"));
        if let Some(done) = self.done.get(&key) {
            return done.clone();
        }
        if self.full() {
            self.failures += 1;
            return "-".into();
        }
        if !self.active.insert(key.clone()) {
            self.problem(format!(
                "{at}: Shiki type {} contains itself, and WIT has no recursive types",
                self.outline.show(ty)
            ));
            return "-".into();
        }
        let before = self.failures;
        let done = self.compare(at, ty, wit);
        self.active.remove(&key);
        // A pair that failed is compared again, because every use needs its
        // own message.
        if self.failures == before {
            self.done.insert(key, done.clone());
        }
        done
    }

    fn compare(&mut self, at: &str, ty: Ref<'a>, wit: TypeRef) -> String {
        let (schema, outline) = (self.schema, self.outline);
        let id = match ty {
            Ref::Id(id) => id,
            Ref::Atom(name) => {
                let expected = match name {
                    "Int" | "I64" => Type::S64,
                    "Bool" => Type::Bool,
                    "F64" => Type::F64,
                    "Char" => Type::Char,
                    "String" => Type::String,
                    // WIT has no narrower float than f32.
                    "F32" | "F16" | "BF16" => Type::F32,
                    "U8" => Type::U8,
                    "U16" => Type::U16,
                    "U32" => Type::U32,
                    "U64" => Type::U64,
                    "I8" => Type::S8,
                    "I16" => Type::S16,
                    "I32" => Type::S32,
                    // Two unsigned halves, see ADR 0330.
                    "I128" | "U128" => {
                        if let TypeRef::Id(id) = wit
                            && let Kind::Tuple(items) = &schema.types[id].kind
                            && let [(low, a), (high, b)] = items.as_slice()
                            && [a, b].iter().all(|t| **t == TypeRef::Primitive(Type::U64))
                        {
                            let halves = [(*low, "u64".into()), (*high, "u64".into())];
                            return self.row(self.area(wit), halves);
                        }
                        return self.mismatch(at, ty, Some(wit));
                    }
                    _ => return self.mismatch(at, ty, Some(wit)),
                };
                if wit != TypeRef::Primitive(expected) {
                    return self.mismatch(at, ty, Some(wit));
                }
                return format!("{expected:?}").to_ascii_lowercase();
            }
        };
        let kind = match wit {
            TypeRef::Id(id) => Some((id, &schema.types[id].kind)),
            TypeRef::Primitive(_) => None,
        };
        if let Some((_, handle @ (Kind::Own(r) | Kind::Borrow(r)))) = kind
            && let TypeRef::Id(r) = r
        {
            return self.handle(at, ty, wit, *r, matches!(handle, Kind::Own(_)));
        }
        let area = self.area(wit);
        match (&outline.types[id].shape, kind) {
            (Shape::Record { name, fields, .. }, _)
                if fields.len() == 1 && fields[0].0 == "@inner" =>
            {
                // A newtype is its base type, or the record of ADR 0330.
                if let Some((wit, Kind::Record(items))) = kind
                    && items.len() == 1
                    && items[0].name == "value"
                    && schema.types[wit]
                        .name
                        .as_ref()
                        .is_some_and(|n| type_name(&n.name) == *name)
                {
                    return self.nominal(at, ty, wit);
                }
                self.public(at, ty);
                let item = self.ty(&format!("{at}, value of {name}"), fields[0].2, wit);
                self.row((area.0, area.1, area.2, 0, 0), [(0, item)])
            }
            (Shape::Structural("list" | "set", parts), Some((_, Kind::List(item)))) => {
                let item = self.ty(at, parts[0], *item);
                self.row(area, [(0, item)])
            }
            (Shape::Structural("map", parts), Some((_, Kind::List(entry)))) => {
                if let TypeRef::Id(id) = entry
                    && let Kind::Tuple(items) = &schema.types[*id].kind
                    && let [(first, key), (second, value)] = items.as_slice()
                {
                    let key = self.ty(&format!("{at}, key"), parts[0], *key);
                    let value = self.ty(&format!("{at}, value"), parts[1], *value);
                    let entry = self.row(self.area(*entry), [(*first, key), (*second, value)]);
                    self.row(area, [(0, entry)])
                } else {
                    self.mismatch(at, ty, Some(wit))
                }
            }
            (Shape::Structural("option", parts), Some((_, Kind::Option { payload, some }))) => {
                let some = self.ty(at, parts[0], *some);
                self.row(area, [(*payload, "-".into()), (*payload, some)])
            }
            (Shape::Structural("result", parts), Some((_, Kind::Result { payload, ok, err }))) => {
                let ok = self.optional(&format!("{at}, ok value"), parts[0], *ok);
                let err = self.optional(&format!("{at}, error value"), parts[1], *err);
                self.row(area, [(*payload, ok), (*payload, err)])
            }
            (Shape::Structural("tuple", parts), Some((_, Kind::Tuple(items))))
                if parts.len() == items.len() =>
            {
                self.tuple(at, parts, items, area)
            }
            (Shape::Record { .. }, Some((id, Kind::Record(_))))
            | (Shape::Enum { .. }, Some((id, Kind::Variant { .. } | Kind::Enum { .. }))) => {
                self.nominal(at, ty, id)
            }
            (Shape::Structural("enumset", _), Some((id, Kind::Flags(_)))) => {
                self.nominal(at, ty, id)
            }
            (Shape::Enum { name, .. }, Some((_, Kind::Flags(_)))) => {
                self.problem(format!(
                    "{at}: Shiki type {name} does not match WIT type {}; WIT flags are 'EnumSet[{name}]' in Shiki",
                    schema.show(wit)
                ));
                "-".into()
            }
            _ => self.mismatch(at, ty, Some(wit)),
        }
    }

    fn tuple(
        &mut self,
        at: &str,
        parts: &[Ref<'a>],
        items: &[(usize, TypeRef)],
        area: Area,
    ) -> String {
        let mut fields = Vec::new();
        for (n, (part, (offset, item))) in parts.iter().zip(items).enumerate() {
            if self.full() {
                break;
            }
            fields.push((
                *offset,
                self.ty(&format!("{at}, element {}", n + 1), *part, *item),
            ));
        }
        self.row(area, fields)
    }

    /// Report a private type or field at the place where it crosses.
    fn public(&mut self, at: &str, ty: Ref<'a>) {
        let Ref::Id(id) = ty else { return };
        let (public, name, fields) = match &self.outline.types[id].shape {
            Shape::Record {
                public,
                name,
                fields,
                ..
            } => (*public, *name, fields.as_slice()),
            Shape::Enum { public, name, .. } => (*public, *name, &[][..]),
            _ => return,
        };
        if !public {
            self.problem(format!(
                "{at}: Shiki type {name} is private; declare it with 'pub'"
            ));
        }
        for (key, public, _) in fields {
            if self.full() {
                break;
            }
            if !public && *key != "@inner" {
                self.problem(format!(
                    "{at}: field '{name}.{key}' is private; declare it with 'pub'"
                ));
            }
        }
    }

    /// The type that has the name and the members of `ty`. For `EnumSet[E]`
    /// it is `E`.
    fn owner(&self, ty: Ref<'a>) -> Ref<'a> {
        if let Ref::Id(id) = ty
            && let Shape::Structural("enumset", parts) = &self.outline.types[id].shape
        {
            return parts[0];
        }
        ty
    }

    fn nominal(&mut self, at: &str, ty: Ref<'a>, id: usize) -> String {
        let (schema, outline) = (self.schema, self.outline);
        let wit = TypeRef::Id(id);
        let row = &schema.types[id];
        let Ref::Id(shape) = self.owner(ty) else {
            return self.mismatch(at, ty, Some(wit));
        };
        let shape = &outline.types[shape].shape;
        let (Shape::Record { name, .. } | Shape::Enum { name, .. }) = shape else {
            return self.mismatch(at, ty, Some(wit));
        };
        let expected = row.name.as_ref().map(|n| type_name(&n.name));
        if expected.as_deref() != Some(name) {
            let expected = expected.map_or(String::new(), |e| format!(", which is '{e}' in Shiki"));
            self.problem(format!(
                "{at}: Shiki type {} does not match WIT type {}{expected}",
                outline.show(ty),
                schema.show(wit)
            ));
            return "-".into();
        }
        if let Some(known) = self.named.insert(id, ty)
            && known != ty
        {
            self.named.insert(id, known);
            self.problem(format!(
                "{at}: WIT type '{}' already stands for Shiki type {}, and cannot also be {}",
                schema.show(wit),
                outline.show(known),
                outline.show(ty)
            ));
            return "-".into();
        }
        if self.reported.contains(&(ty, id)) {
            self.failures += 1;
            return "-".into();
        }
        let before = self.failures;
        self.public(at, self.owner(ty));
        let done = self.members(at, ty, id);
        if self.failures != before {
            self.reported.insert((ty, id));
        }
        done
    }

    /// The fields or cases of two types with the same name.
    fn members(&mut self, at: &str, ty: Ref<'a>, id: usize) -> String {
        let (schema, outline) = (self.schema, self.outline);
        let wit = TypeRef::Id(id);
        let row = &schema.types[id];
        let Ref::Id(shape) = self.owner(ty) else {
            return self.mismatch(at, ty, Some(wit));
        };
        let shape = &outline.types[shape].shape;
        let (Shape::Record { name, .. } | Shape::Enum { name, .. }) = shape else {
            return self.mismatch(at, ty, Some(wit));
        };
        let area = self.area(wit);
        match (shape, &row.kind) {
            (Shape::Record { fields, .. }, Kind::Record(items)) => {
                let key = |k: &'a str| if k == "@inner" { "value" } else { k };
                let mut members = Vec::new();
                for (k, _, ty) in fields {
                    if self.full() {
                        break;
                    }
                    let k = key(k);
                    match items.iter().find(|f| ident(&f.name) == k) {
                        Some(f) => members.push((
                            f.offset,
                            self.ty(&format!("{at}, field '{name}.{k}'"), *ty, f.ty),
                        )),
                        None => self.problem(format!(
                            "{at}: field '{name}.{k}' is not in WIT type {}",
                            schema.show(wit)
                        )),
                    }
                }
                for f in items {
                    if self.full() {
                        break;
                    }
                    if !fields.iter().any(|(k, _, _)| key(k) == ident(&f.name)) {
                        self.problem(format!(
                            "{at}: Shiki type {name} has no field '{}' for the WIT field '{}'",
                            ident(&f.name),
                            f.name
                        ));
                    }
                }
                self.row(area, members)
            }
            (Shape::Enum { cases, .. }, kind) => {
                if matches!(kind, Kind::Flags(_))
                    && let Some((tag, _)) = cases.iter().find(|(_, types)| !types.is_empty())
                {
                    self.problem(format!(
                        "{at}: EnumSet requires a unit-only enum; '{name}' has payload variant '{tag}'"
                    ));
                    return "-".into();
                }
                let labels: Vec<(&str, Option<TypeRef>)> = match kind {
                    Kind::Variant { cases, .. } => {
                        cases.iter().map(|c| (c.name.as_str(), c.ty)).collect()
                    }
                    Kind::Enum { cases, .. } | Kind::Flags(cases) => {
                        cases.iter().map(|c| (c.as_str(), None)).collect()
                    }
                    _ => return self.mismatch(at, ty, Some(wit)),
                };
                let found = labels.iter().map(|c| case_name(c.0)).collect::<Vec<_>>();
                let own = cases.iter().map(|c| c.0).collect::<Vec<_>>();
                // The order is the ABI value.
                if own != found {
                    self.problem(format!(
                        "{at}: Shiki type {name} has the cases {}, and WIT type {} needs {}",
                        own.join(", "),
                        schema.show(wit),
                        found.join(", ")
                    ));
                }
                if matches!(kind, Kind::Flags(_)) {
                    return self.row(area, []);
                }
                let mut members = Vec::new();
                for (tag, types) in cases {
                    if self.full() {
                        break;
                    }
                    let Some(i) = found.iter().position(|f| f == tag) else {
                        continue;
                    };
                    let payload = labels[i].1;
                    let at = format!("{at}, case '{name}.{tag}'");
                    let item = match types.as_slice() {
                        [] => self.optional(&at, Ref::Atom("Unit"), payload),
                        [ty] => match payload {
                            Some(item) => self.ty(&at, *ty, item),
                            None => self.mismatch(&at, *ty, None),
                        },
                        // Several values are one tuple in WIT.
                        types => match payload {
                            Some(TypeRef::Id(id)) if matches!(&schema.types[id].kind, Kind::Tuple(items) if items.len() == types.len()) =>
                            {
                                let Kind::Tuple(items) = &schema.types[id].kind else {
                                    unreachable!("checked by the guard")
                                };
                                self.tuple(&at, types, items, self.area(TypeRef::Id(id)))
                            }
                            _ => {
                                self.problem(format!(
                                    "{at}: the Shiki case has {} values, which do not match WIT type {}",
                                    types.len(),
                                    payload.map_or("no value".into(), |t| schema.show(t))
                                ));
                                "-".into()
                            }
                        },
                    };
                    members.push((area.4, item));
                }
                self.row(area, members)
            }
            _ => self.mismatch(at, ty, Some(wit)),
        }
    }
}

/// The build of one Stage 2 process. The WIT is read once, so the bytes that
/// were hashed are also the ones that are matched and embedded.
struct Session {
    contract: Contract,
    /// `None` if the cache is disabled.
    key: Option<String>,
    cached: Option<String>,
}

thread_local! {
    static SESSION: std::cell::RefCell<Option<Session>> = const { std::cell::RefCell::new(None) };
}

fn pairs<'a>(fields: &[&'a str]) -> Vec<(&'a str, &'a str)> {
    fields
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[a, b]| (*a, *b))
        .collect()
}

pub struct Failure {
    /// The finished report for standard error.
    pub text: String,
    /// The same as one JSON diagnostic, for the route trace.
    pub trace: String,
}

impl Failure {
    fn new(problems: &[Problem], files: &[(&str, &str)], json: bool) -> Self {
        Self {
            text: report(problems, files, json),
            trace: report(problems, files, true),
        }
    }
}

/// The host calls of `compiler/cli.shiki`, in this order:
///
/// * `open WIT WORLD JSON ROOT POLICY` gives the names of the modules that can
///   implement an interface as one line, then the path and the source of each
///   generated module.
/// * `sources JSON (KEY PATH SOURCE)…` checks the imports of the program and
///   gives `hit` or `miss`.
/// * `link JSON OUTLINE (PATH SOURCE)…` gives the layout rows.
/// * `publish JSON OUT HEX` writes the component. `HEX` is empty after a hit.
pub fn service(args: &[&str]) -> Result<String, Failure> {
    let malformed = || {
        Failure::new(
            &[Problem::wit(None, "malformed WIT request".into())],
            &[],
            false,
        )
    };
    match args {
        ["open", wit, world, json, root, policy] => {
            let world = (!world.is_empty()).then_some(*world);
            let policy = (!policy.is_empty()).then_some(*policy);
            let contract = Contract::open(wit, world, Path::new(root), policy)
                .map_err(|p| Failure::new(&p, &[], *json == "true"))?;
            let modules = contract.modules().collect::<Vec<_>>().join(" ");
            let mut fields = vec![modules.as_str()];
            for (path, source) in contract.sources() {
                fields.extend([path.as_str(), source.as_str()]);
            }
            let fields = fields.join("\0");
            SESSION.set(Some(Session {
                contract,
                key: None,
                cached: None,
            }));
            Ok(fields)
        }
        ["sources", json, files @ ..] => SESSION.with_borrow_mut(|session| {
            let session = session.as_mut().ok_or_else(malformed)?;
            let files = files.as_chunks::<3>().0;
            let keyed = files.iter().map(|[key, _, source]| (*key, *source));
            let keyed = keyed.collect::<Vec<_>>();
            session.contract.check(&keyed).map_err(|p| {
                let shown = files.iter().map(|[_, path, source]| (*path, *source));
                Failure::new(&p, &shown.collect::<Vec<_>>(), *json == "true")
            })?;
            let mut parts = vec!["library"];
            parts.extend(keyed.iter().flat_map(|(key, source)| [*key, *source]));
            // The policy is embedded, so another one is another component.
            let policy = session.contract.policy_key();
            let mut options = vec!["component"];
            if !session.contract.wasi.is_empty() {
                options.extend(policy.iter().map(String::as_str));
            }
            session.key = crate::incremental::key(&parts).and_then(|source| {
                crate::incremental::wit_key(&source, session.contract.schema(), &options)
            });
            session.cached = session.key.as_deref().and_then(crate::incremental::read);
            if let Some(key) = &session.key {
                crate::incremental::trace("component", key, session.cached.is_some());
            }
            let hit = session.cached.is_some();
            Ok(if hit { "hit" } else { "miss" }.into())
        }),
        ["link", json, outline, files @ ..] => SESSION.with_borrow(|session| {
            let session = session.as_ref().ok_or_else(malformed)?;
            let linked = session.contract.link(outline);
            linked.map_err(|p| Failure::new(&p, &pairs(files), *json == "true"))
        }),
        ["publish", json, out, hex] => {
            let session = SESSION.take().ok_or_else(malformed)?;
            let json = *json == "true";
            let code = session.cached.as_deref().unwrap_or(hex);
            let printed = session
                .contract
                .publish(out, code, json)
                .map_err(|p| Failure::new(&p, &[], json))?;
            if session.cached.is_none()
                && let Some(key) = &session.key
            {
                let _ = crate::incremental::save(key, code);
            }
            Ok(printed)
        }
        _ => Err(malformed()),
    }
}

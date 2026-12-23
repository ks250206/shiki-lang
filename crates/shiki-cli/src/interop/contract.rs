//! WIT-first libraries (ADR 0364, #673). A contract is one world of a WIT
//! package. `compiler/component.shiki` sends every candidate function with
//! its checked types, and this module matches them by name and type. Both the
//! Stage 2 driver and a source checkout use it, so no build relies on names
//! alone.
//!
//! The result is the row format of [`super::layout`]. A row here belongs to a
//! pair of a Shiki type and a WIT type, and its members are in Shiki order. A
//! record can therefore declare its fields in another order than the WIT.
use super::{Direction, FunctionRow, Item, Kind, Limits, Schema, TypeRef, slot};
use crate::lines::line_column;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use shiki_interpreter::wit_schema::{self, case_name, ident, type_name};
use shiki_syntax::{Diagnostic, Span};
use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write,
    io,
    path::Path,
};
use wit_parser::{Type, abi::AbiVariant};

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
    /// `list`, `set`, `map`, `option`, `result` or `tuple`.
    Structural(&'a str, Vec<Ref<'a>>),
    Record {
        public: bool,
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
    /// The path of every import of the entry module, and the number of the
    /// module if a WIT interface could need it. The entry is not listed.
    imports: Vec<(&'a str, usize)>,
    functions: Vec<Declared<'a>>,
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
                        "record" => {
                            let (public, name) = (next()? == "1", next()?);
                            let mut fields = Vec::new();
                            while let Some(key) = next() {
                                fields.push((key, next()? == "1", Ref::parse(next()?)));
                            }
                            Shape::Record {
                                public,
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
            && out.types.iter().all(|t| match &t.shape {
                Shape::Structural(_, parts) => parts.iter().all(known),
                Shape::Record { fields, .. } => fields.iter().all(|f| known(&f.2)),
                Shape::Enum { cases, .. } => cases.iter().all(|c| c.1.iter().all(known)),
                Shape::Other => true,
            });
        complete.then_some(out)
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
}

impl Contract {
    pub fn open(path: &str, world: Option<&str>) -> Result<Self, Vec<Problem>> {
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
        let modules = schema.modules(Direction::Export).map_err(resolved)?;
        Ok(Self { schema, modules })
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
            outline: &outline,
            named: HashMap::new(),
            done: HashMap::new(),
            rows: Vec::new(),
            problems: Vec::new(),
        };
        let mut rows = String::new();
        let mut implemented = HashMap::new();
        for row in &schema.functions {
            let Some((module, shown)) = homes.get(&row.key.item) else {
                continue;
            };
            let name = ident(&row.key.function);
            implemented.insert((*module, name.clone()), ());
            let Some(f) = functions.get(&(*module, name.as_str())) else {
                problems.push(Problem::wit(
                    row.location.clone(),
                    format!(
                        "no Shiki function implements the WIT {}; expected 'pub fn {name}' in {shown}",
                        row.key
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
                if f.public && !implemented.contains_key(&(*module, f.name.to_owned())) {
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
        for f in &schema.functions {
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
        let segment = |path: &str| path.rsplit(['.', '/']).next().unwrap_or(path).to_owned();
        for (item, name) in &self.modules {
            let found = outline
                .imports
                .iter()
                .filter(|(path, _)| segment(path) == *name)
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
                    let mut message = format!(
                        "the entry module imports no module '{name}' to implement the WIT export '{item}' with {}",
                        functions
                            .iter()
                            .map(|f| format!("'{}'", f.key.function))
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                    if let Item::Interface(id) = item {
                        let short = short_name(id);
                        // The other interfaces that the short name could mean.
                        let expected = self
                            .modules
                            .iter()
                            .filter(|(i, _)| match i {
                                Item::Interface(id) => short_name(id) == short,
                                Item::Inline(n) => ident(n) == short,
                                Item::World => false,
                            })
                            .map(|(_, name)| format!("'{name}'"))
                            .collect::<Vec<_>>();
                        let used = outline.imports.iter().any(|(p, _)| segment(p) == short);
                        if short != *name && used {
                            write!(
                                message,
                                "; module '{short}' is ambiguous here, expected {}",
                                expected.join(" and ")
                            )
                            .unwrap();
                        }
                    }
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

    /// The canonical names of the exported functions.
    fn exports(&self) -> Vec<String> {
        let functions = self.schema.functions.iter();
        functions.map(|f| f.key.canonical()).collect()
    }

    /// Encode, validate and write the component. The result is the text for
    /// standard output.
    pub fn publish(&self, out: &str, hex: &str, json: bool) -> io::Result<String> {
        let path = Path::new(out);
        super::super::check_output(path)?;
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("wit"))
        {
            return Err(io::Error::other("refusing to overwrite a WIT file"));
        }
        let (_, component) = super::encode(&self.schema, hex)?;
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

/// `kv` for `acme:store/kv@1.2.0`.
fn short_name(id: &str) -> String {
    let path = id.split('@').next().unwrap_or(id);
    ident(path.rsplit('/').next().unwrap_or(path))
}

/// What a world can contain and this version cannot build.
fn unsupported(schema: &Schema) -> Vec<Problem> {
    let mut problems = Vec::new();
    for f in &schema.functions {
        if f.key.direction == Direction::Import {
            problems.push(Problem::wit(
                f.location.clone(),
                format!(
                    "unsupported WIT {}: a component cannot call imported functions yet (#675, #677; WASI: #680)",
                    f.key
                ),
            ));
        }
    }
    for row in &schema.types {
        let (what, issue) = match &row.kind {
            Kind::Flags(_) => ("flags", "#672"),
            Kind::Resource => ("resource", "#679"),
            _ => continue,
        };
        // An alias such as `type a = r` repeats the row of its target.
        let name = row.name.as_ref().map_or(String::new(), |n| format!(" {n}"));
        problems.push(Problem::wit(
            row.location.clone(),
            format!("unsupported WIT {what}{name} ({issue})"),
        ));
    }
    problems.dedup();
    problems
}

struct Linker<'a> {
    schema: &'a Schema,
    outline: &'a Outline<'a>,
    /// One WIT type stands for one Shiki type in the whole build.
    named: HashMap<usize, Ref<'a>>,
    /// The reference to the row of each pair, so a difference inside a type
    /// is reported at its first use only.
    done: HashMap<(Ref<'a>, String), String>,
    rows: Vec<String>,
    /// Of the current function.
    problems: Vec<String>,
}

/// Size, alignment, flat values, discriminant bytes and payload offset.
type Area = (usize, usize, usize, usize, usize);

impl<'a> Linker<'a> {
    fn function(&mut self, f: &Declared<'a>, row: &FunctionRow) -> String {
        let at = format!("Shiki function '{}', WIT {}", f.name, row.key);
        if !f.public {
            self.problems.push(format!(
                "{at}: the function is private; declare it with 'pub fn'"
            ));
        }
        if f.generic {
            self.problems
                .push(format!("{at}: an export cannot have type parameters"));
        }
        if f.asynchronous || f.effects.contains(&"Async") {
            self.problems.push(format!(
                "{at}: an export cannot be async or declare the effect Async, because the world imports no WASI interface"
            ));
        }
        // ADR 0364, section 4. Host effects need a WASI import of the world.
        let host = f
            .effects
            .iter()
            .filter(|e| !["Async", "Unsafe"].contains(e));
        let host = host.copied().collect::<Vec<_>>();
        if !host.is_empty() {
            self.problems.push(format!(
                "{at}: an export of this world cannot declare the effects {}",
                host.join(", ")
            ));
        }
        if f.params.len() != row.params.len() {
            self.problems.push(format!(
                "{at}: the WIT has {} parameters, and the Shiki function has {}",
                row.params.len(),
                f.params.len()
            ));
        }
        let mut fields = String::new();
        for ((name, ty), field) in f.params.iter().zip(&row.params) {
            let at = format!("{at}, parameter '{}'", field.name);
            let expected = ident(&field.name);
            // `_x` marks an unused parameter `x`.
            if *name != "_" && *name != expected && name.strip_prefix('_') != Some(&expected) {
                self.problems.push(format!(
                    "{at}: the Shiki parameter is named '{name}', expected '{expected}'"
                ));
            }
            let item = self.ty(&at, *ty, field.ty);
            write!(fields, " {} {item}", field.offset).unwrap();
        }
        let result = self.optional(&format!("{at}, result"), f.result, row.result);
        let signature = self.schema.signature(row, AbiVariant::GuestExport);
        let slots = signature
            .params
            .iter()
            .map(|s| slot(*s))
            .collect::<Vec<_>>();
        format!(
            "fn {} {} {} {} {} {result} {} {}{fields}\n",
            f.key,
            row.key.canonical(),
            row.params_size,
            if signature.indirect_params {
                row.params_align
            } else {
                0
            },
            signature.retptr,
            signature.results.first().map_or("-", |s| slot(*s)),
            if slots.is_empty() {
                "-".into()
            } else {
                slots.join(",")
            },
        )
    }

    fn mismatch(&mut self, at: &str, ty: Ref<'a>, wit: Option<TypeRef>) -> String {
        let wit = wit.map_or("no value".into(), |t| self.schema.show(t));
        self.problems.push(format!(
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
        let done = self.compare(at, ty, wit);
        self.done.insert(key, done.clone());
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
            } => (*public, *name, fields.as_slice()),
            Shape::Enum { public, name, .. } => (*public, *name, &[][..]),
            _ => return,
        };
        if !public {
            self.problems.push(format!(
                "{at}: Shiki type {name} is private; declare it with 'pub'"
            ));
        }
        for (key, public, _) in fields {
            if !public && *key != "@inner" {
                self.problems.push(format!(
                    "{at}: field '{name}.{key}' is private; declare it with 'pub'"
                ));
            }
        }
    }

    fn nominal(&mut self, at: &str, ty: Ref<'a>, id: usize) -> String {
        let (schema, outline) = (self.schema, self.outline);
        let wit = TypeRef::Id(id);
        let row = &schema.types[id];
        let Ref::Id(shape) = ty else {
            return self.mismatch(at, ty, Some(wit));
        };
        let shape = &outline.types[shape].shape;
        let (Shape::Record { name, .. } | Shape::Enum { name, .. }) = shape else {
            return self.mismatch(at, ty, Some(wit));
        };
        let expected = row.name.as_ref().map(|n| type_name(&n.name));
        if expected.as_deref() != Some(name) {
            self.mismatch(at, ty, Some(wit));
            if let Some(expected) = expected {
                let last = self.problems.last_mut().expect("just added");
                write!(last, ", which is '{expected}' in Shiki").unwrap();
            }
            return "-".into();
        }
        if let Some(known) = self.named.insert(id, ty)
            && known != ty
        {
            self.named.insert(id, known);
            self.problems.push(format!(
                "{at}: WIT type '{}' already stands for Shiki type {}, and cannot also be {}",
                schema.show(wit),
                outline.show(known),
                outline.show(ty)
            ));
            return "-".into();
        }
        self.public(at, ty);
        let area = self.area(wit);
        match (shape, &row.kind) {
            (Shape::Record { fields, .. }, Kind::Record(items)) => {
                let key = |k: &'a str| if k == "@inner" { "value" } else { k };
                let mut members = Vec::new();
                for (k, _, ty) in fields {
                    let k = key(k);
                    match items.iter().find(|f| ident(&f.name) == k) {
                        Some(f) => members.push((
                            f.offset,
                            self.ty(&format!("{at}, field '{name}.{k}'"), *ty, f.ty),
                        )),
                        None => self.problems.push(format!(
                            "{at}: field '{name}.{k}' is not in WIT type {}",
                            schema.show(wit)
                        )),
                    }
                }
                for f in items {
                    if !fields.iter().any(|(k, _, _)| key(k) == ident(&f.name)) {
                        self.problems.push(format!(
                            "{at}: Shiki type {name} has no field '{}' for the WIT field '{}'",
                            ident(&f.name),
                            f.name
                        ));
                    }
                }
                self.row(area, members)
            }
            (Shape::Enum { cases, .. }, kind) => {
                let labels: Vec<(&str, Option<TypeRef>)> = match kind {
                    Kind::Variant { cases, .. } => {
                        cases.iter().map(|c| (c.name.as_str(), c.ty)).collect()
                    }
                    Kind::Enum { cases, .. } => cases.iter().map(|c| (c.as_str(), None)).collect(),
                    _ => return self.mismatch(at, ty, Some(wit)),
                };
                let found = labels.iter().map(|c| case_name(c.0)).collect::<Vec<_>>();
                let own = cases.iter().map(|c| c.0).collect::<Vec<_>>();
                // The order is the ABI value.
                if own != found {
                    self.problems.push(format!(
                        "{at}: Shiki type {name} has the cases {}, and WIT type {} needs {}",
                        own.join(", "),
                        schema.show(wit),
                        found.join(", ")
                    ));
                }
                let mut members = Vec::new();
                for (tag, types) in cases {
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
                                self.problems.push(format!(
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

/// The host calls of `compiler/cli.shiki`, in this order:
///
/// * `open WIT WORLD JSON (MODULE SOURCE)…` gives `hit` or `miss`, then the
///   module names that can implement an interface.
/// * `link JSON OUTLINE (PATH SOURCE)…` gives the layout rows.
/// * `publish JSON OUT HEX` writes the component. `HEX` is empty after a hit.
///
/// The error is the finished report for standard error.
pub fn service(args: &[&str]) -> Result<String, String> {
    let malformed = || "error[SHK-B001]: malformed WIT request\n".to_owned();
    match args {
        ["open", wit, world, json, sources @ ..] => {
            let world = (!world.is_empty()).then_some(*world);
            let contract =
                Contract::open(wit, world).map_err(|p| report(&p, &[], *json == "true"))?;
            let source = crate::incremental::key(&[&["library"], sources].concat());
            let key = source.and_then(|source| {
                crate::incremental::wit_key(&source, contract.schema(), &["component"])
            });
            let cached = key.as_deref().and_then(crate::incremental::read);
            if let Some(key) = &key {
                crate::incremental::trace("component", key, cached.is_some());
            }
            let first = if cached.is_some() { "hit" } else { "miss" };
            let lines = std::iter::once(first).chain(contract.modules());
            let lines = lines.collect::<Vec<_>>().join("\n");
            SESSION.set(Some(Session {
                contract,
                key,
                cached,
            }));
            Ok(lines)
        }
        ["link", json, outline, files @ ..] => SESSION.with_borrow(|session| {
            let session = session.as_ref().ok_or_else(malformed)?;
            let linked = session.contract.link(outline);
            linked.map_err(|p| report(&p, &pairs(files), *json == "true"))
        }),
        ["publish", json, out, hex] => {
            let session = SESSION.take().ok_or_else(malformed)?;
            let json = *json == "true";
            let code = session.cached.as_deref().unwrap_or(hex);
            let printed = session
                .contract
                .publish(out, code, json)
                .map_err(|e| report(&[Problem::output(&e)], &[], json))?;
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

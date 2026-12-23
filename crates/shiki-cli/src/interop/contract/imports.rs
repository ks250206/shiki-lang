//! The typed imports of a contract (ADR 0364, sections 2 and 4, #675). Each
//! imported interface becomes a virtual module of ordinary Shiki source, whose
//! functions declare the effect `Unsafe` and panic. Both frontends check calls
//! against it without knowing about WIT, and `component.generate` replaces the
//! bodies with import wrappers.
use super::{Direction, FunctionRow, Item, Kind, Problem, Schema, TypeRef};
use crate::{imports::parse_imports, lines::line_column};
use shiki_interpreter::wit_schema::{Alias, ident, type_name};
use shiki_syntax::{Kind as Token, Span};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    io,
    path::{Path, PathBuf},
};
use wit_parser::{Type, abi::AbiVariant};

/// Everything below this name belongs to the contract.
pub const PREFIX: &str = "wit.";
/// The optional module that refines named types of imported interfaces.
const REFINED: &str = "wit_types";
/// Its name in a generated module. No WIT name gives `__`, so it differs from
/// every function there, such as `wit-types`. It does not begin with `_`,
/// because the compiler does not resolve a type behind such an alias.
const ALIAS: &str = "shiki__wit_types";

/// The Shiki module of every imported item, also of interfaces without
/// functions, which have no source.
pub fn modules(schema: &Schema) -> Result<BTreeMap<Item, String>, super::wit_schema::Error> {
    let mut modules = schema.modules(Direction::Import)?;
    if rows(schema).any(|f| f.key.item == Item::World) {
        modules.insert(Item::World, format!("{PREFIX}world"));
    }
    Ok(modules)
}

pub fn rows(schema: &Schema) -> impl Iterator<Item = &FunctionRow> {
    let functions = schema.functions.iter();
    functions.filter(|f| f.key.direction == Direction::Import)
}

/// The Core module name of an import. The Canonical ABI reserves `$root` for
/// functions of the world itself.
pub fn core_module(item: &Item) -> &str {
    match item {
        Item::World => "$root",
        Item::Interface(name) | Item::Inline(name) => name,
    }
}

fn is_wasi(interface: &str) -> bool {
    interface.starts_with("wasi:")
}

fn scalar(ty: TypeRef) -> Option<&'static str> {
    let TypeRef::Primitive(ty) = ty else {
        return None;
    };
    Some(match ty {
        Type::Bool => "Bool",
        Type::Char => "Char",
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
        Type::String | Type::ErrorContext | Type::Id(_) => return None,
    })
}

/// The issue that brings a type that is not a scalar to imports.
fn issue(schema: &Schema, ty: TypeRef) -> &'static str {
    let TypeRef::Id(id) = ty else { return "#677" };
    let kind = &schema.types[id].kind;
    match kind {
        Kind::Resource | Kind::Own(_) | Kind::Borrow(_) => "#679",
        Kind::Flags(_) => "#672",
        _ => {
            let parts = kind.children();
            let mut issues = parts.iter().map(|ty| issue(schema, *ty));
            issues.find(|issue| *issue != "#677").unwrap_or("#677")
        }
    }
}

/// Imports that this version cannot call. The world is rejected even if the
/// program does not use them, so none is ever dropped without a message.
pub fn unsupported(schema: &Schema) -> Vec<Problem> {
    let mut problems = Vec::new();
    for f in rows(schema) {
        let mut report = |location: &Option<String>, text: String| {
            let location = location.clone().or_else(|| f.location.clone());
            let message = format!("unsupported WIT {}: {text}", f.key);
            problems.push(Problem::wit(location, message));
        };
        if matches!(&f.key.item, Item::Interface(id) if is_wasi(id)) {
            report(
                &None,
                "WASI interfaces supply standard operations and are not callable (#680)".into(),
            );
            continue;
        }
        // The resource itself is reported as a type.
        if f.resource.is_some() {
            continue;
        }
        let (params, result) = schema.aliases(f);
        let mut plain = true;
        let mut check = |what: String, at: &Option<String>, ty: TypeRef, aliases: &[Alias]| {
            let wasi = aliases.iter().find_map(|a| {
                let interface = a.interface.as_deref().filter(|id| is_wasi(id))?;
                Some((&a.name, interface))
            });
            if let Some((name, interface)) = wasi {
                plain = false;
                report(
                    at,
                    format!(
                        "{what} has the type '{name}' of {interface}, which only standard operations can use (#680)"
                    ),
                );
            } else if scalar(ty).is_none() {
                plain = false;
                report(
                    at,
                    format!(
                        "{what} has the type {}, and an import can only exchange numbers, bool and char yet ({})",
                        schema.show(ty),
                        issue(schema, ty)
                    ),
                );
            }
        };
        for (p, aliases) in f.params.iter().zip(&params) {
            check(
                format!("parameter '{}'", p.name),
                &p.location,
                p.ty,
                aliases,
            );
        }
        if let Some(ty) = f.result {
            check("the result".into(), &None, ty, &result);
        }
        let own = |name: &str| f.params.iter().any(|p| ident(&p.name) == name);
        if own(&ident(&f.key.function)) && (own("panic") || declares(schema, &f.key.item, "panic"))
        {
            report(
                &None,
                "a parameter with the name of the function cannot appear beside the name 'panic'"
                    .into(),
            );
        }
        let signature = schema.signature(f, AbiVariant::GuestImport);
        if plain && (signature.indirect_params || signature.retptr) {
            report(
                &None,
                format!(
                    "its {} parameters do not fit in 16 flat values (#677)",
                    f.params.len()
                ),
            );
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
        let mut found = files
            .iter()
            .filter(|(key, _)| key.split('\0').next() == Some(REFINED));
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

type Declared = BTreeMap<String, Option<Problem>>;
/// The text of every module, and the refinements that it can refer to.
type Generated = (BTreeMap<String, String>, Option<Refinements>);

/// The types that `wit_types.shiki` declares, each with an error if it is
/// private.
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
        types.insert(name_text, private);
    }
    Ok(Some((Refinements { path, text }, types)))
}

fn declares(schema: &Schema, item: &Item, name: &str) -> bool {
    rows(schema).any(|f| f.key.item == *item && ident(&f.key.function) == name)
}

/// The source of each module that has functions, by its path. A local file at
/// such a path helps an editor, and must have the same text.
pub fn sources(
    schema: &Schema,
    modules: &BTreeMap<Item, String>,
    root: &Path,
) -> Result<Generated, Vec<Problem>> {
    let mut sources = BTreeMap::new();
    let found = if rows(schema).next().is_some() {
        refinements(root)?
    } else {
        None
    };
    let (own, mut refined) = found.unzip();
    let refined = refined.get_or_insert_default();
    let mut problems = Vec::new();
    for (item, module) in modules {
        let mut aliases = BTreeSet::new();
        let mut shown = |ty: TypeRef, chain: &[Alias]| {
            // The last alias is the original definition. A renamed `use` keeps
            // its identity.
            let name = chain.last().map(|alias| type_name(&alias.name));
            if let Some(name) = name
                && let Some(private) = refined.get_mut(&name)
            {
                problems.extend(private.take());
                aliases.insert(name.clone());
                return name;
            }
            scalar(ty)
                .expect("an import without scalars is unsupported")
                .to_owned()
        };
        let mut functions = String::new();
        for f in rows(schema).filter(|f| f.key.item == *item) {
            let (params, result) = schema.aliases(f);
            let name = ident(&f.key.function);
            let names = f.params.iter().map(|p| ident(&p.name));
            let names = names.collect::<Vec<_>>();
            // The body has the type of every result, and is never executed.
            // The WIT can hide the name that it needs.
            let hidden = |name: &str| names.iter().any(|n| n == name);
            let body = if !hidden("panic") && !declares(schema, item, "panic") {
                "panic(\"import\")".into()
            } else {
                format!("{name}({})", names.join(", "))
            };
            let params = f.params.iter().zip(&params);
            let params = params
                .map(|(p, chain)| format!("{}: {}", ident(&p.name), shown(p.ty, chain)))
                .collect::<Vec<_>>();
            let result = f.result.map_or("Unit".into(), |ty| shown(ty, &result));
            writeln!(
                functions,
                "pub fn {}({}) -> {result} effects {{ Unsafe }} {{ {body} }}",
                name,
                params.join(", ")
            )
            .unwrap();
        }
        if functions.is_empty() {
            continue;
        }
        let mut text = format!(
            "// Generated from the WIT world {}. Do not edit.\nmodule {module}\n\n",
            schema.world
        );
        if !aliases.is_empty() {
            writeln!(text, "import {REFINED} as {ALIAS}\n").unwrap();
            for name in &aliases {
                writeln!(text, "pub type {name} = {ALIAS}.{name}").unwrap();
            }
            text.push('\n');
        }
        text.push_str(&functions);
        stale(root, module, &text, &mut problems);
        sources.insert(module.clone(), text);
    }
    if problems.is_empty() {
        Ok((sources, own))
    } else {
        Err(problems)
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
pub fn missing(schema: &Schema, modules: &BTreeMap<Item, String>, module: &str) -> String {
    if module.starts_with("wit.wasi.") {
        return "WASI interfaces are not callable modules; use a standard operation such as Clock or Random (#680)".into();
    }
    if let Some((item, _)) = modules.iter().find(|(_, name)| *name == module) {
        return format!(
            "the imported WIT interface '{item}' has no functions, and its types are not available yet (#677)"
        );
    }
    let callable = rows(schema)
        .map(|f| format!("'{}'", modules[&f.key.item]))
        .collect::<BTreeSet<_>>();
    let world = &schema.world;
    if callable.is_empty() {
        return format!("WIT world '{world}' imports no functions");
    }
    let callable = callable.into_iter().collect::<Vec<_>>().join(", ");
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
                missing(schema, modules, &import.path)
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

//! Each cell is a checked, parameterless function. Edges are resolved symbols, not text matches.
use super::*;
use std::collections::BTreeSet;
#[cfg(not(target_family = "wasm"))]
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Notebook {
    cache: HashMap<String, Cached>,
    definitions: Vec<String>,
    modules: BTreeMap<String, String>,
}

struct Cached {
    source: String,
    aliases: BTreeMap<String, String>,
    value: Value,
}

fn changed_modules(
    previous: &BTreeMap<String, String>,
    current: &BTreeMap<String, String>,
    loaded: &BTreeSet<String>,
) -> Fallible<BTreeSet<String>> {
    // Follow reverse import edges once. Comparing only the text of the module
    // called directly by a cell would miss changes in its own dependencies.
    let mut clients = BTreeMap::<String, Vec<&String>>::new();
    let mut dirty = Vec::new();
    for name in loaded {
        let source = &current[name];
        if previous.get(name) != Some(source) {
            dirty.push(name);
        }
        for import in parse_imports(source)? {
            clients.entry(import.path).or_default().push(name);
        }
    }
    let mut changed = BTreeSet::new();
    while let Some(name) = dirty.pop() {
        if changed.insert(name.clone())
            && let Some(users) = clients.get(name)
        {
            dirty.extend(users);
        }
    }
    Ok(changed)
}
pub struct Cell {
    pub name: String,
    pub ty: String,
    pub dependencies: BTreeSet<String>,
    pub state: &'static str,
    pub requires_approval: bool,
    pub output: String,
    pub value: Option<String>,
}

struct Output(Vec<u8>);
impl Write for Output {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        if self.0.len() + b.len() > 65536 {
            return Err(std::io::Error::other("cell output exceeds 64 KiB"));
        }
        self.0.extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Notebook {
    pub fn update(&mut self, src: &str, approved: &BTreeSet<String>) -> Fallible<Vec<Cell>> {
        self.update_with_modules(src, BTreeMap::new(), approved)
    }

    /// Explicit module snapshots only. The notebook never opens a path.
    pub fn update_with_modules(
        &mut self,
        src: &str,
        modules: BTreeMap<String, String>,
        approved: &BTreeSet<String>,
    ) -> Fallible<Vec<Cell>> {
        use crate::Ty;
        let problem = |s, m| Diagnostic::new("SHK-N005", s, m);
        if modules.len() > 128 || modules.keys().any(|name| name.starts_with("std.")) {
            return Err(problem(
                Span::default(),
                "expected up to 128 non-standard modules",
            ));
        }
        // Keep alias bindings in the cache key: "import b as m" can replace
        // "import a as m" without changing the text of m.calculate().
        let imports = parse_imports(src)?
            .into_iter()
            .map(|i| (i.alias.text, i.path))
            .collect::<BTreeMap<_, _>>();
        let mut loaded = BTreeSet::new();
        let program = shiki_syntax::load_package(
            src,
            |_, path| (0, path.to_owned()),
            |_, path, _| {
                if path == "std.plot" {
                    return Ok(standard_module(path).unwrap().to_owned());
                }
                let text = modules.get(path).ok_or(std::io::ErrorKind::NotFound)?;
                loaded.insert(path.to_owned());
                Ok(text.clone())
            },
        )?;
        // Only entry-file functions are cells. Linked library declarations
        // follow them, and may contain other kinds of declarations.
        let count = program
            .functions
            .iter()
            .take_while(|f| f.name.span.file == 0)
            .count();
        if program.structs.iter().any(|s| s.name.span.file == 0)
            || program.enums.iter().any(|e| e.name.span.file == 0)
            || program.traits.iter().any(|t| t.name.span.file == 0)
            || program.impls.iter().any(|i| i.target.span.file == 0)
            || count > 128
        {
            return Err(problem(
                Span::default(),
                "notebooks support up to 128 function cells only",
            ));
        }
        // Top-level type aliases and macros can alter a cell's value or
        // result type without changing its text (including folded macros).
        let definitions: Vec<_> = program
            .cst
            .children
            .iter()
            .filter_map(|item| {
                if let Element::Node(node) = item
                    && matches!(node.kind, "Macro" | "TypeAlias" | "Effect")
                {
                    Some(node.text(src))
                } else {
                    None
                }
            })
            .collect();
        let checked = crate::check(&program)?;
        let dirty = changed_modules(&self.modules, &modules, &loaded)?;
        // A module can influence local macro definitions even after
        // comptime erased the call inside a cell. Include the binding and
        // invalidate when the module or one of its dependencies changes.
        let same_definitions = self.definitions == definitions;
        let bindings = |source: &str| -> Fallible<BTreeMap<String, String>> {
            Ok(lex(source)?
                .into_iter()
                .filter_map(|token| token.identifier(source))
                .filter_map(|name| imports.get_key_value(&name))
                .map(|(alias, path)| (alias.clone(), path.clone()))
                .collect())
        };
        let mut shared = BTreeMap::new();
        for definition in &definitions {
            shared.extend(bindings(definition)?);
        }
        let funcs = &program.functions[..count];
        let display = |name: &str| name.strip_prefix("@::").unwrap_or(name).to_owned();
        let mut pending = BTreeMap::new();
        let mut edges = HashMap::new();
        for f in funcs {
            let name = &f.name.text;
            let result = &checked.globals.functions[name].result;
            if f.test
                || !f.params.is_empty()
                || !f.generics.is_empty()
                || f.effects.labels.iter().any(|e| e != "Console")
                || !matches!(
                    result,
                    Ty::Int
                        | Ty::Unit
                        | Ty::Fixed(_)
                        | Ty::Narrow(_)
                        | Ty::F64
                        | Ty::String
                        | Ty::Char
                        | Ty::Bool
                        | Ty::Numeric(_)
                )
            {
                return Err(problem(
                    f.name.span,
                    "expected a nullary scalar or scientific cell with at most Console",
                ));
            }
            let deps = funcs
                .iter()
                .filter(|g| {
                    checked.references(g.name.span).iter().any(|s| {
                        s.file == 0 && s.start >= f.name.span.start && s.end <= f.body.span.end
                    })
                })
                .map(|g| g.name.text.clone())
                .collect::<BTreeSet<_>>();
            pending.insert(name.clone(), deps.clone());
            edges.insert(name.clone(), deps);
        }
        if approved
            .iter()
            .any(|n| !pending.keys().any(|key| display(key) == *n))
        {
            return Err(problem(Span::default(), "unknown cell approval"));
        }
        // Reject cycles before running even approved effects.
        let mut order = vec![];
        while !pending.is_empty() {
            let Some((name, _)) = pending.iter().find(|(_, deps)| deps.is_empty()) else {
                return Err(problem(Span::default(), "cyclic cell dependency"));
            };
            let name = name.clone();
            pending.remove(&name);
            for deps in pending.values_mut() {
                deps.remove(&name);
            }
            order.push(name);
        }
        let mut rows = vec![];
        let mut values = Scope::new();
        let mut next = HashMap::new();
        let mut changed = BTreeSet::new();
        #[cfg(not(target_family = "wasm"))]
        let policy = crate::Policy::default();
        for name in order {
            let sig = &checked.globals.functions[&name];
            let f = sig.function;
            let source = &src[f.name.span.start..f.body.span.end];
            let deps = edges.remove(&name).unwrap();
            // Alias identifiers cannot be shadowed. Conservatively include
            // type names and constructors too, ignoring comments and strings.
            let mut aliases = shared.clone();
            aliases.extend(bindings(source)?);
            let cached = self.cache.get(&name).filter(|old| {
                same_definitions
                    && old.source == source
                    && old.aliases == aliases
                    && !aliases.values().any(|path| dirty.contains(path))
                    && deps.is_disjoint(&changed)
            });
            let mut out = Output(vec![]);
            let pure = f.effects.is_empty();
            let (state, value) = if deps.iter().any(|n| !values.contains_key(n)) {
                ("blocked", None)
            } else if !pure && !approved.contains(&display(&name)) {
                ("approval_required", None)
            } else if let Some(old) = cached {
                ("cached", Some(old.value.clone()))
            } else {
                changed.insert(name.clone());
                let mut vm = Vm {
                    globals: &checked.globals,
                    captures: &checked.captures,
                    #[cfg(not(target_family = "wasm"))]
                    policy: &policy,
                    cells: Some(&values),
                    depth: 0,
                    expr_depth: 0,
                    #[cfg(not(target_family = "wasm"))]
                    visit_ticks: 0,
                    console: vec![],
                    handlers: vec![],
                    measures: vec![],
                    numeric_cache: std::collections::HashMap::new(),
                    out: &mut out,
                    #[cfg(not(target_family = "wasm"))]
                    control: crate::host::Control {
                        deadlines: vec![crate::host::Deadline::new(
                            Instant::now() + Duration::from_secs(2),
                        )],
                        ..Default::default()
                    },
                };
                ("computed", Some(vm.invoke(f, vec![])?))
            };
            if let Some(v) = &value {
                values.insert(name.clone(), v.clone());
                if pure {
                    next.insert(
                        name.clone(),
                        Cached {
                            source: source.to_owned(),
                            aliases,
                            value: v.clone(),
                        },
                    );
                }
            }
            rows.push(Cell {
                name: display(&name),
                ty: sig.result.to_string(),
                dependencies: deps.iter().map(|n| display(n)).collect(),
                state,
                requires_approval: !pure,
                output: String::from_utf8_lossy(&out.0).into_owned(),
                value: value.map(|v| v.to_string()),
            });
        }
        self.definitions = definitions;
        self.modules = modules;
        self.cache = next;
        Ok(rows)
    }
}

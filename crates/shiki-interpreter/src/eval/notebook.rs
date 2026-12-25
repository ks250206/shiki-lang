//! Each cell is a checked, parameterless function. Edges are resolved symbols, not text matches.
use super::*;
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::BTreeSet;
#[cfg(not(target_family = "wasm"))]
use std::time::{Duration, Instant};

/// Function cells per notebook (ADR 0101). Each cell still runs under its
/// own deadline and output cap, so the bound limits one update's work.
pub const MAX_CELLS: usize = 4096;
/// Content-addressed results kept across updates, evicted least recently used.
const CACHE_ENTRIES: usize = 4096;
const CACHE_BYTES: usize = 64 * 1024 * 1024;
/// Distinct widgets recorded for one cell.
const CELL_WIDGETS: usize = 64;
const WIDGET_TEXT: usize = 4096;

// Host access is still decided by the Policy; an approved effect annotation
// only lets the cell run. File and network operations are asynchronous, so
// a cell may be `async`; C calls stay outside notebooks.
#[cfg(not(target_family = "wasm"))]
const CELL_EFFECTS: &[&str] = &[
    "Async",
    "Console",
    "Clock",
    "Random",
    "FileSystem",
    "Network",
    "Environment",
    "Serial",
    "Database",
    "Process",
    "LLM",
    "State",
];
#[cfg(target_family = "wasm")]
const CELL_EFFECTS: &[&str] = &["Console", "State"];

#[derive(Default)]
pub struct Notebook {
    /// Pure cells only: the value is a function of the key, so any earlier
    /// result with the same key is still correct.
    cache: HashMap<[u8; 32], Cached>,
    /// The last run of each approved effectful cell. It reflects the world
    /// at that moment, so only an identical, most recent run may reuse it.
    effects: HashMap<String, ([u8; 32], Cached)>,
    clock: u64,
    bytes: usize,
    hits: u64,
    misses: u64,
}

struct Cached {
    value: Value,
    output: String,
    widgets: Vec<Widget>,
    bytes: usize,
    used: u64,
}

/// A value chosen for a widget, or a widget's default.
#[derive(Clone, Debug, PartialEq)]
pub enum WidgetInput {
    Int(i64),
    F64(f64),
    Text(String),
    Bool(bool),
}

impl WidgetInput {
    fn value(&self) -> Value {
        Value::Lit(match self {
            Self::Int(n) => Literal::Int(*n),
            Self::F64(x) => Literal::Float(*x),
            Self::Text(s) => Literal::String(s.clone().into()),
            Self::Bool(b) => Literal::Bool(*b),
        })
    }
}

/// A `std.ui` control called by a cell, identified by the cell and its label.
#[derive(Clone, Debug, PartialEq)]
pub struct Widget {
    pub kind: &'static str,
    pub label: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub options: Vec<String>,
    pub default: WidgetInput,
    pub value: WidgetInput,
    /// Exact slider bounds; `min` and `max` are their display form.
    pub bounds: Option<(i64, i64)>,
}

impl Widget {
    /// Whether a browser value fits this control's kind, range and options.
    pub fn accepts(&self, input: &WidgetInput) -> bool {
        let within = |x: f64| self.min.is_none_or(|m| x >= m) && self.max.is_none_or(|m| x <= m);
        match (self.kind, input) {
            ("slider", WidgetInput::Int(n)) => {
                self.bounds.is_some_and(|(lo, hi)| lo <= *n && *n <= hi)
            }
            ("integer", WidgetInput::Int(_)) => true,
            ("range" | "number", WidgetInput::F64(x)) => x.is_finite() && within(*x),
            ("text", WidgetInput::Text(s)) => s.len() <= WIDGET_TEXT,
            ("select", WidgetInput::Text(s)) => self.options.contains(s),
            ("checkbox", WidgetInput::Bool(_)) => true,
            _ => false,
        }
    }
}

/// Widget bindings of the cell being evaluated.
pub(super) struct Widgets {
    overrides: BTreeMap<String, WidgetInput>,
    found: Vec<Widget>,
}

impl Widgets {
    /// Record a `std.ui` call and return the bound value, if any. Without a
    /// valid binding the function body runs and returns its default.
    pub(super) fn bind(&mut self, function: &str, args: &[Value]) -> Option<Value> {
        let text = |v: &Value| match v {
            Value::Lit(Literal::String(s)) => Some(s.as_str().to_owned()),
            _ => None,
        };
        let int = |v: &Value| match v {
            Value::Lit(Literal::Int(n)) => Some(*n),
            _ => None,
        };
        let real = |v: &Value| match v {
            Value::Lit(Literal::Float(x)) => Some(*x),
            _ => None,
        };
        let mut bounds = None;
        // A control with an empty or non-finite range is not offered; the
        // call then simply returns its default.
        let (kind, min, max, step, options, default) = match (function, args) {
            ("slider", [_, low, high, value]) => {
                let (low, high) = (int(low)?, int(high)?);
                if low > high {
                    return None;
                }
                bounds = Some((low, high));
                let default = WidgetInput::Int(int(value)?);
                (
                    "slider",
                    Some(low as f64),
                    Some(high as f64),
                    Some(1.0),
                    vec![],
                    default,
                )
            }
            ("range", [_, low, high, step, value]) => {
                let (low, high, step) = (real(low)?, real(high)?, real(step)?);
                if !(low.is_finite() && high.is_finite() && step.is_finite())
                    || low > high
                    || step <= 0.0
                {
                    return None;
                }
                let default = WidgetInput::F64(real(value)?);
                ("range", Some(low), Some(high), Some(step), vec![], default)
            }
            ("number", [_, value]) => ("number", None, None, None, vec![], {
                WidgetInput::F64(real(value)?)
            }),
            ("integer", [_, value]) => ("integer", None, None, None, vec![], {
                WidgetInput::Int(int(value)?)
            }),
            ("text", [_, value]) => ("text", None, None, None, vec![], {
                WidgetInput::Text(text(value)?)
            }),
            ("select", [_, Value::Array(items, _), value]) => {
                let options = (0..items.len().min(256))
                    .map(|i| text(&items.item(i)))
                    .collect::<Option<Vec<_>>>()?;
                ("select", None, None, None, options, {
                    WidgetInput::Text(text(value)?)
                })
            }
            ("checkbox", [_, Value::Lit(Literal::Bool(b))]) => {
                ("checkbox", None, None, None, vec![], WidgetInput::Bool(*b))
            }
            _ => return None,
        };
        let label = text(&args[0])?;
        let mut widget = Widget {
            kind,
            label: label.chars().take(256).collect(),
            min,
            max,
            step,
            options,
            value: default.clone(),
            default,
            bounds,
        };
        let bound = self
            .overrides
            .get(&widget.label)
            .filter(|input| widget.accepts(input))
            .cloned();
        if let Some(input) = &bound {
            widget.value = input.clone();
        }
        if self.found.len() < CELL_WIDGETS && !self.found.iter().any(|w| w.label == widget.label) {
            self.found.push(widget);
        }
        bound.map(|input| input.value())
    }
}

/// How one notebook update runs. The defaults match `shiki notebook FILE`.
pub struct Options<'a> {
    /// Explicit module snapshots only. The notebook never opens a path.
    pub modules: BTreeMap<String, String>,
    /// Cells whose declared effects may run during this update.
    pub approved: BTreeSet<String>,
    /// Host grants for approved cells. Without one every host call is denied.
    pub policy: Option<&'a crate::Policy>,
    /// Browser values by cell name and widget label.
    pub widgets: BTreeMap<String, BTreeMap<String, WidgetInput>>,
    /// Report a failing cell and block its dependents instead of failing the update.
    pub isolate_errors: bool,
    /// Wall-clock limit for each evaluated cell.
    pub timeout_ms: u64,
    /// Reuse the result and output of an approved effectful cell when its
    /// last run had the same key, as an interactive session does between
    /// explicit runs. A run without reuse still records the new result.
    pub reuse_effects: bool,
    /// Identifies the Policy (for example a digest of its file). It is part
    /// of an effectful cell's key, so a different Policy never reuses a run.
    pub policy_fingerprint: Vec<u8>,
}

impl Default for Options<'_> {
    fn default() -> Self {
        Self {
            modules: BTreeMap::new(),
            approved: BTreeSet::new(),
            policy: None,
            widgets: BTreeMap::new(),
            isolate_errors: false,
            timeout_ms: 2000,
            reuse_effects: false,
            policy_fingerprint: vec![],
        }
    }
}

/// Cache counters since the notebook was created.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub entries: usize,
    pub bytes: usize,
}

/// A hash of each loaded module together with everything it imports.
fn module_digests(
    modules: &BTreeMap<String, String>,
    loaded: &BTreeSet<String>,
) -> Fallible<BTreeMap<String, [u8; 32]>> {
    let mut imports = BTreeMap::new();
    for name in loaded {
        let paths = parse_imports(&modules[name])?
            .into_iter()
            .map(|i| i.path)
            .filter(|p| loaded.contains(p))
            .collect::<BTreeSet<_>>();
        imports.insert(name.clone(), paths);
    }
    let mut digests = BTreeMap::new();
    for name in loaded {
        let mut closure = BTreeSet::new();
        let mut todo = vec![name.clone()];
        while let Some(next) = todo.pop() {
            if closure.insert(next.clone()) {
                todo.extend(imports[&next].iter().cloned());
            }
        }
        let mut hash = Sha256::new();
        for member in &closure {
            put(&mut hash, member.as_bytes());
            put(&mut hash, modules[member].as_bytes());
        }
        digests.insert(name.clone(), hash.finalize().into());
    }
    Ok(digests)
}

fn put(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

pub struct Cell {
    pub name: String,
    pub ty: String,
    pub dependencies: BTreeSet<String>,
    pub state: &'static str,
    pub requires_approval: bool,
    pub output: String,
    pub value: Option<String>,
    /// `std.ui` controls the cell called, in call order.
    pub widgets: Vec<Widget>,
    /// The failure of an `error` cell when errors are isolated.
    pub error: Option<String>,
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
        self.run(
            src,
            Options {
                modules,
                approved: approved.clone(),
                ..Default::default()
            },
        )
    }

    pub fn cache_stats(&self) -> CacheStats {
        CacheStats {
            hits: self.hits,
            misses: self.misses,
            entries: self.cache.len(),
            bytes: self.bytes,
        }
    }

    fn remember(&mut self, key: [u8; 32], entry: (Value, String, Vec<Widget>), bytes: usize) {
        self.clock += 1;
        let (value, output, widgets) = entry;
        if let Some(old) = self.cache.insert(
            key,
            Cached {
                value,
                output,
                widgets,
                bytes,
                used: self.clock,
            },
        ) {
            self.bytes -= old.bytes;
        }
        self.bytes += bytes;
        while self.cache.len() > CACHE_ENTRIES || self.bytes > CACHE_BYTES {
            let Some(oldest) = self
                .cache
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(key, _)| *key)
            else {
                break;
            };
            let entry = self.cache.remove(&oldest).unwrap();
            self.bytes -= entry.bytes;
        }
    }

    /// Check the notebook, then evaluate each cell whose content-addressed
    /// key (its source, the definitions and modules it can see, its widget
    /// bindings and the values of the cells it calls) has no cached result.
    pub fn run(&mut self, src: &str, opts: Options<'_>) -> Fallible<Vec<Cell>> {
        use crate::Ty;
        let problem = |s, m: &str| Diagnostic::new("SHK-N005", s, m);
        let modules = &opts.modules;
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
        let mut program = shiki_syntax::load_package(
            src,
            |_, path| (0, path.to_owned()),
            |_, path, _| {
                if let Some(text) = crate::standard_module(path) {
                    return Ok(text.to_owned());
                }
                let text = modules.get(path).ok_or(std::io::ErrorKind::NotFound)?;
                loaded.insert(path.to_owned());
                Ok(text.clone())
            },
        )?;
        crate::c_import::prepare(&mut program);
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
            || count > MAX_CELLS
        {
            return Err(problem(
                Span::default(),
                &format!("notebooks support up to {MAX_CELLS} function cells only"),
            ));
        }
        // Top-level constants, type aliases, effects, and macros can alter a
        // cell's value or result type without changing its text (including
        // folded macros and substituted constants).
        let definitions: Vec<_> = program
            .cst
            .children
            .iter()
            .filter_map(|item| {
                if let Element::Node(node) = item
                    && matches!(node.kind, "Macro" | "TypeAlias" | "Effect" | "Const")
                {
                    Some(node.text(src))
                } else {
                    None
                }
            })
            .collect();
        let checked = crate::check(&program)?;
        let digests = module_digests(modules, &loaded)?;
        let bindings = |source: &str| -> Fallible<BTreeMap<String, String>> {
            Ok(lex(source)?
                .into_iter()
                .filter_map(|token| token.identifier(source))
                .filter_map(|name| imports.get_key_value(&name))
                .map(|(alias, path)| (alias.clone(), path.clone()))
                .collect())
        };
        // A module can influence local macro definitions even after
        // comptime erased the call inside a cell, so their bindings count too.
        let mut shared = BTreeMap::new();
        for definition in &definitions {
            shared.extend(bindings(definition)?);
        }
        let funcs = &program.functions[..count];
        let display = |name: &str| name.strip_prefix("@::").unwrap_or(name).to_owned();
        // Keep structured results as values so dependent cells can use
        // match and ? without losing the original Ok/Err or Some/None.
        fn displayable(ty: &Ty) -> bool {
            match ty {
                Ty::Int
                | Ty::Unit
                | Ty::Fixed(_)
                | Ty::Narrow(_)
                | Ty::F64
                | Ty::String
                | Ty::Char
                | Ty::Bool
                | Ty::Numeric(_) => true,
                Ty::Result(ok, err) => displayable(ok) && displayable(err),
                Ty::Option(t) | Ty::Array(t) => displayable(t),
                Ty::Named(name, items) if name == shiki_syntax::TUPLE => {
                    items.iter().all(displayable)
                }
                _ => false,
            }
        }
        let mut pending = BTreeMap::new();
        let mut edges = HashMap::new();
        for f in funcs {
            let name = &f.name.text;
            let result = &checked.globals.functions[name].result;
            if f.test
                || !f.params.is_empty()
                || !f.generics.is_empty()
                || f.effects
                    .labels
                    .iter()
                    .any(|e| !CELL_EFFECTS.contains(&e.as_str()))
                || !displayable(result)
            {
                return Err(problem(
                    f.name.span,
                    if cfg!(target_family = "wasm") {
                        "expected a parameterless cell returning a scalar, scientific value, tuple, Array, Option or Result with at most Console"
                    } else {
                        "expected a parameterless cell returning a scalar, scientific value, tuple, Array, Option or Result without Unsafe or custom effects"
                    },
                ));
            }
            edges.insert(name.clone(), BTreeSet::new());
        }
        // Resolve all dependencies in one pass over the checked bindings.
        let by_span = funcs
            .iter()
            .map(|f| (f.name.span, &f.name.text))
            .collect::<HashMap<_, _>>();
        let mut ranges = funcs
            .iter()
            .map(|f| (f.name.span.start, f.body.span.end, &f.name.text))
            .collect::<Vec<_>>();
        ranges.sort_unstable();
        for (site, target) in checked.resolved_bindings() {
            if site.file != 0 || site == target {
                continue;
            }
            if let Some(&g) = by_span.get(&target) {
                let at = ranges.partition_point(|r| r.0 <= site.start);
                if let Some(&(_, end, f)) = at.checked_sub(1).map(|i| &ranges[i])
                    && site.end <= end
                {
                    edges.get_mut(f).unwrap().insert(g.clone());
                }
            }
        }
        // Preserve alphabetical tie breaking without scanning every remaining
        // cell after each step. Reject cycles before any approved effect runs.
        let mut ready = BTreeSet::new();
        let mut dependents = HashMap::<&String, Vec<&String>>::new();
        for (name, deps) in &edges {
            pending.insert(name, deps.len());
            if deps.is_empty() {
                ready.insert(name.clone());
            }
            for dep in deps {
                dependents.entry(dep).or_default().push(name);
            }
        }
        if !opts.approved.is_empty() {
            let names = edges
                .keys()
                .map(|key| display(key))
                .collect::<BTreeSet<_>>();
            if opts.approved.iter().any(|n| !names.contains(n)) {
                return Err(problem(Span::default(), "unknown cell approval"));
            }
        }
        let mut order = Vec::with_capacity(count);
        while let Some(name) = ready.pop_first() {
            if let Some(users) = dependents.get(&name) {
                for user in users {
                    let remaining = pending.get_mut(*user).unwrap();
                    *remaining -= 1;
                    if *remaining == 0 {
                        ready.insert((*user).clone());
                    }
                }
            }
            order.push(name);
        }
        if order.len() != count {
            return Err(problem(Span::default(), "cyclic cell dependency"));
        }
        let mut rows = vec![];
        let mut values = Scope::new();
        let mut shown = HashMap::<String, String>::new();
        #[cfg(not(target_family = "wasm"))]
        let fallback = crate::Policy::default();
        #[cfg(not(target_family = "wasm"))]
        let policy = opts.policy.unwrap_or(&fallback);
        #[cfg(target_family = "wasm")]
        let _ = opts.policy;
        let definitions_text = definitions.join("\u{0}");
        let mut seen = BTreeSet::new();
        for name in order {
            let sig = &checked.globals.functions[&name];
            let f = sig.function;
            let source = &src[f.name.span.start..f.body.span.end];
            let deps = edges.remove(&name).unwrap();
            // Alias identifiers cannot be shadowed. Conservatively include
            // type names and constructors too, ignoring comments and strings.
            let mut aliases = shared.clone();
            aliases.extend(bindings(source)?);
            let overrides = opts
                .widgets
                .get(&display(&name))
                .cloned()
                .unwrap_or_default();
            // Async alone grants no host access, so an `async` cell that
            // only awaits other cells is cached and needs no approval.
            let pure = f.effects.tail.is_none() && f.effects.labels.iter().all(|e| e == "Async");
            let key = {
                let mut hash = Sha256::new();
                put(&mut hash, source.as_bytes());
                put(&mut hash, definitions_text.as_bytes());
                for (alias, path) in &aliases {
                    put(&mut hash, alias.as_bytes());
                    put(&mut hash, path.as_bytes());
                    put(&mut hash, digests.get(path).map_or(&[][..], |d| &d[..]));
                }
                for dep in &deps {
                    put(&mut hash, dep.as_bytes());
                    put(
                        &mut hash,
                        checked.globals.functions[dep].result.to_string().as_bytes(),
                    );
                    put(&mut hash, shown.get(dep).map_or("", |s| s).as_bytes());
                }
                for (label, input) in &overrides {
                    put(&mut hash, label.as_bytes());
                    put(&mut hash, format!("{input:?}").as_bytes());
                }
                // An effectful result also depends on the grants it ran under.
                if !pure {
                    put(&mut hash, b"policy");
                    put(&mut hash, &opts.policy_fingerprint);
                }
                <[u8; 32]>::from(hash.finalize())
            };
            let mut out = Output(vec![]);
            seen.insert(name.clone());
            let mut widgets = vec![];
            let mut error = None;
            let hit = if pure {
                self.cache.get_mut(&key)
            } else {
                self.effects
                    .get_mut(&name)
                    .filter(|(last, _)| opts.reuse_effects && *last == key)
                    .map(|(_, entry)| entry)
            };
            let (state, value) = if deps.iter().any(|n| !values.contains_key(n)) {
                ("blocked", None)
            } else if !pure && !opts.approved.contains(&display(&name)) {
                ("approval_required", None)
            } else if let Some(hit) = hit {
                self.clock += 1;
                hit.used = self.clock;
                self.hits += 1;
                widgets = hit.widgets.clone();
                out.0 = hit.output.clone().into_bytes();
                ("cached", Some(hit.value.clone()))
            } else {
                self.misses += 1;
                let frame = RefCell::new(Widgets {
                    overrides,
                    found: vec![],
                });
                let mut vm = Vm {
                    globals: &checked.globals,
                    types: &checked.types,
                    captures: &checked.captures,
                    #[cfg(not(target_family = "wasm"))]
                    policy,
                    cells: Some(&values),
                    widgets: Some(&frame),
                    depth: 0,
                    expr_depth: 0,
                    console: vec![],
                    #[cfg(not(target_family = "wasm"))]
                    capture_stderr: false,
                    handlers: vec![],
                    measures: vec![],
                    numeric_cache: Default::default(),
                    constants: Default::default(),
                    resolved: Default::default(),
                    owners: Default::default(),
                    envs: Vec::new(),
                    fuel: None,
                    call_stack: Vec::new(),
                    out: &mut out,
                    #[cfg(not(target_family = "wasm"))]
                    control: crate::host::Control {
                        deadlines: vec![crate::host::Deadline::new(
                            Instant::now() + Duration::from_millis(opts.timeout_ms.max(1)),
                        )],
                        ..Default::default()
                    },
                };
                let result = vm.invoke(f, vec![]);
                widgets = frame.into_inner().found;
                match result {
                    Ok(v) => ("computed", Some(v)),
                    Err(e) if opts.isolate_errors => {
                        error = Some(format!("{}: {}", e.code, e.message));
                        ("error", None)
                    }
                    Err(e) => {
                        self.effects.remove(&name);
                        return Err(e);
                    }
                }
            };
            let text = value.as_ref().map(|v| v.to_string());
            if let (Some(v), Some(t)) = (&value, &text) {
                values.insert(name.clone(), v.clone());
                shown.insert(name.clone(), t.clone());
            }
            match (&value, &text, state) {
                (Some(v), Some(t), "computed") => {
                    let output = String::from_utf8_lossy(&out.0).into_owned();
                    let entry = (v.clone(), output, widgets.clone());
                    if pure {
                        let bytes = t.len() + source.len() + entry.1.len();
                        self.remember(key, entry, bytes);
                    } else {
                        // Always the latest run, forced or not.
                        let (value, output, widgets) = entry;
                        let cached = Cached {
                            value,
                            output,
                            widgets,
                            bytes: 0,
                            used: self.clock,
                        };
                        self.effects.insert(name.clone(), (key, cached));
                    }
                }
                (_, _, "cached") => {}
                // Blocked, unapproved or failed: nothing may be reused later.
                _ => {
                    self.effects.remove(&name);
                }
            }
            rows.push(Cell {
                name: display(&name),
                ty: sig.result.to_string(),
                dependencies: deps.iter().map(|n| display(n)).collect(),
                state,
                requires_approval: !pure,
                output: String::from_utf8_lossy(&out.0).into_owned(),
                value: text,
                widgets,
                error,
            });
        }
        self.effects.retain(|name, _| seen.contains(name));
        Ok(rows)
    }
}

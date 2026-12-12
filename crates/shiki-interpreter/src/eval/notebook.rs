//! Each cell is a checked, parameterless function. Edges are resolved symbols, not text matches.
use super::*;
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Notebook {
    cache: HashMap<String, (String, Value)>,
}
pub struct Cell {
    pub name: String,
    pub ty: String,
    pub dependencies: BTreeSet<String>,
    pub state: &'static str,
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
        use crate::Ty;
        let problem = |s, m| Diagnostic::new("SHK-N005", s, m);
        let program = parse(src)?;
        if program.imports.iter().any(|i| i.path != "std.plot")
            || !program.structs.is_empty()
            || !program.enums.is_empty()
            || !program.traits.is_empty()
            || !program.impls.is_empty()
            || program.functions.len() > 128
        {
            return Err(problem(
                Span::default(),
                "notebooks support up to 128 function cells only",
            ));
        }
        let count = program.functions.len();
        // Notebook inputs have no filesystem access. Only the embedded plotting
        // module is allowed, and only entry functions form cells and cache keys.
        let linked = !program.imports.is_empty();
        let program = if linked {
            shiki_syntax::load(src, |_, _| Err(std::io::ErrorKind::NotFound.into()))?
        } else {
            program
        };
        let checked = crate::check(&program)?;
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
                || f.effects.iter().any(|e| e != "Console")
                || !matches!(
                    result,
                    Ty::Int
                        | Ty::Unit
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
        let policy = crate::Policy::default();
        for name in order {
            let sig = &checked.globals.functions[&name];
            let f = sig.function;
            let source = &src[f.name.span.start..f.body.span.end];
            let deps = edges.remove(&name).unwrap();
            let cached = self
                .cache
                .get(&name)
                .filter(|(s, _)| s == source && deps.is_disjoint(&changed));
            let mut out = Output(vec![]);
            let pure = f.effects.is_empty();
            let (state, value) = if deps.iter().any(|n| !values.contains_key(n)) {
                ("blocked", None)
            } else if !pure && !approved.contains(&display(&name)) {
                ("approval_required", None)
            } else if let Some((_, v)) = cached {
                ("cached", Some(v.clone()))
            } else {
                changed.insert(name.clone());
                let mut vm = Vm {
                    globals: &checked.globals,
                    captures: &checked.captures,
                    policy: &policy,
                    cells: Some(&values),
                    depth: 0,
                    measures: vec![],
                    out: &mut out,
                    control: crate::host::Control {
                        deadline: Some(Instant::now() + Duration::from_secs(2)),
                        ..Default::default()
                    },
                };
                ("computed", Some(vm.invoke(f, vec![])?))
            };
            if let Some(v) = &value {
                values.insert(name.clone(), v.clone());
                if pure {
                    next.insert(name.clone(), (source.to_owned(), v.clone()));
                }
            }
            rows.push(Cell {
                name: display(&name),
                ty: sig.result.to_string(),
                dependencies: deps.iter().map(|n| display(n)).collect(),
                state,
                output: String::from_utf8_lossy(&out.0).into_owned(),
                value: value.map(|v| v.to_string()),
            });
        }
        self.cache = next;
        Ok(rows)
    }
}

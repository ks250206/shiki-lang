//! Checks and hints of ADR 0359 around the frozen checker (ADR 0310).
//!
//! `sorted_desc`, `group_by` and `to_map` have generic signatures. Their
//! element and key requirements are checked here on the inferred types.
use crate::{Checked, Ty};
use shiki_syntax::{Diagnostic, Expr, ExprKind, Function, Name, PatKind, Pattern, Program, Span};

const MAP_LOOP: &str =
    "; a for loop over a map yields only its keys; use .iter() for (key, value) pairs";

pub(crate) fn functions(p: &Program) -> impl Iterator<Item = &Function> {
    p.functions
        .iter()
        .chain(p.impls.iter().flat_map(|i| &i.methods))
        .chain(
            p.traits
                .iter()
                .chain(&p.templates)
                .flat_map(|t| &t.defaults),
        )
}

impl Checked<'_> {
    fn requirement(&self, f: &Function, base: &Expr, name: &Name, e: &Expr) -> Option<Diagnostic> {
        let receiver = self.type_at(base.span)?;
        match (receiver, name.text.as_str()) {
            (Ty::Array(t), "sorted_desc") if !self.globals.ordered(t, &f.bounds) => {
                Some(Diagnostic::new(
                    "SHK-T001",
                    name.span,
                    format!(
                        "{t} does not implement Ord, which 'sorted_desc' needs to compare its elements"
                    ),
                ))
            }
            (Ty::Array(_) | Ty::Iterator(_), "group_by") | (Ty::Iterator(_), "to_map") => {
                let Some(Ty::Map(key, _)) = self.type_at(e.span) else {
                    return None;
                };
                self.globals.check_key(key, &f.bounds, name.span).err()
            }
            _ => None,
        }
    }

    /// Violations of the element and key requirements, in source order.
    pub(crate) fn check_methods(&self) -> Vec<Diagnostic> {
        let mut errors = vec![];
        for f in functions(self.program) {
            for root in std::iter::once(&f.body)
                .chain(&f.requires)
                .chain(&f.ensures)
                .chain(&f.decreases)
            {
                root.any(&mut |e| {
                    if let ExprKind::Method(base, name, _) = &e.kind
                        && let Some(mut d) = self.requirement(f, base, name, e)
                    {
                        d.span = self.program.origin(d.span);
                        errors.push(d);
                    }
                    false
                });
            }
        }
        errors.sort_by_key(|d| d.span);
        errors.dedup_by_key(|d| d.span);
        errors
    }
}

fn pair(p: &Pattern) -> bool {
    matches!(&p.kind, PatKind::Variant(n, fields) if n.text == shiki_syntax::TUPLE && fields.len() == 2)
}

/// Visit the source expression of every `for (k, v) in items` whose pattern
/// is at one of `sites`.
fn pair_loops(program: &mut Program, sites: &[Span], visit: &mut impl FnMut(&Pattern, &mut Expr)) {
    let defaults = program.traits.iter_mut().chain(&mut program.templates);
    for f in program
        .functions
        .iter_mut()
        .chain(program.impls.iter_mut().flat_map(|i| &mut i.methods))
        .chain(defaults.flat_map(|t| &mut t.defaults))
    {
        crate::simd::walk(&mut f.body, &mut |e| {
            if let ExprKind::For(pattern, items, ..) = &mut e.kind
                && pair(pattern)
                && sites.contains(&pattern.span)
            {
                visit(pattern, items);
            }
        });
    }
}

/// Add a hint to the type error of `for (k, v) in m` on a `Map` or
/// `EnumMap`. The frozen checker does not report the type of `m`, so check
/// again with `m.entries()` in its place. The errors that this removes are the
/// ones the hint fixes. No other built-in type has that method; when the
/// program declares one itself, the type of `m` in a program without other
/// errors decides.
pub fn explain_map_loops(program: &mut Program, errors: &mut [Diagnostic]) {
    let mut sites: Vec<Span> = errors
        .iter()
        .filter(|d| d.code == "SHK-T001")
        .map(|d| d.span)
        .collect();
    if sites.is_empty() {
        return;
    }
    // Linking can qualify the name of a method.
    let entries = |name: &Name| name.text.rsplit(['.', ':', '@']).next() == Some("entries");
    let declared = functions(program).any(|f| entries(&f.name))
        || program
            .traits
            .iter()
            .any(|t| t.methods.iter().any(|m| entries(&m.name)));
    let mut loops = vec![];
    pair_loops(program, &sites, &mut |pattern, items| {
        loops.push((pattern.span, items.span));
        let unit = Expr {
            span: items.span,
            kind: ExprKind::Return(None),
        };
        let source = std::mem::replace(items, unit);
        let source_span = source.span;
        // `source` keeps its span for itself, so that its type can be read.
        items.span.start = items.span.end;
        items.kind = ExprKind::Method(
            Box::new(source),
            Name {
                text: "entries".into(),
                span: source_span,
                public: false,
            },
            vec![],
        );
    });
    if loops.is_empty() {
        return;
    }
    let map = |checked: &Checked<'_>, items: Span| {
        matches!(checked.type_at(items), Some(Ty::Map(..) | Ty::EnumMap(..)))
    };
    let left: Vec<Span> = match crate::check::check(program) {
        Ok(checked) => loops
            .iter()
            .filter(|(_, items)| declared && !map(&checked, *items))
            .map(|(pattern, _)| *pattern)
            .collect(),
        Err(_) if declared => loops.iter().map(|(pattern, _)| *pattern).collect(),
        Err(_) => crate::check::diagnostics(program)
            .into_iter()
            .map(|d| d.span)
            .collect(),
    };
    pair_loops(program, &sites, &mut |_, items| {
        if let ExprKind::Method(source, ..) = &mut items.kind {
            let unit = Expr {
                span: items.span,
                kind: ExprKind::Return(None),
            };
            *items = std::mem::replace(source, unit);
        }
    });
    sites.retain(|site| {
        loops
            .iter()
            .any(|(p, items)| p == site && !left.contains(p) && !left.contains(items))
    });
    for d in errors {
        if d.code == "SHK-T001" && sites.contains(&d.span) && !d.message.ends_with(MAP_LOOP) {
            d.message.push_str(MAP_LOOP);
        }
    }
}

//! Generic traits (ADR 0161). `trait Conv[T]` is a template: every use with
//! type arguments, as in `impl Conv[String] for P` or the bound
//! `X: Conv[String]`, names an instance trait `Conv[String]` whose
//! declarations have `T` replaced by `String`. After this pass the program
//! has only traits without parameters, so checking, dispatch and every
//! backend treat an instance like any other trait. Instances of one generic
//! trait declare the same method names; a type that implements two of them
//! has its methods qualified by the instance (ADR 0160).
use crate::*;
use std::collections::{HashMap, HashSet};

/// Replaces every use of a generic trait by its instance and moves the
/// generic traits to [`Program::templates`]. Repeated calls change nothing.
pub fn expand_generic_traits(p: &mut Program) -> Fallible<()> {
    let mut templates = vec![];
    let mut kept = vec![];
    for t in std::mem::take(&mut p.traits) {
        if t.generics.is_empty() {
            kept.push(t);
        } else {
            templates.push(t);
        }
    }
    p.traits = kept;
    p.templates.append(&mut templates);
    let generic: HashMap<String, usize> = p
        .templates
        .iter()
        .enumerate()
        .map(|(i, t)| (t.name.text.clone(), i))
        .collect();
    let declared: HashSet<String> = p.traits.iter().map(|t| t.name.text.clone()).collect();
    let mut wanted: Vec<(usize, Vec<Type>, String)> = vec![];
    let mut instance = |t: usize, args: &[Type], at: Span| -> Fallible<String> {
        let template = &p.templates[t];
        if args.len() != template.generics.len() {
            return Err(arity(template, args.len(), at));
        }
        let mut parts = vec![];
        for a in args {
            parts.push(type_text(a).ok_or_else(|| {
                Diagnostic::new(
                    "SHK-T007",
                    a.span().unwrap_or(at),
                    format!(
                        "a type argument of the generic trait {} must be a named or function type (ADR 0161)",
                        shown(&template.name.text)
                    ),
                )
            })?);
        }
        let name = format!("{}[{}]", template.name.text, parts.join(", "));
        if !wanted.iter().any(|(_, _, n)| *n == name) {
            wanted.push((t, args.to_vec(), name.clone()));
        }
        Ok(name)
    };
    for i in &mut p.impls {
        let Some(n) = &mut i.interface else { continue };
        let Some(&t) = generic.get(&n.text) else {
            if !i.interface_args.is_empty() && declared.contains(&n.text) {
                return Err(Diagnostic::new(
                    "SHK-T007",
                    n.span,
                    format!(
                        "trait {} has no type parameters; write impl {} for {}",
                        shown(&n.text),
                        shown(&n.text),
                        shown(&i.target.text)
                    ),
                ));
            }
            continue;
        };
        let params: HashSet<&str> = i.generics.iter().map(|g| g.name.text.as_str()).collect();
        if let Some(a) = i.interface_args.iter().find(|a| mentions(a, &params)) {
            return Err(Diagnostic::new(
                "SHK-T007",
                a.span().unwrap_or(n.span),
                format!(
                    "the type arguments of {} in an impl must be concrete types, not the impl's type parameters; write one impl per type argument (ADR 0161)",
                    shown(&n.text)
                ),
            ));
        }
        n.text = instance(t, &i.interface_args, n.span)?;
        i.interface_args.clear();
    }
    let functions = p
        .functions
        .iter_mut()
        .chain(p.impls.iter_mut().flat_map(|i| i.methods.iter_mut()))
        .chain(p.traits.iter_mut().flat_map(|t| t.defaults.iter_mut()));
    for f in functions {
        // The bound each equation belongs to: the nearest bound of the same
        // parameter and trait written before it, so `X: Conv[String] +
        // Conv[Int]` keeps two instances apart.
        let owner = |bounds: &[(Name, Name)], e: &Equation| {
            let same = |(p, b): &(Name, Name)| p.text == e.param.text && b.text == e.interface.text;
            bounds
                .iter()
                .enumerate()
                .filter(|(_, pb)| same(pb) && pb.1.span.start <= e.item.span.start)
                .max_by_key(|(_, (_, b))| b.span.start)
                .or_else(|| bounds.iter().enumerate().find(|(_, pb)| same(pb)))
                .map(|(i, _)| i)
        };
        // Per bound: its span and the type arguments of a generic trait.
        let mut arguments: Vec<(usize, Span, Vec<Type>)> = vec![];
        let mut rest = vec![];
        let mut owned: Vec<(usize, usize)> = vec![];
        for e in std::mem::take(&mut f.equations) {
            let at = owner(&f.bounds, &e);
            let Some(index) = e.item.text.strip_prefix('@') else {
                if let Some(i) = at {
                    owned.push((rest.len(), i));
                }
                rest.push(e);
                continue;
            };
            debug_assert!(index.parse::<usize>().is_ok());
            let i = at.unwrap_or(usize::MAX);
            match arguments.iter_mut().find(|(b, ..)| *b == i) {
                Some((.., args)) => args.push(e.ty),
                None => arguments.push((i, e.item.span, vec![e.ty])),
            }
        }
        f.equations = rest;
        let params: HashSet<&str> = f.generics.iter().map(|g| g.name.text.as_str()).collect();
        let mut renamed = vec![];
        for (i, span, args) in arguments {
            let (param, bound) = match f.bounds.get(i) {
                Some((p, b)) => (p.text.clone(), b.text.clone()),
                None => unreachable!("a bound argument follows its bound"),
            };
            let Some(&t) = generic.get(&bound) else {
                if matches!(bound.as_str(), "From" | "TryFrom") && !declared.contains(&bound) {
                    if args.len() != 1 {
                        return Err(Diagnostic::new(
                            "SHK-T002",
                            span,
                            format!("{bound} takes 1 type argument, found {}", args.len()),
                        ));
                    }
                    if let Some(a) = args.iter().find(|a| mentions(a, &params)) {
                        return Err(Diagnostic::new(
                            "SHK-T007",
                            a.span().unwrap_or(span),
                            format!(
                                "a bound on {bound} takes a concrete source type, not a type parameter"
                            ),
                        ));
                    }
                    for &(e, _) in owned.iter().filter(|(_, b)| *b == i) {
                        f.equations[e].item.text = format!("@{i}:{}", f.equations[e].item.text);
                    }
                    f.equations.push(Equation {
                        param: f.bounds[i].0.clone(),
                        interface: f.bounds[i].1.clone(),
                        item: Name {
                            public: false,
                            text: format!("@arg:{i}"),
                            span,
                        },
                        ty: args.into_iter().next().unwrap(),
                    });
                    continue;
                }
                return Err(Diagnostic::new(
                    "SHK-P001",
                    span,
                    if declared.contains(&bound) {
                        format!("trait {} has no type parameters", shown(&bound))
                    } else {
                        format!(
                            "'{0}[...]' is not supported as a bound: a bound with type arguments takes only associated-type equalities, as in {1}: Add[Output = {1}], From[String], TryFrom[Int], or the type arguments of a generic trait (ADR 0149, ADR 0161)",
                            shown(&bound),
                            param
                        )
                    },
                ));
            };
            if let Some(a) = args.iter().find(|a| mentions(a, &params)) {
                return Err(Diagnostic::new(
                    "SHK-T007",
                    a.span().unwrap_or(span),
                    format!(
                        "a bound on the generic trait {} takes concrete type arguments, not type parameters (ADR 0161)",
                        shown(&bound)
                    ),
                ));
            }
            renamed.push((i, instance(t, &args, span)?));
        }
        for (i, name) in renamed {
            for &(e, _) in owned.iter().filter(|(_, b)| *b == i) {
                f.equations[e].interface.text.clone_from(&name);
            }
            f.bounds[i].1.text = name;
        }
        if let Some((_, b)) = f.bounds.iter().find(|(_, b)| generic.contains_key(&b.text)) {
            return Err(arity(&p.templates[generic[&b.text]], 0, b.span));
        }
    }
    // Bounds and supertraits that cannot take type arguments.
    let plain = p
        .impls
        .iter()
        .flat_map(|i| i.bounds.iter().map(|(_, b)| b))
        .chain(
            p.structs
                .iter()
                .flat_map(|s| s.bounds.iter().map(|(_, b)| b)),
        )
        .chain(p.traits.iter().flat_map(|t| &t.supertraits))
        .chain(p.templates.iter().flat_map(|t| &t.supertraits));
    for b in plain {
        if let Some(&t) = generic.get(&b.text) {
            return Err(Diagnostic::new(
                "SHK-T007",
                b.span,
                format!(
                    "the generic trait {} can be a bound of a function only, as in fn f[X: {}[...]](x: X); not of a struct or impl, nor a supertrait (ADR 0161)",
                    shown(&p.templates[t].name.text),
                    shown(&p.templates[t].name.text)
                ),
            ));
        }
    }
    let existing: HashSet<String> = p.traits.iter().map(|t| t.name.text.clone()).collect();
    // The instances of each template so far: the first keeps the source
    // spans of the default bodies, later ones get moved copies.
    let mut instances: HashMap<String, usize> = HashMap::new();
    for t in &p.traits {
        if let Some((template, _)) = &t.instance {
            *instances.entry(template.text.clone()).or_default() += 1;
        }
    }
    // Only the ranges made before any copy belong to template bodies; a
    // copy's own ranges are never copied again.
    let originals = Originals::of(p);
    let mut next = p
        .synthetic
        .iter()
        .map(|(range, _)| range.end)
        .chain(p.shifted.iter().map(|(range, _)| range.end))
        .fold(Span::SYNTHETIC, usize::max);
    // Each instance copies its template's default bodies: the copies are
    // charged before they are made, so that many small impls of a template
    // with a large default fail fast.
    let mut weights: HashMap<usize, Weight> = HashMap::new();
    let mut copied = Weight::default();
    for (t, args, name) in wanted {
        if existing.contains(&name) {
            continue;
        }
        let weight = *weights
            .entry(t)
            .or_insert_with(|| Weight::of(&mut p.templates[t].defaults));
        copied.nodes += weight.nodes;
        copied.text += weight.text;
        if copied.nodes > MAX_COPIED_NODES || copied.text > MAX_COPIED_TEXT {
            return Err(too_many_copies(p.templates[t].name.span));
        }
        // Substituting the type arguments builds nodes of its own: each
        // use of a parameter copies its argument.
        SUBSTITUTED.with(|c| c.set((0, MAX_COPIED_NODES - copied.nodes)));
        let mut instance = instantiate(&p.templates[t], &args, &name);
        let (built, limit) = SUBSTITUTED.with(|c| c.replace((0, usize::MAX)));
        copied.nodes += built;
        if built > limit {
            return Err(too_many_copies(p.templates[t].name.span));
        }
        let seen = instances
            .entry(p.templates[t].name.text.clone())
            .or_default();
        if *seen > 0 {
            for d in &mut instance.defaults {
                move_default(
                    d,
                    &mut next,
                    &mut p.shifted,
                    &mut p.suffixed,
                    &mut p.constant_arrays,
                    &mut p.synthetic,
                    &originals,
                );
            }
        }
        *seen += 1;
        p.traits.push(instance);
    }
    Ok(())
}

fn too_many_copies(span: Span) -> Diagnostic {
    Diagnostic::new(
        "SHK-C002",
        span,
        format!(
            "the instances of generic traits copy their default bodies, and together they may copy at most {MAX_COPIED_NODES} syntax nodes and 64 MiB of text; move a large default body into a function that the defaults call (ADR 0161)"
        ),
    )
}

/// The spans that the parser made, before any default body is copied,
/// each list sorted by file and start: a copy finds the spans inside its
/// body by binary search, so that many instances of a template whose
/// program holds many such spans take time in proportion to their copies.
struct Originals {
    /// Synthetic ranges with the source each stands for, sorted by source.
    synthetic: Vec<(Span, Span)>,
    suffixed: Vec<Span>,
    constant_arrays: Vec<Span>,
}

impl Originals {
    fn of(p: &Program) -> Self {
        let key = |s: &Span| (s.file, s.start);
        let mut synthetic = p.synthetic.clone();
        synthetic.sort_by_key(|(_, source)| key(source));
        let mut suffixed = p.suffixed.clone();
        suffixed.sort_by_key(key);
        let mut constant_arrays: Vec<Span> = p.constant_arrays.iter().copied().collect();
        constant_arrays.sort_by_key(key);
        Originals {
            synthetic,
            suffixed,
            constant_arrays,
        }
    }
}

/// The items of `sorted` whose span, given by `span`, starts within
/// `lo..=hi` of `file` and ends by `hi`.
fn inside<T>(sorted: &[T], span: impl Fn(&T) -> Span, file: usize, lo: usize, hi: usize) -> &[T] {
    let from = sorted.partition_point(|t| (span(t).file, span(t).start) < (file, lo));
    let to = sorted.partition_point(|t| (span(t).file, span(t).start) <= (file, hi));
    &sorted[from..to.max(from)]
}

/// Moves the spans of a default body copied into another instance to a
/// synthetic region of the same length (ADR 0161). The checker records
/// types and resolved methods by span, and each instance types the same
/// text differently; [`Program::origin`](crate::Program::origin) maps the
/// copy back to the source for diagnostics.
fn move_default(
    d: &mut Function,
    next: &mut usize,
    shifted: &mut Vec<(Span, usize)>,
    suffixed: &mut Vec<Span>,
    constant_arrays: &mut HashSet<Span>,
    synthetic: &mut Vec<(Span, Span)>,
    originals: &Originals,
) {
    let (file, lo, hi) = (d.name.span.file, d.name.span.start, d.body.span.end);
    if d.name.span.is_synthetic() || hi < lo {
        return;
    }
    let base = *next;
    *next += hi - lo + 1;
    shifted.push((
        Span {
            file,
            start: base,
            end: base + hi - lo,
        },
        lo,
    ));
    // The elements of an array constant's use have synthetic spans of
    // their own (ADR 0168); the copy's elements get a fresh range, so that
    // each instance types them on its own.
    let mut elements: Vec<(Span, usize)> = vec![];
    let used: Vec<(Span, Span)> = inside(&originals.synthetic, |(_, source)| *source, file, lo, hi)
        .iter()
        .filter(|(range, source)| range.file == file && source.end <= hi)
        .copied()
        .collect();
    for (range, source) in used {
        elements.push((range, *next));
        synthetic.push((
            Span {
                file,
                start: *next,
                end: *next + range.end - range.start,
            },
            source,
        ));
        *next += range.end - range.start + 1;
    }
    // Disjoint ranges sorted by start, for a binary search per span.
    elements.sort_by_key(|(range, _)| range.start);
    let mut shift = |s: &mut Span| {
        if s.file != file {
            return;
        }
        if !s.is_synthetic() {
            if lo <= s.start && s.end <= hi {
                s.start = s.start - lo + base;
                s.end = s.end - lo + base;
            }
        } else if let Some((range, to)) = elements
            [..elements.partition_point(|(range, _)| range.start <= s.start)]
            .last()
            // Half-open, as `Program::origin` reads them: adjacent ranges
            // share an end, which belongs to the next one.
            .filter(|(range, _)| s.start < range.end)
        {
            s.start = s.start - range.start + to;
            s.end = s.end - range.start + to;
        }
    };
    // `0i64` is recognized by its span (ADR 0124); the copy keeps its
    // suffix.
    let moved: Vec<Span> = inside(&originals.suffixed, |s| *s, file, lo, hi)
        .iter()
        .filter(|s| s.end <= hi)
        .map(|s| {
            let mut s = *s;
            shift(&mut s);
            s
        })
        .collect();
    suffixed.extend(moved);
    // An array constant's use is built once by its span (ADR 0168); so is
    // the copy's.
    let arrays: Vec<Span> = inside(&originals.constant_arrays, |s| *s, file, lo, hi)
        .iter()
        .filter(|s| s.end <= hi)
        .map(|s| {
            let mut s = *s;
            shift(&mut s);
            s
        })
        .collect();
    constant_arrays.extend(arrays);
    shift(&mut d.name.span);
    for (n, _) in &mut d.params {
        shift(&mut n.span);
    }
    for e in d
        .requires
        .iter_mut()
        .chain(&mut d.ensures)
        .chain(&mut d.decreases)
    {
        respan_expr(e, &mut shift);
    }
    respan_expr(&mut d.body, &mut shift);
}

/// The most syntax nodes the instances of generic traits may copy from
/// their templates' default bodies together.
const MAX_COPIED_NODES: usize = 1 << 21;

/// The most bytes of literal text those copies may hold together.
const MAX_COPIED_TEXT: usize = 1 << 26;

/// The size of a copy of default bodies: its syntax nodes, counted by
/// their spans, and the bytes of its String literals.
#[derive(Clone, Copy, Default)]
struct Weight {
    nodes: usize,
    text: usize,
}

impl Weight {
    fn of(defaults: &mut [Function]) -> Self {
        let mut w = Self::default();
        for d in defaults {
            for e in d
                .requires
                .iter_mut()
                .chain(&mut d.ensures)
                .chain(&mut d.decreases)
                .chain([&mut d.body])
            {
                respan_expr(e, &mut w);
            }
        }
        w
    }
}

impl Respan for Weight {
    fn span(&mut self, _: &mut Span) {
        self.nodes += 1;
    }
    fn lit(&mut self, l: &Literal) {
        if let Literal::String(s) = l {
            self.text += s.len();
        }
    }
}

/// What a walk over the spans of a copied body sees: every span, and the
/// literals, whose text a copy duplicates.
trait Respan {
    fn span(&mut self, s: &mut Span);
    fn lit(&mut self, _: &Literal) {}
}

impl<F: FnMut(&mut Span)> Respan for F {
    fn span(&mut self, s: &mut Span) {
        self(s);
    }
}

fn respan_pattern(p: &mut Pattern, f: &mut impl Respan) {
    f.span(&mut p.span);
    match &mut p.kind {
        // A String pattern is copied with its default body, like a String
        // literal in an expression.
        PatKind::Lit(l) => f.lit(l),
        PatKind::Bind(n) | PatKind::At(n, _) | PatKind::Variant(n, _) => f.span(&mut n.span),
        PatKind::Struct(n, fields, _) => {
            f.span(&mut n.span);
            for (field, _) in fields {
                f.span(&mut field.span);
            }
        }
        _ => {}
    }
    for child in p.children_mut() {
        respan_pattern(child, f);
    }
}

fn respan_spec(spec: &mut LoopSpec, f: &mut impl Respan) {
    if let Some(label) = &mut spec.label {
        f.span(&mut label.span);
    }
    for e in spec.invariants.iter_mut().chain(&mut spec.decreases) {
        respan_expr(e, f);
    }
}

fn respan_expr(e: &mut Expr, f: &mut impl Respan) {
    use ExprKind::*;
    f.span(&mut e.span);
    match &mut e.kind {
        Block(stmts, tail) => {
            for s in stmts {
                match s {
                    Statement::Bind(pattern, _, value) => {
                        respan_pattern(pattern, f);
                        respan_expr(value, f);
                    }
                    Statement::Let { name, value, .. } => {
                        f.span(&mut name.span);
                        respan_expr(value, f);
                    }
                    Statement::Assign(name, path, _, value) => {
                        f.span(&mut name.span);
                        for step in path {
                            match step {
                                Place::Field(n) => f.span(&mut n.span),
                                Place::Index(i) => respan_expr(i, f),
                            }
                        }
                        respan_expr(value, f);
                    }
                    Statement::Assert(value) | Statement::Discard(value) => respan_expr(value, f),
                }
            }
            if let Some(t) = tail {
                respan_expr(t, f);
            }
        }
        While(c, spec, b) => {
            respan_spec(spec, f);
            respan_expr(c, f);
            respan_expr(b, f);
        }
        For(pattern, c, spec, b) => {
            respan_pattern(pattern, f);
            respan_spec(spec, f);
            respan_expr(c, f);
            respan_expr(b, f);
        }
        If(c, y, n) => {
            respan_expr(c, f);
            respan_expr(y, f);
            if let Some(n) = n {
                respan_expr(n, f);
            }
        }
        Match(v, arms) => {
            respan_expr(v, f);
            for a in arms {
                respan_pattern(&mut a.pattern, f);
                if let Some(g) = &mut a.guard {
                    respan_expr(g, f);
                }
                respan_expr(&mut a.body, f);
            }
        }
        Struct(c, fields) | Validated(c, fields) | DefaultStruct(c, fields) => {
            f.span(&mut c.name.span);
            for (n, v) in fields {
                f.span(&mut n.span);
                respan_expr(v, f);
            }
        }
        Update(c, fields, base) => {
            f.span(&mut c.name.span);
            for (n, v) in fields {
                f.span(&mut n.span);
                respan_expr(v, f);
            }
            respan_expr(base, f);
        }
        Call(c, args) => {
            f.span(&mut c.name.span);
            args.iter_mut().for_each(|a| respan_expr(a, f));
        }
        Array(args) => args.iter_mut().for_each(|a| respan_expr(a, f)),
        Method(v, n, args) => {
            respan_expr(v, f);
            f.span(&mut n.span);
            args.iter_mut().for_each(|a| respan_expr(a, f));
        }
        Apply(v, args) => {
            respan_expr(v, f);
            args.iter_mut().for_each(|a| respan_expr(a, f));
        }
        Index(x, y) | Binary(_, x, y) => {
            respan_expr(x, f);
            respan_expr(y, f);
        }
        Closure(c) => {
            let c = std::sync::Arc::make_mut(c);
            for (n, _) in &mut c.params {
                f.span(&mut n.span);
            }
            respan_expr(&mut c.body, f);
        }
        Quantifier(_, n, _, body) => {
            f.span(&mut n.span);
            respan_expr(body, f);
        }
        Field(x, n) => {
            respan_expr(x, f);
            f.span(&mut n.span);
        }
        Break(label, value) => {
            if let Some(l) = label {
                f.span(&mut l.span);
            }
            if let Some(v) = value {
                respan_expr(v, f);
            }
        }
        Continue(Some(l)) => f.span(&mut l.span),
        Var(n) => f.span(&mut n.span),
        Construct(_, x, _) | Unary(_, x) | Try(x) | Return(Some(x)) => respan_expr(x, f),
        Lit(l) => f.lit(l),
        Continue(None) | Return(None) => {}
    }
}

fn arity(template: &Trait, found: usize, at: Span) -> Diagnostic {
    let name = shown(&template.name.text);
    let params = template
        .generics
        .iter()
        .map(|g| g.name.text.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    Diagnostic::new(
        "SHK-T007",
        at,
        format!(
            "the generic trait {name} takes {} type argument(s), found {found}; write {name}[{params}] with types for {params} (ADR 0161)",
            template.generics.len()
        ),
    )
}

/// A linked name as written: `geo::Conv` is `geo.Conv`.
fn shown(name: &str) -> String {
    name.replace("@::", "").replace("::", ".")
}

/// The instance of `template` for `args`, named `name`.
fn instantiate(template: &Trait, args: &[Type], name: &str) -> Trait {
    let map: HashMap<&str, &Type> = template
        .generics
        .iter()
        .map(|g| g.name.text.as_str())
        .zip(args)
        .collect();
    let sub = |t: &Type| substitute(t, &map);
    let params = |ps: &[(Name, Type)]| {
        ps.iter()
            .map(|(n, t)| (n.clone(), sub(t)))
            .collect::<Vec<_>>()
    };
    Trait {
        name: Name {
            text: name.to_owned(),
            ..template.name.clone()
        },
        generics: vec![],
        instance: Some((template.name.clone(), args.to_vec())),
        supertraits: template.supertraits.clone(),
        associated: template.associated.clone(),
        methods: template
            .methods
            .iter()
            .map(|m| Prototype {
                params: params(&m.params),
                result: m.result.as_ref().map(sub),
                ..m.clone()
            })
            .collect(),
        defaults: template
            .defaults
            .iter()
            .map(|d| {
                let mut d = d.clone();
                d.params = params(&d.params);
                d.result = d.result.as_ref().map(sub);
                // A value named like a type parameter (`T: Int` used as
                // `xs[T]`) stays a value in its scope; only types are
                // replaced.
                let values: HashSet<String> =
                    d.params.iter().map(|(n, _)| n.text.clone()).collect();
                for e in d
                    .requires
                    .iter_mut()
                    .chain(&mut d.ensures)
                    .chain(&mut d.decreases)
                {
                    substitute_expr(e, &map, &values);
                }
                substitute_expr(&mut d.body, &map, &values);
                for (_, b) in &mut d.bounds {
                    if b.text == template.name.text {
                        name.clone_into(&mut b.text);
                    }
                }
                d
            })
            .collect(),
    }
}

thread_local! {
    /// The syntax nodes that substituting type arguments into an instance
    /// has built so far, and how many it may build (ADR 0161): a type
    /// argument is copied at every use of its parameter, so a large
    /// argument used many times stops at the budget instead of filling
    /// memory.
    static SUBSTITUTED: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, usize::MAX)) };
}

/// The syntax nodes of a type.
fn type_size(t: &Type) -> usize {
    1 + match t {
        Type::Named(_, args) | Type::Tensor(_, args, _) => args.iter().map(type_size).sum(),
        Type::Function(args, r, _) => args.iter().map(type_size).sum::<usize>() + type_size(r),
        _ => 0,
    }
}

/// Charges a copy of `t` against [`SUBSTITUTED`]; `false` once the budget
/// is spent, and the copy is then not made.
fn charge_substitution(t: &Type) -> bool {
    SUBSTITUTED.with(|c| {
        let (used, limit) = c.get();
        if used > limit {
            return false;
        }
        let used = used.saturating_add(type_size(t));
        c.set((used, limit));
        used <= limit
    })
}

fn substitute(t: &Type, map: &HashMap<&str, &Type>) -> Type {
    match t {
        Type::Named(n, args) if args.is_empty() && map.contains_key(n.text.as_str()) => {
            let arg = map[n.text.as_str()];
            if charge_substitution(arg) {
                arg.clone()
            } else {
                t.clone()
            }
        }
        Type::Named(n, args) => {
            Type::Named(n.clone(), args.iter().map(|a| substitute(a, map)).collect())
        }
        Type::Function(args, r, row) => Type::Function(
            args.iter().map(|a| substitute(a, map)).collect(),
            Box::new(substitute(r, map)),
            row.clone(),
        ),
        Type::Tensor(d, dims, s) => {
            Type::Tensor(*d, dims.iter().map(|a| substitute(a, map)).collect(), *s)
        }
        _ => t.clone(),
    }
}

/// Replaces the trait's type parameters in every type written inside a
/// default body: annotations, closures, explicit type arguments and
/// quantifiers.
fn substitute_expr(e: &mut Expr, map: &HashMap<&str, &Type>, values: &HashSet<String>) {
    use ExprKind::*;
    if map.is_empty() {
        return;
    }
    let sub = |t: &mut Type| *t = substitute(t, map);
    // `T.default()` is the callee `T@default` (ADR 0119); its owner takes
    // the argument as `Int@default`, or `Box@of` with the type arguments
    // of `Box[U8]`.
    let callee = |c: &mut Callee| {
        c.type_args.iter_mut().for_each(sub);
        if let Some((owner, member)) = c.name.text.split_once('@')
            && let Some(Type::Named(name, args)) = map.get(owner).copied()
            && (args.is_empty() || c.type_args.is_empty())
        {
            c.name.text = format!("{}@{member}", name.text);
            c.type_args = args.clone();
        }
    };
    match &mut e.kind {
        Block(stmts, tail) => {
            // Each binding is in scope from the next statement on.
            let mut values = values.clone();
            let values = &mut values;
            for s in stmts {
                match s {
                    Statement::Bind(p, ty, value) => {
                        ty.iter_mut().for_each(sub);
                        substitute_expr(value, map, values);
                        values.extend(p.bindings().into_iter().map(|n| n.text.clone()));
                    }
                    Statement::Let {
                        name,
                        annotation,
                        value,
                        ..
                    } => {
                        annotation.iter_mut().for_each(sub);
                        substitute_expr(value, map, values);
                        values.insert(name.text.clone());
                    }
                    Statement::Assign(_, path, _, value) => {
                        for step in path {
                            if let Place::Index(i) = step {
                                substitute_expr(i, map, values);
                            }
                        }
                        substitute_expr(value, map, values);
                    }
                    Statement::Assert(value) | Statement::Discard(value) => {
                        substitute_expr(value, map, values);
                    }
                }
            }
            if let Some(t) = tail {
                substitute_expr(t, map, values);
            }
        }
        While(c, spec, b) => {
            for i in spec.invariants.iter_mut().chain(&mut spec.decreases) {
                substitute_expr(i, map, values);
            }
            substitute_expr(c, map, values);
            substitute_expr(b, map, values);
        }
        For(p, c, spec, b) => {
            substitute_expr(c, map, values);
            let inner = with(values, p.bindings().into_iter().map(|n| &n.text));
            for i in spec.invariants.iter_mut().chain(&mut spec.decreases) {
                substitute_expr(i, map, &inner);
            }
            substitute_expr(b, map, &inner);
        }
        If(c, y, n) => {
            substitute_expr(c, map, values);
            substitute_expr(y, map, values);
            if let Some(n) = n {
                substitute_expr(n, map, values);
            }
        }
        Match(v, arms) => {
            substitute_expr(v, map, values);
            for a in arms {
                let inner = with(values, a.pattern.bindings().into_iter().map(|n| &n.text));
                if let Some(g) = &mut a.guard {
                    substitute_expr(g, map, &inner);
                }
                substitute_expr(&mut a.body, map, &inner);
            }
        }
        Struct(c, fields) | Validated(c, fields) | DefaultStruct(c, fields) => {
            callee(c);
            for (_, v) in fields {
                substitute_expr(v, map, values);
            }
        }
        Update(c, fields, base) => {
            callee(c);
            for (_, v) in fields {
                substitute_expr(v, map, values);
            }
            substitute_expr(base, map, values);
        }
        Call(c, args) => {
            callee(c);
            args.iter_mut()
                .for_each(|a| substitute_expr(a, map, values));
        }
        Array(args) => args
            .iter_mut()
            .for_each(|a| substitute_expr(a, map, values)),
        Method(v, _, args) | Apply(v, args) => {
            substitute_expr(v, map, values);
            args.iter_mut()
                .for_each(|a| substitute_expr(a, map, values));
        }
        // `h.id[T](x)` and `id[T]` carry their type argument as an index
        // expression (ADR 0150).
        Index(x, y) => {
            substitute_expr(x, map, values);
            substitute_index(y, map, values);
            substitute_expr(y, map, values);
        }
        Binary(_, x, y) => {
            substitute_expr(x, map, values);
            substitute_expr(y, map, values);
        }
        Closure(c) => {
            let c = std::sync::Arc::make_mut(c);
            for (_, t) in &mut c.params {
                t.iter_mut().for_each(sub);
            }
            c.result.iter_mut().for_each(sub);
            let inner = with(values, c.params.iter().map(|(n, _)| &n.text));
            substitute_expr(&mut c.body, map, &inner);
        }
        Quantifier(_, n, t, body) => {
            sub(t);
            substitute_expr(body, map, &with(values, [&n.text]));
        }
        Construct(_, x, _)
        | Unary(_, x)
        | Field(x, _)
        | Try(x)
        | Return(Some(x))
        | Break(_, Some(x)) => substitute_expr(x, map, values),
        Break(_, None) | Continue(_) | Lit(_) | Var(_) | Return(None) => {}
    }
}

/// The value names in scope, with more bound.
fn with<'a>(
    values: &HashSet<String>,
    more: impl IntoIterator<Item = &'a String>,
) -> HashSet<String> {
    let mut all = values.clone();
    all.extend(more.into_iter().cloned());
    all
}

/// Replaces a type parameter written as an index (`T` in `h.id[T]`, or in
/// `h.id[Box[T]]`) with its argument, where the argument can be written
/// the same way: a named type with at most one argument.
fn substitute_index(e: &mut Expr, map: &HashMap<&str, &Type>, values: &HashSet<String>) {
    match &mut e.kind {
        // A value named like the parameter (`T: Int` in `xs[T]`) is an index.
        ExprKind::Var(n) if !values.contains(&n.text) => {
            if let Some(t) = map.get(n.text.as_str())
                && charge_substitution(t)
                && let Some(written) = type_expr(t, e.span)
            {
                *e = written;
            }
        }
        ExprKind::Index(base, arg) if matches!(base.kind, ExprKind::Var(_)) => {
            substitute_index(arg, map, values);
        }
        // `h.pair[T, U](x)` lists its type arguments (ADR 0169).
        ExprKind::Call(c, items) if c.name.text == crate::core_types::TYPE_LIST => {
            items
                .iter_mut()
                .for_each(|i| substitute_index(i, map, values));
        }
        _ => {}
    }
}

fn type_expr(t: &Type, span: Span) -> Option<Expr> {
    let Type::Named(name, args) = t else {
        return None;
    };
    let base = Expr {
        span,
        kind: ExprKind::Var(name.clone()),
    };
    match args.as_slice() {
        [] => Some(base),
        [arg] => Some(Expr {
            span,
            kind: ExprKind::Index(Box::new(base), Box::new(type_expr(arg, span)?)),
        }),
        // `Pair[Int, String]` is written as a list (ADR 0169).
        args => {
            let items = args
                .iter()
                .map(|a| type_expr(a, span))
                .collect::<Option<Vec<_>>>()?;
            let name = Name {
                public: false,
                text: crate::core_types::TYPE_LIST.into(),
                span,
            };
            let list = Expr {
                span,
                kind: ExprKind::Call(name.into(), items),
            };
            Some(Expr {
                span,
                kind: ExprKind::Index(Box::new(base), Box::new(list)),
            })
        }
    }
}

fn mentions(t: &Type, names: &HashSet<&str>) -> bool {
    match t {
        Type::Named(n, args) => {
            (args.is_empty() && names.contains(n.text.as_str()))
                || args.iter().any(|a| mentions(a, names))
        }
        Type::Function(args, r, _) => args.iter().any(|a| mentions(a, names)) || mentions(r, names),
        Type::Tensor(_, dims, _) => dims.iter().any(|a| mentions(a, names)),
        Type::Projection(n) => names.contains(n.text.split('.').next().unwrap_or_default()),
        _ => false,
    }
}

/// The canonical spelling of a type argument in an instance name.
fn type_text(t: &Type) -> Option<String> {
    let list = |ts: &[Type]| -> Option<String> {
        Some(
            ts.iter()
                .map(type_text)
                .collect::<Option<Vec<_>>>()?
                .join(", "),
        )
    };
    Some(match t {
        Type::Named(n, args) if n.text == TUPLE => format!("({})", list(args)?),
        Type::Named(n, args) if args.is_empty() => n.text.clone(),
        Type::Named(n, args) => format!("{}[{}]", n.text, list(args)?),
        Type::Function(args, r, row) => {
            let mut text = format!("fn({}) -> {}", list(args)?, type_text(r)?);
            if !row.labels.is_empty() {
                let labels = row.labels.iter().cloned().collect::<Vec<_>>();
                text.push_str(&format!(" effects {{ {} }}", labels.join(", ")));
            }
            text
        }
        Type::Numeric(n) => format!("{n:?}"),
        _ => return None,
    })
}

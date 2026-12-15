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
                return Err(Diagnostic::new(
                    "SHK-P001",
                    span,
                    if declared.contains(&bound) {
                        format!("trait {} has no type parameters", shown(&bound))
                    } else {
                        format!(
                            "'{0}[...]' is not supported as a bound: a bound with type arguments takes only associated-type equalities, as in {1}: Add[Output = {1}], or the type arguments of a generic trait (ADR 0149, ADR 0161)",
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
    for (t, args, name) in wanted {
        if existing.contains(&name) {
            continue;
        }
        let instance = instantiate(&p.templates[t], &args, &name);
        p.traits.push(instance);
    }
    Ok(())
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
                for e in d
                    .requires
                    .iter_mut()
                    .chain(&mut d.ensures)
                    .chain(&mut d.decreases)
                {
                    substitute_expr(e, &map);
                }
                substitute_expr(&mut d.body, &map);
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

fn substitute(t: &Type, map: &HashMap<&str, &Type>) -> Type {
    match t {
        Type::Named(n, args) if args.is_empty() && map.contains_key(n.text.as_str()) => {
            (*map[n.text.as_str()]).clone()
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
fn substitute_expr(e: &mut Expr, map: &HashMap<&str, &Type>) {
    use ExprKind::*;
    if map.is_empty() {
        return;
    }
    let sub = |t: &mut Type| *t = substitute(t, map);
    let callee = |c: &mut Callee| c.type_args.iter_mut().for_each(sub);
    match &mut e.kind {
        Block(stmts, tail) => {
            for s in stmts {
                match s {
                    Statement::Bind(_, ty, value) => {
                        ty.iter_mut().for_each(sub);
                        substitute_expr(value, map);
                    }
                    Statement::Let {
                        annotation, value, ..
                    } => {
                        annotation.iter_mut().for_each(sub);
                        substitute_expr(value, map);
                    }
                    Statement::Assign(_, path, _, value) => {
                        for step in path {
                            if let Place::Index(i) = step {
                                substitute_expr(i, map);
                            }
                        }
                        substitute_expr(value, map);
                    }
                    Statement::Assert(value) | Statement::Discard(value) => {
                        substitute_expr(value, map);
                    }
                }
            }
            if let Some(t) = tail {
                substitute_expr(t, map);
            }
        }
        While(c, spec, b) | For(_, c, spec, b) => {
            for i in spec.invariants.iter_mut().chain(&mut spec.decreases) {
                substitute_expr(i, map);
            }
            substitute_expr(c, map);
            substitute_expr(b, map);
        }
        If(c, y, n) => {
            substitute_expr(c, map);
            substitute_expr(y, map);
            if let Some(n) = n {
                substitute_expr(n, map);
            }
        }
        Match(v, arms) => {
            substitute_expr(v, map);
            for a in arms {
                if let Some(g) = &mut a.guard {
                    substitute_expr(g, map);
                }
                substitute_expr(&mut a.body, map);
            }
        }
        Struct(c, fields) | Validated(c, fields) | DefaultStruct(c, fields) => {
            callee(c);
            for (_, v) in fields {
                substitute_expr(v, map);
            }
        }
        Update(c, fields, base) => {
            callee(c);
            for (_, v) in fields {
                substitute_expr(v, map);
            }
            substitute_expr(base, map);
        }
        Call(c, args) => {
            callee(c);
            args.iter_mut().for_each(|a| substitute_expr(a, map));
        }
        Array(args) => args.iter_mut().for_each(|a| substitute_expr(a, map)),
        Method(v, _, args) | Apply(v, args) => {
            substitute_expr(v, map);
            args.iter_mut().for_each(|a| substitute_expr(a, map));
        }
        Index(x, y) | Binary(_, x, y) => {
            substitute_expr(x, map);
            substitute_expr(y, map);
        }
        Closure(c) => {
            let c = std::sync::Arc::make_mut(c);
            for (_, t) in &mut c.params {
                t.iter_mut().for_each(sub);
            }
            c.result.iter_mut().for_each(sub);
            substitute_expr(&mut c.body, map);
        }
        Quantifier(_, _, t, body) => {
            sub(t);
            substitute_expr(body, map);
        }
        Construct(_, x, _)
        | Unary(_, x)
        | Field(x, _)
        | Try(x)
        | Return(Some(x))
        | Break(_, Some(x)) => substitute_expr(x, map),
        Break(_, None) | Continue(_) | Lit(_) | Var(_) | Return(None) => {}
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

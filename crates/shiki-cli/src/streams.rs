//! Host lowering for ADR 0325. Keep the stage-0 syntax and checker intact.
//! A suspended producer has a program counter and its live local bindings.
//! Construction, resume and cleanup retain the producer's effect row.
use crate::origin::{self, Origin};
use shiki_syntax::{
    Diagnostic, Expr, ExprKind as E, Fallible, Function, Kind, Literal, Span, Statement, Type,
};
use std::collections::{HashMap, HashSet};

fn error(span: Span, msg: &str) -> Diagnostic {
    Diagnostic::new("SHK-T001", span, msg)
}
fn ty(t: &Type) -> Fallible<String> {
    if let Type::Named(n, args) = t {
        let mut s = n.text.clone();
        if !args.is_empty() {
            s += &format!(
                "[{}]",
                args.iter().map(ty).collect::<Fallible<Vec<_>>>()?.join(",")
            );
        }
        return Ok(s);
    }
    Err(error(
        t.span().unwrap_or_default(),
        "unsupported stream state type",
    ))
}
fn text(src: &str, s: Span) -> &str {
    &src[s.start..s.end]
}
// Copied text and renamed bindings keep the place where they were written.
fn copied(src: &str, start: usize, end: usize) -> String {
    if origin::markable(src) {
        origin::copied(src, start..end)
    } else {
        src[start..end].to_owned()
    }
}
fn renamed(src: &str, s: Span, name: &str) -> String {
    if origin::markable(src) {
        origin::renamed(s.start..s.end, name)
    } else {
        name.to_owned()
    }
}
// A binding becomes visible after its initializer, up to the end of its block.
#[derive(Default)]
struct Scopes(HashMap<String, Vec<(usize, usize, usize)>>);
impl Scopes {
    fn add(&mut self, name: &shiki_syntax::Name, start: usize, end: usize) {
        self.0
            .entry(name.text.clone())
            .or_default()
            .push((start, end, name.span.start));
    }
    fn resolve(&self, name: &str, at: usize) -> Option<usize> {
        self.0
            .get(name)?
            .iter()
            .filter(|&&(a, b, _)| a <= at && at < b)
            .max()
            .map(|x| x.2)
    }
    fn index(&mut self, f: &Function) {
        for (n, _) in &f.params {
            self.add(n, f.body.span.start, f.body.span.end);
        }
        f.body.any(&mut |e| {
            match &e.kind {
                E::Block(ss, _) => {
                    for s in ss {
                        match s {
                            Statement::Let { name, value, .. } => {
                                self.add(name, value.span.end, e.span.end)
                            }
                            Statement::Bind(p, _, v) => {
                                for n in p.bindings() {
                                    self.add(n, v.span.end, e.span.end);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                E::For(p, _, _, b) => {
                    for n in p.bindings() {
                        self.add(n, b.span.start, b.span.end);
                    }
                }
                E::Match(_, arms) => {
                    for arm in arms {
                        for n in arm.pattern.bindings() {
                            self.add(n, arm.pattern.span.end, arm.body.span.end);
                        }
                    }
                }
                E::Closure(c) => {
                    for (n, _) in &c.params {
                        self.add(n, c.body.span.start, c.body.span.end);
                    }
                }
                _ => {}
            }
            false
        });
    }
}

#[derive(Clone)]
struct Producer {
    name: String,
    item: String,
    asynchronous: bool,
    affine: Vec<String>,
    has_affine: bool,
}
impl Producer {
    fn emit(
        &mut self,
        src: &str,
        f: &Function,
        scopes: &Scopes,
        program: &shiki_syntax::Program,
    ) -> Fallible<String> {
        let n = &self.name;
        let effects = &f.effects;
        let item = &self.item;
        let mode = if self.asynchronous { "async " } else { "" };
        let mut fields = vec!["pc: Int".to_string()];
        let mut init = vec!["pc: 0".to_string()];
        let mut params = vec![];
        let mut load = String::new();
        let mut save = String::new();
        // Affine arguments move alongside the copyable frame. The loop
        // computes the item before ownership is returned to the caller.
        let mut extra_types = String::new();
        let mut extra_params = String::new();
        let mut extra_values = String::new();
        let mut cleanup = String::new();
        let mut registrations = HashMap::new();
        let mut code = String::new();
        let mut pc = 0;
        let mut start = f.body.span.start + 1;
        let E::Block(stmts, tail) = &f.body.kind else {
            unreachable!()
        };
        let exprs = stmts
            .iter()
            .filter_map(|s| match s {
                Statement::Discard(e) => Some(e),
                _ => None,
            })
            .chain(tail.as_deref());
        let mut events = vec![];
        let mut references = Vec::new();
        let mut yields = vec![];
        let mut cleanup_scopes = vec![];
        let mut projections = HashMap::new();
        let mut returns = vec![];
        let mut closures = Vec::<Span>::new();
        f.body.any(&mut |e| {
            match &e.kind {
                E::Closure(_) => closures.push(e.span),
                E::Return(v)
                    if v.as_deref()
                        .is_none_or(|v| matches!(v.kind, E::Lit(Literal::Unit)))
                        && !closures
                            .iter()
                            .any(|c| c.start <= e.span.start && e.span.end <= c.end) =>
                {
                    events.push((e.span.start, e.span.end, None));
                    returns.push(e.span.start);
                }
                E::Unary(op, _) if op == "yield" => yields.push(e.span),
                E::Unary(op, b) if op == "defer" => cleanup_scopes.push(b.span),
                E::Field(base, field) => {
                    if let E::Var(n) = &base.kind {
                        projections.insert(n.span.start, (e.span, field.text.clone()));
                    }
                }
                E::Var(n) => references.push(n.clone()),
                E::Block(ss, _) => {
                    for stmt in ss {
                        if let Statement::Assign(n, ..) = stmt {
                            references.push(n.clone());
                        }
                    }
                }
                _ => {}
            }
            false
        });
        references.sort_by_key(|n| n.span.start);
        let mut reads = HashMap::new();
        let mut unpack = String::new();
        let mut restore = String::new();
        for (param, t) in &f.params {
            let x = &param.text;
            params.push(format!("{x}: {}", ty(t)?));
            if self.affine.contains(x) {
                let uses = references
                    .iter()
                    .filter(|r| scopes.resolve(&r.text, r.span.start) == Some(param.span.start));
                if uses.clone().any(|r| {
                    cleanup_scopes
                        .iter()
                        .any(|b| b.start <= r.span.start && r.span.end <= b.end)
                }) {
                    // A defer taking the handle directly would reserve it before
                    // the first resume. Move the record into its constituent
                    // fields once and reassemble it only on the single close
                    // path. Stage 0 rejects noncopyable fields in this frame.
                    let type_name = ty(t)?;
                    let record = program
                        .structs
                        .iter()
                        .find(|s| s.name.text == type_name && s.generics.is_empty())
                        .ok_or_else(|| {
                            Diagnostic::new(
                                "SHK-B001",
                                param.span,
                                "stream cleanup requires a concrete affine record",
                            )
                        })?;
                    let mut pattern = vec![];
                    let mut restored = vec![];
                    for (field, ft) in &record.fields {
                        let key = format!("zzpart{}x{}", param.span.start, field.text);
                        pattern.push(format!("{}: {key}", field.text));
                        fields.push(format!("{key}: {}", ty(ft)?));
                        init.push(format!("{key}: {key}"));
                        restored.push(format!("{}: zzframe.{key}", field.text));
                    }
                    let kind = &record.name.text;
                    unpack += &format!("let {kind} {{ {} }} = {x}; ", pattern.join(", "));
                    restore += &format!("let {x} = {kind} {{ {} }}; ", restored.join(", "));
                    for r in uses {
                        if exprs.clone().any(|e| {
                            matches!(&e.kind,E::Unary(op,_) if op=="defer")
                                && e.span.start <= r.span.start
                                && r.span.end <= e.span.end
                        }) {
                            // Keep the original reference in final cleanup so the
                            // affine checker sees every read and move together.
                            continue;
                        }
                        if let Some((span, field)) = projections.get(&r.span.start) {
                            reads.insert(
                                r.span.start,
                                (*span, format!("zzframe.zzpart{}x{field}", param.span.start)),
                            );
                        } else {
                            return Err(Diagnostic::new(
                                "SHK-T013",
                                r.span,
                                "only final stream cleanup can consume an affine parameter",
                            ));
                        }
                    }
                    self.affine.retain(|p| p != x);
                    continue;
                }
                extra_types += &format!(", {}", ty(t)?);
                extra_params += &format!(", {x}: {}", ty(t)?);
                extra_values += &format!(", {x}");
                continue;
            }
            fields.push(format!("arg{x}: {}", ty(t)?));
            init.push(format!("arg{x}: {x}"));
            load += &format!("let {x} = zzframe.arg{x}; ");
        }
        let mut names = HashMap::new();
        let mut loop_starts = vec![];
        let mut locals = vec![stmts.as_slice()];
        for e in exprs.clone() {
            if let E::While(_, _, body) = &e.kind
                && yields
                    .iter()
                    .any(|y| body.span.start < y.start && y.end < body.span.end)
                && let E::Block(ss, _) = &body.kind
            {
                loop_starts.push(e.span.start);
                locals.push(ss);
            }
        }
        for s in locals.into_iter().flatten() {
            let Statement::Let {
                mutable,
                name,
                value,
                annotation,
                ..
            } = s
            else {
                continue;
            };
            let id = name.span.start;
            // Keep ephemeral values (including inferred await results) in their segment.
            let spans_segments = references.iter().any(|n| {
                scopes.resolve(&n.text, n.span.start) == Some(id)
                    && (yields
                        .iter()
                        .any(|y| value.span.end <= y.start && y.end <= n.span.start)
                        || cleanup_scopes
                            .iter()
                            .any(|b| b.start <= n.span.start && n.span.end <= b.end)
                        || loop_starts
                            .iter()
                            .any(|&l| value.span.end <= l && l < n.span.start))
            });
            if !*mutable && !spans_segments {
                continue;
            }
            let v = copied(src, value.span.start, value.span.end);
            let t = if let Some(t) = annotation {
                ty(t)?
            } else {
                match &value.kind {
                    E::Lit(Literal::Int(_)) => "Int".into(),
                    E::Lit(Literal::Bool(_)) => "Bool".into(),
                    E::Lit(Literal::String(_)) => "String".into(),
                    E::Lit(Literal::Char(_)) => "Char".into(),
                    E::Lit(Literal::Float(_)) => "Float".into(),
                    E::Var(n)
                        if let Some((_, t)) = f.params.iter().find(|(p, _)| {
                            Some(p.span.start) == scopes.resolve(&n.text, n.span.start)
                        }) =>
                    {
                        ty(t)?
                    }
                    _ => item.clone(),
                }
            };
            let slot = format!("zzlocal{id}");
            let at = shiki_syntax::lex(&src[start..id])?
                .into_iter()
                .rev()
                .find(|t| t.text(&src[start..id]) == "let")
                .ok_or_else(|| error(name.span, "expected stream local"))?
                .span
                .start
                + start;
            if *mutable {
                if !matches!(value.kind, E::Lit(_)) {
                    return Err(error(
                        value.span,
                        "mutable stream state requires a literal initializer",
                    ));
                }
                fields.push(format!("{slot}: {t}"));
                init.push(format!("{slot}: {v}"));
                load += &format!("let mut {slot} = zzframe.{slot}; ");
                save += &format!("zzframe.{slot} = {slot}; ");
                registrations.insert(at, format!("{slot} = {v}; "));
                names.insert(id, slot);
                events.push((at, value.span.end, None));
            } else {
                fields.push(format!("{slot}: Option[{t}]"));
                init.push(format!("{slot}: None"));
                registrations.insert(at, format!("zzframe.{slot} = Some("));
                registrations.insert(value.span.end, "); ".into());
                events.push((at, value.span.start, None));
                events.push((value.span.end, value.span.end, None));
                names.insert(id, format!("zzframe.{slot}.unwrap()"));
            }
        }
        for at in returns {
            registrations.insert(
                at,
                format!("{{ {save} zzframe.pc = -1; return (None, zzframe{extra_values}) }}"),
            );
        }
        let render = |a: usize, b: usize| {
            let mut out = String::new();
            let mut pos = a;
            for n in &references {
                if n.span.start < pos || n.span.end > b {
                    continue;
                }
                if let Some((span, access)) = reads.get(&n.span.start) {
                    out += &copied(src, pos, span.start);
                    out += &renamed(src, *span, access);
                    pos = span.end;
                } else if let Some(id) = scopes.resolve(&n.text, n.span.start)
                    && let Some(alias) = names.get(&id)
                {
                    out += &copied(src, pos, n.span.start);
                    out += &renamed(src, n.span, alias);
                    pos = n.span.end;
                }
            }
            out += &copied(src, pos, b);
            out
        };
        let mut iteration = String::new();
        let mut repeat = None;
        let mut jumps = HashMap::new();
        for e in exprs {
            match &e.kind {
                E::Unary(op, b) if op == "defer" => {
                    let flag = format!("cleanup{}", e.span.start);
                    fields.push(format!("{flag}: Bool"));
                    init.push(format!("{flag}: false"));
                    registrations.insert(e.span.start, format!("zzframe.{flag} = true; "));
                    cleanup += &format!(
                        "defer {{ if zzframe.{flag} {{ {} }} }}; ",
                        render(b.span.start, b.span.end)
                    );
                    events.push((e.span.start, e.span.end, None));
                }
                E::Unary(op, b) if op == "yield" => {
                    events.push((e.span.start, e.span.end, Some(b.as_ref())))
                }
                E::While(cond, _, body)
                    if body.any(&mut |q| matches!(&q.kind,E::Unary(op,_) if op=="yield")) =>
                {
                    let E::Block(ss, _) = &body.kind else {
                        unreachable!()
                    };
                    let test = if text(src, e.span).starts_with("loop") {
                        "true".to_string()
                    } else {
                        render(cond.span.start, cond.span.end)
                    };
                    if repeat.is_some() {
                        return Err(error(e.span, "only one terminal stream loop is supported"));
                    }
                    repeat = Some((
                        e.span.start,
                        body.span.start + 1,
                        body.span.end - 1,
                        e.span.end,
                        test,
                    ));
                    let mut nested = Vec::<Span>::new();
                    body.any(&mut |q| {
                        if nested
                            .iter()
                            .any(|s| q.span.start >= s.start && q.span.end <= s.end)
                        {
                            return false;
                        }
                        match q.kind {
                            E::For(..) | E::While(..) | E::Closure(_) => nested.push(q.span),
                            E::Break(None, None) | E::Continue(None) => {
                                jumps.insert(q.span.start, matches!(q.kind, E::Continue(_)));
                                events.push((q.span.start, q.span.end, None));
                            }
                            _ => {}
                        }
                        false
                    });
                    for s in ss {
                        let Statement::Discard(Expr {
                            kind: E::Unary(op, b),
                            span,
                        }) = s
                        else {
                            continue;
                        };
                        if op == "yield" {
                            events.push((span.start, span.end, Some(b.as_ref())));
                        } else if op == "defer" {
                            let flag = format!("cleanup{}", span.start);
                            fields.push(format!("{flag}: Bool"));
                            init.push(format!("{flag}: false"));
                            registrations.insert(span.start, format!("zzframe.{flag} = true; "));
                            let body = render(b.span.start, b.span.end);
                            cleanup += &format!("defer {{ if zzframe.{flag} {{ {body} }} }}; ");
                            iteration = format!(
                                "if zzframe.{flag} {{ zzframe.{flag} = false; {body} }}; {iteration}"
                            );
                            events.push((span.start, span.end, None));
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(y) = yields
            .iter()
            .find(|y| !events.iter().any(|(a, _, v)| *a == y.start && v.is_some()))
        {
            return Err(error(
                *y,
                "unsupported nested stream yield; yield directly in the generator or terminal loop",
            ));
        }
        events.sort_by_key(|ev| ev.0);
        let mut segment = String::new();
        let mut back = None;
        let mut end = f.body.span.end - 1;
        for (a, b, value) in events {
            if let Some((l, r, last, after, ref test)) = repeat
                && a >= r
                && back.is_none()
            {
                segment += &render(start, l);
                code += &format!(
                    "if zzframe.pc == {pc} {{ {segment}\n {save} zzframe.pc = {}; continue }}\n",
                    pc + 1
                );
                pc += 1;
                back = Some(pc);
                segment = format!("if !({test}) {{ zzframe.pc = -1; break None }}; ");
                if !src[after..end]
                    .trim_matches([' ', ';', '\n', '\r', '\t'])
                    .is_empty()
                {
                    return Err(error(f.body.span, "stream loop must be terminal"));
                }
                end = last;
                start = r;
            }
            if start > a || b > end {
                return Err(error(f.body.span, "unsupported stream statement order"));
            }
            segment += &render(start, a);
            if let Some(register) = registrations.get(&a) {
                segment += register;
            }
            if let Some(again) = jumps.get(&a) {
                let target = if *again {
                    format!(
                        "{iteration} {save} zzframe.pc = {}; continue",
                        back.expect("loop jump")
                    )
                } else {
                    format!("{save} zzframe.pc = -1; break None")
                };
                segment += &format!("{{ {target} }}");
            }
            start = b;
            if let Some(v) = value {
                let value = render(v.span.start, v.span.end);
                code += &format!(
                    "if zzframe.pc == {pc} {{ {segment}\n let zzitem = {value}; {save} zzframe.pc = {}; break Some(zzitem) }}\n",
                    pc + 1
                );
                pc += 1;
                segment.clear();
            }
        }
        segment += &render(start, end);
        let finish = if let Some(back) = back {
            format!("{iteration} {save} zzframe.pc = {back}; continue")
        } else {
            format!("{save} zzframe.pc = -1; break None")
        };
        code += &format!("if zzframe.pc == {pc} {{ {segment}\n {finish} }}\nbreak None");
        let state = |frame: String| {
            if extra_types.is_empty() {
                frame
            } else {
                format!("({frame}{extra_types})")
            }
        };
        let result = state(format!("ZzFrame{n}"));
        let literal = format!("ZzFrame{n} {{ {} }}", init.join(", "));
        let initial = if extra_values.is_empty() {
            literal
        } else {
            format!("({literal}{extra_values})")
        };
        Ok(format!(
            "struct ZzFrame{n} {{ {} }}
fn {n}({}) -> {result}{effects} {{ {unpack} {initial} }}
{mode}fn zzstep{n}(zzinput: ZzFrame{n}{extra_params}) -> (Option[{item}], ZzFrame{n}{extra_types}){effects} {{
 let mut zzframe = zzinput
 let zzout: Option[{item}] = loop {{ {load} errdefer {{ {save} zzclose{n}(zzframe) }}; {code} }}
 (zzout, zzframe{extra_values})
}}
fn zzclose{n}(zzframe: ZzFrame{n}){effects} {{ {load} {restore} {cleanup} }}
",
            fields.join(", "),
            params.join(", "),
        ))
    }
}

pub fn lower(src: &mut String, iterator_only: bool) -> Fallible<Origin> {
    if !src.contains("generator") {
        return Ok(Origin::same(src));
    }
    let tokens = shiki_syntax::lex(src)?
        .into_iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
        .collect::<Vec<_>>();
    let w = tokens.iter().map(|t| t.text(src)).collect::<Vec<_>>();
    let mut input = src.clone();
    let mut starts = HashMap::new();
    for (i, pair) in w.windows(2).enumerate() {
        if pair == ["generator", "fn"]
            && let Some(name) = tokens.get(i + 2)
        {
            let asynchronous = i > 0 && w[i - 1] == "async";
            let start = tokens[i - usize::from(asynchronous)].span.start;
            if asynchronous {
                input.replace_range(start..start + 5, "     ");
            }
            starts.insert(name.span.start, (start, asynchronous));
        }
    }
    if starts.is_empty() {
        return Ok(Origin::same(src));
    }
    let program = shiki_syntax::parse_syntax(&input)?;
    let mut scopes = Scopes::default();
    for f in &program.functions {
        scopes.index(f);
    }
    let mut defs = HashMap::new();
    let mut edits = vec![];
    for f in &program.functions {
        let Some(&(start, asynchronous)) = starts.get(&f.name.span.start) else {
            continue;
        };
        let Some(Type::Named(result, args)) = &f.result else {
            continue;
        };
        if !asynchronous && result.text == "Iterator" && args.len() == 1 {
            continue;
        }
        let expected = if asynchronous {
            "AsyncStream"
        } else {
            "Stream"
        };
        if result.text != expected || args.len() != 1 {
            return Err(error(
                result.span,
                if asynchronous {
                    "async generator fn must declare an AsyncStream[T] result"
                } else {
                    "generator fn must declare an Iterator[T] result"
                },
            ));
        }
        if !asynchronous && iterator_only {
            return Err(Diagnostic::new(
                "SHK-B001",
                result.span,
                "this target does not support Stream[T] cursors; use Iterator[T] for a portable synchronous generator",
            ));
        }
        if asynchronous && !f.effects.labels.contains("Async") {
            return Err(Diagnostic::new(
                "SHK-E001",
                result.span,
                "async generator requires Async",
            ));
        }
        if !f.generics.is_empty() {
            return Err(Diagnostic::new(
                "SHK-B001",
                f.name.span,
                "generic stream generators are not supported",
            ));
        }
        let affine: Vec<_> = f
            .params
            .iter()
            .filter_map(|(p, t)| {
                let Type::Named(n, _) = t else { return None };
                (program
                    .structs
                    .iter()
                    .any(|s| s.affine && s.name.text == n.text)
                    || program
                        .enums
                        .iter()
                        .any(|s| s.affine && s.name.text == n.text))
                .then(|| p.text.clone())
            })
            .collect();
        let mut def = Producer {
            has_affine: !affine.is_empty(),
            affine,
            name: f.name.text.clone(),
            item: ty(&args[0])?,
            asynchronous,
        };
        edits.push((start, f.body.span.end, def.emit(src, f, &scopes, &program)?));
        defs.insert(f.name.text.clone(), def);
    }
    if defs.is_empty() {
        return Ok(Origin::same(src));
    }
    // A frame is an implementation detail. Only a lexical cursor may own it.
    // Reject unbound constructor calls and references to the generated symbols.
    for t in &tokens {
        let word = t.text(src);
        if [
            "zzpart", "zzlocal", "zzframe", "zzinput", "zzout", "zzcursor", "zzhead", "zzitems",
            "zzrest", "zzitem", "zzvalue", "zzstep", "zzclose", "ZzFrame",
        ]
        .iter()
        .any(|prefix| word.starts_with(prefix))
        {
            return Err(error(t.span, "reserved stream lowering identifier"));
        }
    }
    // Propagate a known producer through direct tail-returning factories.
    // The ordinary checker still checks each call and its declared effects.
    let mut forwarded = HashSet::new();
    loop {
        let count = defs.len();
        for f in &program.functions {
            if f.asynchronous || defs.contains_key(&f.name.text) {
                continue;
            }
            let Some(Type::Named(result, items)) = &f.result else {
                continue;
            };
            if !matches!(result.text.as_str(), "Stream" | "AsyncStream") {
                continue;
            }
            let E::Block(_, Some(tail)) = &f.body.kind else {
                continue;
            };
            let E::Call(c, _) = &tail.kind else { continue };
            let Some(d) = defs.get(&c.name.text).cloned() else {
                continue;
            };
            if d.has_affine
                || (result.text == "AsyncStream") != d.asynchronous
                || items.len() != 1
                || ty(&items[0])? != d.item
            {
                return Err(error(result.span, "incompatible stream factory result"));
            }
            let mut level = 0;
            let mut last = result.span.end;
            for t in &tokens[tokens.partition_point(|t| t.span.start < result.span.end)..] {
                match t.text(src) {
                    "[" => level += 1,
                    "]" => {
                        level -= 1;
                        if level == 0 {
                            last = t.span.end;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            edits.push((result.span.start, last, format!("ZzFrame{}", d.name)));
            forwarded.insert(tail.span);
            defs.insert(f.name.text.clone(), d);
        }
        if defs.len() == count {
            break;
        }
    }
    let mut bindings = vec![];
    let mut direct = vec![];
    let mut calls = HashSet::new();
    let mut captures = vec![];
    let mut uses = HashSet::new();
    let mut repeated = vec![];
    let mut loops = HashMap::new();
    for f in &program.functions {
        f.body.any(&mut |e| {
            match &e.kind {
                E::While(_, _, _) => repeated.push(e.span),
                E::For(_, _, _, b) => repeated.push(b.span),
                _ => {}
            }
            match &e.kind {
                E::Closure(c) => captures.push(c.body.span),
                E::Var(n) => {
                    uses.insert(n.span.start);
                    if defs.contains_key(&n.text) && scopes.resolve(&n.text, n.span.start).is_none()
                    {
                        calls.insert(e.span);
                    }
                }
                E::Call(c, _)
                    if defs.contains_key(&c.name.text)
                        && scopes.resolve(&c.name.text, c.name.span.start).is_none() =>
                {
                    calls.insert(e.span);
                }
                E::For(p, base, spec, body)
                    if spec.label.is_none()
                        && spec.invariants.is_empty()
                        && spec.decreases.is_none() =>
                {
                    loops.insert(base.span.start, (e.span, p.span, body.span));
                    if let E::Call(c, _) = &base.kind
                        && scopes.resolve(&c.name.text, c.name.span.start).is_none()
                        && let Some(d) = defs.get(&c.name.text)
                        && !d.asynchronous
                    {
                        direct.push((base.span, d));
                    }
                }
                _ => {}
            }
            if let E::Block(ss, _) = &e.kind {
                for s in ss {
                    if let Statement::Let {
                        name,
                        value,
                        annotation,
                        ..
                    } = s
                        && let E::Call(c, _) = &value.kind
                        && scopes.resolve(&c.name.text, c.name.span.start).is_none()
                        && let Some(d) = defs.get(&c.name.text)
                    {
                        bindings.push((
                            name.clone(),
                            value.span,
                            e.span.end,
                            d,
                            f.asynchronous,
                            annotation.clone(),
                        ));
                    }
                }
            }
            false
        });
    }
    for call in forwarded {
        calls.remove(&call);
    }
    for (call, _) in &direct {
        calls.remove(call);
    }
    for (_, call, ..) in &bindings {
        calls.remove(call);
    }
    if let Some(span) = calls.iter().min_by_key(|s| s.start) {
        return Err(error(
            *span,
            "bind a stream constructor directly to a local cursor",
        ));
    }
    let cursors = bindings
        .into_iter()
        .map(|(name, call, end, d, a, annotation)| (Some(name), call, end, d, a, annotation))
        .chain(
            direct
                .into_iter()
                .map(|(call, d)| (None, call, 0, d, false, None)),
        );
    for (binding, call, end, d, asynchronous, annotation) in cursors {
        if let Some(t) = annotation {
            let kind = if d.asynchronous {
                "AsyncStream"
            } else {
                "Stream"
            };
            if ty(&t)? != format!("{kind}[{}]", d.item) {
                return Err(error(call, "stream binding has incompatible type"));
            }
        }
        let n = &d.name;
        let state = format!("zzcursor{}", call.start);
        let active = format!("{state}active");
        let wait = if d.asynchronous { "await " } else { "" };
        let mut args = String::new();
        let mut next = String::new();
        let mut update = String::new();
        let mut locals = String::new();
        for id in 0..d.affine.len() {
            args += &format!(", {state}arg{id}");
            next += &format!(", zzrest{id}");
            update += &format!("{state}arg{id} = zzrest{id}; ");
            locals += &format!("let mut {state}arg{id} = zzrest{id}; ");
        }
        let close =
            format!("if {active} {{ {active} = false; zzclose{n}({state}); {state}.pc = -1 }}");
        let constructor = copied(src, call.start, call.end);
        let init = if args.is_empty() {
            format!("let mut {state} = {constructor}")
        } else {
            format!("let (zzrest{next}) = {constructor}; let mut {state} = zzrest; {locals}")
        };
        let step = format!(
            "{{ if {state}.pc == -1 {{ None }} else {{ {active} = false; let (zzvalue, zzrest{next}) = {wait}zzstep{n}({state}{args}); {state} = zzrest; {update} {active} = true; if zzvalue.is_none() {{ {close} }}; zzvalue }} }}"
        );
        let expand_loop = |at: usize, setup: &str, edits: &mut Vec<(usize, usize, String)>| {
            let (whole, pattern, body) = loops[&at];
            edits.push((whole.start,body.start+1,format!(
                "{{ {setup} defer {{ {close} }}; loop {{ let zzhead = {step}; if zzhead.is_none() {{ break }}; let {} = zzhead.unwrap();",
                copied(src, pattern.start, pattern.end))));
            edits.push((body.end, body.end, " }".into()));
        };
        let Some(binding) = binding else {
            expand_loop(
                call.start,
                &format!("{init}; let mut {active} = false;"),
                &mut edits,
            );
            continue;
        };
        let i = tokens.partition_point(|t| t.span.start < binding.span.start);
        let x = &binding.text;
        let from = i - 1 - usize::from(w[i - 1] == "mut");
        edits.push((
            tokens[from].span.start,
            call.end,
            format!("{init}; let mut {active} = false; defer {{ {close} }}"),
        ));
        let mut consumed = false;
        for j in tokens.partition_point(|t| t.span.start < call.end)..tokens.len() {
            let span = tokens[j].span;
            if span.start >= end {
                break;
            }
            if w[j] != x
                || !uses.contains(&span.start)
                || scopes.resolve(x, span.start) != Some(binding.span.start)
            {
                continue;
            }
            if consumed {
                return Err(error(span, "stream already consumed or closed"));
            }
            if captures
                .iter()
                .any(|c| c.start >= call.end && c.start <= span.start && c.end >= span.end)
            {
                return Err(error(span, "a stream cannot be captured by a closure"));
            }
            if (loops.contains_key(&span.start)
                || matches!(w.get(j + 2), Some(&"collect" | &"close")))
                && repeated
                    .iter()
                    .any(|r| r.start >= call.end && r.start <= span.start && span.end <= r.end)
            {
                return Err(Diagnostic::new(
                    "SHK-T013",
                    span,
                    "single-pass stream may already be consumed in loop",
                ));
            }
            if loops.contains_key(&span.start) && !d.asynchronous {
                expand_loop(span.start, "", &mut edits);
                consumed = true;
                continue;
            }
            if d.asynchronous && !asynchronous {
                return Err(error(
                    span,
                    "async stream operations require an async function",
                ));
            }
            if w.get(j + 1) != Some(&".") || w.get(j + 3..j + 5) != Some(&["(", ")"][..]) {
                return Err(error(
                    span,
                    "single-pass stream cannot be copied or escape its scope",
                ));
            }
            if (w[j - 1] == "await") != d.asynchronous {
                return Err(error(
                    span,
                    "async stream operations require await, synchronous operations do not",
                ));
            }
            let repl = match w[j + 2] {
                "next" => step.clone(),
                "close" => {
                    consumed = true;
                    format!("{{ {close} }}")
                }
                "collect" => {
                    consumed = true;
                    format!(
                        "{{ let mut zzitems: Array[{}] = []; loop {{ let zzhead = {step}; if zzhead.is_none() {{ break }}; zzitems = zzitems.push(zzhead.unwrap()) }}; zzitems }}",
                        d.item
                    )
                }
                _ => return Err(error(span, "unknown stream operation")),
            };
            edits.push((
                tokens[j - usize::from(d.asynchronous)].span.start,
                tokens[j + 4].span.end,
                repl,
            ));
        }
    }
    edits.sort_by_key(|e| e.0);
    if edits.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err(error(Span::default(), "overlapping stream scopes"));
    }
    let (out, origin) = origin::apply(src, &edits);
    *src = out;
    Ok(origin)
}

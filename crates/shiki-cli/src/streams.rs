//! Host lowering for ADR 0325. Keep the stage-0 syntax and checker intact.
//! A suspended producer has a program counter and its live local bindings.
//! Construction, resume and cleanup retain the producer's effect row.
use shiki_syntax::{
    Diagnostic, Expr, ExprKind as E, Fallible, Function, Kind, Span, Statement, Type,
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
#[derive(Clone)]
struct Producer {
    name: String,
    item: String,
    asynchronous: bool,
    affine: Vec<String>,
}
impl Producer {
    fn emit(&self, src: &str, f: &Function) -> Fallible<String> {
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
        for (param, t) in &f.params {
            let x = &param.text;
            params.push(format!("{x}: {}", ty(t)?));
            if self.affine.contains(x) {
                extra_types += &format!(", {}", ty(t)?);
                extra_params += &format!(", {x}: {}", ty(t)?);
                extra_values += &format!(", {x}");
                continue;
            }
            fields.push(format!("arg{x}: {}", ty(t)?));
            init.push(format!("arg{x}: {x}"));
            load += &format!("let {x} = zzframe.arg{x}; ");
        }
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
        for s in stmts {
            if let Statement::Let {
                mutable: true,
                name,
                value,
                annotation,
                ..
            } = s
            {
                let x = &name.text;
                let v = text(src, value.span);
                let t = if let Some(t) = annotation {
                    ty(t)?
                } else if v.parse::<i64>().is_ok() {
                    "Int".into()
                } else if v.starts_with('"') {
                    "String".into()
                } else if matches!(v, "true" | "false") {
                    "Bool".into()
                } else {
                    return Err(error(name.span, "annotate the mutable stream local"));
                };
                if !matches!(value.kind, E::Lit(_))
                    || !(v.parse::<i64>().is_ok()
                        || matches!(v, "true" | "false")
                        || v.starts_with('"') && v.ends_with('"'))
                {
                    return Err(error(
                        value.span,
                        "stream state requires a literal initializer",
                    ));
                }
                fields.push(format!("var{x}: {t}"));
                init.push(format!("var{x}: {v}"));
                load += &format!("let mut {x} = zzframe.var{x}; ");
                save += &format!("zzframe.var{x} = {x}; ");
                let at = shiki_syntax::lex(&src[start..name.span.start])?
                    .into_iter()
                    .rev()
                    .find(|t| t.text(&src[start..name.span.start]) == "let")
                    .ok_or_else(|| error(name.span, "expected stream local"))?
                    .span
                    .start
                    + start;
                events.push((at, value.span.end, None));
            }
        }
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
                        text(src, b.span)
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
                        "true"
                    } else {
                        text(src, cond.span)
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
                        if let Statement::Discard(Expr {
                            kind: E::Unary(op, b),
                            span,
                        }) = s
                            && op == "yield"
                        {
                            events.push((span.start, span.end, Some(b.as_ref())))
                        }
                    }
                }
                _ => {}
            }
        }
        events.sort_by_key(|ev| ev.0);
        let mut segment = String::new();
        let mut back = None;
        let mut end = f.body.span.end - 1;
        for (a, b, value) in events {
            if let Some((l, r, last, after, test)) = repeat
                && a >= r
                && back.is_none()
            {
                segment += &src[start..l];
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
            segment += &src[start..a];
            if let Some(register) = registrations.get(&a) {
                segment += register;
            }
            if let Some(again) = jumps.get(&a) {
                let target = if *again {
                    format!("zzframe.pc = {}; continue", back.expect("loop jump"))
                } else {
                    "zzframe.pc = -1; break None".into()
                };
                segment += &format!("{{ {save} {target} }}");
            }
            start = b;
            if let Some(v) = value {
                let value = text(src, v.span);
                code += &format!(
                    "if zzframe.pc == {pc} {{ {segment}\n let zzitem = {value}; {save} zzframe.pc = {}; break Some(zzitem) }}\n",
                    pc + 1
                );
                pc += 1;
                segment.clear();
            }
        }
        segment += &src[start..end];
        let finish = if let Some(back) = back {
            format!("zzframe.pc = {back}; continue")
        } else {
            "zzframe.pc = -1; break None".into()
        };
        code += &format!("if zzframe.pc == {pc} {{ {segment}\n {save} {finish} }}\nbreak None");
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
fn {n}({}) -> {result}{effects} {{ {initial} }}
{mode}fn zzstep{n}(zzinput: ZzFrame{n}{extra_params}) -> (Option[{item}], ZzFrame{n}{extra_types}){effects} {{
 let mut zzframe = zzinput
 let zzout: Option[{item}] = loop {{ {load} errdefer {{ {save} zzclose{n}(zzframe) }}; {code} }}
 (zzout, zzframe{extra_values})
}}
fn zzclose{n}(zzframe: ZzFrame{n}){effects} {{ {load} {cleanup} }}
",
            fields.join(", "),
            params.join(", "),
        ))
    }
}

pub fn lower(mut src: String) -> Fallible<String> {
    if !src.contains("generator") || !src.contains("Stream") {
        return Ok(src);
    }
    let tokens = shiki_syntax::lex(&src)?
        .into_iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
        .collect::<Vec<_>>();
    let w = tokens.iter().map(|t| t.text(&src)).collect::<Vec<_>>();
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
        return Ok(src);
    }
    let program = shiki_syntax::parse_syntax(&input)?;
    let mut defs = HashMap::new();
    let mut edits = vec![];
    for f in &program.functions {
        let Some(&(start, asynchronous)) = starts.get(&f.name.span.start) else {
            continue;
        };
        let Some(Type::Named(result, args)) = &f.result else {
            continue;
        };
        if !asynchronous && result.text == "Iterator" {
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
                &format!("generator must declare a {expected}[T] result"),
            ));
        }
        if asynchronous && !f.effects.labels.contains("Async") {
            return Err(Diagnostic::new(
                "SHK-E001",
                result.span,
                "async generator requires Async",
            ));
        }
        let affine = f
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
        let def = Producer {
            affine,
            name: f.name.text.clone(),
            item: ty(&args[0])?,
            asynchronous,
        };
        edits.push((start, f.body.span.end, def.emit(&src, f)?));
        defs.insert(f.name.text.clone(), def);
    }
    if defs.is_empty() {
        return Ok(src);
    }
    // A frame is an implementation detail. Only a lexical cursor may own it.
    // Reject unbound constructor calls and references to the generated symbols.
    for t in &tokens {
        let word = t.text(&src);
        if [
            "zzframe", "zzinput", "zzout", "zzcursor", "zzhead", "zzitems", "zzrest", "zzitem",
            "zzvalue", "zzstep", "zzclose", "ZzFrame",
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
            if !d.affine.is_empty()
                || (result.text == "AsyncStream") != d.asynchronous
                || items.len() != 1
                || ty(&items[0])? != d.item
            {
                return Err(error(result.span, "incompatible stream factory result"));
            }
            let mut level = 0;
            let mut last = result.span.end;
            for t in &tokens[tokens.partition_point(|t| t.span.start < result.span.end)..] {
                match t.text(&src) {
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
    let mut loops = HashMap::new();
    for f in &program.functions {
        f.body.any(&mut |e| {
            match &e.kind {
                E::Closure(c) => captures.push(c.body.span),
                E::Var(n) => {
                    uses.insert(n.span.start);
                    if defs.contains_key(&n.text) {
                        calls.insert(e.span);
                    }
                }
                E::Call(c, _) if defs.contains_key(&c.name.text) => {
                    calls.insert(e.span);
                }
                E::For(p, base, spec, body)
                    if spec.label.is_none()
                        && spec.invariants.is_empty()
                        && spec.decreases.is_none() =>
                {
                    loops.insert(base.span.start, (e.span, p.span, body.span));
                    if let E::Call(c, _) = &base.kind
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
        let close =
            format!("if {active} {{ {active} = false; zzclose{n}({state}); {state}.pc = -1 }}");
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
        let constructor = text(&src, call);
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
                text(&src,pattern))));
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
            if w[j] != x || !uses.contains(&span.start) {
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
    let mut limit = src.len();
    for (a, b, replacement) in edits.into_iter().rev() {
        if b > limit {
            return Err(error(Span::default(), "overlapping stream scopes"));
        }
        src.replace_range(a..b, &replacement);
        limit = a;
    }
    Ok(src)
}

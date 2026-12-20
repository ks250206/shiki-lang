//! Specialize a finite structured task tree to a synchronous Core dispatch
//! loop (ADR 0289). Use the checked synchronous front end as a typed builder:
//! only compiler names, closed types, escaped literals and fixed operators
//! enter the generated program. No source snippets or runtime evaluation.
use super::{Program, Unsupported, core};
use crate::{Checked, Ty};
use shiki_syntax::{Expr, ExprKind as E, Function, Literal as L, Statement as S};
use std::collections::HashMap;

type Env = HashMap<String, String>;

pub(super) fn lower(
    c: &Checked<'_>,
    main: &Function,
) -> Result<Program<core::Function>, Unsupported> {
    let fail = Unsupported {
        span: main.name.span,
        feature: "async state machine subset",
    };
    let mut m = Machine::new(c);
    m.function(main, vec![]).ok_or(fail.clone())?;
    let result = &c
        .globals
        .functions
        .get(&main.name.text)
        .ok_or(fail.clone())?
        .result;
    let exits = m.exits(result).ok_or(fail.clone())?;
    let src = m.render(&exits);
    let ast = shiki_syntax::parse(&src).map_err(|_| fail.clone())?;
    let checked = crate::check(&ast).map_err(|_| fail)?;
    // Generated offsets are not positions in the user's file. Attribute
    // dispatch failures to the async entry until per-state maps exist.
    let mut program = super::lower_checked_to_core(&checked).map_err(|mut u| {
        u.span = main.name.span;
        u
    })?;
    let span = main.name.span;
    for fun in &mut program.functions {
        // `exit{k}` traps through its precondition. Report what the
        // evaluator reports for that main result (ADR 0114).
        let exit = fun
            .signature
            .item
            .name
            .rsplit("::")
            .next()
            .and_then(|n| n.strip_prefix("shikiexit"))
            .and_then(|k| k.parse::<usize>().ok())
            .and_then(|k| exits.get(k));
        for block in &mut fun.blocks {
            if let (Some(message), Some(term)) = (exit, &mut block.terminator)
                && let core::Exit::Trap { code, message: m } = &mut term.kind
            {
                *code = "SHK-R011".into();
                *m = message.clone();
            }
        }
        fun.signature.item.span = span;
        for block in &mut fun.blocks {
            block.span = span;
            for param in &mut block.params {
                param.span = span;
            }
            for inst in &mut block.instructions {
                inst.result.span = span;
            }
            if let Some(term) = &mut block.terminator {
                term.span = span;
            }
        }
    }
    Ok(program)
}

// Every invocation owns disjoint slots. 0 = dormant, positive = runnable,
// -1 = finished, -next = queued with a unique continuation.
struct Frame {
    id: usize,
    next: usize,
    env: Env,
    body: String,
    cleanup: Vec<(String, bool, String)>,
}
impl Frame {
    fn suspend(&mut self, init: &str) -> Wait {
        self.next += 1;
        let id = self.id;
        let next = self.next;
        self.body += &format!("{init} pc{id} = -{next}; }}; if pc{id} == {next} {{ ");
        Wait { id, next }
    }
    fn unwind(&self, error: &str) -> String {
        self.cleanup
            .iter()
            .rev()
            .map(|(flag, err, body)| {
                let condition = if *err { error } else { "true" };
                format!("if {flag} {{ {flag} = false; if {condition} {{ {body} }} }}; ")
            })
            .collect()
    }
}

struct Wait {
    id: usize,
    next: usize,
}
impl Wait {
    fn queued(&self) -> String {
        format!("pc{} == -{}", self.id, self.next)
    }
    fn resume(&self) -> String {
        format!("pc{} = {}; progress = true; ", self.id, self.next)
    }
}

struct Machine<'a> {
    checked: &'a Checked<'a>,
    slots: String,
    slot_types: Vec<String>,
    may_trap: bool,
    frames: Vec<String>,
    cleanup: Vec<String>,
    // One past the last frame of each subtree: IDs are preorder.
    ends: Vec<usize>,
    // Every String an Err can carry: the scheduler's, the literal
    // arguments of Err and, once an Err takes a name, every literal.
    texts: Vec<String>,
    literals: Vec<String>,
    named_error: bool,
    computed_text: bool,
    groups: String,
    io: String,
    blocked: String,
    sends: Vec<(String, Wait, String, String)>,
    receives: Vec<(String, Wait, String)>,
    timers: String,
    capacities: HashMap<String, usize>,
    receivers: HashMap<String, String>,
}

fn initial(t: &Ty) -> Option<String> {
    Some(match t {
        Ty::Unit => "()".into(),
        Ty::Int => "0".into(),
        Ty::Bool => "false".into(),
        Ty::String => "\"\"".into(),
        Ty::Result(x, e) if **e == Ty::String => format!("Ok({})", initial(x)?),
        Ty::Option(x) => {
            initial(x)?;
            "None".into()
        }
        Ty::Array(x) => {
            initial(x)?;
            "[]".into()
        }
        Ty::Named(n, _) if n == "BroadcastRecv" => "Closed".into(),
        Ty::Named(n, ts) if n == shiki_syntax::TUPLE && ts.len() == 2 => {
            format!("({}, {})", initial(&ts[0])?, initial(&ts[1])?)
        }
        _ => return None,
    })
}

impl<'a> Machine<'a> {
    fn new(checked: &'a Checked<'a>) -> Self {
        Self {
            checked,
            slots: String::new(),
            slot_types: vec![],
            may_trap: false,
            frames: vec![],
            cleanup: vec![],
            ends: vec![],
            texts: vec![
                "channel closed".into(),
                "timeout".into(),
                "deadlock: every task is waiting on a channel or lock".into(),
            ],
            literals: vec![],
            named_error: false,
            computed_text: false,
            groups: String::new(),
            io: String::new(),
            blocked: String::new(),
            sends: vec![],
            receives: vec![],
            timers: String::new(),
            capacities: HashMap::new(),
            receivers: HashMap::new(),
        }
    }
    fn slot(&mut self, t: &Ty) -> Option<String> {
        // Bound specialization and pairwise handoff tests, including
        // repeated instantiations of the same source function.
        if self.slot_types.len() >= 128 {
            return None;
        }
        let name = format!("slot{}", self.slot_types.len());
        self.slot_types.push(t.to_string());
        self.slots += &format!("let mut {name}: {t} = {};\n", initial(t)?);
        Some(name)
    }
    fn frame(&mut self, t: &Ty) -> Option<Frame> {
        let id = self.frames.len();
        if id >= 32 {
            return None;
        }
        self.frames.push(String::new());
        self.cleanup.push(String::new());
        self.ends.push(id + 1);
        let start = usize::from(id == 0);
        self.slots += &format!(
            "let mut pc{id} = {start}; let mut result{id}: {t} = {};\n",
            initial(t)?
        );
        Some(Frame {
            id,
            next: 1,
            env: Env::new(),
            body: format!("if pc{id} == 1 {{ "),
            cleanup: vec![],
        })
    }
    fn finish(&mut self, f: Frame, value: &str, t: &Ty) -> usize {
        let id = f.id;
        let error = if matches!(t, Ty::Result(..)) {
            format!("match result{id} {{ Err(_) => true, Ok(_) => false }}")
        } else {
            "false".into()
        };
        self.cleanup[id] = f.unwind("true");
        self.ends[id] = self.frames.len();
        self.frames[id] = format!(
            "{} result{id} = {value}; pc{id} = -1; {} progress = true; }}\n",
            f.body,
            f.unwind(&error)
        );
        id
    }
    fn function(&mut self, fun: &Function, args: Vec<String>) -> Option<usize> {
        if fun.decreases.is_some()
            || !fun.asynchronous
            || !fun.generics.is_empty()
            || !fun.local_params.is_empty()
            || !fun.requires.is_empty()
            || !fun.ensures.is_empty()
            || args.len() != fun.params.len()
        {
            return None;
        }
        // In this closed subset only checked arithmetic and indexing
        // can raise a guest trap. Generated queue indices are in bounds.
        self.may_trap |= fun
            .body
            .any(&mut |e| matches!(e.kind, E::Binary(..) | E::Index(..)));
        let types = &self.checked.types;
        let (texts, literals) = (&mut self.texts, &mut self.literals);
        let (named, computed) = (&mut self.named_error, &mut self.computed_text);
        fun.body.any(&mut |e| {
            match &e.kind {
                E::Lit(L::String(text)) => literals.push(text.to_string()),
                E::Call(n, args) if n.text == "Err" => match args.first().map(|a| &a.kind) {
                    Some(E::Lit(L::String(text))) => texts.push(text.to_string()),
                    _ => *named = true,
                },
                E::Binary(..) if types.get(&e.span) == Some(&Ty::String) => *computed = true,
                _ => {}
            }
            false
        });
        let t = &self.checked.globals.functions.get(&fun.name.text)?.result;
        let mut f = self.frame(t)?;
        for ((n, _), arg) in fun.params.iter().zip(args) {
            f.env.insert(n.text.clone(), arg);
        }
        let E::Block(stmts, tail) = &fun.body.kind else {
            return None;
        };
        for s in stmts {
            match s {
                S::Let {
                    mutable: false,
                    local: false,
                    name,
                    value,
                    ..
                } => {
                    let val = if let Some(q) = self.channel(&mut f, value) {
                        q
                    } else {
                        let val = self.expr(&mut f, value)?;
                        let slot = self.slot(self.checked.types.get(&value.span)?)?;
                        f.body += &format!("{slot} = {val}; ");
                        slot
                    };
                    f.env.insert(name.text.clone(), val);
                }
                S::Discard(Expr {
                    kind: E::Unary(op, b),
                    ..
                }) if matches!(op.as_str(), "defer" | "errdefer") => {
                    let flag = self.slot(&Ty::Bool)?;
                    let E::Block(ss, tail) = &b.kind else {
                        return None;
                    };
                    let mut text = String::new();
                    for stmt in ss {
                        let S::Discard(e) = stmt else { return None };
                        text += &format!("{}; ", pure(&f.env, e)?);
                    }
                    if let Some(e) = tail {
                        text += &format!("{}; ", pure(&f.env, e)?);
                    }
                    f.body += &format!("{flag} = true; ");
                    f.cleanup.push((flag, op == "errdefer", text));
                }
                S::Discard(e) => {
                    let val = self.expr(&mut f, e)?;
                    // An awaited value already sits in its slot. A bare
                    // name is no effect and no trap (ADR 0122).
                    if !val.chars().all(|c| c.is_ascii_alphanumeric()) {
                        f.body += &format!("{val}; ");
                    }
                }
                _ => return None,
            }
        }
        let value = match tail {
            Some(e) => self.expr(&mut f, e)?,
            None => "()".into(),
        };
        Some(self.finish(f, &value, t))
    }
    fn channel(&mut self, f: &mut Frame, e: &Expr) -> Option<String> {
        let E::Try(a) = &e.kind else { return None };
        let E::Unary(op, call) = &a.kind else {
            return None;
        };
        let E::Call(n, args) = &call.kind else {
            return None;
        };
        if op != "await" {
            return None;
        }
        let operation = crate::sync_api::operation(&n.text);
        let name = operation.as_deref().unwrap_or(&n.text);
        let q = format!("queue{}", self.capacities.len());
        if name == "Broadcast.subscribe" {
            let topic = operand(&f.env, &args[0])?;
            self.capacities.get(&topic)?;
            let rx = format!("cursor{}", self.receivers.len());
            self.slots += &format!("let mut {rx} = 0; ");
            f.body += &format!("{rx} = {topic}tail; {topic}count += 1; ");
            self.receivers.insert(rx.clone(), topic);
            return Some(rx);
        }
        let ty = self.checked.types.get(&e.span)?;
        let payload = match (name, ty) {
            ("Channel.new", Ty::Shared("Channel", t)) => t.as_ref(),
            ("Watch.new" | "Broadcast.new", Ty::Named(_, ts)) => ts.first()?,
            _ => return None,
        };
        if name == "Watch.new" {
            let value = operand(&f.env, &args[0])?;
            self.slots += &format!(
                "let mut {q}: {payload} = {}; let mut {q}tail = 0; let mut {q}closed = false; ",
                initial(payload)?
            );
            f.body += &format!("{q} = {value}; ");
            self.capacities.insert(q.clone(), 1);
            self.texts.push("watch closed".into());
            return Some(q);
        }
        let E::Lit(L::Int(cap @ 1..=1024)) = args[0].kind else {
            return None;
        };
        if name == "Broadcast.new" {
            self.texts.push("broadcast closed".into());
            self.slots += &format!("let mut {q}tail = 0; let mut {q}count = 0; ");
        }
        let values = vec![initial(payload)?; cap as usize].join(",");
        self.slots += &format!(
            "let mut {q}: Array[{payload}] = [{values}]; let mut {q}head = 0; let mut {q}len = 0; let mut {q}closed = false;\n"
        );
        self.capacities.insert(q.clone(), cap as usize);
        Some(q)
    }
    fn expr(&mut self, f: &mut Frame, e: &Expr) -> Option<String> {
        match &e.kind {
            E::Unary(op, call) if op == "await" => {
                let t = self.checked.types.get(&e.span)?;
                let dst = self.slot(t)?;
                self.task(f, call, t, &dst)?;
                Some(dst)
            }
            E::Call(n, args)
                if matches!(n.text.as_str(), "println" | "print" | "Ok" | "Some" | "Err")
                    && args.len() == 1 =>
            {
                Some(format!("{}({})", n.text, self.expr(f, &args[0])?))
            }
            E::Try(a) => {
                let src = self.expr(f, a)?;
                let dst = self.slot(self.checked.types.get(&e.span)?)?;
                let id = f.id;
                f.body += &format!(
                    "match {src} {{ Ok(x) => {{ {dst} = x }}, Err(e) => {{ result{id} = Err(e); pc{id} = -1; {} progress = true }} }}; }}; if pc{id} == {} {{ ",
                    f.unwind("true"),
                    f.next
                );
                Some(dst)
            }
            _ => pure(&f.env, e),
        }
    }
    fn spawn(&mut self, env: &Env, e: &Expr, t: &Ty) -> Option<usize> {
        let E::Call(n, args) = &e.kind else {
            return None;
        };
        let resource = crate::sync_api::operation(&n.text).is_some();
        if !resource && let Some(sig) = self.checked.globals.functions.get(&n.text) {
            let args = args
                .iter()
                .map(|a| operand(env, a))
                .collect::<Option<Vec<_>>>()?;
            return self.function(sig.function, args);
        }
        if !resource
            && !matches!(
                n.text.as_str(),
                "Channel.send"
                    | "Channel.recv"
                    | "Channel.close"
                    | "Task.sleep"
                    | "Task.join"
                    | "Task.zip"
                    | "Task.select"
                    | "Task.timeout"
            )
        {
            return None;
        }
        let mut child = self.frame(t)?;
        child.env = env.clone();
        let dst = self.slot(t)?;
        self.task(&mut child, e, t, &dst)?;
        Some(self.finish(child, &dst, t))
    }
    // Subtrees occupy contiguous slot ranges. Revoke ownership before
    // running cleanup, from innermost active child back to its parent.
    // Post-order in argument order: a child before its parent, an earlier
    // sibling before a later one, as the evaluator relays their output.
    fn order(&self, id: usize, out: &mut Vec<usize>) {
        let mut child = id + 1;
        while child < self.ends[id] {
            self.order(child, out);
            child = self.ends[child];
        }
        out.push(id);
    }
    fn cancel(&self, start: usize, end: usize) -> String {
        let mut ids = vec![];
        let mut root = start;
        while root < end {
            self.order(root, &mut ids);
            root = self.ends[root];
        }
        ids.into_iter()
            .map(|i| {
                format!(
                    "if pc{i} != 0 && pc{i} != -1 {{ pc{i} = -1; {} }}; ",
                    self.cleanup[i]
                )
            })
            .collect()
    }
    // Recheck in rotated order on every sweep. A negative pc is the
    // registration, so cancellation revokes it before any queue is claimed.
    fn sync_task(
        &mut self,
        f: &mut Frame,
        name: &str,
        args: &[Expr],
        dst: &str,
        t: &Ty,
    ) -> Option<()> {
        let wait = f.suspend("");
        let ready = format!("claimed = true; {}", wait.resume());
        let body = if name == "Channel.select_from" {
            let E::Array(channels) = &args[0].kind else {
                return None;
            };
            let count = channels.len();
            if !(1..=32).contains(&count) {
                self.texts.push("expected 1..32 channels".into());
                format!("{dst} = Err(\"expected 1..32 channels\"); {ready}")
            } else {
                let start = pure(&f.env, &args[1])?;
                let mut scan = format!(
                    "let mut offset = 0; while !claimed && offset < {count} {{ let index = ((({start}) % {count} + {count}) + offset) % {count}; "
                );
                for (i, ch) in channels.iter().enumerate() {
                    let q = operand(&f.env, ch)?;
                    let cap = self.capacities.get(&q)?;
                    scan += &format!(
                        "if index == {i} {{ if {q}len > 0 {{ {dst} = Ok(({i}, Some({q}[{q}head]))); {q}head = ({q}head + 1) % {cap}; {q}len -= 1; {ready} }} else if {q}closed {{ {dst} = Ok(({i}, None)); {ready} }} }}; "
                    );
                }
                scan + "offset += 1; }"
            }
        } else {
            let handle = operand(&f.env, &args[0])?;
            let q = self.receivers.get(&handle).unwrap_or(&handle);
            let cap = self.capacities.get(q)?;
            let arg = || operand(&f.env, args.get(1)?);
            let result = match name {
                "Channel.len" => format!("Ok({q}len)"),
                "Channel.is_closed" | "Watch.is_closed" => format!("Ok({q}closed)"),
                "Channel.try_send" => format!(
                    "if {q}closed {{ Err(\"channel closed\") }} else if {q}len == {cap} {{ Ok(false) }} else {{ {q}[({q}head + {q}len) % {cap}] = {}; {q}len += 1; Ok(true) }}",
                    arg()?
                ),
                "Channel.try_recv" => format!(
                    "if {q}len > 0 {{ let item = {q}[{q}head]; {q}head = ({q}head + 1) % {cap}; {q}len -= 1; Ok(Some(item)) }} else if {q}closed {{ Err(\"channel closed\") }} else {{ Ok(None) }}"
                ),
                "Watch.get" => format!("Ok({q})"),
                "Watch.version" => format!("Ok({q}tail)"),
                "Watch.close" | "Broadcast.close" => format!("{{ {q}closed = true; Ok(()) }}"),
                "Watch.send" => format!(
                    "if {q}closed {{ Err(\"watch closed\") }} else {{ {q} = {}; {q}tail += 1; Ok(()) }}",
                    arg()?
                ),
                "Watch.changed" => format!(
                    "if {q}tail > {} {{ Ok(Some(({q}tail, {q}))) }} else {{ Ok(None) }}",
                    arg()?
                ),
                "Broadcast.send" => format!(
                    "if {q}closed {{ Err(\"broadcast closed\") }} else {{ {q}[{q}tail % {cap}] = {}; {q}tail += 1; Ok({q}count) }}",
                    arg()?
                ),
                "Broadcast.recv" | "Broadcast.try_recv" => {
                    let read = format!(
                        "if {handle} < {q}tail - {cap} {{ let skipped = {q}tail - {cap} - {handle}; {handle} += skipped; Lagged(skipped) }} else if {handle} < {q}tail {{ let item = {q}[{handle} % {cap}]; {handle} += 1; Item(item) }} else {{ Closed }}"
                    );
                    if name == "Broadcast.recv" {
                        format!("Ok({read})")
                    } else {
                        format!(
                            "if {handle} < {q}tail || {q}closed {{ Ok(Some({read})) }} else {{ Ok(None) }}"
                        )
                    }
                }
                _ => return None,
            };
            let done = format!("let answer: {t} = {result}; {dst} = answer; {ready}");
            match name {
                "Watch.changed" => format!("if {q}tail > {} || {q}closed {{ {done} }}", arg()?),
                "Broadcast.recv" => format!("if {handle} < {q}tail || {q}closed {{ {done} }}"),
                _ => done,
            }
        };
        self.io += &format!("if !claimed && {} {{ {body} }}\n", wait.queued());
        self.blocked += &format!(
            "if {} {{ {dst} = Err(\"deadlock: every task is waiting on a channel or lock\"); {} }}\n",
            wait.queued(),
            wait.resume()
        );
        Some(())
    }
    fn task(&mut self, f: &mut Frame, e: &Expr, t: &Ty, dst: &str) -> Option<()> {
        let E::Call(n, args) = &e.kind else {
            return None;
        };
        if let Some(name) = crate::sync_api::operation(&n.text) {
            return self.sync_task(f, &name, args, dst, t);
        }
        match n.text.as_str() {
            "Channel.send" | "Channel.recv" | "Channel.close" => {
                let q = pure(&f.env, &args[0])?;
                let cap = self.capacities.get(&q)?;
                let wait = f.suspend("");
                let ready = format!("claimed = true; {}", wait.resume());
                let body = match n.text.as_str() {
                    "Channel.send" => {
                        let value = operand(&f.env, &args[1])?;
                        format!(
                            "if {q}closed {{ {dst} = Err(\"channel closed\"); {ready} }} else if {q}len < {cap} {{ {q}[({q}head + {q}len) % {cap}] = {value}; {q}len += 1; {dst} = Ok(()); {ready} }}"
                        )
                    }
                    "Channel.recv" => format!(
                        "if {q}len > 0 {{ {dst} = Ok(Some({q}[{q}head])); {q}head = ({q}head + 1) % {cap}; {q}len -= 1; {ready} }} else if {q}closed {{ {dst} = Ok(None); {ready} }}"
                    ),
                    _ => format!("{q}closed = true; {dst} = Ok(()); {ready}"),
                };
                self.io += &format!("if !claimed && {} {{ {body} }}\n", wait.queued());
                self.blocked += &format!(
                    "if {} {{ {dst} = Err(\"deadlock: every task is waiting on a channel or lock\"); {} }}\n",
                    wait.queued(),
                    wait.resume()
                );
                match n.text.as_str() {
                    "Channel.send" => {
                        self.sends
                            .push((q, wait, dst.into(), operand(&f.env, &args[1])?))
                    }
                    "Channel.recv" => self.receives.push((q, wait, dst.into())),
                    _ => {}
                }
            }
            "Task.join" | "Task.zip" | "Task.select" => {
                let mut ids = vec![];
                let mut start = String::new();
                for (index, a) in args.iter().enumerate() {
                    let item = match t {
                        Ty::Array(x) => &**x,
                        Ty::Named(_, ts) if n.text == "Task.zip" => ts.get(index)?,
                        Ty::Named(_, ts) => ts.get(1)?,
                        _ => return None,
                    };
                    let id = self.spawn(&f.env, a, item)?;
                    start += &format!("pc{id} = 1; ");
                    ids.push(id);
                }
                let wait = f.suspend(&start);
                let ready = wait.resume();
                if n.text != "Task.select" {
                    let done = ids
                        .iter()
                        .map(|i| format!("pc{i} == -1"))
                        .collect::<Vec<_>>()
                        .join(" && ");
                    let values = ids
                        .iter()
                        .map(|i| format!("result{i}"))
                        .collect::<Vec<_>>()
                        .join(",");
                    let result = if n.text == "Task.zip" {
                        format!("({values})")
                    } else {
                        format!("[{values}]")
                    };
                    self.groups += &format!(
                        "if {} && {done} {{ {dst} = {result}; {ready} }}\n",
                        wait.queued()
                    );
                } else {
                    let cancel = self.cancel(ids[0], self.frames.len());
                    for (index, i) in ids.iter().enumerate() {
                        self.groups += &format!(
                            "if {} && pc{i} == -1 {{ {dst} = ({index}, result{i}); {ready} {cancel} }}\n",
                            wait.queued()
                        );
                    }
                }
            }
            "Task.timeout" | "Task.sleep" => {
                // A lifted timeout forwards the caller's literal via a
                // parameter. Preserve the closed subset's duration bound.
                let ms = operand(&f.env, &args[0])?.parse::<u32>().ok()?;
                if ms > 600000 {
                    return None;
                }
                let deadline = self.slot(&Ty::Int)?;
                let mut start = format!("{deadline} = now + {ms}; ");
                let mut expired = "Ok(())".to_string();
                let mut cancel = String::new();
                let mut child = None;
                if n.text == "Task.timeout" {
                    let Ty::Result(x, _) = t else { return None };
                    let i = self.spawn(&f.env, &args[1], x)?;
                    if ms > 0 {
                        start += &format!("pc{i} = 1; ");
                    }
                    cancel = self.cancel(i, self.frames.len());
                    expired = "Err(\"timeout\")".into();
                    child = Some(i);
                }
                let wait = f.suspend(&start);
                let ready = wait.resume();
                if let Some(i) = child {
                    self.groups += &format!(
                        "if {} && pc{i} == -1 {{ {dst} = Ok(result{i}); {ready} }}\n",
                        wait.queued()
                    );
                }
                self.groups += &format!(
                    "if {} && now >= {deadline} {{ {cancel} {dst} = {expired}; {ready} }}\n",
                    wait.queued()
                );
                self.timers += &format!(
                    "if {} && {deadline} < wake {{ wake = {deadline}; }}\n",
                    wait.queued()
                );
            }
            _ => {
                let id = self.spawn(&f.env, e, t)?;
                let wait = f.suspend(&format!("pc{id} = 1; "));
                self.groups += &format!(
                    "if {} && pc{id} == -1 {{ {dst} = result{id}; {} }}\n",
                    wait.queued(),
                    wait.resume()
                );
            }
        }
        Some(())
    }
    // Messages main can fail with, indexed by exit code - 1 (ADR 0114).
    // A Core trap carries static text and Core cannot compare strings, so
    // each candidate must differ in (byte_len, len). Otherwise, or with a
    // computed string, the program is not expanded.
    fn exits(&self, result: &Ty) -> Option<Vec<String>> {
        match result {
            Ty::Result(..) => {
                if self.computed_text {
                    return None;
                }
                let mut texts = self.texts.clone();
                if self.named_error {
                    texts.extend(self.literals.iter().cloned());
                }
                texts.sort();
                texts.dedup();
                let mut sizes = texts
                    .iter()
                    .map(|t| (t.len(), t.chars().count()))
                    .collect::<Vec<_>>();
                sizes.sort();
                sizes.dedup();
                (sizes.len() == texts.len()).then_some(texts)
            }
            Ty::Option(_) => Some(vec!["main returned None".into()]),
            _ => Some(vec![]),
        }
    }
    fn render(self, exits: &[String]) -> String {
        // Keep the trap path out of the dispatch CFG. Inlining every
        // registration on each unwind edge can exhaust the engine's JIT.
        // Each helper takes a snapshot of the frame slots at trap time.
        let mut helpers = if self.receivers.is_empty() {
            String::new()
        } else {
            "enum BroadcastRecv[T] { Item(T), Lagged(Int), Closed }\n".into()
        };
        let mut traps = String::new();
        if self.may_trap {
            let args = (0..self.slot_types.len())
                .map(|i| format!("slot{i}"))
                .collect::<Vec<_>>();
            let params = args
                .iter()
                .zip(&self.slot_types)
                .map(|(name, t)| format!("arg{name}: {t}"))
                .collect::<Vec<_>>()
                .join(",");
            let locals = args
                .iter()
                .map(|name| format!("let mut {name} = arg{name}; "))
                .collect::<String>();
            let values = args.join(",");
            // Registrations run last first: register the post-order of
            // the whole tree backwards. Flags skip frames not yet started,
            // finished or already revoked.
            let mut order = vec![];
            self.order(0, &mut order);
            for id in order.into_iter().rev() {
                let body = &self.cleanup[id];
                if !body.is_empty() {
                    helpers += &format!(
                        "fn unwind{id}({params}) effects {{ Console }} {{ {locals} {body} }}\n"
                    );
                    traps += &format!("errdefer {{ unwind{id}({values}) }}\n");
                }
            }
        }
        // Commit at most one transfer before returning to the runnable
        // phase. In particular two ready recv arms of a select must not
        // both drain a buffer before the winner can revoke its sibling.
        let mut direct = String::new();
        for (q, send, ack, value) in &self.sends {
            for (source, recv, dst) in &self.receives {
                if q == source && send.id != recv.id {
                    direct += &format!(
                        "if !claimed && {} && {} && !{q}closed && {q}len == 0 {{ {dst} = Ok(Some({value})); {ack} = Ok(()); {} {} claimed = true }}\n",
                        send.queued(),
                        recv.queued(),
                        send.resume(),
                        recv.resume()
                    );
                }
            }
        }

        // Exit code k > 0 fails main with exits[k - 1] through the
        // precondition of shikiexit{k-1}, rewritten after lowering.
        let code = if exits.is_empty() {
            "0".to_string()
        } else if exits.len() == 1 && exits[0] == "main returned None" {
            "match result0 { Some(_) => 0, None => 1 }".to_string()
        } else {
            let chain = exits
                .iter()
                .enumerate()
                .map(|(k, t)| {
                    let (b, n) = (t.len(), t.chars().count());
                    format!("if bytes == {b} && chars == {n} {{ {} }} else ", k + 1)
                })
                .collect::<String>();
            format!(
                "match result0 {{ Ok(_) => 0, Err(e) => {{ let bytes = e.byte_len(); let chars = e.len(); {chain}{{ 0 }} }} }}"
            )
        };
        let mut report = String::new();
        for k in 0..exits.len() {
            helpers += &format!("fn shikiexit{k}(code: Int) requires code == 0 {{ }}\n");
            report += &format!("if code == {} {{ shikiexit{k}(code) }}\n", k + 1);
        }
        // Settle runnable frames, completions and revocations to a
        // fixpoint before any transfer: a select whose nested winner is
        // still returning up its callers must revoke its loser first.
        // Children have larger IDs, so a new child reaches its first wait
        // in the same sweep as its parent.
        format!(
            "{helpers}fn machine() -> Int effects {{ Console }} {{
        {} {traps} let mut now = 0;
        while pc0 != -1 {{
        let mut progress = false;
        {}
        {}
        if !progress {{
            let mut claimed = false;
            {direct}
            {}
            if !progress {{
                let mut wake = 999999999;
                {}
                if wake == 999999999 {{ {} }} else {{ now = wake }}
            }}
        }}
        }}
        {code}
        }}
        fn main() effects {{ Console }} {{
        let code = machine()
        {report}
        }}",
            self.slots,
            self.frames.concat(),
            self.groups,
            self.io,
            self.timers,
            self.blocked
        )
    }
}

// Operands passed to a new frame must already be values: duplicating
// an expression here could repeat an effect or move a trap past await.
fn operand(env: &Env, e: &Expr) -> Option<String> {
    match e.kind {
        E::Var(..) | E::Lit(..) => pure(env, e),
        _ => None,
    }
}

fn pure(env: &Env, e: &Expr) -> Option<String> {
    Some(match &e.kind {
        E::Var(n) => env.get(&n.text)?.clone(),
        E::Lit(L::Unit) => "()".into(),
        E::Lit(L::Int(i)) => i.to_string(),
        E::Unary(op, x) if op == "-" => format!("(-{})", pure(env, x)?),
        E::Lit(L::Bool(b)) => b.to_string(),
        E::Lit(L::String(s)) => format!("{:?}", s.as_str()),
        E::Index(a, b) => format!("{}[{}]", pure(env, a)?, pure(env, b)?),
        E::Binary(op, a, b) if matches!(op.as_str(), "+" | "-" | "*" | "==" | "<") => {
            format!("({} {op} {})", pure(env, a)?, pure(env, b)?)
        }
        E::Call(n, args)
            if matches!(n.text.as_str(), "println" | "print" | "Ok" | "Some" | "Err")
                && args.len() == 1 =>
        {
            format!("{}({})", n.text, pure(env, &args[0])?)
        }
        _ => return None,
    })
}

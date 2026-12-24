//! ADR 0326. Give the frozen host checker ordinary generic signatures.
//! The parser already recognizes Channel, Sys and Tcp as qualified call
//! owners. The TCP server of ADR 0377 takes the same way.
use shiki_syntax::{Fallible, Function, Kind, Program};

const API: &str = include_str!("sync_api.shiki");
const TCP: &str = include_str!("tcp_api.shiki");
const CLOSE: &str = "Tcp.close";
const CLOSE_LISTENER: &str = "Tcp.close_listener";

/// The host operation of a TCP server call that only this module declares.
pub fn tcp_operation(name: &str) -> Option<&str> {
    match name {
        CLOSE_LISTENER => Some(CLOSE),
        "Tcp.listen" | "Tcp.accept" | "Tcp.local_address" | "Tcp.read_exact" => Some(name),
        _ => None,
    }
}

pub fn operation(name: &str) -> Option<String> {
    let name = name.split_once("#move").map_or(name, |(base, _)| base);
    let (owner, method) = name.split_once('.')?;
    match (owner, method) {
        ("Channel", "try_send" | "try_recv" | "len" | "is_closed" | "select_from") => {
            Some(name.into())
        }
        (
            "Sys",
            "w_new" | "w_get" | "w_version" | "w_is_closed" | "w_changed" | "w_send" | "w_close",
        ) => Some(format!("Watch.{}", &method[2..])),
        ("Sys", "b_new" | "b_subscribe" | "b_send" | "b_close" | "b_recv" | "b_try_recv") => {
            Some(format!("Broadcast.{}", &method[2..]))
        }
        _ => None,
    }
}

/// Random access to files (ADR 0381). The parser reads every `Fs.name` as a
/// qualified call, and only the checker's table ends before these.
pub fn file_operation(name: &str) -> bool {
    matches!(
        name,
        "Fs.read_at" | "Fs.seek" | "Fs.position" | "Fs.write_at"
    )
}

/// Streams that wrap a Reader or Writer (ADR 0382). `std.compress` and
/// `std.archive` are the public interface.
pub fn stream_operation(name: &str) -> bool {
    matches!(
        name,
        "Compress.open_reader"
            | "Compress.open_writer"
            | "Compress.finish"
            | "Compress.read_frame"
            | "Compress.write_frame"
    )
}

/// Whether a declaration only carries the signature of a host operation. Its
/// body never runs, so a backend must implement or reject the call.
pub fn stub(name: &str) -> bool {
    operation(name).is_some()
        || tcp_operation(name).is_some()
        || file_operation(name)
        || stream_operation(name)
}

#[derive(Default)]
pub struct Prelude {
    user_watch: bool,
    user_broadcast: bool,
    channel: bool,
    watch: bool,
    broadcast: bool,
    user_listener: bool,
    tcp: bool,
    files: bool,
    streams: bool,
}

impl Prelude {
    // Scan the whole package before rewriting its first module. A caller
    // can import an associated function from a declaration visited later.
    pub fn declare(&mut self, source: &str) {
        if !["Watch", "Broadcast", "TcpListener"]
            .iter()
            .any(|s| source.contains(s))
        {
            return;
        }
        let mut previous = "";
        for token in shiki_syntax::lex_recovering(source).0 {
            if matches!(token.kind, Kind::Trivia | Kind::Newline) {
                continue;
            }
            let word = token.text(source);
            if matches!(previous, "struct" | "enum" | "type") {
                self.user_watch |= word == "Watch";
                self.user_listener |= word == "TcpListener";
                self.user_broadcast |=
                    matches!(word, "Broadcast" | "BroadcastReceiver" | "BroadcastRecv");
            }
            previous = word;
        }
    }

    pub fn prepare(&mut self, source: &str) -> String {
        self.declare(source);
        if ![
            "Channel",
            "Watch",
            "Broadcast",
            "Sys",
            "Tcp",
            "Fs",
            "Compress",
        ]
        .iter()
        .any(|s| source.contains(s))
        {
            return source.into();
        }
        let mut out = source.to_owned();
        let tokens: Vec<_> = shiki_syntax::lex_recovering(source)
            .0
            .into_iter()
            .filter(|t| t.kind != Kind::Trivia)
            .collect();
        for ts in tokens.windows(3) {
            let owner = ts[0].text(source);
            self.tcp |= owner == "TcpListener";
            if (self.user_watch && owner == "Watch")
                || (self.user_broadcast
                    && matches!(owner, "Broadcast" | "BroadcastReceiver" | "BroadcastRecv"))
            {
                continue;
            }
            if ts[1].text(source) == "[" {
                match owner {
                    "Watch" => self.watch = true,
                    "Broadcast" | "BroadcastReceiver" | "BroadcastRecv" => self.broadcast = true,
                    _ => {}
                }
            }
            if ts[1].text(source) != "." {
                continue;
            }
            if owner == "Tcp" {
                self.tcp |= tcp_operation(&format!("Tcp.{}", ts[2].text(source))).is_some();
                continue;
            }
            if owner == "Fs" {
                self.files |= file_operation(&format!("Fs.{}", ts[2].text(source)));
                continue;
            }
            if owner == "Compress" {
                self.streams |= stream_operation(&format!("Compress.{}", ts[2].text(source)));
                continue;
            }
            let prefix = match owner {
                "Watch" => "Sys.w_",
                "Broadcast" => "Sys.b_",
                "Channel" => "Channel.",
                "Sys" => "Sys.",
                _ => continue,
            };
            let name = format!("{prefix}{}", ts[2].text(source));
            if operation(&name).is_none() {
                continue;
            }
            if name.starts_with("Sys.w_") {
                self.watch = true
            } else if name.starts_with("Sys.b_") {
                self.broadcast = true
            } else {
                self.channel = true
            }
            if matches!(owner, "Watch" | "Broadcast") {
                let range = ts[0].span.start..ts[2].span.end;
                out.replace_range(
                    range.clone(),
                    &format!("{name:width$}", width = range.len()),
                );
            }
        }
        out
    }

    pub fn install(
        mut self,
        program: &mut Program,
        sources: &mut Vec<(String, String)>,
    ) -> Fallible<()> {
        self.watch &= !self.user_watch;
        self.broadcast &= !self.user_broadcast;
        if self.tcp {
            install_tcp(program, sources, self.user_listener)?;
        }
        if !(self.channel || self.watch || self.broadcast || self.files || self.streams) {
            return Ok(());
        }
        let api = shiki_syntax::parse_file(API, sources.len())?;
        sources.push(("<sync>".into(), API.into()));
        for mut s in api.structs {
            let enabled = if s.name.text == "Watch" {
                self.watch
            } else {
                self.broadcast
            };
            if enabled {
                // The private Channel[Int] field prevents structural equality
                // while preserving Copy, Send and Sync. Its name is unspellable.
                s.fields[0].0.text = "@sync".into();
                program.structs.push(s);
            }
        }
        if self.broadcast {
            program.enums.extend(api.enums);
        }
        for mut f in api.functions {
            let key = f.name.text.as_str();
            let (enabled, prefix, method) = if let Some(m) = key.strip_prefix("watch") {
                (self.watch, "Sys.w_", m.strip_prefix('_').unwrap_or("new"))
            } else if let Some(m) = key.strip_prefix("broadcast") {
                (
                    self.broadcast,
                    "Sys.b_",
                    m.strip_prefix('_').unwrap_or("new"),
                )
            } else if let Some(m) = key.strip_prefix("file_") {
                (self.files, "Fs.", m)
            } else if let Some(m) = key.strip_prefix("stream_") {
                (self.streams, "Compress.", m)
            } else {
                (self.channel, "Channel.", key)
            };
            if enabled {
                f.name.text = format!("{prefix}{method}");
                program.functions.push(f);
            }
        }
        if self.channel {
            // Like Channel.select, an empty literal with no type argument
            // defaults to String so the runtime can report the size error.
            use shiki_syntax::{ExprKind, Name, Type};
            for f in functions_mut(program) {
                walk(&mut f.body, &mut |e| {
                    if let ExprKind::Call(n, args) = &mut e.kind
                        && n.text == "Channel.select_from"
                        && n.type_args.is_empty()
                        && matches!(args.first().map(|a|&a.kind),Some(ExprKind::Array(xs)) if xs.is_empty())
                    {
                        let span = n.span;
                        n.type_args.push(Type::Named(
                            Name {
                                text: "String".into(),
                                span,
                                public: false,
                            },
                            vec![],
                        ));
                    }
                });
            }
        }
        if self.channel
            && (program.structs.iter().any(|d| d.affine) || program.enums.iter().any(|d| d.affine))
        {
            specialize_moves(program);
        }
        Ok(())
    }
}

fn install_tcp(
    program: &mut Program,
    sources: &mut Vec<(String, String)>,
    shadowed: bool,
) -> Fallible<()> {
    let mut api = shiki_syntax::parse_file(TCP, sources.len())?;
    sources.push(("<tcp>".into(), TCP.into()));
    if shadowed {
        // The program has a TcpListener of its own. The one of the host keeps
        // its operations under a name that no source can spell.
        const HIDDEN: &str = "TcpListener@host";
        api.structs[0].name.text = HIDDEN.into();
        for f in &mut api.functions {
            let types = f.params.iter_mut().map(|(_, t)| t);
            for t in types.chain(f.result.as_mut()) {
                rename(t, HIDDEN);
            }
        }
    }
    // As for Watch: no equality, but Copy, Send and Sync.
    api.structs[0].fields[0].0.text = "@tcp".into();
    program.structs.extend(api.structs);
    for f in &mut api.functions {
        f.name.text = format!("Tcp.{}", f.name.text);
    }
    program.functions.extend(api.functions);
    Ok(())
}

fn rename(t: &mut shiki_syntax::Type, to: &str) {
    if let shiki_syntax::Type::Named(n, args) = t {
        if n.text == "TcpListener" {
            n.text = to.into();
        }
        args.iter_mut().for_each(|t| rename(t, to));
    }
}

/// `Tcp.close` takes a stream or a listener, which the frozen checker cannot
/// express. Check the program once with a declared `Tcp.close` that takes
/// anything, then give the calls on a listener a name of their own and leave
/// the others to the built-in operation.
///
/// Call this after [`Prelude::install`] and every other rewrite, on the program
/// that is checked next. Before that the check can fail on a form that a later
/// rewrite replaces. A program with an error of its own keeps the declaration:
/// the check that follows fails on the same error and reports only that one.
pub fn resolve_closes(program: &mut Program) {
    use shiki_syntax::ExprKind;
    if !program.functions.iter().any(|f| f.name.text == CLOSE) {
        return;
    }
    let mut listeners = std::collections::HashSet::new();
    match crate::check(program) {
        Err(_) => return,
        Ok(typed) => {
            for (call, handle) in closes(program) {
                if let Some(crate::Ty::Named(name, _)) = typed.type_at(handle)
                    && name.starts_with("TcpListener")
                {
                    listeners.insert(call);
                }
            }
        }
    }
    program.functions.retain(|f| f.name.text != CLOSE);
    for f in functions_mut(program) {
        walk(&mut f.body, &mut |e| {
            if let ExprKind::Call(n, _) = &mut e.kind
                && n.text == CLOSE
                && listeners.contains(&n.span)
            {
                n.name.text = CLOSE_LISTENER.into();
            }
        });
    }
}

/// The name and the argument of each `Tcp.close` call.
fn closes(program: &Program) -> Vec<(shiki_syntax::Span, shiki_syntax::Span)> {
    use shiki_syntax::ExprKind;
    let mut calls = vec![];
    let methods = program.impls.iter().flat_map(|i| &i.methods);
    let defaults = program.traits.iter().flat_map(|t| &t.defaults);
    for f in program.functions.iter().chain(methods).chain(defaults) {
        f.body.any(&mut |e| {
            if let ExprKind::Call(n, args) = &e.kind
                && n.text == CLOSE
                && let [handle] = args.as_slice()
            {
                calls.push((n.span, handle.span));
            }
            false
        });
    }
    calls
}

fn functions_mut(program: &mut Program) -> impl Iterator<Item = &mut Function> {
    program
        .functions
        .iter_mut()
        .chain(program.impls.iter_mut().flat_map(|i| &mut i.methods))
        .chain(program.traits.iter_mut().flat_map(|t| &mut t.defaults))
}

// Stage 0 requires Copy on every generic function instantiation. Obtain
// concrete channel payloads in a type-only pass, then check the original
// affine declarations and every move with monomorphic host signatures.
fn specialize_moves(program: &mut Program) {
    use crate::Ty;
    use shiki_syntax::{ExprKind, Type};
    let flags: Vec<_> = program
        .structs
        .iter_mut()
        .map(|s| &mut s.affine)
        .chain(program.enums.iter_mut().map(|e| &mut e.affine))
        .map(std::mem::take)
        .collect();
    let mut sites = std::collections::HashMap::new();
    if let Ok(typed) = crate::check(program) {
        for f in program
            .functions
            .iter()
            .chain(program.impls.iter().flat_map(|i| &i.methods))
            .chain(program.traits.iter().flat_map(|t| &t.defaults))
        {
            f.body.any(&mut |e| {
                if let ExprKind::Call(n, args) = &e.kind
                    && n.text.starts_with("Channel.")
                    && operation(&n.text).is_some()
                    && let Some(t) = typed.type_at(args[0].span)
                    && let Ty::Shared("Channel", payload) = match t {
                        Ty::Array(inner) => inner.as_ref(),
                        _ => t,
                    }
                    && let Some(annotation) = concrete(payload, n.span)
                {
                    sites.insert(n.span, annotation);
                }
                false
            });
        }
    }
    for (slot, flag) in program
        .structs
        .iter_mut()
        .map(|s| &mut s.affine)
        .chain(program.enums.iter_mut().map(|e| &mut e.affine))
        .zip(flags)
    {
        *slot = flag;
    }
    if sites.is_empty() {
        return;
    }
    fn substitute(t: &mut Type, payload: &Type) {
        if let Type::Named(n, args) = t {
            if n.text == "T" {
                *t = payload.clone()
            } else {
                for arg in args {
                    substitute(arg, payload)
                }
            }
        }
    }
    let templates: Vec<_> = program
        .functions
        .iter()
        .filter(|f| f.name.text.starts_with("Channel."))
        .cloned()
        .collect();
    let mut extra = vec![];
    for f in functions_mut(program) {
        walk(&mut f.body, &mut |e| {
            if let ExprKind::Call(n, _) = &mut e.kind
                && let Some(payload) = sites.get(&n.span)
                && let Some(template) = templates.iter().find(|f| f.name.text == n.text)
            {
                let mut stub = template.clone();
                stub.generics.clear();
                stub.bounds.clear();
                for (_, ty) in &mut stub.params {
                    substitute(ty, payload)
                }
                substitute(stub.result.as_mut().unwrap(), payload);
                n.name.text = format!("{}#move{}", n.text, extra.len());
                n.type_args.clear();
                stub.name.text = n.text.clone();
                extra.push(stub);
            }
        })
    }
    program.functions.extend(extra);
}

fn concrete(ty: &crate::Ty, span: shiki_syntax::Span) -> Option<shiki_syntax::Type> {
    use crate::Ty;
    use shiki_syntax::{Name, Type};
    let (text, args) = match ty {
        Ty::Named(n, ts) => (
            n.clone(),
            ts.iter()
                .map(|t| concrete(t, span))
                .collect::<Option<_>>()?,
        ),
        Ty::Option(t) => ("Option".into(), vec![concrete(t, span)?]),
        Ty::Result(t, e) => (
            "Result".into(),
            vec![concrete(t, span)?, concrete(e, span)?],
        ),
        Ty::Int | Ty::String | Ty::Bool | Ty::Char | Ty::Unit | Ty::F64 => (ty.to_string(), vec![]),
        _ => return None,
    };
    Some(Type::Named(
        Name {
            text,
            span,
            public: false,
        },
        args,
    ))
}

fn walk(e: &mut shiki_syntax::Expr, visit: &mut impl FnMut(&mut shiki_syntax::Expr)) {
    use shiki_syntax::{ExprKind::*, Place, Statement};
    visit(e);
    let mut child = |x: &mut shiki_syntax::Expr| walk(x, visit);
    match &mut e.kind {
        Block(stmts, tail) => {
            for s in stmts {
                match s {
                    Statement::Assert(v)
                    | Statement::Discard(v)
                    | Statement::Bind(_, _, v)
                    | Statement::Let { value: v, .. } => child(v),
                    Statement::Assign(_, path, _, v) => {
                        for p in path {
                            if let Place::Index(i) = p {
                                child(i)
                            }
                        }
                        child(v)
                    }
                }
            }
            if let Some(v) = tail {
                child(v)
            }
        }
        While(c, _, b) | For(_, c, _, b) | Index(c, b) | Binary(_, c, b) => {
            child(c);
            child(b)
        }
        If(c, y, n) => {
            child(c);
            child(y);
            if let Some(v) = n {
                child(v)
            }
        }
        Match(v, arms) => {
            child(v);
            for a in arms {
                if let Some(g) = &mut a.guard {
                    child(g)
                }
                child(&mut a.body)
            }
        }
        Struct(_, fields) | Validated(_, fields) | DefaultStruct(_, fields) => {
            for (_, v) in fields {
                child(v)
            }
        }
        Update(_, fields, base) => {
            child(base);
            for (_, v) in fields {
                child(v)
            }
        }
        Call(_, args) | Array(args) => args.iter_mut().for_each(child),
        Method(v, _, args) | Apply(v, args) => {
            child(v);
            args.iter_mut().for_each(child)
        }
        Closure(c) => child(&mut std::sync::Arc::make_mut(c).body),
        Quantifier(_, _, _, v)
        | Construct(_, v, _)
        | Unary(_, v)
        | Field(v, _)
        | Try(v)
        | Return(Some(v))
        | Break(_, Some(v)) => child(v),
        _ => {}
    }
}

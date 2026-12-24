//! Completion (ADR 0130). After `value.` the members of the value's
//! type; after `Type.` its variants and associated functions; after
//! `module.` the module's public items. Anywhere else keywords, types and
//! the names in scope.
use super::*;
use shiki_syntax::Token;

/// The byte where the receiver chain that ends before `words[dot]` starts:
/// `a.b(1)[2].` starts at `a`, `(x + y).` at the parenthesis.
fn chain_start(words: &[Token], text: &str, dot: usize) -> Option<usize> {
    let mut i = dot.checked_sub(1)?;
    loop {
        let t = words[i].text(text);
        if matches!(t, ")" | "]") {
            let mut depth = 0i32;
            loop {
                match words[i].text(text) {
                    ")" | "]" => depth += 1,
                    "(" | "[" => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    break;
                }
                i = i.checked_sub(1)?;
            }
            match i.checked_sub(1).map(|p| (p, words[p])) {
                Some((p, w))
                    if w.kind == Kind::Ident || matches!(w.text(text), ")" | "]" | "?") =>
                {
                    i = p;
                    continue;
                }
                _ => break,
            }
        }
        if t == "}" {
            let mut depth = 0i32;
            loop {
                match words[i].text(text) {
                    "}" => depth += 1,
                    "{" => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    break;
                }
                i = i.checked_sub(1)?;
            }
            // A struct literal `Type { ... }.`, `mod.Type { ... }.`, or
            // `Type[Arg] { ... }.` starts at the type receiver before `{`.
            let Some(mut p) = i.checked_sub(1) else {
                break;
            };
            if words[p].text(text) == "]" {
                let mut bdepth = 0i32;
                loop {
                    match words[p].text(text) {
                        "]" => bdepth += 1,
                        "[" => bdepth -= 1,
                        _ => {}
                    }
                    if bdepth == 0 {
                        break;
                    }
                    let Some(prev) = p.checked_sub(1) else {
                        break;
                    };
                    p = prev;
                }
                let Some(prev) = p.checked_sub(1) else {
                    break;
                };
                p = prev;
            }
            let w = words[p];
            if w.kind == Kind::Ident && w.text(text).starts_with(|c: char| c.is_ascii_uppercase()) {
                i = p;
                continue;
            }
            break;
        }
        if t == "?" {
            i = i.checked_sub(1)?;
            continue;
        }
        if i >= 2 && words[i - 1].text(text) == "." {
            i -= 2;
            continue;
        }
        break;
    }
    Some(words[i].span.start)
}

/// `source` with the brackets it leaves open closed at its end.
fn closed(source: &str) -> String {
    let mut open = vec![];
    for t in lex(source).unwrap_or_default() {
        match t.text(source) {
            "(" => open.push(")"),
            "[" => open.push("]"),
            "{" => open.push("}"),
            ")" | "]" | "}" => {
                open.pop();
            }
            _ => {}
        }
    }
    let mut out = source.to_owned();
    for closer in open.into_iter().rev() {
        out.push('\n');
        out.push_str(closer);
    }
    out
}

/// The closers of the parentheses and brackets `source` leaves open inside
/// its innermost open block: `f(g(x` needs `))` before the rest of the
/// line's block goes on.
fn closers(source: &str) -> String {
    let mut open = vec![];
    for t in lex(source).unwrap_or_default() {
        match t.text(source) {
            "(" => open.push(')'),
            "[" => open.push(']'),
            "{" => open.push('}'),
            ")" | "]" | "}" => {
                open.pop();
            }
            _ => {}
        }
    }
    open.iter().rev().take_while(|c| **c != '}').collect()
}

impl Server {
    // Lex the prefix independently. Completion must work in incomplete calls.
    pub(super) fn complete(&self, path: &Path, text: &str, cursor: usize) -> Value {
        let prefix = &text[..cursor];
        let mut items = BTreeMap::new();
        let mut add = |label: &str, kind: u8| {
            items.insert(label.to_string(), json!({"label":label,"kind":kind}));
        };
        let tokens: Vec<Token> = lex(prefix)
            .unwrap_or_default()
            .into_iter()
            .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Eof))
            .collect();
        // A member access ends the prefix: `.` or `.name`. A line break
        // after the dot ends it: the next line starts a statement.
        let dot = match tokens.as_slice() {
            [.., d, last] if d.text(prefix) == "." && last.kind == Kind::Ident => Some(d.span),
            [.., d] if d.text(prefix) == "." => Some(d.span),
            _ => None,
        };
        let significant: Vec<Token> = tokens
            .into_iter()
            .filter(|t| t.kind != Kind::Newline)
            .collect();
        let words: Vec<&str> = significant.iter().map(|t| t.text(prefix)).collect();
        if let Some(dot) = dot {
            let at = significant.iter().position(|t| t.span == dot).unwrap_or(0);
            let receiver = at
                .checked_sub(1)
                .map(|i| significant[i])
                .filter(|t| t.kind == Kind::Ident)
                .map_or("", |t| t.text(prefix));
            if let Ok(project) = self.project(path)
                && let Ok(imports) = crate::imports::parse_imports(prefix)
                && let Some(import) = imports.iter().find(|i| i.alias.text == receiver)
            {
                let (id, name) = project.resolve(0, &import.path);
                if let Ok(source) =
                    project.read_module(id, &name, || self.read(&project.module_file(id, &name)))
                    && let extension = shiki_interpreter::standard_extension(&name)
                        .filter(|_| shiki_interpreter::standard_module(&name) == Some(&source))
                    && let Ok(module) =
                        shiki_syntax::module_info(&(source + extension.unwrap_or_default()))
                {
                    for n in module.macros.iter().filter(|n| n.public) {
                        add(&format!("{}!", n.text), 3);
                    }
                    for n in module.values.iter().filter(|n| n.public) {
                        add(&n.text, 3);
                    }
                    for n in module.types.iter().filter(|n| n.public) {
                        add(&n.text, 7);
                    }
                    return json!(items.into_values().collect::<Vec<_>>());
                }
            }
            // Check the document without the member being typed.
            let rest = text[cursor..]
                .char_indices()
                .find(|&(_, c)| !(c.is_alphanumeric() || c == '_'))
                .map_or(text.len(), |(i, _)| cursor + i);
            // Replace `receiver.member` by `{ let _ = receiver; todo() }`,
            // which checks in any position, else drop `.member`: the
            // receiver is then an argument, an operand, a block's tail or,
            // with `;`, a statement. Blocks around the cursor are often
            // still open while typing. Each candidate records where the
            // receiver ends up.
            let start = chain_start(&significant, prefix, at).unwrap_or(dot.start);
            let receiver_text = text[start..dot.start].trim_end();
            // Optional chaining `opt?.`: unwrap `Option[T]` to complete `T`'s
            // fields and methods (#447).
            let (optional_chain, receiver_text) = match receiver_text.strip_suffix('?') {
                Some(stripped) => (true, stripped.trim_end()),
                None => (false, receiver_text),
            };
            // Implicit dot `.Variant`: suggest enum variants in scope when `.`
            // has no receiver (#447).
            if receiver_text.is_empty() && !optional_chain {
                let mut files = vec![];
                let hole_src = format!("{}?{}", &text[..dot.start], &text[rest..]);
                let fallback_src = format!("{}todo(){}", &text[..dot.start], &text[rest..]);
                for cand in [
                    hole_src.clone(),
                    closed(&hole_src),
                    fallback_src.clone(),
                    closed(&fallback_src),
                ] {
                    files.clear();
                    if let Ok(program) = self.program_source(path, &cand, &mut files) {
                        let mut variants = vec![];
                        for e in &program.enums {
                            for (v, _) in &e.variants {
                                variants.push(shiki_syntax::variant_name(&v.text).to_owned());
                            }
                        }
                        if !variants.is_empty() {
                            for v in variants {
                                add(&v, 20);
                            }
                            return json!(items.into_values().collect::<Vec<_>>());
                        }
                    }
                }
            }
            let (head, tail) = (&text[..start], &text[rest..]);
            let wrapped = format!("{head}{{ let _ = {receiver_text}; todo() }}{tail}");
            let shift = "{ let _ = ".len();
            // An argument list still open at the cursor (`f(Type.`) is
            // closed right after the receiver.
            let open = closers(&format!("{head}{receiver_text}"));
            let candidates = [
                (wrapped, start + shift),
                (format!("{head}{receiver_text}{tail}"), start),
                (format!("{head}{receiver_text};{tail}"), start),
                (format!("{head}{receiver_text}{open}{tail}"), start),
            ];
            let mut files = vec![];
            let mut found = None;
            // The first candidate that parses, for the declarations when no
            // candidate checks (`Type.` inside an argument list or array).
            let mut parsed = None;
            'found: for (source, at) in candidates
                .iter()
                .flat_map(|(s, at)| [(s.clone(), *at), (closed(s), *at)])
            {
                files.clear();
                let Ok(p) = self.program_source(path, &source, &mut files) else {
                    continue;
                };
                if shiki_interpreter::check(&p).is_ok() {
                    found = Some((source, at));
                    break 'found;
                }
                if parsed.is_none() {
                    parsed = Some(source);
                }
            }
            let chosen = found.as_ref().map(|(s, _)| s).or(parsed.as_ref());
            let mut program = Err(Diagnostic::new("SHK-P001", dot, ""));
            if let Some(source) = chosen {
                files.clear();
                program = self.program_source(path, source, &mut files);
            }
            if let Ok(program) = program {
                let spelled = |n: &shiki_syntax::Name| {
                    !n.span.is_synthetic()
                        && files[n.span.file].1.get(n.span.start..n.span.end) == Some(receiver)
                };
                let mut statics = vec![];
                for e in program.enums.iter().filter(|e| spelled(&e.name)) {
                    for (v, _) in &e.variants {
                        // `Color@Red` (#183) is written `Color.Red`.
                        statics.push((shiki_syntax::variant_name(&v.text).to_owned(), 20));
                    }
                }
                let typed = program
                    .structs
                    .iter()
                    .map(|s| &s.name)
                    .chain(program.enums.iter().map(|e| &e.name))
                    .any(spelled);
                // An associated function is the module function `P@name`.
                let owner = format!("{receiver}@");
                for f in &program.functions {
                    let local = f.name.text.rsplit("::").next().unwrap_or(&f.name.text);
                    if let Some(name) = local.strip_prefix(&owner)
                        && typed
                        && !name.contains('$')
                    {
                        statics.push((name.to_owned(), 3));
                    }
                }
                if typed {
                    for (name, kind) in statics {
                        add(&name, kind);
                    }
                    return json!(items.into_values().collect::<Vec<_>>());
                }
                if let Some((_, start)) = found
                    && let Ok(checked) = shiki_interpreter::check(&program)
                {
                    let end = start + receiver_text.len();
                    let ty = checked
                        .typed_spans()
                        .filter(|(s, _)| s.file == 0 && s.end == end && s.start >= start)
                        .min_by_key(|(s, _)| (s.start != start, s.end - s.start))
                        .map(|(_, ty)| {
                            if optional_chain && let shiki_interpreter::Ty::Option(inner) = ty {
                                inner.as_ref()
                            } else {
                                ty
                            }
                        });
                    if let Some(members) = ty.and_then(|ty| checked.members(ty)) {
                        let mut list = vec![];
                        for (name, field, detail) in members {
                            let mut item = json!({"label":name,"kind":if field { 5 } else { 2 }});
                            if !detail.is_empty() {
                                item["detail"] = json!(detail);
                            }
                            list.push(item);
                        }
                        return Value::Array(list);
                    }
                }
            }
            // A standard namespace (`Clock.`, `Map.`) or an effect lists its
            // members; a receiver of unknown type every method.
            let methods: &[&str] = match shiki_interpreter::prelude::namespace_members(receiver) {
                [] if words.windows(2).any(|p| p == ["effect", receiver]) => &["handle"],
                members => members,
            };
            for method in methods {
                add(method, 2);
            }
            let collection = matches!(
                receiver,
                "Map" | "Set" | "SortedMap" | "SortedSet" | "Deque" | "BinaryHeap"
            );
            if collection {
                add("new", 2);
            }
            if methods.is_empty() && !collection {
                for name in shiki_interpreter::prelude::METHODS
                    .iter()
                    .chain(shiki_interpreter::prelude::VIEW_METHODS)
                {
                    add(name, 2);
                }
                for name in [
                    "real",
                    "rfft",
                    "window",
                    "imag",
                    "abs",
                    "conj",
                    "arg",
                    "is_finite",
                    "in_milli",
                    "in_micro",
                    "in_kilo",
                    "matmul",
                    "solve",
                    "least_squares",
                    "inverse",
                    "determinant",
                    "lu",
                    "cholesky",
                    "eigh",
                    "svd",
                    "transpose",
                    "shape",
                    "data",
                    "sum",
                    "mean",
                    "max",
                    "row_sum",
                    "row_mean",
                    "row_max",
                    "softmax",
                    "to_csv",
                    "value",
                    "try_from",
                ] {
                    add(name, 2);
                }
            }
        } else {
            for name in [
                "fn",
                "macro",
                "comptime",
                "theorem",
                "ghost",
                "lemma",
                "by",
                "symm",
                "rfl",
                "simp",
                "exact",
                "trans",
                "apply",
                "async",
                "await",
                "let",
                "mut",
                // Contextual: `local x: T` and `let local x` (ADR 0252).
                "local",
                "if",
                "else",
                "while",
                "loop",
                "break",
                "continue",
                "for",
                "in",
                "return",
                "match",
                "affine",
                "struct",
                "enum",
                "trait",
                "impl",
                "import",
                "pub",
                "effect",
                "effects",
                "assert",
                "requires",
                "ensures",
                "decreases",
                "invariant",
                "newtype",
                "where",
                "const",
                "true",
                "false",
            ] {
                add(name, 14);
            }
            for name in [
                "Int",
                "I8",
                "I16",
                "I32",
                "I64",
                "I128",
                "U8",
                "U16",
                "U32",
                "U64",
                "U128",
                "String",
                "Bool",
                "F64",
                "F32",
                "F16",
                "BF16",
                "Tensor",
                "Quantity",
                "Complex",
                "Char",
                "Array",
                "Map",
                "Set",
                "SortedMap",
                "SortedSet",
                "EnumSet",
                "EnumMap",
                "Deque",
                "BinaryHeap",
                "Soa",
                "Slice",
                "StrView",
                "Csv",
                "Json",
                "Toml",
                "Yaml",
                "Clock",
                "Cli",
                "Fs",
                "Iterator",
                "Option",
                "Result",
                "Unit",
                "Env",
                "Uuid",
                "Random",
                "Crypto",
                "Regex",
                "Bytes",
                "WebFormat",
                "Hash",
                "Console",
                "Http",
                "Https",
                "Http2",
                "Http3",
                "WebRtc",
                "Tcp",
                "Udp",
                "UdpSocket",
                "Io",
                "Stdin",
                "Stdout",
                "Stderr",
                "ByteBuffer",
                "FileReader",
                "FileWriter",
                "Serial",
                "SerialPort",
                "TcpStream",
                "TcpChunks",
                "WebSocket",
                "WebSocketMessages",
                "HttpClient",
                "HttpServer",
                "HttpExchange",
                "Rpc",
                "EventStore",
                "Sql",
                "Db",
                "DbTransaction",
                "Process",
                "ProcessOutput",
                "FileMetadata",
                "Platform",
                "Sys",
                "Signal",
                "FileLines",
                "C",
                "Wit",
                "Task",
                "Channel",
                "Mutex",
                "Semaphore",
                "Atomic",
                "Cell",
            ]
            .into_iter()
            .chain(shiki_syntax::ENDIAN_TYPES.iter().copied())
            {
                add(name, 7);
            }
            for name in [
                "println", "print", "eprintln", "format", "Some", "None", "Ok", "Err",
            ] {
                add(name, 3);
            }
            if let Ok(program) = shiki_syntax::module_info(&self.docs[path].text) {
                for n in program.macros.iter().filter(|n| n.span.end <= prefix.len()) {
                    add(&format!("{}!", n.text), 3);
                }
                for n in program.types {
                    add(&n.text, 7);
                }
                for n in program.values {
                    add(&n.text, 3);
                }
            }
            let mut scopes = vec![Vec::new()];
            for (i, word) in words.iter().enumerate() {
                match *word {
                    "{" => scopes.push(vec![]),
                    "}" if scopes.len() > 1 => {
                        scopes.pop();
                    }
                    "let" | "for" | "fn" | "effect" | "struct" | "enum" | "trait" => {
                        let mut next = i + 1;
                        if words.get(next) == Some(&"mut") {
                            next += 1;
                        }
                        if let Some(name) = words.get(next)
                            && !matches!(*name, "(" | "_")
                        {
                            scopes
                                .last_mut()
                                .unwrap()
                                .push((*name, if *word == "fn" { 3 } else { 6 }));
                        }
                    }
                    _ => {}
                }
            }
            for (label, kind) in scopes.into_iter().flatten() {
                add(label, kind);
            }
        }
        json!(items.into_values().collect::<Vec<_>>())
    }
}

use super::*;
mod derive;
mod layout;
mod units;
pub use derive::{DERIVABLE, OPERATOR_BOUNDS, STATIC_BOUNDS};

pub const EDITION: &str = "2026";
/// A layout record's value is its bits (ADR 0108); derived comparisons,
/// hashing and defaults (ADR 0104) would see the fields instead.
const LAYOUT_DERIVE: &str = "@derive cannot be combined with @bitfield or @packet";
pub const RESERVED: &[&str] = &[
    "as",
    "assert",
    "assume",
    "async",
    "await",
    "axiom",
    "break",
    "const",
    "continue",
    "decreases",
    "effects",
    "else",
    "ensures",
    "enum",
    "false",
    "fn",
    "for",
    "ghost",
    "if",
    "impl",
    "import",
    "in",
    "invariant",
    "lemma",
    "let",
    "loop",
    "match",
    "modifies",
    "module",
    "mut",
    "newtype",
    "null",
    "pub",
    "requires",
    "return",
    "struct",
    "theorem",
    "trait",
    "true",
    "type",
    "where",
    "while",
];
pub const EFFECTS: &[&str] = &[
    "Async",
    "Clock",
    "Console",
    "Database",
    "Environment",
    "FileSystem",
    "LLM",
    "Network",
    "Process",
    "Random",
    "Serial",
    "State",
    "Unsafe",
];

// Keep the public precedence table and the Pratt parser in sync.
macro_rules! operators {
    ($($power:literal => $($op:literal)|+),+ $(,)?) => {
        pub const OPERATORS: &[(&str,u8)] = &[$($(($op,$power),)+)+];
        fn binding_power(op:&str)->Option<u8>{
            match op { $($($op)|+ => Some($power),)+ _=>None }
        }
    }
}
operators! {
    15 => "." | "?" | "[" | "(",
    14 => "**",
    13 => "*" | "/" | "%",
    12 => "+" | "-",
    11 => "<<" | ">>",
    10 => "&",
    9 => "^",
    8 => "|",
    7 => "<" | "<=" | ">" | ">=",
    6 => "==" | "!=",
    5 => "&&",
    4 => "||",
    3 => "..<" | "..=" | "==>",
    2 => "|>",
}

pub fn parse(source: &str) -> Fallible<Program> {
    let mut program = parse_file(source, 0)?;
    crate::expand_generic_traits(&mut program)?;
    Ok(program)
}

fn parser(source: &str, file: usize, recover: bool) -> Fallible<Parser<'_>> {
    let mut diagnostics = recover.then(Vec::new);
    let tokens = lexer::lex_with_file(source, file, diagnostics.as_mut())?;
    // Empty literals lack a field name and colon. Notice empty record
    // declarations even when they follow their users. A record with
    // fields must not take precedence over an empty cleanup block.
    let mut contextual_records = std::collections::HashSet::new();
    if source.contains("struct")
        && (source.contains("comptime")
            || source.contains("defer")
            || source.contains("errdefer")
            || source.contains("yield"))
    {
        let mut words = tokens
            .iter()
            .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
            .map(|t| t.text(source));
        while let Some(word) = words.next() {
            if word == "struct"
                && let Some(name @ ("comptime" | "defer" | "errdefer" | "yield")) = words.next()
                && words.any(|w| w == "{")
                && words.find(|&w| !matches!(w, "," | ";")) == Some("}")
            {
                contextual_records.insert(name);
            }
        }
    }
    // A function's effect row can precede the operation declaration.
    let mut operation_names = std::collections::HashSet::new();
    if source.contains("effect") {
        let mut words = tokens.iter().filter(|t| t.kind != Kind::Trivia).peekable();
        while let Some(token) = words.next() {
            if token.kind == Kind::Ident
                && token.text(source) == "effect"
                && let Some(name) = words.peek().and_then(|t| t.identifier(source))
            {
                operation_names.insert(name);
            }
        }
    }
    // Module-level constants may be used before their declaration. Only a
    // `const NAME` outside every bracket declares one; `[const N: Nat]` is a
    // type parameter (ADR 0099).
    let mut const_names = std::collections::HashSet::new();
    if source.contains("const") {
        let mut depth = 0usize;
        let mut words = tokens
            .iter()
            .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
            .peekable();
        while let Some(token) = words.next() {
            match token.text(source) {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth = depth.saturating_sub(1),
                "const" if depth == 0 => {
                    if let Some(name) = words.peek().and_then(|t| t.identifier(source)) {
                        const_names.insert(name);
                    }
                }
                _ => {}
            }
        }
    }
    // `T.from_bits(...)` names a generated function of an `@bitfield` or
    // `@packet` record declared anywhere in this file (ADR 0108).
    let mut layout_records = std::collections::HashSet::new();
    if source.contains("bitfield") || source.contains("packet") {
        let mut words = tokens
            .iter()
            .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
            .map(|t| t.text(source))
            .peekable();
        while let Some(word) = words.next() {
            if word == "@"
                && words
                    .next_if(|w| matches!(*w, "bitfield" | "packet"))
                    .is_some()
                && words.by_ref().take(8).any(|w| w == "struct")
                && let Some(name) = words.next()
            {
                layout_records.insert(name);
            }
        }
    }
    // `P.new(...)` calls an associated function: a function without `self`
    // declared in an inherent `impl P` of this file (ADR 0119).
    let mut associated_functions = std::collections::HashSet::new();
    if source.contains("impl") {
        let words: Vec<&str> = tokens
            .iter()
            .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
            .map(|t| t.text(source))
            .collect();
        let mut i = 0;
        while i < words.len() {
            if words[i] != "impl" {
                i += 1;
                continue;
            }
            i += 1;
            let mut depth = 0usize;
            let mut target = None;
            let mut inherent = true;
            while i < words.len() && !(depth == 0 && words[i] == "{") {
                match words[i] {
                    "[" | "(" => depth += 1,
                    "]" | ")" => depth = depth.saturating_sub(1),
                    "for" if depth == 0 => inherent = false,
                    w if depth == 0 && target.is_none() && w.starts_with(char::is_alphabetic) => {
                        target = Some(w);
                    }
                    _ => {}
                }
                i += 1;
            }
            let mut depth = 0usize;
            while i < words.len() {
                match words[i] {
                    "{" | "(" | "[" => depth += 1,
                    "}" | ")" | "]" => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    "fn" if depth == 1 && inherent => {
                        if let (Some(target), Some(name)) = (target, words.get(i + 1)) {
                            let mut j = i + 2;
                            if words.get(j) == Some(&"[") {
                                let mut nest = 0usize;
                                while j < words.len() {
                                    match words[j] {
                                        "[" => nest += 1,
                                        "]" => {
                                            nest -= 1;
                                            if nest == 0 {
                                                break;
                                            }
                                        }
                                        _ => {}
                                    }
                                    j += 1;
                                }
                                j += 1;
                            }
                            let first = words.get(j + 1).copied();
                            let first = if first == Some("mut") {
                                words.get(j + 2).copied()
                            } else {
                                first
                            };
                            if words.get(j) == Some(&"(") && first != Some("self") {
                                associated_functions
                                    .insert((target.to_owned(), (*name).to_owned()));
                            }
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
        }
    }
    // Unqualified `Rect { w: 1.0 }` names a struct-like variant of an enum
    // declared in this file (ADR 0120): variant name to enum name.
    let mut record_variants = std::collections::HashMap::new();
    // Variant names declared by more than one enum of this file (#183):
    // each is scoped to its enum and is written qualified. The set holds
    // `Enum@Tag` for those enums only, so an imported enum's `Remote.Red`
    // keeps its own module's name.
    let mut scoped_variants = std::collections::HashSet::new();
    if source.contains("enum") {
        let mut declared: std::collections::HashMap<&str, Vec<&str>> = Default::default();
        let words: Vec<&str> = tokens
            .iter()
            .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
            .map(|t| t.text(source))
            .collect();
        let mut structs = std::collections::HashSet::new();
        for (i, w) in words.iter().enumerate() {
            if *w == "struct"
                && let Some(name) = words.get(i + 1)
            {
                structs.insert(*name);
            }
        }
        let mut i = 0;
        while i + 1 < words.len() {
            if words[i] != "enum" || !words[i + 1].starts_with(char::is_alphabetic) {
                i += 1;
                continue;
            }
            let owner = words[i + 1];
            i += 2;
            while i < words.len() && words[i] != "{" {
                i += 1;
            }
            let mut depth = 0usize;
            let mut tags = std::collections::HashSet::new();
            while i < words.len() {
                match words[i] {
                    // Only variant names start with an uppercase letter
                    // directly inside the enum's braces.
                    tag if depth == 1 && tag.starts_with(char::is_uppercase) => {
                        if tags.insert(tag) {
                            declared.entry(tag).or_default().push(owner);
                        }
                    }
                    "{" | "(" | "[" => {
                        if depth == 1
                            && words[i] == "{"
                            && let Some(tag) = words.get(i - 1)
                            && tag.starts_with(char::is_uppercase)
                            && !structs.contains(tag)
                        {
                            record_variants.insert((*tag).to_owned(), owner.to_owned());
                        }
                        depth += 1;
                    }
                    "}" | ")" | "]" => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
        }
        let shared: std::collections::HashSet<&str> = declared
            .iter()
            .filter(|(_, owners)| owners.len() > 1)
            .map(|(tag, _)| *tag)
            .collect();
        scoped_variants.extend(
            declared
                .iter()
                .filter(|(_, owners)| owners.len() > 1)
                .flat_map(|(tag, owners)| owners.iter().map(move |o| format!("{o}@{tag}"))),
        );
        record_variants.retain(|tag, _| !shared.contains(tag.as_str()));
    }
    // `struct P(Int, Int)` and `struct U` (#216): calls and patterns of
    // these names build and match the record, whose fields are `0`, `1`...
    let mut tuple_structs = std::collections::HashSet::new();
    let mut unit_structs = std::collections::HashSet::new();
    let mut newtypes = std::collections::HashSet::new();
    if source.contains("newtype") {
        let words: Vec<&lexer::Token> = tokens.iter().filter(|t| t.kind != Kind::Trivia).collect();
        for (i, w) in words.iter().enumerate() {
            if w.text(source) == "newtype"
                && w.kind == Kind::Ident
                && let Some(name) = words.get(i + 1).filter(|t| t.kind == Kind::Ident)
            {
                newtypes.insert(name.text(source).to_owned());
            }
        }
    }
    if source.contains("struct") {
        let words: Vec<&lexer::Token> = tokens.iter().filter(|t| t.kind != Kind::Trivia).collect();
        for (i, w) in words.iter().enumerate() {
            if w.text(source) != "struct" || w.kind != Kind::Ident {
                continue;
            }
            let Some(name) = words.get(i + 1).filter(|t| t.kind == Kind::Ident) else {
                continue;
            };
            let mut j = i + 2;
            if words.get(j).is_some_and(|t| t.text(source) == "[") {
                let mut depth = 0usize;
                while let Some(t) = words.get(j) {
                    match t.text(source) {
                        "[" => depth += 1,
                        "]" => {
                            depth -= 1;
                            if depth == 0 {
                                j += 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                    j += 1;
                }
            }
            if words.get(j).is_some_and(|t| t.text(source) == "(") {
                tuple_structs.insert(name.text(source).to_owned());
                continue;
            }
            while words.get(j).is_some_and(|t| t.kind == Kind::Newline) {
                j += 1;
            }
            if words.get(j).is_none_or(|t| t.text(source) != "{") {
                unit_structs.insert(name.text(source).to_owned());
            }
        }
    }
    let declares_format = source.contains("format") && {
        let words: Vec<&str> = tokens
            .iter()
            .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
            .map(|t| t.text(source))
            .collect();
        // A module-level `fn format`; a method of that name is called
        // with a receiver and never takes a template's place.
        let mut depth = 0usize;
        let mut declared = false;
        for w in words.windows(2) {
            match w[0] {
                "{" => depth += 1,
                "}" => depth = depth.saturating_sub(1),
                "fn" if depth == 0 && w[1] == "format" => declared = true,
                _ => {}
            }
        }
        declared
            || source.lines().any(|line| {
                let line = line.trim_start().trim_start_matches("pub ");
                (line.starts_with("use ") || line.starts_with("import "))
                    && line
                        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                        .any(|w| w == "format")
            })
    };
    let mut p = Parser {
        enclosing: String::new(),
        nested_functions: vec![],
        lifted_names: Default::default(),
        lifted: vec![],
        hoisted: Default::default(),
        record_variants,
        scoped_variants,
        tuple_structs,
        unit_structs,
        newtypes,
        selected_consts: Default::default(),
        selected_names: Default::default(),
        local_consts: vec![],
        constant_arrays: Default::default(),
        deferred_comptime: Default::default(),
        local_const_scope: vec![],
        associated_functions,
        layout_records,
        const_names,
        const_uses: Default::default(),
        comptime_blocks: Default::default(),
        in_macro: false,
        operation_names,
        diagnostics,
        source,
        tokens,
        aliases: Default::default(),
        alias_uses: Default::default(),
        contextual_records,
        meta: Default::default(),
        package_visible: Default::default(),
        inspect: recover,
        syntax: None,
        deferred: false,
        macro_names: vec![],
        self_type: None,
        in_generator: false,
        await_operand: false,
        let_value: false,
        allow_struct_pattern: true,
        synthetic: 0,
        parens: std::collections::HashSet::new(),
        suffixed: vec![],
        declares_format,
        mutable_bindings: Default::default(),
        param_patterns: None,
        locals: Locals::default(),
        pos: 0,
        build_cst: true,
        elements: vec![],
        heights: vec![],
        delimiters: vec![],
        depth: 0,
    };
    p.trivia();
    Ok(p)
}

pub fn parse_expression(source: &str) -> Fallible<Expr> {
    parse_expression_with_imports(source, &[])
}

/// Parse one replacement expression in the target file's alias environment,
/// including qualified struct literals such as `geo.Point { x: 5 }`.
pub fn parse_expression_with_imports(source: &str, imports: &[Import]) -> Fallible<Expr> {
    let mut p = parser(source, 0, false)?;
    p.build_cst = false;
    p.in_macro = true;
    p.elements.clear();
    p.aliases
        .extend(imports.iter().map(|i| i.alias.text.clone()));
    let expr = p.expr(0, true)?;
    p.nl();
    if !p.at("") {
        return p.error("expected a single replacement expression");
    }
    Ok(expr)
}

pub fn parse_file(source: &str, file: usize) -> Fallible<Program> {
    parse_submission(source, file, &[])
}

/// A REPL submission may refer to operations from earlier submissions.
pub fn parse_submission(source: &str, file: usize, operations: &[Prototype]) -> Fallible<Program> {
    parse_submission_in(source, file, operations, &[])
}

/// [`parse_submission`] after earlier submissions that `defined` the given
/// types, functions, constants and bindings: such a name shadows the
/// implicit module of the same alias (ADR 0291). The program's `implicit`
/// lists the implicit modules that the submission spells as paths, which
/// the session links with [`crate::link_implicit`].
pub fn parse_submission_in(
    source: &str,
    file: usize,
    operations: &[Prototype],
    defined: &[&str],
) -> Fallible<Program> {
    let mut p = parser(source, file, false)?;
    p.operation_names
        .extend(operations.iter().map(|op| op.name.text.clone()));
    // `P.new(1)` calls an associated function that an earlier submission
    // declared (ADR 0119), even when `P` is also an implicit module alias.
    for name in defined {
        if let Some((owner, function)) = name.split_once('@')
            && function.starts_with(|c: char| c.is_lowercase() || c == '_')
            && function.chars().all(|c| c.is_alphanumeric() || c == '_')
        {
            p.associated_functions
                .insert((owner.to_owned(), function.to_owned()));
        }
    }
    let pos = p.pos;
    let candidates = implicit_candidates(&mut p, pos, None, &[], defined);
    let mut program = file_body(&mut p)?;
    program.implicit = candidates
        .into_iter()
        .filter(|i| p.alias_uses.contains(&i.alias.text))
        .map(|i| i.alias.text)
        .collect();
    Ok(program)
}

/// Diagnostic-only parse. A recovered tree preserves all original bytes, but
/// never exposes a partial AST to code generation, checking or execution.
pub fn parse_recovering(source: &str, file: usize) -> (Cst, Vec<Diagnostic>) {
    let p = parser(source, file, true).expect("recovering lexer records errors");
    recover_tree(p)
}

/// Recover with exactly the same unexpanded forms as parse_syntax.
pub fn parse_syntax_recovering(source: &str, file: usize) -> (Cst, Vec<Diagnostic>) {
    let mut p = parser(source, file, true).expect("recovering lexer records errors");
    p.syntax = Some(Box::default());
    recover_tree(p)
}

fn recover_tree(mut p: Parser<'_>) -> (Cst, Vec<Diagnostic>) {
    let tree = match file_body(&mut p) {
        Ok(program) => program.cst,
        Err(d) => {
            p.diagnostics.as_mut().unwrap().push(d);
            while !p.at("") {
                p.take();
            }
            Cst::new("Program", p.elements)
        }
    };
    let mut diagnostics = p.diagnostics.unwrap();
    diagnostics.sort_by_key(|d| d.span);
    diagnostics.dedup_by_key(|d| d.span);
    (tree, diagnostics)
}

/// Parse in the formatter's inspection mode, retaining the lossless CST.
/// Imported macros and constants can be unresolved. Never execute this tree.
pub fn parse_syntax(source: &str) -> Fallible<Program> {
    let mut p = parser(source, 0, false)?;
    p.inspect = true;
    p.syntax = Some(Box::default());
    file_body(&mut p)
}

/// Metadata-only parsing for completion, package manifests and formatting.
/// Without a resolver these clients can check the syntax of imported calls,
/// but must never receive an executable AST with unexpanded macros.
pub struct ModuleInfo {
    pub types: Vec<Name>,
    pub values: Vec<Name>,
    pub macros: Vec<Name>,
    pub effects: Effects,
}

pub fn module_info(source: &str) -> Fallible<ModuleInfo> {
    let mut p = parser(source, 0, false)?;
    p.build_cst = false;
    p.elements.clear();
    p.inspect = true;
    let program = file_body(&mut p)?;
    Ok(ModuleInfo {
        types: program.type_names().cloned().collect(),
        values: program
            .value_names()
            .filter(|n| !n.text.contains("@default$"))
            .cloned()
            .collect(),
        macros: p.macro_names,
        effects: program
            .functions
            .iter()
            .chain(program.impls.iter().flat_map(|i| &i.methods))
            .flat_map(|f| f.effects.labels.iter().cloned())
            .collect(),
    })
}

// Suspend the parser after its import header. Resolve each dependency
// before parsing *any* consumer expression (including a comptime block).
pub(super) fn linked_file(
    source: &str,
    file: usize,
    mut resolve: impl FnMut(Option<&str>, &[Import], &mut comptime::Context) -> Fallible<()>,
) -> Fallible<(Program, comptime::Library)> {
    let mut p = parser(source, file, false)?;
    if file != 0 {
        p.build_cst = false;
        p.elements.clear();
    }
    let (module, imports) = header(&mut p)?;
    let pos = p.pos;
    let implicit = implicit_candidates(&mut p, pos, module.as_deref(), &imports, &[]);
    resolve(module.as_deref(), &imports, &mut p.meta)?;
    let mut program = declarations(&mut p, module, imports)?;
    // An implicit module is linked only where the file spelled one of its
    // members as a path, not where a local variable shadowed the alias at
    // every use (ADR 0291). It exports functions alone, so the file's
    // declarations never needed it while parsing.
    let used: Vec<Import> = implicit
        .into_iter()
        .filter(|i| p.alias_uses.contains(&i.alias.text))
        .collect();
    if !used.is_empty() {
        resolve(None, &used, &mut p.meta)?;
        program.implicit = used.iter().map(|i| i.alias.text.clone()).collect();
        program.imports.extend(used);
    }
    Ok((program, p.meta.library()))
}

/// Built-in namespaces implemented in Shiki (ADR 0291), with the standard
/// module that implements each. A linked file that writes `WebFormat.f`
/// imports the module under that alias, unless it declares the alias itself.
/// The members are the public functions, in the order diagnostics list them.
pub const IMPLICIT_MODULES: &[(&str, &str, &[&str])] = &[
    (
        "WebFormat",
        "std.webformat",
        &["encode", "decode", "query", "form", "cookie"],
    ),
    (
        "Ident",
        "std.ident",
        &[
            "ulid_encode",
            "ulid_decode",
            "ulid_new",
            "ulid_next",
            "uuid_stamp",
            "uuid_name",
            "nanoid_step",
            "nanoid",
        ],
    ),
];

/// The namespace of the implicit module that declares the linked name
/// `std::webformat::encode`, with the rest of the name (`encode`).
pub fn implicit_member(name: &str) -> Option<(&'static str, &str)> {
    if !name.starts_with("std::") {
        return None;
    }
    IMPLICIT_MODULES.iter().find_map(|&(alias, path, _)| {
        let mut rest = name;
        for part in path.split('.') {
            rest = rest.strip_prefix(part)?.strip_prefix("::")?;
        }
        Some((alias, rest))
    })
}

/// Whether the linked function `name` belongs to an implicit module. Such a
/// function stands for a built-in that took no frame: it never recurses and
/// takes no callbacks, and it does not count toward the call depth limit,
/// so a call reaches the limit where the built-in did (ADR 0291).
#[inline]
pub fn frameless(name: &str) -> bool {
    implicit_member(name).is_some()
}

/// The namespace of an implicitly imported module and its public members.
pub fn implicit_module(path: &str) -> Option<(&'static str, &'static [&'static str])> {
    IMPLICIT_MODULES
        .iter()
        .find(|(_, p, _)| *p == path)
        .map(|&(alias, _, members)| (alias, members))
}

/// The first `alias.member` that the tokens write, unless they also declare
/// `alias` as a type, function or constant.
fn namespace_site(tokens: &[Token], source: &str, alias: &str) -> Option<Span> {
    let mut code = tokens
        .iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline));
    let mut previous = "";
    let mut site = None;
    while let Some(t) = code.next() {
        let text = t.text(source);
        if text == alias {
            if matches!(
                previous,
                "struct" | "enum" | "trait" | "type" | "newtype" | "effect" | "fn" | "const"
            ) {
                return None;
            }
            if site.is_none()
                && previous != "."
                && code.clone().next().is_some_and(|n| n.text(source) == ".")
            {
                site = Some(t.span);
            }
        }
        previous = text;
    }
    site
}

/// The implicit modules that the code after the header may name (ADR
/// 0291), each as the import it would add: not the module itself, not an
/// alias that an `import` already binds or selects (`import a.{WebFormat}`),
/// and not a name that the file declares or that earlier REPL submissions
/// `defined`. Their aliases are bound, so `WebFormat.encode` parses as a
/// path; a local variable still shadows the alias in its scope.
fn implicit_candidates(
    p: &mut Parser<'_>,
    from: usize,
    module: Option<&str>,
    imports: &[Import],
    defined: &[&str],
) -> Vec<Import> {
    let mut out = vec![];
    for &(alias, path, _) in IMPLICIT_MODULES {
        if module == Some(path)
            || p.aliases.contains(alias)
            || defined.contains(&alias)
            || imports
                .iter()
                .any(|i| i.names.iter().any(|n| n.text == alias))
        {
            continue;
        }
        if let Some(span) = namespace_site(&p.tokens[from..], p.source, alias) {
            p.aliases.insert(alias.to_owned());
            out.push(Import {
                path: path.to_owned(),
                alias: Name {
                    public: false,
                    text: alias.to_owned(),
                    span,
                },
                names: vec![],
            });
        }
    }
    out
}

fn file_body(p: &mut Parser<'_>) -> Fallible<Program> {
    let (module, imports) = header(p)?;
    declarations(p, module, imports)
}

/// Read dependency edges without evaluating the file or expanding any macros.
pub fn parse_imports(source: &str) -> Fallible<Vec<Import>> {
    let mut p = parser(source, 0, false)?;
    p.build_cst = false;
    p.elements.clear();
    header(&mut p).map(|(_, imports)| imports)
}

fn header(p: &mut Parser<'_>) -> Fallible<(Option<String>, Vec<Import>)> {
    p.separators();
    let mut module = None;
    if p.at("module") {
        p.item(true, |p| {
            p.bump();
            let mut path = p.name()?.text;
            while p.eat(".") {
                path.push('.');
                path.push_str(&p.name()?.text);
            }
            if !p.separators() && !p.at("") {
                return p.error("expected separator");
            }
            module = Some(path);
            Ok(())
        })?;
    }
    let mut imports = vec![];
    while p.at("import") || p.at("pub") && p.next_text() == "import" {
        p.item(true, |p| {
            let mark = p.mark();
            // `pub import geo.{Shape}` re-exports the names it selects
            // (ADR 0167).
            let public = p.eat("pub");
            p.bump();
            let mut alias = p.name()?;
            let mut path = alias.text.clone();
            let mut names = vec![];
            while p.eat(".") {
                if public && p.at("*") {
                    return p.error(
                        "`pub import` re-exports the names it lists; write them in braces, as in `pub import geo.{Shape, Dir}`",
                    );
                }
                if p.eat("{") {
                    // `import geo.shapes.{Point, origin}` (#216): a hidden
                    // alias that no source text can spell.
                    p.nl();
                    while !p.eat("}") {
                        let mut name = p.name()?;
                        if p.at("as") {
                            return p.error(if public {
                                "a re-exported name keeps its name: `pub import` adds no new aliases, so every importer sees one name for one item; re-export it as it is, or declare `pub type New = Old` for a type"
                            } else {
                                "a name imported in braces cannot be renamed; import the module with `import a.b as m` and write m.Name, or import the name as it is"
                            });
                        }
                        name.public = public;
                        names.push(name);
                        p.nl();
                        if p.eat("}") {
                            break;
                        }
                        p.expect(",")?;
                        p.nl();
                    }
                    if names.is_empty() {
                        return p.error("expected a name to import");
                    }
                    alias.text = format!("%{path}");
                    break;
                }
                alias = p.name()?;
                path.push('.');
                path.push_str(&alias.text);
            }
            if public && names.is_empty() {
                return Err(Diagnostic::new(
                    "SHK-P001",
                    alias.span,
                    format!(
                        "`pub import` re-exports selected names only, not a whole module; list them, as in `pub import {path}.{{Name}}`"
                    ),
                ));
            }
            if names.is_empty() && p.eat("as") {
                alias = p.name()?;
            }
            // `import geo.{A}` and `import geo.{B}` share one hidden alias.
            if !names.is_empty()
                && let Some(earlier) = imports
                    .iter_mut()
                    .find(|i: &&mut Import| !i.names.is_empty() && i.alias.text == alias.text)
            {
                earlier.names.extend(names);
            } else {
                if !p.aliases.insert(alias.text.clone()) {
                    return Err(Diagnostic::new(
                        "SHK-N002",
                        alias.span,
                        "duplicate import alias",
                    ));
                }
                imports.push(Import { path, alias, names });
            }
            if !p.separators() && !p.at("") {
                return p.error("expected separator after import");
            }
            p.finish(mark, "Import")
        })?;
    }
    Ok((module, imports))
}

const ARG_ATTRIBUTES: &[&str] = &[
    "short",
    "long",
    "default",
    "env",
    "positional",
    "count",
    "subcommand",
];
const TACTICS: &[&str] = &["exact", "apply", "trans", "symm", "rfl", "simp"];

fn declarations(
    p: &mut Parser<'_>,
    module: Option<String>,
    imports: Vec<Import>,
) -> Fallible<Program> {
    let mut selected = std::collections::HashMap::new();
    for import in &imports {
        for name in &import.names {
            let qualified = format!("{}::{}", import.alias.text, name.text);
            if p.meta.imports_const(&qualified) {
                p.selected_consts
                    .insert(name.text.clone(), qualified.clone());
            }
            selected.insert(name.text.clone(), qualified);
        }
    }
    p.selected_names.clone_from(&selected);
    let mut traits = vec![];
    let mut impls = vec![];
    let mut operations = vec![];
    let mut functions = vec![];
    let mut proofs = vec![];
    let mut aliases = vec![];
    let mut structs = vec![];
    let mut enums = vec![];
    let mut consts = vec![];
    let mut layouts = vec![];
    let mut describes = std::collections::HashSet::new();
    while !p.at("") {
        p.item(true, |p| {
            let mark = p.mark();
            let doc_pos = p.pos;
            let mut cli = CommandAttrs::default();
            // `@bitfield(U16Be, msb0)` and `@packet` (ADR 0108). Any other
            // attribute name keeps its Edition 2026 meaning.
            let mut layout = None;
            if p.at("@") && matches!(p.next_text(), "bitfield" | "packet") {
                layout = Some(p.layout_attribute()?);
                if p.at("@") && p.next_text() == "derive" {
                    return p.error(LAYOUT_DERIVE);
                }
                if !(p.at("struct") || p.at("pub") && p.next_text() == "struct") {
                    return p.error("@bitfield and @packet expect a struct");
                }
            }
            let mut has_command = false;
            let mut derives: Vec<Name> = vec![];
            let mut serde_type: Option<SerdeTypeAttrs> = None;
            // `@command`, `@derive`, and `@serde` may appear before a struct or
            // enum in any order (ADR 0104, ADR 0112).
            while p.at("@")
                && matches!(p.next_text(), "command" | "derive" | "serde")
            {
                match p.next_text() {
                    "command" if !has_command => {
                        has_command = true;
                        p.attributes("command", |p, key| {
                            match key {
                                "name" => cli.name = Some(p.attribute_value()?),
                                "version" => cli.version = Some(p.attribute_value()?),
                                _ => {
                                    return p.error(format!(
                                        "unknown @command attribute '{key}'; {}",
                                        crate::suggest::unknown_value(key, &["name", "version"])
                                    ));
                                }
                            }
                            Ok(())
                        })?;
                    }
                    "command" => return p.error("duplicate @command attribute"),
                    "derive" => {
                        p.expect("@")?;
                        p.expect("derive")?;
                        p.expect("(")?;
                        let names = p.list(")", Parser::name)?;
                        if names.is_empty() {
                            return p.error("expected a trait to derive");
                        }
                        for name in names {
                            if derives.iter().any(|d| d.text == name.text) {
                                return Err(Diagnostic::new(
                                    "SHK-T007",
                                    name.span,
                                    format!("duplicate derive '{}'", name.text),
                                ));
                            }
                            derives.push(name);
                        }
                        p.nl();
                    }
                    "serde" if serde_type.is_none() => {
                        serde_type = Some(p.serde_type_attrs()?);
                    }
                    "serde" => return p.error("duplicate @serde attribute"),
                    _ => unreachable!(),
                }
            }
            if has_command
                && !(p.at("struct") || p.at("pub") && p.next_text() == "struct")
            {
                return p.error("@command expects a struct");
            }
            if !derives.is_empty() && p.at("@") && matches!(p.next_text(), "bitfield" | "packet") {
                return p.error(LAYOUT_DERIVE);
            }
            if !derives.is_empty()
                && !(p.at("struct")
                    || p.at("enum")
                    || p.at("newtype")
                    || (p.at("affine") && matches!(p.next_text(), "struct" | "enum"))
                    || (p.at("pub")
                        && matches!(p.next_text(), "struct" | "enum" | "affine" | "newtype")))
            {
                return p.error("@derive expects a struct, enum or newtype");
            }
            if serde_type.is_some()
                && !(p.at("struct")
                    || p.at("enum")
                    || (p.at("affine") && matches!(p.next_text(), "struct" | "enum"))
                    || (p.at("pub") && matches!(p.next_text(), "struct" | "enum" | "affine")))
            {
                return p.error("@serde expects a struct or enum");
            }
            // `@describe("name") { ... }` groups test items (ADR 0087).
            if p.at("@") && p.next_text() == "describe" {
                p.describe(&mut vec![], &mut describes, &mut functions)?;
                p.finish(mark, "Describe")?;
                p.separators();
                return Ok(());
            }
            // `@no_alloc` precedes `pub fn` or `fn` (ADR 0106).
            let no_alloc = p.no_alloc_attribute()?;
            let (test, testing) = p.test_attributes(&[])?;
            let (public, pkg) = p.visibility()?;
            if (public || pkg) && p.at("import") {
                return p.error("imports must come before other declarations");
            }
            // `ghost` and `lemma` are reserved in Edition 2026, so no existing
            // source can start a declaration with them (ADR 0074, ADR 0089).
            let lemma = p.eat("lemma");
            if lemma && (test || !p.at("fn")) {
                return p.error("lemma must be followed by fn and cannot be a test");
            }
            let ghost = lemma || p.eat("ghost");
            if ghost && (test || !p.at("fn")) {
                return p.error("ghost must be followed by fn and cannot be a test");
            }
            let asynchronous = !ghost && p.eat("async");
            let generator = !ghost && !asynchronous && p.eat("generator");
            if asynchronous || generator || p.at("fn") {
                p.expect("fn")?;
                p.in_generator = generator;
                let parsed = p.function(test, public);
                p.in_generator = false;
                let mut f = parsed?;
                f.ghost = ghost;
                f.lemma = lemma;
                // A lemma states facts with ensures; it has no value.
                if lemma && f.result.is_some() {
                    return Err(Diagnostic::new(
                        "SHK-P001",
                        f.name.span,
                        "a lemma fn has no result type; state its facts with ensures",
                    ));
                }
                f.asynchronous = asynchronous;
                f.generator = generator;
                f.no_alloc = no_alloc;
                f.testing = testing;
                if asynchronous && !f.effects.labels.contains("Async") {
                    return Err(Diagnostic::new(
                        "SHK-E001",
                        f.name.span,
                        "async fn requires the Async effect",
                    ));
                }
                if pkg {
                    p.package_visible.insert(f.name.span);
                }
                functions.push(f);
                p.finish(mark, "Function")?;
            } else if !test && p.eat("extern") {
                // Contextual keyword: existing bindings named extern remain legal.
                p.expect("\"C\"")?;
                p.expect("fn")?;
                let mut name = p.name()?;
                name.public = public;
                if pkg {
                    p.package_visible.insert(name.span);
                }
                let declaration = p.prototype(name)?;
                functions.push(c_import(declaration)?);
                p.finish(mark, "CImport")?;
            } else if !test && p.eat("effect") {
                let mut name = p.name()?;
                name.public = public;
                if pkg {
                    p.package_visible.insert(name.span);
                }
                if !name.text.starts_with(char::is_uppercase)
                    || EFFECTS.contains(&name.text.as_str())
                {
                    return Err(Diagnostic::new(
                        "SHK-E001",
                        name.span,
                        "expected a fresh uppercase effect name",
                    ));
                }
                let operation = p.prototype(name)?;
                if !operation.effects.is_empty() {
                    return Err(Diagnostic::new(
                        "SHK-E001",
                        operation.name.span,
                        "an operation declares its own effect",
                    ));
                }
                operations.push(operation);
                p.finish(mark, "Effect")?;
            } else if !test && p.eat("macro") {
                let mut name = p.name()?;
                name.public = public;
                if pkg {
                    p.package_visible.insert(name.span);
                }
                if p.selected_names.contains_key(&name.text) {
                    return Err(Diagnostic::new(
                        "SHK-N002",
                        name.span,
                        format!("'{}' is imported or declared twice", name.text),
                    ));
                }
                if p.inspect {
                    p.macro_names.push(name.clone());
                }
                let signature = p.prototype(name)?;
                let base = p.locals.len();
                p.locals
                    .extend(signature.params.iter().map(|(n, _)| n.text.clone()));
                let prev_macro = p.in_macro;
                p.in_macro = true;
                let body = p.block();
                p.in_macro = prev_macro;
                let body = body?;
                p.locals.truncate(base);
                let visibility = if public {
                    crate::Visibility::Public
                } else if pkg {
                    crate::Visibility::Package
                } else {
                    crate::Visibility::Private
                };
                if let Some(inputs) = &mut p.syntax {
                    inputs.macros.push((signature, body));
                } else if !p.deferred {
                    p.meta.define(signature, visibility, &body)?;
                }
                p.finish(mark, "Macro")?;
            } else if !test && !public && !pkg && (p.at("theorem") || p.at("axiom")) {
                proofs.push(p.theorem()?);
                p.finish(mark, "Theorem")?;
            } else if !test && p.eat("type") {
                let mut name = p.name()?;
                name.public = public;
                if pkg {
                    p.package_visible.insert(name.span);
                }
                let generics = p.type_parameters()?;
                p.expect("=")?;
                let target = p.ty()?;
                // A transparent alias cannot establish a predicate (#216).
                if p.at("where") {
                    return p.error(format!(
                        "a type alias is transparent, so it cannot check a 'where' predicate; declare `newtype {} = ... where ...` and build values with {}.try_from(v)",
                        name.text, name.text
                    ));
                }
                aliases.push(TypeAlias {
                    name,
                    generics,
                    target,
                });
                p.finish(mark, "TypeAlias")?;
            } else if !test && p.eat("newtype") {
                let mut name = p.name()?;
                name.public = public;
                if !name.text.starts_with(char::is_uppercase) {
                    return p.error("expected uppercase newtype name");
                }
                p.expect("=")?;
                // A scalar, or a built-in type such as `Array[Int]`,
                // `Option[String]` or `(Int, Int)` (#216).
                let base = p.ty()?;
                let predicate = if p.eat("where") {
                    Some(p.expr(0, false)?)
                } else {
                    None
                };
                let has_invariant = predicate.is_some();
                let (record, constructor, getter) = newtype(name, base, predicate);
                if pkg {
                    p.package_visible.insert(record.name.span);
                    p.package_visible.insert(constructor.name.span);
                    for m in &getter.methods {
                        p.package_visible.insert(m.name.span);
                    }
                }
                // A derived trait of a newtype delegates to its wrapped value,
                // the single `@inner` field (#246).
                if !derives.is_empty() {
                    impls.extend(derive::impls(
                        &derives,
                        &record.name,
                        &[],
                        derive::Shape::Record {
                            fields: &record.fields,
                            defaults: &Default::default(),
                            has_invariant,
                        },
                    )?);
                }
                structs.push(record);
                functions.push(constructor);
                impls.push(getter);
                p.finish(mark, "Newtype")?;
            } else if !test && (p.at("struct") || p.at("affine") && p.next_text() == "struct") {
                let affine = p.eat("affine");
                p.expect("struct")?;
                let mut name = p.name()?;
                name.public = public;
                if pkg {
                    p.package_visible.insert(name.span);
                }
                let mut struct_bounds = vec![];
                let generics = p.generic_parameters(&mut struct_bounds)?;
                // `struct P(Int, Int)` names its fields `0`, `1`, ... and
                // `struct U` has none (#216).
                let positional = if p.eat("(") {
                    Some(p.list(")", Parser::ty)?)
                } else if p.tokens[p.pos..]
                    .iter()
                    .find(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
                    .is_none_or(|t| t.text(p.source) != "{")
                {
                    Some(vec![])
                } else {
                    None
                };
                if positional.is_some() && layout.is_some() {
                    return p.error("a @bitfield or @packet record declares named fields in braces");
                }
                if positional.is_none() {
                    p.open_block()?;
                }
                if layout.is_some() && (affine || !generics.is_empty()) {
                    return p.error("a @bitfield or @packet record has no type parameters and is not affine");
                }
                let mut fields = vec![];
                let mut field_bits = vec![];
                let mut csv_names = std::collections::BTreeMap::new();
                let mut json_fields = std::collections::BTreeMap::new();
                let mut field_defaults = std::collections::BTreeMap::new();
                let mut default_fns = vec![];
                let mut serde_fields = std::collections::BTreeMap::new();
                if let Some(types) = &positional {
                    for (i, ty) in types.iter().enumerate() {
                        let field = Name {
                            public,
                            text: i.to_string(),
                            // The field's own type, so references to the
                            // struct name do not include its fields.
                            span: ty.span().unwrap_or(name.span),
                        };
                        if pkg {
                            p.package_visible.insert(field.span);
                        }
                        fields.push((field, ty.clone()));
                        field_bits.push(None);
                    }
                }
                while positional.is_none() && !p.at("}") && !p.at("invariant") {
                    let mut arg = ArgAttrs {
                        help: p.documentation(),
                        ..Default::default()
                    };
                    let (mut public, mut field_pkg) = p.visibility()?;
                    let mut annotated = false;
                    let mut alias = None;
                    let mut json: Option<JsonAttrs> = None;
                    let mut bits = None;
                    let mut serde_field: Option<SerdeFieldAttrs> = None;
                    // Field attributes may appear in any order, each at most once.
                    while p.at("@") {
                        match p.next_text() {
                            "bits" if bits.is_none() => {
                                if !matches!(layout, Some(layout::Attr::Bitfield { .. })) {
                                    p.expect("@")?;
                                    return p.error("@bits belongs to a field of a @bitfield struct");
                                }
                                bits = Some(p.bits_attribute()?);
                            }
                            "arg" if !annotated => {
                                annotated = true;
                                p.attributes("arg", |p, key| {
                                    match key {
                                        "short" => arg.short = Some(p.attribute_value()?),
                                        "long" => arg.long = Some(p.attribute_value()?),
                                        "default" => arg.default = Some(p.attribute_value()?),
                                        "env" => arg.env = Some(p.attribute_value()?),
                                        "positional" => arg.positional = true,
                                        "count" => arg.count = true,
                                        "subcommand" => arg.subcommand = true,
                                        _ => {
                                            return p.error(format!(
                                                "unknown @arg attribute '{key}'; {}",
                                                crate::suggest::unknown_value(key, ARG_ATTRIBUTES)
                                            ));
                                        }
                                    }
                                    Ok(())
                                })?;
                            }
                            "json" if json.is_none() => {
                                let mut attrs = JsonAttrs::default();
                                p.attributes("json", |p, key| {
                                    match key {
                                        "rename" => attrs.rename = Some(p.attribute_value()?),
                                        "default" => attrs.default = Some(p.json_default()?),
                                        _ => return p.error("unknown @json attribute"),
                                    }
                                    Ok(())
                                })?;
                                if attrs.rename.is_none() && attrs.default.is_none() {
                                    return p.error("expected rename or default in @json");
                                }
                                json = Some(attrs);
                            }
                            "serde" if serde_field.is_none() => {
                                serde_field = Some(p.serde_field_attrs()?);
                            }
                            "csv" if alias.is_none() => {
                                p.expect("@")?;
                                p.expect("csv")?;
                                p.expect("(")?;
                                if p.token().kind != Kind::String {
                                    return p.error("expected a CSV header string");
                                }
                                let Literal::String(label) =
                                    lexer::literal(p.bump(), p.source, false)?
                                else {
                                    unreachable!()
                                };
                                p.expect(")")?;
                                p.nl();
                                alias = Some(label.into_string());
                            }
                            "arg" | "json" | "csv" | "bits" | "serde" => {
                                return p.error("duplicate field attribute");
                            }
                            _ => {
                                p.expect("@")?;
                                return p.error(if layout.is_some() {
                                    "expected @bits, @arg, @csv, @json or @serde"
                                } else {
                                    "expected @arg, @csv, @json or @serde"
                                });
                            }
                        }
                        let (p2, k2) = p.visibility()?;
                        public = public || p2;
                        field_pkg = field_pkg || k2;
                    }
                    let (mut field, ty) = p.parameter()?;
                    // A bitfield is built only by its checked conversions
                    // (ADR 0108), never by a literal that could use defaults.
                    if p.at("=") && matches!(layout, Some(layout::Attr::Bitfield { .. })) {
                        return p.error(
                            "a @bitfield record cannot declare default field values; build it with from_bits",
                        );
                    }
                    if p.eat("=") {
                        let default_expr = p.expr(0, true)?;
                        if !field_defaults.contains_key(&field.text) {
                            field_defaults.insert(field.text.clone(), default_expr.span);
                            default_fns.push(default_field_fn(
                                &name,
                                &generics,
                                &field,
                                &ty,
                                default_expr,
                            ));
                        }
                    }
                    if annotated || !arg.help.is_empty() {
                        cli.args.insert(field.text.clone(), arg);
                    }
                    if let Some(label) = alias {
                        csv_names.insert(field.text.clone(), label);
                    }
                    if let Some(attrs) = json {
                        json_fields.insert(field.text.clone(), attrs);
                    }
                    if let Some(attrs) = serde_field {
                        serde_fields.insert(field.text.clone(), attrs);
                    }
                    field.public = public;
                    if field_pkg {
                        p.package_visible.insert(field.span);
                    }
                    fields.push((field, ty));
                    field_bits.push(bits);
                    if !p.separators() && !p.at("}") {
                        return p.error("expected field separator");
                    }
                }
                if positional.is_some() {
                    // No body: the declaration ends here.
                } else if layout.is_some() && p.at("invariant") {
                    return p.error("a @bitfield or @packet record cannot declare an invariant; its layout decides which values exist");
                }
                let mut has_invariant = false;
                if positional.is_none() && p.eat("invariant") {
                    if affine {
                        return p.error("affine records cannot declare an invariant");
                    }
                    if !name.text.starts_with(char::is_uppercase) || fields.is_empty() {
                        return p.error("an invariant needs an uppercase record with fields");
                    }
                    let base = p.locals.len();
                    p.locals.extend(fields.iter().map(|(n, _)| n.text.clone()));
                    let predicate = p.expr(0, false)?;
                    p.locals.truncate(base);
                    p.separators();
                    functions.push(checked_record(
                        &name,
                        &generics,
                        &struct_bounds,
                        &fields,
                        predicate,
                    ));
                    has_invariant = true;
                }
                functions.extend(default_fns);
                if positional.is_none() {
                    p.expect("}")?;
                }
                cli.about = p.documentation_at(doc_pos);
                if let Some(attr) = layout {
                    if !name.text.starts_with(char::is_uppercase) {
                        return Err(Diagnostic::new(
                            "SHK-P001",
                            name.span,
                            "a @bitfield or @packet record needs an uppercase name",
                        ));
                    }
                    layouts.push(p.pending_layout(attr, structs.len(), field_bits));
                }
                if !derives.is_empty() {
                    if affine {
                        return Err(Diagnostic::new(
                            "SHK-T007",
                            derives[0].span,
                            "@derive requires a copyable struct or enum, not an affine one",
                        ));
                    }
                    impls.extend(derive::impls(
                        &derives,
                        &name,
                        &generics,
                        derive::Shape::Record {
                            fields: &fields,
                            defaults: &field_defaults,
                            has_invariant,
                        },
                    )?);
                }
                structs.push(Struct {
                    affine,
                    name,
                    generics,
                    bounds: struct_bounds,
                    fields,
                    csv_names,
                    json: json_fields,
                    defaults: field_defaults,
                    serde: serde_type,
                    serde_fields,
                    cli,
                    bitfield: None,
                });
                p.finish(mark, "Struct")?;
            } else if !test && (p.at("enum") || p.at("affine")) {
                let affine = p.eat("affine");
                p.expect("enum")?;
                let mut name = p.name()?;
                name.public = public;
                if pkg {
                    p.package_visible.insert(name.span);
                }
                let generics = p.type_parameters()?;
                p.open_block()?;
                let owner = name.clone();
                let mut record_variants = vec![];
                let mut serde_variants = std::collections::BTreeMap::new();
                let variants = p.members(|p| {
                    let mut v_serde: Option<SerdeVariantAttrs> = None;
                    while p.at("@") {
                        match p.next_text() {
                            "serde" if v_serde.is_none() => {
                                v_serde = Some(p.serde_variant_attrs()?);
                            }
                            "serde" => return p.error("duplicate @serde attribute"),
                            _ => {
                                p.expect("@")?;
                                return p.error("expected @serde");
                            }
                        }
                    }
                    let mut name = p.name()?;
                    name.public = public;
                    if pkg {
                        p.package_visible.insert(name.span);
                    }
                    let tag = name.text.clone();
                    // A name shared with another enum of this file is keyed
                    // `Enum@Tag` (#183); values display only the tag.
                    let scoped = format!("{}@{tag}", owner.text);
                    if p.scoped_variants.contains(&scoped) {
                        name.text = scoped;
                    }
                    if let Some(attrs) = v_serde {
                        serde_variants.insert(name.text.clone(), attrs);
                    }
                    let fields = if p.eat("(") {
                        p.list(")", |p| p.ty())?
                    } else if p.at("{") {
                        // A struct-like variant carries one hidden struct
                        // `Enum@Variant` with the enum's parameters (ADR 0120).
                        p.open_block()?;
                        let fields = p.members(|p| {
                            let mut field = p.name()?;
                            field.public = public;
                            if pkg {
                                p.package_visible.insert(field.span);
                            }
                            p.expect(":")?;
                            Ok((field, p.ty()?))
                        })?;
                        let payload = Name {
                            text: format!("{}@{tag}", owner.text),
                            ..name.clone()
                        };
                        record_variants.push((payload.clone(), fields));
                        vec![Type::Named(payload, param_types(&generics))]
                    } else {
                        vec![]
                    };
                    Ok((name, fields))
                })?;
                for (payload, fields) in record_variants {
                    if !derives.is_empty() && !affine {
                        impls.extend(derive::impls(
                            &derives,
                            &payload,
                            &generics,
                            derive::Shape::Record {
                                fields: &fields,
                                defaults: &Default::default(),
                                has_invariant: false,
                            },
                        )?);
                    }
                    structs.push(Struct {
                        affine,
                        name: payload,
                        generics: generics.clone(),
                        bounds: vec![],
                        fields,
                        csv_names: Default::default(),
                        json: Default::default(),
                        defaults: Default::default(),
                        serde: None,
                        serde_fields: Default::default(),
                        cli: Default::default(),
                        bitfield: None,
                    });
                }
                if !derives.is_empty() {
                    if affine {
                        return Err(Diagnostic::new(
                            "SHK-T007",
                            derives[0].span,
                            "@derive requires a copyable struct or enum, not an affine one",
                        ));
                    }
                    impls.extend(derive::impls(
                        &derives,
                        &name,
                        &generics,
                        derive::Shape::Variants(&variants),
                    )?);
                }
                enums.push(Enum {
                    affine,
                    name,
                    generics,
                    variants,
                    serde: serde_type,
                    serde_variants,
                });
                p.finish(mark, "Enum")?;
            } else if !test && !ghost && p.eat("const") {
                let mut name = p.name()?;
                name.public = public;
                if pkg {
                    p.package_visible.insert(name.span);
                }
                if !name.text.starts_with(char::is_uppercase) {
                    return Err(Diagnostic::new(
                        "SHK-P001",
                        name.span,
                        format!(
                            "a const name starts with an uppercase letter, so patterns can tell it from a binding; rename it, e.g. {}",
                            name.text.to_uppercase()
                        ),
                    ));
                }
                p.const_colon(&name)?;
                let ty = p.ty()?;
                p.expect("=")?;
                let value = p.expr(0, true)?;
                consts.push(constant::Pending { name, ty, value });
                p.finish(mark, "Const")?;
            } else if !test && p.eat("trait") {
                let mut name = p.name()?;
                name.public = public;
                if pkg {
                    p.package_visible.insert(name.span);
                }
                let interface = name.clone();
                // `trait Conv[T]` (ADR 0161). Its parameters take no bounds.
                let mut trait_bounds = vec![];
                let generics = p.generic_parameters(&mut trait_bounds)?;
                if let Some((_, bound)) = trait_bounds.first() {
                    return Err(Diagnostic::new(
                        "SHK-P001",
                        bound.span,
                        "a type parameter of a trait takes no bound; put the bound on the functions that need it (ADR 0161)",
                    ));
                }
                if let Some(g) = generics.iter().find(|g| g.constant || g.name.text == "Self") {
                    return Err(Diagnostic::new(
                        "SHK-P001",
                        g.name.span,
                        "a trait's type parameters are types, other than Self (ADR 0161)",
                    ));
                }
                let mut supertraits = vec![];
                if p.eat(":") {
                    loop {
                        supertraits.push(p.path()?);
                        if !p.eat("+") {
                            break;
                        }
                    }
                }
                p.open_block()?;
                let mut methods = vec![];
                let mut associated = vec![];
                let mut defaults = vec![];
                p.trait_members(|p| {
                    if p.eat("type") {
                        associated.push(p.name()?);
                    } else if p.eat("const") {
                        let mark = p.mark();
                        let cname = p.name()?;
                        p.const_colon(&cname)?;
                        let ty = p.ty()?;
                        methods.push(Prototype {
                            name: Name {
                                text: format!("@const#{}", cname.text),
                                ..cname
                            },
                            no_alloc: false,
                            asynchronous: false,
                            generics: vec![],
                            params: vec![],
                            local_params: vec![],
                            result: Some(ty),
                            effects: EffectRow::default(),
                        });
                        p.finish(mark, "AssociatedConst")?;
                    } else {
                        let mark = p.mark();
                        let no_alloc = p.no_alloc_attribute()?;
                        // `async fn` trait methods (ADR 0200).
                        let asynchronous = p.eat("async");
                        p.expect("fn")?;
                        let name = p.name()?;
                        // `fn map[U](self: Self, f: fn(Int) -> U) -> U`
                        // (ADR 0162): type parameters of the method itself,
                        // without bounds.
                        let mut method_bounds = vec![];
                        let method_generics = p.generic_parameters(&mut method_bounds)?;
                        if let Some((param, _)) = method_bounds.first() {
                            return Err(Diagnostic::new(
                                "SHK-P001",
                                param.span,
                                format!(
                                    "a type parameter of the trait method '{}' takes no bound yet; put the bound on a generic function outside the trait (ADR 0162)",
                                    name.text
                                ),
                            ));
                        }
                        if let Some(g) = method_generics
                            .iter()
                            .find(|g| g.constant || g.name.text == "Self" || generics.iter().any(|t| t.name.text == g.name.text))
                        {
                            return Err(Diagnostic::new(
                                "SHK-P001",
                                g.name.span,
                                "a trait method's type parameter is a type with a name of its own, other than Self and the trait's parameters (ADR 0162)",
                            ));
                        }
                        let mut prototype = p.prototype(name)?;
                        prototype.no_alloc = no_alloc;
                        prototype.asynchronous = asynchronous;
                        if asynchronous && !prototype.effects.labels.contains("Async") {
                            return Err(Diagnostic::new(
                                "SHK-E001",
                                prototype.name.span,
                                "async fn requires the Async effect",
                            ));
                        }
                        if asynchronous
                            && prototype.params.first().is_none_or(|(n, _)| n.text != "self")
                        {
                            return Err(Diagnostic::new(
                                "SHK-P001",
                                prototype.name.span,
                                "an async fn in a trait takes self: Self; declare an associated async function in an inherent impl instead (ADR 0200)",
                            ));
                        }
                        // The calling convention is part of the method's
                        // signature, which implementations must match.
                        prototype.effects.async_callback = asynchronous;
                        prototype.generics.clone_from(&method_generics);
                        // A body on the same line is a default (ADR 0104).
                        if p.at("{") {
                            let base = p.locals.len();
                            p.locals
                                .extend(prototype.params.iter().map(|(n, _)| n.text.clone()));
                            let body = p.block()?;
                            p.locals.truncate(base);
                            defaults.push(Function {
                                name: prototype.name.clone(),
                                test: false,
                                testing: None,
                                ghost: false,
                                lemma: false,
                                no_alloc,
                                asynchronous,
                                extern_c: false,
                                generator: false,
                                // Checked once, generically over the
                                // implementing type (ADR 0104).
                                generics: std::iter::once(TypeParam {
                                    name: Name {
                                        public: false,
                                        text: "Self".into(),
                                        span: prototype.name.span,
                                    },
                                    constant: false,
                                })
                                .chain(method_generics)
                                .collect(),
                                equations: vec![],
                                bounds: vec![(
                                    Name {
                                        public: false,
                                        text: "Self".into(),
                                        span: prototype.name.span,
                                    },
                                    Name {
                                        public: false,
                                        ..interface.clone()
                                    },
                                )],
                                params: prototype.params.clone(),
                                local_params: prototype.local_params.clone(),
                                result: prototype.result.clone(),
                                effects: prototype.effects.clone(),
                                requires: vec![],
                                ensures: vec![],
                                decreases: None,
                                body,
                            });
                            p.finish(mark, "Method")?;
                        }
                        methods.push(prototype);
                    }
                    Ok(())
                })?;
                traits.push(Trait {
                    name,
                    generics,
                    instance: None,
                    supertraits,
                    methods,
                    associated,
                    defaults,
                });
                p.finish(mark, "Trait")?;
            } else if !test && !public && !pkg && p.eat("impl") {
                let mut bounds = vec![];
                let generics = p.generic_parameters(&mut bounds)?;
                let first = p.path()?;
                // `impl From[Celsius] for Fahrenheit` passes type arguments to
                // a generic standard trait (ADR 0104); `impl[T] Box[T]` names
                // the receiver parameters of an inherent implementation.
                let mut leading = if p.eat("[") {
                    if p.at("]") {
                        return p.error("expected receiver argument");
                    }
                    p.list("]", Parser::ty)?
                } else {
                    vec![]
                };
                // `impl Point[F64] { ... }` specializes an inherent
                // implementation (#215): hidden parameters stand for the
                // target's own, and `Self` is the concrete instance.
                let mut generics = generics;
                let mut specialized = None;
                if generics.is_empty() && !leading.is_empty() && !p.at("for") {
                    generics = (0..leading.len())
                        .map(|i| TypeParam {
                            name: Name {
                                public: false,
                                text: format!("%S{i}"),
                                span: first.span,
                            },
                            constant: false,
                        })
                        .collect();
                    specialized = Some(std::mem::take(&mut leading));
                }
                let (interface, interface_args, target, arguments) = if p.eat("for") {
                    // `impl[A: Show, B: Show] Show for (A, B)` implements a
                    // trait for every pair (ADR 0174).
                    if p.at("(") {
                        let start = p.token().span.start;
                        p.expect("(")?;
                        let arguments = p.nested(|p| p.list(")", Parser::name))?;
                        let target = p.tuple(start, arguments.len())?;
                        (Some(first), leading, target, arguments)
                    } else {
                    let target = p.path()?;
                    let arguments = if p.eat("[") {
                        if p.at("]") {
                            return p.error("expected receiver argument");
                        }
                        p.list("]", Parser::name)?
                    } else {
                        vec![]
                    };
                    (Some(first), leading, target, arguments)
                    }
                } else {
                    let mut arguments = vec![];
                    for ty in leading {
                        match ty {
                            Type::Named(n, args) if args.is_empty() => arguments.push(n),
                            other => {
                                return Err(Diagnostic::new(
                                    "SHK-P001",
                                    other.span().unwrap_or(first.span),
                                    "expected identifier",
                                ));
                            }
                        }
                    }
                    if specialized.is_some() {
                        arguments = generics.iter().map(|g| g.name.clone()).collect();
                    }
                    (None, vec![], first, arguments)
                };
                let blanket = interface.is_some()
                    && generics.len() == 1
                    && !generics[0].constant
                    && arguments.is_empty()
                    && target.text == generics[0].name.text;
                if !blanket
                    && !generics
                        .iter()
                        .map(|n| &n.text)
                        .eq(arguments.iter().map(|n| &n.text))
                {
                    if generics.iter().any(|g| g.name.text == target.text) && !arguments.is_empty()
                    {
                        return Err(Diagnostic::new(
                            "SHK-T007",
                            target.span,
                            format!(
                                "type parameter '{}' cannot take type arguments",
                                target.text
                            ),
                        ));
                    }
                    // `impl Display for Box[Int]` (#215): a trait impl
                    // covers every instance of its target.
                    if let Some(interface) = &interface
                        && arguments
                            .iter()
                            .any(|a| !generics.iter().any(|g| g.name.text == a.text))
                    {
                        let params = (0..arguments.len())
                            .map(|i| ["T", "U", "V", "W"].get(i).map_or_else(|| format!("T{i}"), |t| (*t).to_owned()))
                            .collect::<Vec<_>>()
                            .join(", ");
                        let given = arguments
                            .iter()
                            .map(|a| a.text.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        // A built-in generic type takes no inherent impl
                        // (ADR 0174), and a tuple reads `(A, B)`.
                        let tuple = target.text == TUPLE;
                        let builtin = tuple
                            || matches!(
                                target.text.as_str(),
                                "Array" | "Option" | "Set" | "Map" | "Result"
                            );
                        let (shown, general) = if tuple {
                            (format!("({given})"), format!("({params})"))
                        } else {
                            (
                                format!("{}[{given}]", target.text),
                                format!("{}[{params}]", target.text),
                            )
                        };
                        let inherent = if builtin {
                            String::new()
                        } else {
                            format!(
                                ", or put the methods in an inherent impl {}[...] {{ ... }}",
                                target.text
                            )
                        };
                        return Err(Diagnostic::new(
                            "SHK-T007",
                            target.span,
                            format!(
                                "a trait is implemented for every instance of a generic type, not for one such as {shown}; write impl[{params}] {} for {general}{inherent} (ADR 0162)",
                                interface.text,
                            ),
                        ));
                    }
                    return Err(Diagnostic::new(
                        "SHK-T007",
                        target.span,
                        "impl target must use each declared type parameter in order",
                    ));
                }
                p.self_type = Some((
                    target.text.clone(),
                    if blanket {
                        vec![]
                    } else {
                        specialized.clone().unwrap_or_else(|| param_types(&generics))
                    },
                ));
                p.open_block()?;
                let mut methods = vec![];
                let mut associated = vec![];
                while !p.eat("}") {
                    let mark = p.mark();
                    if p.eat("type") {
                        let item = p.name()?;
                        p.expect("=")?;
                        associated.push((item, p.ty()?));
                        p.finish(mark, "AssociatedType")?;
                        if !p.separators() && !p.at("}") {
                            return p.error("expected separator after associated type");
                        }
                        continue;
                    }
                    let no_alloc = p.no_alloc_attribute()?;
                    let (public, member_pkg) = p.visibility()?;
                    if member_pkg && interface.is_some() {
                        return p.error(
                            "a trait implementation member inherits the visibility of its trait; remove pub(pkg)",
                        );
                    }
                    if !no_alloc && p.eat("const") {
                        let mut cname = p.name()?;
                        cname.public = public;
                        if member_pkg {
                            p.package_visible.insert(cname.span);
                        }
                        p.const_colon(&cname)?;
                        let ty = p.ty()?;
                        p.expect("=")?;
                        let body = p.expr(0, true)?;
                        let inherited = if specialized.is_some() {
                            &[][..]
                        } else {
                            &generics[..]
                        };
                        let method = Function {
                            name: Name {
                                text: if interface.is_some() {
                                    format!("@const#{}", cname.text)
                                } else {
                                    format!("{}@@const#{}", target.text, cname.text)
                                },
                                ..cname
                            },
                            test: false,
                            testing: None,
                            ghost: false,
                            lemma: false,
                            no_alloc: false,
                            asynchronous: false,
                            extern_c: false,
                            generator: false,
                            generics: inherited.to_vec(),
                            equations: vec![],
                            bounds: bounds.clone(),
                            params: vec![],
                            local_params: vec![],
                            result: Some(ty),
                            effects: EffectRow::default(),
                            requires: vec![],
                            ensures: vec![],
                            decreases: None,
                            body,
                        };
                        if interface.is_none() {
                            p.hoisted.insert(method.name.text.clone());
                            functions.push(method);
                        } else {
                            methods.push(method);
                        }
                        p.finish(mark, "AssociatedConst")?;
                        if !p.separators() && !p.at("}") {
                            return p.error("expected separator after associated constant");
                        }
                        continue;
                    }
                    // `async fn` methods and associated functions (ADR 0200).
                    let asynchronous = p.eat("async");
                    p.expect("fn")?;
                    let mut method = p.function(false, public)?;
                    if member_pkg {
                        p.package_visible.insert(method.name.span);
                    }
                    method.no_alloc = no_alloc;
                    method.asynchronous = asynchronous;
                    if asynchronous && !method.effects.labels.contains("Async") {
                        return Err(Diagnostic::new(
                            "SHK-E001",
                            method.name.span,
                            "async fn requires the Async effect",
                        ));
                    }
                    // An async method keeps the async calling convention in
                    // its signature, so only `await` and the task operations
                    // call it (ADR 0200). A hoisted associated function is
                    // called like any other async fn.
                    let receiver = interface.is_some()
                        || method.params.first().is_some_and(|(n, _)| n.text == "self");
                    method.effects.async_callback = asynchronous && receiver;
                    // A trait impl's method declares the type parameters of
                    // the trait's method, if any (ADR 0162); the checker
                    // compares them.
                    if !method.bounds.is_empty() && interface.is_some() {
                        return Err(Diagnostic::new(
                            "SHK-T007",
                            method.name.span,
                            "declare bounds on the impl",
                        ));
                    }
                    // Method type parameters follow the impl's (ADR 0119),
                    // under names of their own: `T` in `impl[T]` and
                    // `fn f[T]` would be one type.
                    if let Some(g) = method
                        .generics
                        .iter()
                        .find(|g| generics.iter().any(|t| t.name.text == g.name.text))
                    {
                        return Err(Diagnostic::new(
                            "SHK-P001",
                            g.name.span,
                            if interface.is_some() {
                                format!(
                                    "the type parameter {0} of method '{1}' is already a type parameter of the impl; rename the impl's, as in impl[{0}2]",
                                    g.name.text, method.name.text
                                )
                            } else {
                                format!(
                                    "the type parameter {0} of method '{1}' is already a type parameter of the impl; rename it, as in fn {1}[{0}2](...)",
                                    g.name.text, method.name.text
                                )
                            },
                        ));
                    }
                    let own = std::mem::take(&mut method.generics);
                    let inherited = if specialized.is_some() {
                        &[][..]
                    } else {
                        &generics[..]
                    };
                    method.generics = inherited.iter().cloned().chain(own).collect();
                    let own = std::mem::take(&mut method.bounds);
                    method.bounds = bounds.iter().cloned().chain(own).collect();
                    if interface.is_none()
                        && method.params.first().is_none_or(|(n, _)| n.text != "self")
                    {
                        // An associated function (ADR 0119) becomes the
                        // module function `P@new`, called as `P.new(...)`.
                        method.name.text = format!("{}@{}", target.text, method.name.text);
                        p.hoisted.insert(method.name.text.clone());
                        functions.push(method);
                    } else {
                        methods.push(method);
                    }
                    p.finish(mark, "Method")?;
                    p.separators();
                }
                p.self_type = None;
                impls.push(Impl {
                    generics,
                    bounds,
                    target,
                    interface,
                    interface_args,
                    associated,
                    methods,
                    derived: false,
                });
                p.finish(mark, "Impl")?;
            } else if p.at("import") {
                return p.error("imports must come before other declarations");
            } else {
                return p.error(
                    "expected a function, struct, enum, trait, impl or const declaration",
                );
            }
            p.separators();
            Ok(())
        })?;
    }
    functions.append(&mut p.lifted);
    let declared = structs
        .iter()
        .map(|s| &s.name)
        .chain(enums.iter().map(|e| &e.name))
        .chain(aliases.iter().map(|a| &a.name))
        .chain(traits.iter().map(|t| &t.name))
        .map(|n| n.text.clone())
        .collect();
    let mut synthetic = vec![];
    layout::resolve(
        p,
        layouts,
        &mut structs,
        &mut functions,
        &mut impls,
        &declared,
        &mut synthetic,
    )?;
    derive::auto_defaults(&structs, &traits, &functions, &mut impls);
    expand_struct_bounds(&structs, &mut functions, &mut impls, &p.hoisted);
    expand_supertraits(&mut traits, &mut functions, &mut impls);
    // A trait imported by name (`import geo.{Zero}`) is spelled without
    // its module's alias.
    let imported = |n: &str| {
        p.meta.imports_static_trait(n)
            || selected
                .get(n)
                .is_some_and(|q: &String| p.meta.imports_static_trait(q))
    };
    let statics = derive::static_traits(&traits, &imported);
    derive::witnesses(&traits, &mut functions, &mut impls, &|n| {
        statics.contains(n) || imported(n)
    });
    p.meta.static_traits = statics;
    consts.append(&mut p.local_consts);
    let consts = resolve_constants(
        p,
        consts,
        &mut functions,
        &mut impls,
        &mut traits,
        &enums,
        &mut synthetic,
    )?;
    Ok(Program {
        syntax: p.syntax.take(),
        cst: Cst::new("Program", std::mem::take(&mut p.elements)),
        module,
        imports,
        expansions: std::mem::take(&mut p.meta.expansions),
        aliases,
        traits,
        templates: vec![],
        impls,
        functions,
        operations,
        proofs,
        structs,
        enums,
        consts,
        synthetic,
        shifted: vec![],
        suffixed: std::mem::take(&mut p.suffixed),
        reexports: vec![],
        constant_arrays: std::mem::take(&mut p.constant_arrays),
        deferred_comptime: std::mem::take(&mut p.deferred_comptime),
        shadowed: vec![],
        package_visible: std::mem::take(&mut p.package_visible),
        file_packages: Default::default(),
        implicit: vec![],
    })
}

/// The offset in a string literal's source of byte `at` of its value:
/// escapes are longer in the source, and a raw literal has a prefix.
/// `None` for a multi-line literal, whose value drops indentation.
fn source_offset(literal: &str, at: usize) -> Option<usize> {
    if literal.contains("\"\"\"") {
        return None;
    }
    let open = literal.find('"')? + 1;
    if literal.starts_with('r') {
        return Some(open + at);
    }
    let body = &literal[open..];
    let (mut value, mut i) = (0, 0);
    while value < at {
        let c = body[i..].chars().next()?;
        if c == '\\' {
            let escape = &body[i + 1..];
            if escape.starts_with("u{") {
                let close = escape.find('}')?;
                let n = u32::from_str_radix(&escape[2..close], 16).ok()?;
                value += char::from_u32(n)?.len_utf8();
                i += close + 2;
            } else {
                value += 1;
                i += 2;
            }
        } else {
            value += c.len_utf8();
            i += c.len_utf8();
        }
    }
    (value == at).then_some(open + i)
}

/// Evaluate the module's constants and replace every use (ADR 0099).
fn resolve_constants(
    p: &mut Parser<'_>,
    pending: Vec<constant::Pending>,
    functions: &mut [Function],
    impls: &mut [Impl],
    traits: &mut [Trait],
    enums: &[Enum],
    synthetic: &mut Vec<(Span, Span)>,
) -> Fallible<Vec<Const>> {
    if pending.is_empty() && p.const_uses.is_empty() && p.comptime_blocks.is_empty() {
        return Ok(vec![]);
    }
    // Metadata-only parses (completion, formatting, recovery) resolve no
    // imports and run no code; they only need the declared names.
    if let Some(inputs) = &mut p.syntax {
        return Ok(pending
            .into_iter()
            .map(|c| {
                inputs.initializers.push((c.name.clone(), c.value));
                Const {
                    name: c.name,
                    ty: c.ty,
                    value: Constant::Literal(Literal::Unit),
                }
            })
            .collect());
    }
    if p.inspect {
        if let Some(diags) = p.diagnostics.as_mut()
            && !p.comptime_blocks.is_empty()
        {
            let table = constant::evaluate_best_effort(&pending, &p.comptime_blocks, &p.const_uses);
            let mut recoverable_blocks: std::collections::HashSet<Span> =
                p.comptime_blocks.iter().copied().collect();
            let prune = |expr: &Expr, blocks: &mut std::collections::HashSet<Span>| {
                expr.any(&mut |x| {
                    if matches!(&x.kind, ExprKind::Block(..)) && blocks.contains(&x.span) {
                        let unresolved = x.any(&mut |inner| {
                            matches!(
                                &inner.kind,
                                ExprKind::Var(n)
                                    if (p.const_uses.contains(&n.span) || n.text.contains("::"))
                                        && !table.contains_key(&n.text)
                            )
                        });
                        if unresolved {
                            blocks.remove(&x.span);
                        }
                    }
                    false
                });
            };
            for f in functions.iter() {
                prune(&f.body, &mut recoverable_blocks);
            }
            for i in impls.iter() {
                for m in &i.methods {
                    prune(&m.body, &mut recoverable_blocks);
                }
            }
            for t in traits.iter() {
                for m in &t.defaults {
                    prune(&m.body, &mut recoverable_blocks);
                }
            }
            let empty_spans = std::collections::HashSet::new();
            let lookup = |n: &Name| -> Fallible<Constant> {
                Ok(table
                    .get(&n.text)
                    .cloned()
                    .unwrap_or(Constant::Literal(Literal::Unit)))
            };
            let try_lookup = |n: &Name| -> Fallible<Option<Constant>> {
                if !p.const_uses.contains(&n.span) {
                    return Ok(None);
                }
                Ok(table.get(&n.text).cloned())
            };
            let uses = constant::Uses {
                spans: &empty_spans,
                comptime_blocks: &recoverable_blocks,
                value: &lookup,
                try_value: &try_lookup,
                arrays: std::cell::RefCell::new(vec![]),
                next: std::cell::Cell::new(p.source.len()),
                origins: std::cell::RefCell::new(vec![]),
                copied: std::cell::Cell::new((0, 0)),
                deferred_comptime: Default::default(),
            };
            let mut fold = |expr: &mut Expr| {
                if let Err(d) = constant::substitute(expr, &uses) {
                    diags.push(d);
                }
            };
            for f in functions.iter_mut() {
                fold(&mut f.body);
            }
            for i in impls.iter_mut() {
                for m in &mut i.methods {
                    fold(&mut m.body);
                }
            }
            for t in traits.iter_mut() {
                for m in &mut t.defaults {
                    fold(&mut m.body);
                }
            }
        }
        return Ok(pending
            .into_iter()
            .map(|c| Const {
                name: c.name,
                ty: c.ty,
                value: Constant::Literal(Literal::Unit),
            })
            .collect());
    }
    let (meta, aliases) = (&p.meta, &p.aliases);
    let imported = |n: &Name| -> Fallible<Option<Constant>> {
        if let Some(value) = meta.imported_const(n)? {
            return Ok(Some(value));
        }
        match n.text.split_once("::") {
            Some((alias, _)) if aliases.contains(alias) && !meta.imports(alias) => {
                Err(Diagnostic::new(
                    "SHK-I002",
                    n.span,
                    "use the module loader to evaluate imported constants",
                ))
            }
            _ => Ok(None),
        }
    };
    let values = constant::evaluate(&pending, &imported, &p.comptime_blocks, &p.const_uses)?;
    let mut table = std::collections::HashMap::new();
    let mut consts = vec![];
    for (c, value) in pending.into_iter().zip(values) {
        // A constant shares the value namespace and the uppercase pattern
        // spelling with functions and constructors.
        let clash = if functions.iter().any(|f| f.name.text == c.name.text) {
            Some("a function")
        } else if enums
            .iter()
            .flat_map(|e| &e.variants)
            .any(|(v, _)| v.text == c.name.text)
        {
            Some("an enum variant")
        } else if matches!(c.name.text.as_str(), "None" | "Some" | "Ok" | "Err") {
            Some("a prelude constructor")
        } else {
            None
        };
        if let Some(what) = clash {
            return Err(Diagnostic::new(
                "SHK-N002",
                c.name.span,
                format!("const '{}' conflicts with {what}", c.name.text),
            ));
        }
        table.insert(c.name.text.clone(), value.clone());
        let vis = if c.name.public {
            Visibility::Public
        } else if p.package_visible.contains(&c.name.span) {
            Visibility::Package
        } else {
            Visibility::Private
        };
        p.meta
            .consts
            .insert(c.name.text.clone(), (vis, value.clone()));
        consts.push(Const {
            name: c.name,
            ty: c.ty,
            value,
        });
    }
    if !p.const_uses.is_empty() || !p.comptime_blocks.is_empty() {
        let meta = &p.meta;
        let const_uses = &p.const_uses;
        let try_lookup = |n: &Name| -> Fallible<Option<Constant>> {
            if !const_uses.contains(&n.span) {
                return Ok(None);
            }
            if let Some(v) = table.get(&n.text) {
                return Ok(Some(v.clone()));
            }
            meta.imported_const(n)
        };
        let lookup = |n: &Name| -> Fallible<Constant> {
            try_lookup(n)?.ok_or_else(|| Diagnostic::new("SHK-N001", n.span, "unknown const"))
        };
        let uses = constant::Uses {
            spans: &p.const_uses,
            comptime_blocks: &p.comptime_blocks,
            value: &lookup,
            try_value: &try_lookup,
            arrays: Default::default(),
            // After the spans of generated layout code (layout.rs).
            next: std::cell::Cell::new(
                synthetic
                    .iter()
                    .map(|(range, _): &(Span, Span)| range.end)
                    .max()
                    .unwrap_or(Span::SYNTHETIC),
            ),
            origins: Default::default(),
            copied: std::cell::Cell::new(constant::copied_before()),
            deferred_comptime: Default::default(),
        };
        for f in functions
            .iter_mut()
            .chain(impls.iter_mut().flat_map(|i| &mut i.methods))
            .chain(traits.iter_mut().flat_map(|t| &mut t.defaults))
        {
            for e in f
                .requires
                .iter_mut()
                .chain(&mut f.ensures)
                .chain(&mut f.decreases)
                .chain([&mut f.body])
            {
                let done = constant::substitute(e, &uses);
                constant::copied_after(uses.copied.get());
                done?;
            }
        }
        p.constant_arrays.extend(uses.arrays.into_inner());
        p.deferred_comptime
            .extend(uses.deferred_comptime.into_inner());
        synthetic.extend(uses.origins.into_inner());
    }
    Ok(consts)
}

#[derive(PartialEq)]
enum TypePosition {
    Value,
    Callback,
    // An effect clause after a bare function result belongs to its owner.
    Result,
}

/// The locals in scope, innermost last, with the number of each name, so
/// that asking whether a name is a local takes constant time however long
/// the function is.
#[derive(Default)]
struct Locals {
    names: Vec<String>,
    counts: std::collections::HashMap<String, usize>,
}

impl Locals {
    fn contains(&self, name: &str) -> bool {
        self.counts.contains_key(name)
    }

    fn push(&mut self, name: String) {
        *self.counts.entry(name.clone()).or_default() += 1;
        self.names.push(name);
    }

    fn extend(&mut self, names: impl IntoIterator<Item = String>) {
        for name in names {
            self.push(name);
        }
    }

    fn pop(&mut self) {
        if let Some(name) = self.names.pop() {
            self.forget(&name);
        }
    }

    fn truncate(&mut self, len: usize) {
        while self.names.len() > len {
            self.pop();
        }
    }

    fn forget(&mut self, name: &str) {
        if let Some(count) = self.counts.get_mut(name) {
            *count -= 1;
            if *count == 0 {
                self.counts.remove(name);
            }
        }
    }
}

impl std::ops::Deref for Locals {
    type Target = [String];
    fn deref(&self) -> &[String] {
        &self.names
    }
}

struct Parser<'a> {
    layout_records: std::collections::HashSet<&'a str>,
    associated_functions: std::collections::HashSet<(String, String)>,
    record_variants: std::collections::HashMap<String, String>,
    /// Variant names that several enums of this file declare (#183).
    scoped_variants: std::collections::HashSet<String>,
    /// `const` declarations inside function bodies (#216), evaluated with
    /// the module's constants, and the names in scope with hidden names.
    local_consts: Vec<constant::Pending>,
    /// The array literals that replaced uses of array constants (ADR 0168).
    constant_arrays: std::collections::HashSet<Span>,
    /// `comptime { ... }` blocks deferred to post-check compile-time evaluation (#450).
    deferred_comptime: std::collections::HashSet<Span>,
    local_const_scope: Vec<(String, String)>,
    /// Constants imported by name, each with its qualified name (#216).
    selected_consts: std::collections::HashMap<String, String>,
    /// Every name imported in braces (`import geo.{clamp}`, #216), with the
    /// hidden alias of its module: `clamp!(x)` expands an imported macro
    /// (#248).
    selected_names: std::collections::HashMap<String, String>,
    /// Names of `struct P(Int, Int)` and `struct U` in this file (#216).
    tuple_structs: std::collections::HashSet<String>,
    unit_structs: std::collections::HashSet<String>,
    /// Names of `newtype N = Base` in this file (#307).
    newtypes: std::collections::HashSet<String>,
    /// The function whose body is being parsed, naming the functions
    /// declared inside it (ADR 0120).
    enclosing: String,
    /// Functions declared inside a block, in scope from the start of that
    /// block: name, lifted module-level name and the number of locals
    /// before the block (a later local of the same name shadows it).
    nested_functions: Vec<(String, String, usize)>,
    /// Lifted names already used in this file.
    lifted_names: std::collections::HashSet<String>,
    /// Functions declared inside blocks, lifted to the module.
    lifted: Vec<Function>,
    /// Associated functions of inherent impls, as module functions.
    hoisted: std::collections::HashSet<String>,
    const_names: std::collections::HashSet<String>,
    // Spans of names that refer to a constant, replaced after parsing.
    const_uses: std::collections::HashSet<Span>,
    // Spans of `comptime { ... }` blocks, evaluated during constant resolution (#414).
    comptime_blocks: std::collections::HashSet<Span>,
    in_macro: bool,
    operation_names: std::collections::HashSet<String>,
    diagnostics: Option<Vec<Diagnostic>>,
    source: &'a str,
    aliases: std::collections::HashSet<String>,
    /// The aliases that some `alias.member` spelled as a module path, so an
    /// implicit module that a local variable shadows everywhere is never
    /// linked (ADR 0291).
    alias_uses: std::collections::HashSet<String>,
    contextual_records: std::collections::HashSet<&'a str>,
    meta: comptime::Context,
    package_visible: std::collections::HashSet<Span>,
    inspect: bool,
    syntax: Option<Box<SyntaxInputs>>,
    deferred: bool,
    macro_names: Vec<Name>,
    self_type: Option<(String, Vec<Type>)>,
    in_generator: bool,
    /// The next `pratt` parses the operand of `await` (#252).
    await_operand: bool,
    /// The next expression is the value of `let P = v` in a condition: it
    /// stops at its first top-level `&&`, so the pattern's bindings are in
    /// scope in the conditions after it.
    let_value: bool,
    /// Whether `{ ... }` after a variant or struct name in a pattern begins a
    /// struct pattern (disabled at top level of `x is Pattern` in conditions
    /// like `if s is .Pending { ... }`).
    allow_struct_pattern: bool,
    /// Synthetic spans handed out for desugared let chains (#252).
    synthetic: usize,
    /// Spans of parenthesized expressions, so `if let P = (a && b)` keeps
    /// `a && b` as the scrutinee instead of a let chain (#216).
    parens: std::collections::HashSet<(usize, usize)>,
    /// Integer literal tokens written with `i64` (Program::suffixed).
    suffixed: Vec<Span>,
    /// Whether this file declares or imports a function named `format`,
    /// whose templates are its own.
    declares_format: bool,
    /// Spans of the names bound by `mut x` in a pattern (ADR 0118).
    mutable_bindings: std::collections::HashSet<Span>,
    /// While parsing the parameters of a function or closure with a body:
    /// the patterns that destructure a parameter, each with the hidden
    /// name of the parameter (ADR 0118). `None` elsewhere.
    param_patterns: Option<Vec<(Name, Pattern)>>,
    locals: Locals,
    tokens: Vec<Token>,
    pos: usize,
    build_cst: bool,
    elements: Vec<Element>,
    heights: Vec<u16>,
    delimiters: Vec<&'a str>,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn keyword_block(&self) -> bool {
        let mut rest = self.tokens[self.pos + 1..]
            .iter()
            .filter(|t| t.kind != Kind::Trivia);
        if rest.next().is_none_or(|t| t.text(self.source) != "{") {
            return false;
        }
        // A leading field name and colon can only start a record literal.
        let first =
            rest.find(|t| t.kind != Kind::Newline && !matches!(t.text(self.source), "," | ";"));
        match first {
            Some(t) if t.text(self.source) == "}" => !self.contextual_records.contains(self.text()),
            Some(t) if t.kind == Kind::Ident => {
                rest.next().is_none_or(|t| t.text(self.source) != ":")
            }
            _ => true,
        }
    }

    fn yield_statement(&self) -> bool {
        if !self.at("yield") {
            return false;
        }
        // Outside a generator preserve ordinary calls, indexing and uses
        // of "yield" as an identifier, but diagnose unambiguous yield forms.
        let mut rest = self.tokens[self.pos + 1..]
            .iter()
            .filter(|t| t.kind != Kind::Trivia);
        let next = rest.next().unwrap();
        match next.kind {
            Kind::Symbol => match next.text(self.source) {
                "{" => self.keyword_block(),
                "!" => {
                    !((self.meta.contains("yield")
                        || (self.deferred && self.macro_names.iter().any(|n| n.text == "yield")))
                        && rest.next().is_some_and(|t| t.text(self.source) == "("))
                }
                "(" | "[" | "?" | "-" => self.in_generator,
                _ => false,
            },
            Kind::Newline | Kind::Eof => false,
            _ => true,
        }
    }

    fn declaration_start(&self) -> bool {
        self.declaration_start_at(self.pos)
    }
    // Whether the token at `i` (not trivia) starts a declaration. Contextual
    // starters need the following token as well.
    fn declaration_start_at(&self, i: usize) -> bool {
        let text = self.tokens[i].text(self.source);
        let mut following = self.tokens[i + 1..]
            .iter()
            .filter(|t| t.kind != Kind::Trivia)
            .map(|t| t.text(self.source));
        let next = following.next().unwrap_or("");
        // `async fn(` starts an async closure (ADR 0199).
        if text == "async" && next == "fn" && following.next() == Some("(") {
            return false;
        }
        matches!(
            text,
            "@" | "pub"
                | "const"
                | "ghost"
                | "lemma"
                | "async"
                | "theorem"
                | "axiom"
                | "type"
                | "newtype"
                | "struct"
                | "enum"
                | "trait"
                | "impl"
                | "import"
        ) || text == "fn" && next != "("
            || text == "effect" && next.starts_with(char::is_uppercase)
            || text == "macro" && next.starts_with(|c| c == '_' || unicode_ident::is_xid_start(c))
            || text == "generator" && next == "fn"
            || text == "affine" && matches!(next, "struct" | "enum")
    }
    // Recovery boundaries are whole declarations and individual statements.
    // Skip incomplete delimiters so a missing ')' cannot swallow the rest
    // of a block. Discard partially built syntax and replay raw tokens into
    // an Error node. Always consume input or hand off to the enclosing item.
    fn item(
        &mut self,
        top_level: bool,
        parse: impl FnOnce(&mut Self) -> Fallible<()>,
    ) -> Fallible<()> {
        let (start, mark) = (self.pos, self.mark());
        let (locals, delimiters) = (self.locals.len(), self.delimiters.len());
        let Err(d) = parse(self) else {
            return Ok(());
        };
        if self.diagnostics.is_none() || (!top_level && (self.at("") || self.declaration_start())) {
            return Err(d);
        }
        self.diagnostics.as_mut().unwrap().push(d);
        self.locals.truncate(locals);
        self.delimiters.truncate(delimiters);
        if top_level {
            self.self_type = None;
        }
        while !self.at("") {
            if self.pos > start {
                if top_level {
                    if self.declaration_start() {
                        break;
                    }
                } else if self.at("}")
                    || self.at(";")
                    || self.token().kind == Kind::Newline
                    || self.at("let")
                    || self.at("assert")
                    || self.declaration_start()
                {
                    break;
                }
            }
            self.take();
        }
        if self.build_cst {
            self.elements.truncate(mark);
            self.elements.extend(
                self.tokens[start..self.pos]
                    .iter()
                    .copied()
                    .map(Element::Token),
            );
        } else {
            self.heights.truncate(mark);
        }
        self.finish(mark, "Error")?;
        self.separators();
        Ok(())
    }
    fn token(&self) -> Token {
        self.tokens[self.pos]
    }
    fn text(&self) -> &'a str {
        self.token().text(self.source)
    }
    fn at(&self, s: &str) -> bool {
        self.text() == s
    }
    // forall and exists are not reserved: only `forall x:` starts a quantifier.
    fn quantifier_ahead(&self) -> bool {
        let mut rest = self.tokens[self.pos + 1..]
            .iter()
            .filter(|t| t.kind != Kind::Trivia);
        matches!(self.text(), "forall" | "exists")
            && rest.next().is_some_and(|t| t.kind == Kind::Ident)
            && rest.next().is_some_and(|t| t.text(self.source) == ":")
    }
    /// The text of the `n`th significant token after the current one.
    fn nth_text(&self, n: usize) -> &'a str {
        self.tokens[self.pos + 1..]
            .iter()
            .filter(|t| t.kind != Kind::Trivia)
            .nth(n - 1)
            .map_or("", |t| t.text(self.source))
    }
    /// A line break, then `.name` or `.0` on a later line. An uppercase
    /// `.Variant` starts an implicit enum variant expression, not a method
    /// continuation (#447).
    fn continuation_ahead(&self) -> bool {
        if self.token().kind != Kind::Newline {
            return false;
        }
        let mut rest = self.tokens[self.pos..]
            .iter()
            .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline));
        rest.next()
            .is_some_and(|t| t.kind == Kind::Symbol && t.text(self.source) == ".")
            && rest.next().is_some_and(|t| match t.kind {
                Kind::Int => true,
                Kind::Ident => !t.text(self.source).starts_with(char::is_uppercase),
                _ => false,
            })
    }

    /// Whether `??` at `self.pos` is the binary nullish-coalescing operator
    /// rather than double postfix `?` (`expr??`) (#447).
    fn coalesce_ahead(&self, lhs_end: usize, allow_struct: bool) -> bool {
        let Some(t0) = self.tokens.get(self.pos) else {
            return false;
        };
        let Some(t1) = self.tokens.get(self.pos + 1) else {
            return false;
        };
        if t0.kind != Kind::Symbol
            || t1.kind != Kind::Symbol
            || t0.text(self.source) != "?"
            || t1.text(self.source) != "?"
            || t0.span.end != t1.span.start
        {
            return false;
        }
        let spaced_before = lhs_end < t0.span.start;
        let mut i = self.pos + 2;
        let mut crossed_newline = false;
        while let Some(t) = self.tokens.get(i) {
            match t.kind {
                Kind::Trivia => i += 1,
                Kind::Newline => {
                    if !spaced_before {
                        return false;
                    }
                    crossed_newline = true;
                    i += 1;
                }
                _ => break,
            }
        }
        let Some(next) = self.tokens.get(i) else {
            return false;
        };
        let word = next.text(self.source);
        match next.kind {
            Kind::Ident => !matches!(
                word,
                "else"
                    | "as"
                    | "is"
                    | "in"
                    | "where"
                    | "requires"
                    | "ensures"
                    | "invariant"
                    | "decreases"
            ),
            Kind::Int | Kind::Float | Kind::String | Kind::Char => true,
            Kind::Symbol => match word {
                "!" | "~" => true,
                "(" | "[" => spaced_before || next.span.start > t1.span.end,
                "{" => allow_struct,
                "." => self.tokens.get(i + 1).is_some_and(|n| {
                    n.kind == Kind::Ident
                        && n.span.start == next.span.end
                        && n.text(self.source).starts_with(char::is_uppercase)
                }),
                "-" => {
                    spaced_before
                        || crossed_newline
                        || self.tokens.get(i + 1).is_some_and(|n| {
                            n.kind != Kind::Trivia
                                && n.kind != Kind::Newline
                                && n.span.start == next.span.end
                        })
                }
                _ => false,
            },
            _ => false,
        }
    }
    fn next_text(&self) -> &'a str {
        self.tokens[self.pos + 1..]
            .iter()
            .find(|t| t.kind != Kind::Trivia)
            .map_or("", |t| t.text(self.source))
    }
    fn error<T>(&self, msg: impl Into<String>) -> Fallible<T> {
        let token = self.token();
        if token.kind == Kind::Eof
            && let Some(open) = self.unclosed()
        {
            let (line, column) = line_column(self.source, open.span.start);
            let text = open.text(self.source);
            return Err(Diagnostic::new(
                "SHK-P001",
                token.span,
                format!("unclosed '{text}' opened at {line}:{column}"),
            ));
        }
        Err(Diagnostic::new("SHK-P001", token.span, msg))
    }
    /// The innermost bracket that no token closes, at the end of the file.
    fn unclosed(&self) -> Option<Token> {
        let mut open = vec![];
        for t in &self.tokens {
            if t.kind != Kind::Symbol || t.span.file != self.token().span.file {
                continue;
            }
            match t.text(self.source) {
                "{" | "(" | "[" => open.push(*t),
                close @ ("}" | ")" | "]") => {
                    let opener = match close {
                        "}" => "{",
                        ")" => "(",
                        _ => "[",
                    };
                    match open.last() {
                        Some(o) if o.text(self.source) == opener => _ = open.pop(),
                        // A stray closer: the brackets do not nest, so no
                        // single opener is to blame.
                        _ => return None,
                    }
                }
                _ => {}
            }
        }
        open.pop()
    }
    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> Fallible<T>) -> Fallible<T> {
        if self.depth >= 96 {
            return self.error("syntax nesting limit exceeded");
        }
        self.depth += 1;
        let value = stacker::maybe_grow(128 * 1024, 2 * 1024 * 1024, || f(self));
        self.depth -= 1;
        value
    }
    // Wrap all tokens and already finished nodes since the checkpoint.
    fn mark(&self) -> usize {
        if self.build_cst {
            self.elements.len()
        } else {
            self.heights.len()
        }
    }
    fn finish(&mut self, mark: usize, kind: &'static str) -> Fallible<()> {
        // Left-associated expressions grow the tree without making recursive parser calls.
        if self.build_cst {
            let node = Cst::new(kind, self.elements.split_off(mark));
            if node.height > crate::SYNTAX_HEIGHT_LIMIT {
                return self.error("syntax tree depth limit exceeded");
            }
            self.elements.push(Element::Node(node));
        } else {
            let height = 1 + self.heights.drain(mark..).max().unwrap_or(0);
            if usize::from(height) > crate::SYNTAX_HEIGHT_LIMIT {
                return self.error("syntax tree depth limit exceeded");
            }
            self.heights.push(height);
        }
        Ok(())
    }
    fn span(&self, start: usize) -> Span {
        let end = self.tokens[..self.pos]
            .iter()
            .rev()
            .find(|t| t.kind != Kind::Trivia)
            .map_or(start, |t| t.span.end);
        Span {
            file: self.token().span.file,
            start,
            end,
        }
    }
    fn take(&mut self) {
        if self.build_cst {
            self.elements.push(Element::Token(self.token()));
        }
        self.pos += 1;
    }
    fn trivia(&mut self) {
        while self.token().kind == Kind::Trivia
            || (self.token().kind == Kind::Newline
                && matches!(self.delimiters.last(), Some(&"(" | &"[")))
        {
            self.take();
        }
    }
    fn bump(&mut self) -> Token {
        let token = self.token();
        match self.text() {
            "(" | "[" | "{" => self.delimiters.push(self.text()),
            ")" | "]" | "}" => {
                self.delimiters.pop();
            }
            _ => {}
        }
        self.take();
        self.trivia();
        token
    }
    fn eat(&mut self, s: &str) -> bool {
        if !self.at(s) {
            return false;
        }
        self.bump();
        true
    }
    /// Parse an optional `pub` or `pub(pkg)` visibility modifier.
    /// Returns `(public, package_visible)`.
    fn visibility(&mut self) -> Fallible<(bool, bool)> {
        if !self.eat("pub") {
            return Ok((false, false));
        }
        if self.eat("(") {
            let scope = self.name()?;
            if scope.text != "pkg" {
                return Err(Diagnostic::new(
                    "SHK-P001",
                    scope.span,
                    format!(
                        "unsupported visibility 'pub({})'; use 'pub(pkg)' for package-internal visibility",
                        scope.text
                    ),
                ));
            }
            self.expect(")")?;
            return Ok((false, true));
        }
        Ok((true, false))
    }
    fn expect(&mut self, s: &str) -> Fallible<()> {
        if self.eat(s) {
            Ok(())
        } else if s == "{" && self.at("=") {
            self.error("expected '{'; use == to compare values in a condition")
        } else {
            self.error(format!("expected '{s}'"))
        }
    }
    fn nl_before(&mut self, s: &str) {
        if self.tokens[self.pos..]
            .iter()
            .find(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
            .is_some_and(|t| t.text(self.source) == s)
        {
            self.nl();
        }
    }
    fn nl(&mut self) {
        while self.token().kind == Kind::Newline {
            self.bump();
        }
    }
    fn separators(&mut self) -> bool {
        let start = self.pos;
        while self.token().kind == Kind::Newline || self.at(";") || self.at(",") {
            self.bump();
        }
        start != self.pos
    }
    fn list<T>(
        &mut self,
        end: &str,
        mut parse: impl FnMut(&mut Self) -> Fallible<T>,
    ) -> Fallible<Vec<T>> {
        let mut items = vec![];
        while !self.eat(end) {
            items.push(parse(self)?);
            if self.eat(end) {
                break;
            }
            self.expect(",")?;
        }
        Ok(items)
    }
    fn open_block(&mut self) -> Fallible<()> {
        self.nl();
        self.expect("{")?;
        self.separators();
        Ok(())
    }
    /// Trait members, where a default body's `}` also ends its member, as
    /// a method does in an impl (`trait A { fn a(self: Self) -> Int { 1 } fn b(...) }`).
    fn trait_members<T>(
        &mut self,
        mut parse: impl FnMut(&mut Self) -> Fallible<T>,
    ) -> Fallible<Vec<T>> {
        let mut items = vec![];
        while !self.eat("}") {
            items.push(parse(self)?);
            let closed = (self.tokens[..self.pos].iter().rev())
                .find(|t| t.kind != Kind::Trivia)
                .is_some_and(|t| t.text(self.source) == "}");
            if !self.separators() && !self.at("}") && !closed {
                return self.error("expected separator or '}'");
            }
        }
        Ok(items)
    }
    fn members<T>(&mut self, mut parse: impl FnMut(&mut Self) -> Fallible<T>) -> Fallible<Vec<T>> {
        let mut items = vec![];
        while !self.eat("}") {
            items.push(parse(self)?);
            if !self.separators() && !self.at("}") {
                return self.error("expected separator or '}'");
            }
        }
        Ok(items)
    }
    /// Whether `..` followed by a newline ends the spread (either closing `}` /
    /// separator or a misplaced `field:` on the next line) rather than naming a
    /// struct update base expression.
    fn spread_ends(&self) -> bool {
        let mut rest = self.tokens[self.pos..]
            .iter()
            .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline));
        let Some(first) = rest.next() else {
            return true;
        };
        let text = first.text(self.source);
        if matches!(text, "}" | "," | ";") {
            return true;
        }
        first.kind == Kind::Ident
            && RESERVED.binary_search(&text).is_err()
            && rest.next().is_some_and(|t| t.text(self.source) == ":")
    }
    /// The fields of a struct literal after its `{`, optionally ending in
    /// `..base` (ADR 0088) or `..` (ADR 0111). Kept out of the recursive
    /// expression parser so that each level of nesting does not reserve stack
    /// space for these locals.
    #[inline(never)]
    fn struct_body(&mut self, constructor: Callee) -> Fallible<ExprKind> {
        enum Spread {
            None,
            Base(Box<Expr>),
            Defaults,
        }
        let mut fields = vec![];
        let mut spread_kind = Spread::None;
        while !self.eat("}") {
            match spread_kind {
                Spread::Base(_) => return self.error("expected '}' after the struct update base"),
                Spread::Defaults => return self.error("expected '}' after '..'"),
                Spread::None => {}
            }
            if self.at("..") {
                let spread = self.mark();
                self.bump();
                let omitted = self.at("}")
                    || self.at(",")
                    || self.at(";")
                    || (self.token().kind == Kind::Newline && self.spread_ends());
                if omitted {
                    spread_kind = Spread::Defaults;
                } else {
                    spread_kind = Spread::Base(Box::new(self.expr(0, true)?));
                }
                self.finish(spread, "Spread")?;
            } else {
                let field = if constructor.text == "EnumMap" {
                    self.path()?
                } else {
                    self.name()?
                };
                if constructor.text != "EnumMap"
                    && (self.at(",") || self.at("}") || self.token().kind == Kind::Newline)
                {
                    // `P { x, y }` is `P { x: x, y: y }` (#216).
                    let mut name = field.clone();
                    self.const_use(&mut name, false);
                    let value = Expr {
                        span: field.span,
                        kind: ExprKind::Var(name),
                    };
                    fields.push((field, value));
                } else {
                    self.expect(":")?;
                    fields.push((field, self.expr(0, true)?));
                }
            }
            if !self.separators() && !self.at("}") {
                return self.error("expected separator or '}'");
            }
        }
        Ok(match spread_kind {
            Spread::Base(base) => ExprKind::Update(constructor, fields, base),
            Spread::Defaults => ExprKind::DefaultStruct(constructor, fields),
            Spread::None => ExprKind::Struct(constructor, fields),
        })
    }
    fn name(&mut self) -> Fallible<Name> {
        if self.token().kind != Kind::Ident || RESERVED.binary_search(&self.text()).is_ok() {
            return self.error("expected identifier");
        }
        let text = self.token().identifier(self.source).unwrap();
        Ok(Name {
            public: false,
            text,
            span: self.bump().span,
        })
    }
    // Only contiguous full-line doc comments immediately above a declaration.
    fn documentation(&self) -> String {
        self.documentation_at(self.pos)
    }
    fn documentation_at(&self, pos: usize) -> String {
        let mut above = self.tokens[..pos].iter().rev().filter(|t| {
            t.kind != Kind::Trivia
                || !t
                    .text(self.source)
                    .trim_start_matches('\u{feff}')
                    .trim()
                    .is_empty()
        });
        let mut lines = vec![];
        if above.next().is_some_and(|t| t.kind == Kind::Newline) {
            while let Some(text) = above
                .next()
                .and_then(|t| t.text(self.source).strip_prefix("///"))
            {
                if above.next().is_some_and(|t| t.kind != Kind::Newline) {
                    break;
                }
                lines.push(text.trim());
            }
        }
        lines.reverse();
        lines.join(" ")
    }
    fn attributes(
        &mut self,
        name: &str,
        mut parse: impl FnMut(&mut Self, &str) -> Fallible<()>,
    ) -> Fallible<()> {
        self.attributes_spanned(name, |p, key| parse(p, &key.text))
    }

    fn attributes_spanned(
        &mut self,
        name: &str,
        mut parse: impl FnMut(&mut Self, &Name) -> Fallible<()>,
    ) -> Fallible<()> {
        self.expect("@")?;
        self.expect(name)?;
        self.expect("(")?;
        let mut seen = std::collections::HashSet::new();
        self.list(")", |p| {
            let key = p.name()?;
            if !seen.insert(key.text.clone()) {
                return p.error("duplicate attribute");
            }
            parse(p, &key)
        })?;
        self.nl();
        Ok(())
    }
    /// `@no_alloc` before a function, method or trait method (ADR 0106).
    /// It must be followed by `fn` or `pub fn` on a later line or the same
    /// one: async, generator, ghost, extern and test items always allocate
    /// or never run, so they cannot carry it. Any other `@name` is left for
    /// the item's own attributes.
    fn no_alloc_attribute(&mut self) -> Fallible<bool> {
        if !(self.at("@") && self.next_text() == "no_alloc") {
            return Ok(false);
        }
        self.expect("@")?;
        self.expect("no_alloc")?;
        if self.at("(") {
            return self.error("@no_alloc takes no arguments");
        }
        self.nl();
        if !(self.at("fn") || self.at("pub") && self.next_text() == "fn") {
            return self.error("@no_alloc expects a fn declaration");
        }
        Ok(true)
    }
    /// `@test`, `@test(...)`, `@before_each` or `@after_each` (ADR 0087).
    /// Returns whether a test item starts here and its non-default options.
    /// Any other `@name` keeps the Edition 2026 "expected 'test'" error.
    fn test_attributes(&mut self, groups: &[String]) -> Fallible<(bool, Option<Box<TestAttrs>>)> {
        if !self.eat("@") {
            return Ok((false, None));
        }
        let mut attrs = TestAttrs {
            groups: groups.to_vec(),
            ..Default::default()
        };
        let mut plain = groups.is_empty();
        if self.at("before_each") || self.at("after_each") {
            let hook = self.text();
            attrs.role = if hook == "before_each" {
                TestRole::BeforeEach
            } else {
                TestRole::AfterEach
            };
            plain = false;
            self.bump();
            if self.at("(") {
                return self.error(format!("@{hook} takes no arguments"));
            }
        } else if groups.is_empty() && self.eat("bench") {
            attrs.role = TestRole::Bench;
            plain = false;
            if self.at("(") {
                return self.error("@bench takes no arguments");
            }
        } else if !self.eat("test") {
            let found = self.text().to_owned();
            const TOP_ATTRS: &[&str] = &[
                "test",
                "bench",
                "before_each",
                "after_each",
                "describe",
                "derive",
                "serde",
                "command",
                "no_alloc",
                "bitfield",
                "packet",
            ];
            const GROUP_ATTRS: &[&str] = &["test", "before_each", "after_each", "describe"];
            let valid = if groups.is_empty() {
                TOP_ATTRS
            } else {
                GROUP_ATTRS
            };
            let hint = crate::suggest::did_you_mean(&found, valid.iter().copied());
            let list = valid
                .iter()
                .map(|a| format!("@{a}"))
                .collect::<Vec<_>>()
                .join(", ");
            return self.error(format!(
                "unknown attribute '@{found}'{hint}; valid attributes: {list}"
            ));
        } else {
            if self.eat("(") {
                plain = false;
                const KEYS: &[&str] = &["cases", "timeout_ms", "snapshot"];
                let mut seen = std::collections::HashSet::new();
                self.list(")", |p| {
                    let key = p.name()?;
                    if !seen.insert(key.text.clone()) {
                        return p.error("duplicate attribute");
                    }
                    match key.text.as_str() {
                        "cases" => {
                            p.expect("=")?;
                            attrs.cases = Some(p.test_cases()?);
                        }
                        "timeout_ms" => {
                            p.expect("=")?;
                            attrs.timeout_ms = Some(p.timeout_ms()?);
                        }
                        "snapshot" => attrs.snapshot = true,
                        other => {
                            return Err(Diagnostic::new(
                                "SHK-P001",
                                key.span,
                                format!(
                                    "unknown @test attribute '{other}'; {}",
                                    crate::suggest::unknown_value(other, KEYS)
                                ),
                            ));
                        }
                    }
                    Ok(())
                })?;
                if seen.is_empty() {
                    return self.error("expected cases, timeout_ms or snapshot in @test(...)");
                }
            }
        }
        self.nl();
        Ok((true, (!plain).then(|| Box::new(attrs))))
    }

    // Cases are closed literals, never evaluated expressions, like JSON
    // defaults: the runner needs no evaluator and the cases have no effects.
    fn test_cases(&mut self) -> Fallible<Vec<(Span, CaseValue)>> {
        self.expect("[")?;
        let cases = self.list("]", |p| {
            let start = p.token().span.start;
            let value = p.case_value(0)?;
            Ok((p.span(start), value))
        })?;
        if cases.is_empty() {
            return self.error("expected at least one test case");
        }
        Ok(cases)
    }

    fn case_value(&mut self, depth: usize) -> Fallible<CaseValue> {
        if depth >= 16 {
            return self.error("test case nesting limit exceeded");
        }
        if self.eat("(") {
            let items = self.list(")", |p| p.case_value(depth + 1))?;
            if items.len() < 2 {
                return self.error("expected at least two tuple elements");
            }
            return Ok(CaseValue::Tuple(items));
        }
        if self.eat("[") {
            return Ok(CaseValue::Array(
                self.list("]", |p| p.case_value(depth + 1))?,
            ));
        }
        for word in ["true", "false"] {
            if self.eat(word) {
                return Ok(CaseValue::Lit(Literal::Bool(word == "true")));
            }
        }
        let negative = self.eat("-");
        let kind = self.token().kind;
        if negative && !matches!(kind, Kind::Int | Kind::Float)
            || !matches!(kind, Kind::Int | Kind::Float | Kind::String | Kind::Char)
        {
            return self.error("a test case is a literal, a tuple or an array of literals");
        }
        Ok(CaseValue::Lit(lexer::literal(
            self.bump(),
            self.source,
            negative,
        )?))
    }

    fn timeout_ms(&mut self) -> Fallible<u32> {
        if self.token().kind == Kind::Int
            && let Literal::Int(ms) = lexer::literal(self.token(), self.source, false)?
            && let Ok(ms @ 1..) = u32::try_from(ms)
        {
            self.bump();
            return Ok(ms);
        }
        self.error("timeout_ms must be an integer from 1 to 4294967295")
    }

    /// `@describe("name") { ... }` holds test items and nested groups only.
    /// Items keep their module-level names: a group scopes `@before_each`
    /// and `@after_each` and prefixes the reported test names (ADR 0087).
    fn describe(
        &mut self,
        groups: &mut Vec<String>,
        siblings: &mut std::collections::HashSet<String>,
        functions: &mut Vec<Function>,
    ) -> Fallible<()> {
        let start = self.token().span.start;
        self.expect("@")?;
        self.expect("describe")?;
        self.expect("(")?;
        if self.token().kind != Kind::String {
            return self.error("expected a @describe name string");
        }
        let Literal::String(name) = lexer::literal(self.bump(), self.source, false)? else {
            unreachable!()
        };
        let name = name.into_string();
        self.expect(")")?;
        let invalid = |message: String| Err(Diagnostic::new("SHK-P001", self.span(start), message));
        if name.trim().is_empty() || name.contains('/') || name.chars().any(char::is_control) {
            return invalid(
                "a @describe name is non-empty text without '/' or control characters".into(),
            );
        }
        if groups.len() >= 16 {
            return invalid("@describe nesting limit exceeded".into());
        }
        if !siblings.insert(name.clone()) {
            return invalid(format!("duplicate @describe name '{name}' in this scope"));
        }
        groups.push(name);
        self.open_block()?;
        let mut nested = std::collections::HashSet::new();
        while !self.eat("}") {
            let mark = self.mark();
            if self.at("@") && self.next_text() == "describe" {
                self.describe(groups, &mut nested, functions)?;
                self.finish(mark, "Describe")?;
            } else {
                let (test, testing) = self.test_attributes(groups)?;
                if !test {
                    return self.error(
                        "@describe holds only @test, @before_each, @after_each and @describe items",
                    );
                }
                let asynchronous = self.eat("async");
                self.expect("fn")?;
                let mut f = self.function(true, false)?;
                f.asynchronous = asynchronous;
                f.testing = testing;
                if asynchronous && !f.effects.labels.contains("Async") {
                    return Err(Diagnostic::new(
                        "SHK-E001",
                        f.name.span,
                        "async fn requires the Async effect",
                    ));
                }
                functions.push(f);
                self.finish(mark, "Function")?;
            }
            if !self.separators() && !self.at("}") {
                return self.error("expected separator or '}'");
            }
        }
        groups.pop();
        Ok(())
    }

    // A JSON default is a literal, never an evaluated expression (ADR 0078).
    fn json_default(&mut self) -> Fallible<JsonDefault> {
        self.expect("=")?;
        if self.eat("[") {
            self.expect("]")?;
            return Ok(JsonDefault::EmptyArray);
        }
        for word in ["true", "false"] {
            if self.eat(word) {
                return Ok(JsonDefault::Value(Literal::Bool(word == "true")));
            }
        }
        let negative = self.eat("-");
        let kind = self.token().kind;
        if negative && !matches!(kind, Kind::Int | Kind::Float)
            || !matches!(kind, Kind::Int | Kind::Float | Kind::String | Kind::Char)
        {
            return self.error("expected a literal or [] JSON default");
        }
        Ok(JsonDefault::Value(lexer::literal(
            self.bump(),
            self.source,
            negative,
        )?))
    }
    fn attribute_value(&mut self) -> Fallible<String> {
        self.expect("=")?;
        if self.token().kind != Kind::String {
            return self.error("expected an attribute string");
        }
        let Literal::String(value) = lexer::literal(self.bump(), self.source, false)? else {
            unreachable!()
        };
        Ok(value.into_string())
    }

    fn serde_type_attrs(&mut self) -> Fallible<SerdeTypeAttrs> {
        let start = self.token().span.start;
        let mut attrs = SerdeTypeAttrs::default();
        let mut count = 0usize;
        self.attributes_spanned("serde", |p, key| {
            count += 1;
            match key.text.as_str() {
                "rename_all" => attrs.rename_all = Some((p.attribute_value()?, key.span)),
                "deny_unknown_fields" => attrs.deny_unknown_fields = Some(key.span),
                "allow_unknown_fields" => attrs.allow_unknown_fields = Some(key.span),
                "tag" => attrs.tag = Some((p.attribute_value()?, key.span)),
                "content" => attrs.content = Some((p.attribute_value()?, key.span)),
                "untagged" => attrs.untagged = Some(key.span),
                "unit" => attrs.unit = Some((p.attribute_value()?, key.span)),
                _ => {
                    return p.error(format!(
                        "unknown type-level @serde attribute '{}'",
                        key.text
                    ));
                }
            }
            Ok(())
        })?;
        attrs.span = self.span(start);
        if count == 0 {
            return Err(Diagnostic::new(
                "SHK-P001",
                attrs.span,
                "expected at least one option in @serde(...)",
            ));
        }
        Ok(attrs)
    }

    fn serde_field_attrs(&mut self) -> Fallible<SerdeFieldAttrs> {
        let start = self.token().span.start;
        let mut attrs = SerdeFieldAttrs::default();
        let mut count = 0usize;
        self.attributes_spanned("serde", |p, key| {
            count += 1;
            match key.text.as_str() {
                "rename" => attrs.rename = Some((p.attribute_value()?, key.span)),
                "default" => attrs.default = Some(p.serde_default(key.span)?),
                "skip" => attrs.skip = Some(key.span),
                "skip_if_none" => attrs.skip_if_none = Some(key.span),
                "flatten" => attrs.flatten = Some(key.span),
                "unit" => attrs.unit = Some((p.attribute_value()?, key.span)),
                "with" => attrs.with = Some(p.serde_ref()?),
                "serialize" => attrs.serialize = Some(p.serde_ref()?),
                "deserialize" => attrs.deserialize = Some(p.serde_ref()?),
                _ => {
                    return p.error(format!(
                        "unknown field-level @serde attribute '{}'",
                        key.text
                    ));
                }
            }
            Ok(())
        })?;
        attrs.span = self.span(start);
        if count == 0 {
            return Err(Diagnostic::new(
                "SHK-P001",
                attrs.span,
                "expected at least one option in @serde(...)",
            ));
        }
        Ok(attrs)
    }

    fn serde_variant_attrs(&mut self) -> Fallible<SerdeVariantAttrs> {
        let start = self.token().span.start;
        let mut attrs = SerdeVariantAttrs::default();
        let mut count = 0usize;
        self.attributes_spanned("serde", |p, key| {
            count += 1;
            match key.text.as_str() {
                "rename" => attrs.rename = Some((p.attribute_value()?, key.span)),
                _ => {
                    return p.error(format!(
                        "unknown variant-level @serde attribute '{}'",
                        key.text
                    ));
                }
            }
            Ok(())
        })?;
        attrs.span = self.span(start);
        if count == 0 {
            return Err(Diagnostic::new(
                "SHK-P001",
                attrs.span,
                "expected at least one option in @serde(...)",
            ));
        }
        Ok(attrs)
    }

    fn serde_ref(&mut self) -> Fallible<SerdeRef> {
        self.expect("=")?;
        if self.token().kind == Kind::String {
            let span = self.token().span;
            let Literal::String(raw) = lexer::literal(self.bump(), self.source, false)? else {
                unreachable!()
            };
            if raw.is_empty() {
                return Err(Diagnostic::new(
                    "SHK-T011",
                    span,
                    "@serde function or module reference must be nonempty",
                ));
            }
            if raw.contains("::") {
                return Err(Diagnostic::new(
                    "SHK-T011",
                    span,
                    format!(
                        "invalid function path {raw:?} in @serde attribute; use '.' for module paths"
                    ),
                ));
            }
            let normalized = raw.replace('.', "::");
            return Ok(SerdeRef {
                name: Name {
                    public: false,
                    text: normalized,
                    span,
                },
                quoted: true,
            });
        }
        let mut first = self.name()?;
        if self.eat(".") {
            let second = self.name()?;
            first.span.end = second.span.end;
            first.text = format!("{}::{}", first.text, second.text);
        }
        Ok(SerdeRef {
            name: first,
            quoted: false,
        })
    }

    fn serde_default(&mut self, key_span: Span) -> Fallible<SerdeDefault> {
        if !self.eat("=") {
            return Ok(SerdeDefault::Trait(key_span));
        }
        self.serde_default_value()
    }

    fn serde_default_value(&mut self) -> Fallible<SerdeDefault> {
        let start = self.token().span.start;
        if self.eat("[") {
            self.expect("]")?;
            return Ok(SerdeDefault::EmptyArray(self.span(start)));
        }
        if self.eat("true") {
            return Ok(SerdeDefault::Literal(Literal::Bool(true), self.span(start)));
        }
        if self.eat("false") {
            return Ok(SerdeDefault::Literal(
                Literal::Bool(false),
                self.span(start),
            ));
        }
        if self.eat("None") {
            return Ok(SerdeDefault::NoneValue(self.span(start)));
        }
        if self.at("Some") && self.next_text() == "(" {
            self.bump();
            self.expect("(")?;
            let inner = self.nested(Self::serde_default_value)?;
            self.expect(")")?;
            return Ok(SerdeDefault::SomeValue(Box::new(inner), self.span(start)));
        }
        if self.token().kind == Kind::String {
            let span = self.token().span;
            let Literal::String(raw) = lexer::literal(self.bump(), self.source, false)? else {
                unreachable!()
            };
            return Ok(SerdeDefault::Quoted {
                raw: raw.into_string(),
                resolution: SerdeQuotedResolution::Unlinked,
                span,
            });
        }
        if self.token().kind == Kind::Char {
            let span = self.token().span;
            let lit = lexer::literal(self.bump(), self.source, false)?;
            return Ok(SerdeDefault::Literal(lit, span));
        }
        if self.at("-") || matches!(self.token().kind, Kind::Int | Kind::Float) {
            let negative = self.eat("-");
            let kind = self.token().kind;
            if negative && !matches!(kind, Kind::Int | Kind::Float) {
                return self.error("expected a numeric literal after '-' in @serde(default = ...)");
            }
            let lit = lexer::literal(self.bump(), self.source, negative)?;
            return Ok(SerdeDefault::Literal(lit, self.span(start)));
        }
        if self.token().kind == Kind::Ident {
            let mut first = self.name()?;
            if self.eat(".") {
                let second = self.name()?;
                first.span.end = second.span.end;
                first.text = format!("{}::{}", first.text, second.text);
            }
            return Ok(SerdeDefault::Fn(first));
        }
        self.error(
            "expected a literal, [], None, Some(...), or function name for @serde(default = ...)",
        )
    }
    fn theorem(&mut self) -> Fallible<Theorem> {
        let axiom = self.at("axiom");
        self.bump();
        let name = self.name()?;
        let binders = if self.eat("(") {
            self.list(")", |p| {
                let binder = p.name()?;
                p.expect(":")?;
                let ty = if p.eat("Nat") {
                    ProofType::Nat
                } else if p.at("Matrix") && p.next_text() == "[" {
                    p.bump();
                    p.expect("[")?;
                    p.expect("Nat")?;
                    p.expect(",")?;
                    let rows = p.nat_sum()?;
                    p.expect(",")?;
                    let cols = p.nat_sum()?;
                    p.expect("]")?;
                    ProofType::Matrix(rows, cols)
                } else if (p.at("Fin") || p.at("Vector")) && p.next_text() == "[" {
                    let vector = p.at("Vector");
                    p.bump();
                    p.expect("[")?;
                    if vector {
                        p.expect("Nat")?;
                        p.expect(",")?;
                    }
                    let size = p.nat_sum()?;
                    p.expect("]")?;
                    if vector {
                        ProofType::Vector(size)
                    } else {
                        ProofType::Fin(size)
                    }
                } else {
                    ProofType::Evidence(p.equality()?)
                };
                Ok((binder, ty))
            })?
        } else {
            vec![]
        };
        self.expect(":")?;
        self.nl();
        let goal = self.equality()?;
        let script = if axiom {
            None
        } else {
            self.nl();
            self.expect("by")?;
            self.open_block()?;
            Some(self.members(|p| {
                let op = p.name()?;
                let target = match op.text.as_str() {
                    "exact" | "apply" | "trans" => Some(p.name()?),
                    "symm" | "rfl" | "simp" => None,
                    other => {
                        return Err(Diagnostic::new(
                            "SHK-K001",
                            op.span,
                            format!(
                                "unknown tactic '{other}'; {}",
                                crate::suggest::unknown_value(other, TACTICS)
                            ),
                        ));
                    }
                };
                let args = if target.is_some() && p.eat("(") {
                    p.list(")", Self::name)?
                } else {
                    vec![]
                };
                Ok(Tactic { op, target, args })
            })?)
        };
        Ok(Theorem {
            name,
            binders,
            goal,
            script,
        })
    }
    fn equality(&mut self) -> Fallible<Equality> {
        let left = self.nat_sum()?;
        self.expect("==")?;
        Ok(Equality(left, self.nat_sum()?))
    }
    fn nat_sum(&mut self) -> Fallible<Vec<Atom>> {
        let mut terms = vec![];
        loop {
            if self.token().kind == Kind::Int {
                let Literal::Int(n) = lexer::literal(self.bump(), self.source, false)? else {
                    return self.error("expected natural number without a machine-width suffix");
                };
                terms.push(Atom::Nat(n as u64))
            } else {
                let name = self.name()?;
                terms.push(if self.eat("[") {
                    let index = self.name()?;
                    let atom = if self.eat(",") {
                        Atom::Cell(name, index, self.name()?)
                    } else {
                        Atom::Element(name, index)
                    };
                    self.expect("]")?;
                    atom
                } else if self.at(".") && matches!(self.next_text(), "rows" | "cols") {
                    self.bump();
                    let rows = self.at("rows");
                    self.bump();
                    self.expect("(")?;
                    self.expect(")")?;
                    Atom::Dimension(name, rows)
                } else if self.eat(".") {
                    self.expect("len")?;
                    self.expect("(")?;
                    self.expect(")")?;
                    Atom::Length(name)
                } else {
                    Atom::Var(name)
                })
            }
            if !self.eat("+") {
                return Ok(terms);
            }
        }
    }
    fn numeric_type(&mut self) -> Fallible<(Numeric, f64, f64)> {
        let owner = self.name()?;
        self.expect("[")?;
        let scalar = self.name()?;
        self.expect(",")?;
        if owner.text == "Quantity" {
            if scalar.text != "F64" {
                return self.error("quantities require F64");
            }
            let unit = self.unit()?;
            self.expect("]")?;
            return Ok((Numeric::Quantity(unit.dim), unit.scale, unit.offset));
        }
        let Some(dtype) = Dtype::named(&scalar.text) else {
            return self.error("tensor requires F16, BF16, F32 or F64");
        };
        let mut shape = vec![];
        loop {
            let Ok(d) = self.text().parse::<usize>() else {
                return self.error("expected decimal tensor dimension");
            };
            self.bump();
            shape.push(d);
            if !self.eat(",") {
                break;
            }
        }
        self.expect("]")?;
        Ok((Numeric::tensor(dtype, shape, owner.span)?, 1.0, 0.0))
    }
    fn type_param(&mut self) -> Fallible<TypeParam> {
        let constant = self.eat("const");
        let name = self.name()?;
        if constant {
            self.expect(":")?;
            self.expect("Nat")?;
        }
        Ok(TypeParam { name, constant })
    }
    fn type_parameters(&mut self) -> Fallible<Vec<TypeParam>> {
        if !self.eat("[") {
            return Ok(vec![]);
        }
        if self.at("]") {
            return self.error("expected a type parameter");
        }
        self.list("]", Self::type_param)
    }

    fn tuple(&self, start: usize, len: usize) -> Fallible<Name> {
        if len < 2 {
            return self.error("expected at least two tuple elements");
        }
        Ok(Name {
            text: TUPLE.into(),
            public: false,
            span: self.span(start),
        })
    }

    fn ty(&mut self) -> Fallible<Type> {
        self.type_at(TypePosition::Value)
    }

    fn type_at(&mut self, position: TypePosition) -> Fallible<Type> {
        self.nl();
        let mark = self.mark();
        let start = self.token().span.start;
        if self.eat("(") {
            let (types, comma) = self.nested(|p| {
                let mut items = vec![];
                let mut comma = false;
                p.nl();
                while !p.eat(")") {
                    items.push(p.ty()?);
                    p.nl();
                    if p.eat(",") {
                        comma = true;
                        p.nl();
                    } else {
                        p.expect(")")?;
                        break;
                    }
                }
                Ok((items, comma))
            })?;
            if types.len() == 1 && !comma {
                self.finish(mark, "Type")?;
                return Ok(types.into_iter().next().unwrap());
            }
            self.finish(mark, "TupleType")?;
            return Ok(Type::Named(self.tuple(start, types.len())?, types));
        }
        if self.token().kind == Kind::Int {
            let value = self.text().parse::<u32>().map_err(|_| {
                Diagnostic::new(
                    "SHK-T002",
                    self.token().span,
                    "expected a decimal Nat up to 4294967295",
                )
            })?;
            let span = self.bump().span;
            self.finish(mark, "NatArgument")?;
            return Ok(Type::Const(value as usize, span));
        }
        if self.at("Tensor") && self.next_text() == "[" {
            let span = self.bump().span;
            self.expect("[")?;
            let scalar = self.name()?;
            let Some(dtype) = Dtype::named(&scalar.text) else {
                return self.error("tensor requires F16, BF16, F32 or F64");
            };
            self.expect(",")?;
            let mut dims = vec![];
            loop {
                dims.push(self.nested(Self::ty)?);
                if !self.eat(",") {
                    break;
                }
            }
            self.expect("]")?;
            self.finish(mark, "Type")?;
            return Ok(Type::Tensor(dtype, dims, span));
        }
        if self.at("Quantity") && self.next_text() == "[" {
            let (ty, _, _) = self.numeric_type()?;
            self.finish(mark, "Type")?;
            return Ok(Type::Numeric(ty));
        }
        let async_callback = position == TypePosition::Callback && self.eat("async");
        if async_callback || self.at("fn") {
            let span = self.token().span;
            self.expect("fn")?;
            self.expect("(")?;
            let ty = self.nested(|p| {
                let params = p.list(")", Self::ty)?;
                p.expect("->")?;
                let result = p.type_at(TypePosition::Result)?;
                let mut row = if position == TypePosition::Result {
                    EffectRow::default()
                } else {
                    p.effect_row(position == TypePosition::Callback)?
                };
                if async_callback && !row.labels.contains("Async") {
                    return Err(Diagnostic::new(
                        "SHK-E001",
                        span,
                        "async callback requires the Async effect",
                    ));
                }
                row.async_callback = async_callback;
                Ok(Type::Function(params, Box::new(result), row))
            })?;
            self.finish(mark, "FunctionType")?;
            return Ok(ty);
        }
        if self.trait_object_ahead() {
            return self.trait_object(mark);
        }
        let mut name = self.path()?;
        if !name.text.contains('.')
            && !name.text.contains("::")
            && !self.at(".")
            && !self.at("[")
            && let Some((_, hidden)) = self
                .local_const_scope
                .iter()
                .rev()
                .find(|(n, _)| *n == name.text)
        {
            name.text = hidden.clone();
        }
        if !name.text.contains('.') && self.eat(".") {
            let item = self.name()?;
            name.text.push('.');
            name.text.push_str(&item.text);
            name.span.end = item.span.end;
        }
        if name.text.contains('.') {
            self.finish(mark, "Projection")?;
            return Ok(Type::Projection(name));
        }
        let args = if name.text == "Self"
            && let Some((target, params)) = &self.self_type
        {
            name.text = target.clone();
            params.clone()
        } else if self.eat("[") {
            if self.at("]") {
                return self.error("expected type argument");
            }
            self.nested(|p| p.list("]", Self::ty))?
        } else {
            vec![]
        };
        self.finish(mark, "Type")?;
        Ok(Type::Named(name, args))
    }
    // `dyn` stays an ordinary identifier (ADR 0080). Only `dyn` followed on
    // the same line by a non-reserved identifier starts a trait object, which
    // was a syntax error in every earlier Edition 2026 type position. A
    // declaration may follow a type on the same line (`type A = dyn affine
    // struct T {}`), so contextual declaration starters keep `dyn` a name.
    fn trait_object_ahead(&self) -> bool {
        if !self.at("dyn") {
            return false;
        }
        let Some(i) =
            (self.pos + 1..self.tokens.len()).find(|&i| self.tokens[i].kind != Kind::Trivia)
        else {
            return false;
        };
        let token = self.tokens[i];
        let text = token.text(self.source);
        let next = self.tokens[i + 1..]
            .iter()
            .find(|t| t.kind != Kind::Trivia)
            .map_or("", |t| t.text(self.source));
        token.kind == Kind::Ident
            && RESERVED.binary_search(&text).is_err()
            && !self.declaration_start_at(i)
            && !(text == "extern" && next.starts_with('"'))
    }
    fn trait_object(&mut self, mark: usize) -> Fallible<Type> {
        let start = self.bump().span;
        let mut bounds = vec![self.path()?];
        if self.at("[") {
            return self.error(format!(
                "a trait object of a generic trait (dyn {}[...]) is not supported yet; take a type parameter with the bound X: {}[...] instead (ADR 0161)",
                bounds[0].text, bounds[0].text
            ));
        }
        while self.eat("+") {
            bounds.push(self.path()?);
        }
        let end = bounds.last().map_or(start.end, |n| n.span.end);
        self.finish(mark, "Type")?;
        Ok(Type::Dyn(bounds, Span { end, ..start }))
    }
    fn parameter(&mut self) -> Fallible<(Name, Type)> {
        let name = self.name()?;
        self.expect(":")?;
        Ok((name, self.ty()?))
    }
    fn effect_row(&mut self, allow_tail: bool) -> Fallible<EffectRow> {
        self.nl_before("effects");
        let mut row = EffectRow::default();
        if !self.eat("effects") {
            return Ok(row);
        }
        self.open_block()?;
        while !self.eat("}") {
            if self.eat("|") {
                self.nl();
                let tail = self.name()?;
                if !allow_tail
                    || EFFECTS.contains(&tail.text.as_str())
                    || self.operation_names.contains(&tail.text)
                {
                    return Err(Diagnostic::new(
                        "SHK-E001",
                        tail.span,
                        "expected a fresh effect row variable on a callback or its declaration",
                    ));
                }
                row.tail = Some(tail.text);
                self.nl();
                self.expect("}")?;
                break;
            }
            let mut effect = self.name()?;
            let imported = self.aliases.contains(&effect.text) && self.eat(".");
            if imported {
                self.alias_uses.insert(effect.text.clone());
                effect.text.push_str("::");
                effect.text.push_str(&self.name()?.text);
            }
            if !(imported
                || EFFECTS.contains(&effect.text.as_str())
                || self.operation_names.contains(&effect.text))
            {
                let known = EFFECTS
                    .iter()
                    .copied()
                    .chain(self.operation_names.iter().map(String::as_str));
                let mut hint = crate::suggest::did_you_mean(&effect.text, known);
                if hint.is_empty() {
                    hint = format!("; built-in effects: {}", EFFECTS.join(", "));
                }
                return Err(Diagnostic::new(
                    "SHK-E001",
                    effect.span,
                    format!("unknown effect '{}'{hint}", effect.text),
                ));
            }
            if !row.labels.insert(effect.text.clone()) {
                return Err(Diagnostic::new(
                    "SHK-E001",
                    effect.span,
                    format!("duplicate effect '{}'", effect.text),
                ));
            }
            if !self.separators() && !self.at("}") && !self.at("|") {
                return self.error("expected effect separator, '|' or '}'");
            }
        }
        Ok(row)
    }

    fn prototype(&mut self, name: Name) -> Fallible<Prototype> {
        self.expect("(")?;
        let mut index = 0;
        let mut local_params = vec![];
        let params = self.list(")", |p| {
            // `local xs: Slice[Int]` borrows the argument (ADR 0252).
            if p.local_modifier_ahead(false) {
                p.bump();
                local_params.push(index);
            }
            let name = p.parameter_name(index)?;
            index += 1;
            p.expect(":")?;
            Ok((name, p.type_at(TypePosition::Callback)?))
        })?;
        self.nl_before("->");
        let result = if self.eat("->") {
            Some(self.type_at(TypePosition::Result)?)
        } else {
            None
        };
        let effects = self.effect_row(true)?;
        let mut bound = false;
        for (param, ty) in &params {
            if let Type::Function(_, _, row) = ty
                && let Some(tail) = &row.tail
            {
                if effects.tail.as_ref() != Some(tail) {
                    return Err(Diagnostic::new(
                        "SHK-E001",
                        param.span,
                        format!("callback row '| {tail}' must match the function effect row"),
                    ));
                }
                bound = true;
            }
        }
        if effects.tail.is_some() && !bound {
            return Err(Diagnostic::new(
                "SHK-E001",
                name.span,
                "unbound effect row: expected a matching callback parameter",
            ));
        }
        Ok(Prototype {
            name,
            generics: vec![],
            params,
            local_params,
            result,
            effects,
            no_alloc: false,
            asynchronous: false,
        })
    }
    /// `local` is contextual (ADR 0252): it modifies a parameter or a `let`
    /// only when a name follows it on the same line (`local xs: T`,
    /// `let local v = e`), or `mut` in a `let` (`let local mut v = e`).
    /// Otherwise it stays an ordinary name, as in `let local = 1` or
    /// `fn f(local: Int)`.
    fn local_modifier_ahead(&self, allow_mut: bool) -> bool {
        if self.token().kind != Kind::Ident || !self.at("local") {
            return false;
        }
        let Some(next) = self.tokens[self.pos + 1..]
            .iter()
            .find(|t| t.kind != Kind::Trivia)
        else {
            return false;
        };
        let text = next.text(self.source);
        next.kind == Kind::Ident
            && (RESERVED.binary_search(&text).is_err() || (allow_mut && text == "mut"))
    }
    fn generic_parameters(&mut self, bounds: &mut Vec<(Name, Name)>) -> Fallible<Vec<TypeParam>> {
        self.generic_parameters_with(bounds, None)
    }
    /// Type parameters with bounds. A function also accepts associated-type
    /// equalities in its bounds, as in `T: Add[T, Output = T]` (ADR 0149).
    fn generic_parameters_with(
        &mut self,
        bounds: &mut Vec<(Name, Name)>,
        mut equations: Option<&mut Vec<Equation>>,
    ) -> Fallible<Vec<TypeParam>> {
        if !self.eat("[") {
            return Ok(vec![]);
        }
        if self.at("]") {
            return self.error("expected type parameter");
        }
        self.list("]", |p| {
            let param = p.type_param()?;
            if !param.constant && p.eat(":") {
                loop {
                    let bound = p.path()?;
                    if p.at("[") {
                        let Some(equations) = equations.as_deref_mut() else {
                            return p.error(format!(
                                "a bound with type arguments ('{}[...]') is supported on functions only (ADR 0149)",
                                bound.text
                            ));
                        };
                        p.bump();
                        p.bound_arguments(&param.name, &bound, equations)?;
                    }
                    bounds.push((param.name.clone(), bound));
                    if !p.eat("+") {
                        break;
                    }
                }
            }
            Ok(param)
        })
    }
    /// The arguments of a bound after its `[`: equalities `Item = Type`,
    /// and for an operator trait the right operand, which must be the
    /// bounded parameter itself (ADR 0149).
    fn bound_arguments(
        &mut self,
        param: &Name,
        bound: &Name,
        equations: &mut Vec<Equation>,
    ) -> Fallible<()> {
        let mut positional = 0;
        let mut named = false;
        let first = equations.len();
        self.list("]", |p| {
            if p.token().kind == Kind::Ident && p.next_text() == "=" {
                let item = p.name()?;
                p.expect("=")?;
                let ty = p.ty()?;
                // Each instance of a generic trait (ADR 0161), such as
                // `Conv[Int, Out = Int] + Conv[String, Out = String]`, has
                // equalities of its own.
                let seen = if positional > 0 {
                    &equations[first..]
                } else {
                    &equations[..]
                };
                if seen
                    .iter()
                    .any(|e| e.param.text == param.text && e.interface.text == bound.text && e.item.text == item.text)
                {
                    return Err(Diagnostic::new(
                        "SHK-P001",
                        item.span,
                        format!("duplicate equality for {}.{}", bound.text, item.text),
                    ));
                }
                equations.push(Equation {
                    param: param.clone(),
                    interface: bound.clone(),
                    item,
                    ty,
                });
                named = true;
                return Ok(());
            }
            let start = p.token().span.start;
            let ty = p.ty()?;
            let operator = matches!(bound.text.as_str(), "Add" | "Sub" | "Mul" | "Div" | "Rem");
            // `X: Conv[String]`: a type argument of a generic trait
            // (ADR 0161), kept as the equality `@0 = String` until linking
            // replaces the bound with the instance trait.
            if !operator && !named {
                equations.push(Equation {
                    param: param.clone(),
                    interface: bound.clone(),
                    item: Name {
                        public: false,
                        text: format!("@{positional}"),
                        span: p.span(start),
                    },
                    ty,
                });
                positional += 1;
                return Ok(());
            }
            let itself = matches!(&ty, Type::Named(n, args) if n.text == param.text && args.is_empty());
            if named || positional > 0 || !operator || !itself {
                return Err(Diagnostic::new(
                    "SHK-P001",
                    p.span(start),
                    if operator && !named && positional == 0 {
                        format!(
                            "the right operand of {} in a bound must be {} itself, as in {}: {}[{}, Output = {}]; give other operand types in a concrete impl (ADR 0149)",
                            bound.text, param.text, param.text, bound.text, param.text, param.text
                        )
                    } else if operator {
                        format!(
                            "a bound takes the right operand once, before the equalities, as in {0}: {1}[{0}, Output = {0}] (ADR 0149)",
                            param.text, bound.text
                        )
                    } else {
                        format!(
                            "a bound gives the type arguments of {} before its equalities (ADR 0161)",
                            bound.text
                        )
                    },
                ));
            }
            positional += 1;
            Ok(())
        })?;
        Ok(())
    }
    fn function(&mut self, test: bool, public: bool) -> Fallible<Function> {
        let mut name = self.name()?;
        name.public = public;
        if self.nested_functions.is_empty() {
            self.enclosing.clone_from(&name.text);
        }
        let mut bounds = vec![];
        let mut equations = vec![];
        let generics = self.generic_parameters_with(&mut bounds, Some(&mut equations))?;
        self.param_patterns = Some(vec![]);
        let prototype = self.prototype(name);
        let patterns = self.param_patterns.take().unwrap_or_default();
        let Prototype {
            name,
            params,
            local_params,
            result,
            effects,
            ..
        } = prototype?;
        let base = self.locals.len();
        self.locals
            .extend(params.iter().map(|(n, _)| n.text.clone()));
        for (_, pattern) in &patterns {
            self.bind_pattern(pattern);
        }
        self.nl();
        let mut requires = vec![];
        let mut ensures = vec![];
        let mut decreases = None;
        while self.at("requires") || self.at("ensures") || self.at("decreases") {
            let measure = self.at("decreases");
            let pre = self.at("requires");
            self.bump();
            let post = !measure && !pre;
            if post {
                self.locals.push("result".into());
            }
            let clause = self.expr(0, false)?;
            if post {
                self.locals.pop();
            }
            if measure {
                if decreases.replace(clause).is_some() {
                    return self.error("duplicate decreases");
                }
            } else if pre {
                requires.push(clause);
            } else {
                ensures.push(clause);
            }
            // `fn f(n: Int) -> Int ensures result > 0 { n }` on one line.
            if !self.separators()
                && !["{", "requires", "ensures", "decreases"].contains(&self.text())
            {
                return self.error("expected separator after contract");
            }
        }
        let body = self.block()?;
        let body = self.destructure_parameters(patterns, body);
        self.locals.truncate(base);
        Ok(Function {
            name,
            test,
            testing: None,
            ghost: false,
            lemma: false,
            asynchronous: false,
            extern_c: false,
            generator: false,
            no_alloc: false,
            generics,
            bounds,
            equations,
            params,
            local_params,
            result,
            effects,
            requires,
            ensures,
            decreases,
            body,
        })
    }
    fn loop_spec(&mut self) -> Fallible<Box<LoopSpec>> {
        let mut spec = LoopSpec::default();
        self.nl();
        while self.at("invariant") || self.at("decreases") {
            let inv = self.at("invariant");
            self.bump();
            let clause = self.expr(0, false)?;
            if inv {
                spec.invariants.push(clause);
            } else if spec.decreases.replace(clause).is_some() {
                return self.error("duplicate decreases");
            }
            if !self.separators() {
                return self.error("expected separator after loop contract");
            }
        }
        Ok(Box::new(spec))
    }

    /// Whether `fn name` starts a function declared inside a block.
    fn nested_function_ahead(&self) -> bool {
        let starts_name = |text: &str| {
            text != "(" && text.starts_with(|c: char| c == '_' || unicode_ident::is_xid_start(c))
        };
        (self.at("fn") && starts_name(self.next_text()))
            || (self.at("async") && self.next_text() == "fn" && starts_name(self.nth_text(2)))
    }
    /// Brings the functions declared directly in the block that starts at
    /// the current token into scope, so they can call each other (ADR 0120).
    fn declare_nested_functions(&mut self) {
        let mut depth = 0usize;
        let mut words = self.tokens[self.pos..]
            .iter()
            .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
            .map(|t| t.text(self.source))
            .peekable();
        let mut found = vec![];
        while let Some(word) = words.next() {
            match word {
                "{" | "(" | "[" => depth += 1,
                "}" | ")" | "]" => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                "fn" if depth == 0 => {
                    if let Some(name) = words.peek()
                        && *name != "("
                    {
                        found.push((*name).to_owned());
                    }
                }
                _ => {}
            }
        }
        for name in found {
            let mut lifted = format!("{}${name}", self.enclosing);
            let mut n = 1;
            while !self.lifted_names.insert(lifted.clone()) {
                n += 1;
                lifted = format!("{}${name}${n}", self.enclosing);
            }
            self.nested_functions
                .push((name, lifted, self.locals.len()));
        }
    }
    /// The lifted name of a function declared in an enclosing block, unless
    /// a later local shadows it.
    fn nested_function_name(&self, name: &str) -> Option<&str> {
        let (_, lifted, depth) = self
            .nested_functions
            .iter()
            .rev()
            .find(|(n, _, _)| n == name)?;
        (!self.locals[(*depth).min(self.locals.len())..]
            .iter()
            .any(|l| l == name))
        .then_some(lifted.as_str())
    }
    /// `fn name(...) { ... }` inside a block: a module function that cannot
    /// capture locals (ADR 0120).
    fn nested_function(&mut self) -> Fallible<()> {
        // `async fn name(...)` inside a block (ADR 0199).
        let asynchronous = self.eat("async");
        self.expect("fn")?;
        let lifted = self
            .nested_function_name(self.text())
            .map(str::to_owned)
            .unwrap_or_default();
        // The body sees no local of the enclosing function, and every
        // enclosing nested function stays visible.
        let locals = std::mem::take(&mut self.locals);
        let nested = self.nested_functions.clone();
        for entry in &mut self.nested_functions {
            entry.2 = 0;
        }
        let generator = std::mem::replace(&mut self.in_generator, false);
        let parsed = self.function(false, false);
        self.locals = locals;
        self.nested_functions = nested;
        self.in_generator = generator;
        let mut f = parsed?;
        if asynchronous && !f.effects.labels.contains("Async") {
            return Err(Diagnostic::new(
                "SHK-E001",
                f.name.span,
                "async fn requires the Async effect",
            ));
        }
        f.asynchronous = asynchronous;
        f.name.text = lifted;
        self.lifted.push(f);
        Ok(())
    }
    fn block(&mut self) -> Fallible<Expr> {
        self.nl();
        let start = self.token().span.start;
        let mark = self.mark();
        self.open_block()?;
        let base = self.locals.len();
        let nested_base = self.nested_functions.len();
        self.declare_nested_functions();
        let mut statements = vec![];
        let mut tail = None;
        // `let pattern = value else { ... }` (ADR 0099) and `use ... <- call`
        // (#449) folds, recorded with the index of the first statement they guard.
        enum BlockFold {
            LetElse {
                index: usize,
                guard: Span,
                pattern: Pattern,
                value: Box<Expr>,
                otherwise: Box<Expr>,
            },
            Use {
                index: usize,
                span: Span,
                params: Vec<(Name, Option<Type>)>,
                patterns: Vec<(Name, Pattern)>,
                callee: Expr,
            },
        }
        let mut folds: Vec<BlockFold> = vec![];
        let const_base = self.local_const_scope.len();
        while !self.at("}") {
            if self.at("const") {
                // `const N: Int = 4` in a block (#216) is a module constant
                // under a hidden name, visible until the end of the block.
                let mark = self.mark();
                self.bump();
                let mut name = self.name()?;
                if !name.text.starts_with(char::is_uppercase) {
                    return Err(Diagnostic::new(
                        "SHK-P001",
                        name.span,
                        format!(
                            "a const name starts with an uppercase letter, so patterns can tell it from a binding; rename it, e.g. {}",
                            name.text.to_uppercase()
                        ),
                    ));
                }
                self.const_colon(&name)?;
                let ty = self.ty()?;
                self.expect("=")?;
                let value = self.expr(0, true)?;
                let hidden = format!("{}%{}", name.text, self.local_consts.len());
                self.local_const_scope
                    .push((name.text.clone(), hidden.clone()));
                name.text = hidden;
                self.local_consts
                    .push(constant::Pending { name, ty, value });
                self.finish(mark, "Const")?;
                if !self.separators() && !self.at("}") {
                    return self.error("expected separator after const");
                }
                continue;
            }
            if self.diagnostics.is_some()
                && self.declaration_start()
                && !self.nested_function_ahead()
            {
                return self.error("expected '}' before declaration");
            }
            self.item(false, |p| {
                let stmt_mark = p.mark();
                // `let mut x = x` after a pattern that binds `mut x`.
                let mut rebinds = vec![];
                if p.nested_function_ahead() {
                    p.nested_function()?;
                    p.finish(stmt_mark, "Function")?;
                    if !p.separators() && !p.at("}") {
                        return p.error("expected statement separator");
                    }
                    return Ok(());
                }
                if p.at("struct")
                    || (p.at("pub") && p.next_text() == "struct")
                    || (p.at("affine") && p.next_text() == "struct")
                {
                    return p.error("struct declarations are only allowed at module top level");
                }
                let stmt = if p.at("let") {
                    let let_span = p.bump().span;
                    // `let local v = e` (ADR 0252); `let local = 1` names
                    // a variable `local`.
                    let local = p.local_modifier_ahead(true);
                    if local {
                        p.bump();
                    }
                    let mutable = p.eat("mut");
                    let pattern = if !mutable && !local && p.let_pattern_ahead() {
                        Some(p.pattern()?)
                    } else {
                        None
                    };
                    let name = if pattern.is_none() {
                        Some(p.name()?)
                    } else {
                        None
                    };
                    let annotation = if p.eat(":") { Some(p.ty()?) } else { None };
                    p.expect("=")?;
                    let value = p.expr(0, true)?;
                    if local && p.at("else") {
                        return p.error(
                            "`let local` binds a single name; it takes no `else` branch (ADR 0252)",
                        );
                    }
                    if p.at("else") {
                        let pattern = p.let_else_pattern(mutable, &annotation, pattern, name)?;
                        let keyword = p.bump().span;
                        let otherwise = p.nested(Self::block)?;
                        let span = Span {
                            end: otherwise.span.end,
                            ..let_span
                        };
                        let otherwise = Expr {
                            span: Span {
                                end: otherwise.span.end,
                                ..keyword
                            },
                            kind: otherwise.kind,
                        };
                        p.bind_pattern(&pattern);
                        let lets = p.mutable_rebinds(&pattern);
                        folds.push(BlockFold::LetElse {
                            index: statements.len(),
                            guard: span,
                            pattern,
                            value: Box::new(value),
                            otherwise: Box::new(otherwise),
                        });
                        statements.extend(lets);
                        p.finish(stmt_mark, "Statement")?;
                        if !p.separators() && !p.at("}") {
                            return p.error("expected statement separator");
                        }
                        return Ok(());
                    }
                    if let Some(pattern) = pattern {
                        p.bind_pattern(&pattern);
                        rebinds = p.mutable_rebinds(&pattern);
                        Statement::Bind(pattern, annotation, value)
                    } else {
                        let name = name.unwrap();
                        p.locals.push(name.text.clone());
                        Statement::Let {
                            mutable,
                            local,
                            name,
                            annotation,
                            value,
                        }
                    }
                } else if p.eat("assert") {
                    let condition = p.expr(0, true)?;
                    // `assert x > 0, "message"` would discard the message
                    // as a separate statement (ADR 0124).
                    if p.at(",") {
                        return p.error(
                            "assert takes only a condition, not a message; explain it in a comment, or write `if !(condition) { panic(\"message\") }`",
                        );
                    }
                    Statement::Assert(condition)
                } else if p.use_statement_ahead() {
                    let use_span = p.bump().span;
                    let outer = p.param_patterns.replace(vec![]);
                    let mut params = vec![];
                    let mut index = 0;
                    let parse_params: Fallible<()> = (|| {
                        while !p.use_arrow_ahead() {
                            let name = p.parameter_name(index)?;
                            index += 1;
                            let ty = if p.eat(":") { Some(p.ty()?) } else { None };
                            params.push((name, ty));
                            if !p.eat(",") {
                                break;
                            }
                        }
                        Ok(())
                    })();
                    let patterns =
                        std::mem::replace(&mut p.param_patterns, outer).unwrap_or_default();
                    parse_params?;
                    if !p.use_arrow_ahead() {
                        return p.error("expected '<-' in use expression");
                    }
                    p.bump(); // `<`
                    p.bump(); // `-`
                    let callee = p.expr(0, true)?;
                    let span = p.span(use_span.start);
                    p.locals.extend(params.iter().map(|(n, _)| n.text.clone()));
                    for (_, pattern) in &patterns {
                        p.bind_pattern(pattern);
                    }
                    folds.push(BlockFold::Use {
                        index: statements.len(),
                        span,
                        params,
                        patterns,
                        callee,
                    });
                    p.finish(stmt_mark, "Statement")?;
                    if !p.separators() && !p.at("}") {
                        return p.error("expected statement separator");
                    }
                    return Ok(());
                } else if ((p.at("defer") || p.at("errdefer")) && p.keyword_block())
                    || p.yield_statement()
                {
                    let keyword = p.bump();
                    let op = keyword.text(p.source);
                    let value = if op == "defer" || op == "errdefer" {
                        p.nested(Self::block)?
                    } else {
                        p.expr(0, true)?
                    };
                    Statement::Discard(Expr {
                        span: p.span(keyword.span.start),
                        kind: ExprKind::Unary(op.into(), Box::new(value)),
                    })
                } else {
                    let value = p.expr(0, true)?;
                    if matches!(p.text(), "=" | "+=" | "-=" | "*=" | "/=" | "%=") {
                        let Some((name, path)) = place(value) else {
                            return p.error("expected a variable, field or element to assign");
                        };
                        let op = p.bump().text(p.source).to_string();
                        Statement::Assign(name, path, op, p.expr(0, true)?)
                    } else {
                        let before = p.pos;
                        p.nl();
                        if p.at("}") {
                            tail = Some(Box::new(value));
                            return Ok(());
                        }
                        if p.pos != before {
                            statements.push(Statement::Discard(value));
                            p.finish(stmt_mark, "Statement")?;
                            p.separators();
                            return Ok(());
                        }
                        Statement::Discard(value)
                    }
                };
                statements.push(stmt);
                statements.extend(rebinds);
                p.finish(stmt_mark, "Statement")?;
                if !p.separators() && !p.at("}") {
                    return p.error("expected statement separator");
                }
                Ok(())
            })?;
        }
        self.expect("}")?;
        self.locals.truncate(base);
        self.local_const_scope.truncate(const_base);
        self.nested_functions.truncate(nested_base);
        self.finish(mark, "Block")?;
        let span = self.span(start);
        // Fold `let ... else` and `use ... <- ...` in reverse source order so
        // interleaved statements wrap the remaining suffix of the block.
        for fold in folds.into_iter().rev() {
            match fold {
                BlockFold::LetElse {
                    index,
                    guard,
                    pattern,
                    value,
                    otherwise,
                } => {
                    let rest = statements.split_off(index);
                    let body = Expr {
                        span: Span {
                            start: guard.end,
                            ..span
                        },
                        kind: ExprKind::Block(rest, tail.take()),
                    };
                    let fallback = Pattern {
                        span: otherwise.span,
                        kind: PatKind::Wild,
                    };
                    let arms = vec![
                        Arm {
                            implicit: false,
                            let_else: false,
                            pattern,
                            guard: None,
                            body,
                        },
                        Arm {
                            implicit: false,
                            let_else: true,
                            pattern: fallback,
                            guard: None,
                            body: *otherwise,
                        },
                    ];
                    tail = Some(Box::new(Expr {
                        span: guard,
                        kind: ExprKind::Match(value, arms),
                    }));
                }
                BlockFold::Use {
                    index,
                    span: use_span,
                    params,
                    patterns,
                    callee,
                } => {
                    let rest = statements.split_off(index);
                    let body_span = Span {
                        start: use_span.end,
                        ..span
                    };
                    let body = self.destructure_parameters(
                        patterns,
                        Expr {
                            span: body_span,
                            kind: ExprKind::Block(rest, tail.take()),
                        },
                    );
                    let closure = Expr {
                        span: body_span,
                        kind: ExprKind::Closure(std::sync::Arc::new(super::Closure {
                            effects: EffectRow::default(),
                            params,
                            result: None,
                            body,
                            from_use: true,
                        })),
                    };
                    let call = Self::desugar_use(callee, closure, use_span)?;
                    tail = Some(Box::new(call));
                }
            }
        }
        Ok(Expr {
            span,
            kind: ExprKind::Block(statements, tail),
        })
    }

    /// True when the current token is `<` immediately followed by `-` (`<-`).
    fn use_arrow_ahead(&self) -> bool {
        let a = self.token();
        if a.kind != Kind::Symbol || a.text(self.source) != "<" {
            return false;
        }
        let b = self.tokens.get(self.pos + 1);
        b.is_some_and(|t| {
            t.kind == Kind::Symbol && t.text(self.source) == "-" && t.span.start == a.span.end
        })
    }

    /// True when `use` starts a Gleam-style `use [pats] <- callee` statement
    /// rather than an ordinary identifier named `use` (#449).
    fn use_statement_ahead(&self) -> bool {
        if !self.at("use") {
            return false;
        }
        let mut depth = 0usize;
        let mut i = self.pos + 1;
        while i < self.tokens.len() {
            let tok = self.tokens[i];
            match tok.kind {
                Kind::Eof | Kind::Newline => return false,
                Kind::Trivia => {
                    i += 1;
                    continue;
                }
                _ => {}
            }
            let text = tok.text(self.source);
            match text {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => {
                    if depth == 0 {
                        return false;
                    }
                    depth -= 1;
                }
                ";" | "=" | "+=" | "-=" | "*=" | "/=" | "%=" if depth == 0 => return false,
                "<" if depth == 0
                    && self.tokens.get(i + 1).is_some_and(|n| {
                        n.kind == Kind::Symbol
                            && n.text(self.source) == "-"
                            && n.span.start == tok.span.end
                    }) =>
                {
                    return true;
                }
                _ => {}
            }
            i += 1;
        }
        false
    }

    /// Inject `closure` into `callee` for `use pat <- callee` (#449).
    /// Transparently unwraps outer `await` and `?` so `use x <- await Mutex.with(m)`
    /// and `use x <- with_tx(db)?` work directly.
    fn desugar_use(callee: Expr, closure: Expr, span: Span) -> Fallible<Expr> {
        use ExprKind::*;
        fn insert_arg(mut args: Vec<Expr>, closure: Expr) -> Fallible<Vec<Expr>> {
            let mut slot = None;
            for (i, a) in args.iter().enumerate() {
                if matches!(&a.kind, Var(n) if n.text == "_") {
                    if slot.is_some() {
                        return Err(Diagnostic::new(
                            "SHK-P001",
                            a.span,
                            "use expression supports at most one '_' placeholder in the callee arguments",
                        ));
                    }
                    slot = Some(i);
                }
            }
            match slot {
                Some(i) => args[i] = closure,
                None => args.push(closure),
            }
            Ok(args)
        }
        let cspan = callee.span;
        match callee.kind {
            Unary(op, inner) if op == "await" => Ok(Expr {
                span: Span {
                    start: span.start,
                    end: closure.span.end,
                    ..span
                },
                kind: Unary(op, Box::new(Self::desugar_use(*inner, closure, span)?)),
            }),
            Try(inner) => Ok(Expr {
                span: Span {
                    start: span.start,
                    end: closure.span.end,
                    ..span
                },
                kind: Try(Box::new(Self::desugar_use(*inner, closure, span)?)),
            }),
            Call(name, args) => Ok(Expr {
                span: Span {
                    start: span.start,
                    end: closure.span.end,
                    ..span
                },
                kind: Call(name, insert_arg(args, closure)?),
            }),
            Method(recv, name, args) => Ok(Expr {
                span: Span {
                    start: span.start,
                    end: closure.span.end,
                    ..span
                },
                kind: Method(recv, name, insert_arg(args, closure)?),
            }),
            Apply(f, args) => Ok(Expr {
                span: Span {
                    start: span.start,
                    end: closure.span.end,
                    ..span
                },
                kind: Apply(f, insert_arg(args, closure)?),
            }),
            Var(name) => Ok(Expr {
                span: Span {
                    start: span.start,
                    end: closure.span.end,
                    ..span
                },
                kind: Call(name.into(), vec![closure]),
            }),
            other => Ok(Expr {
                span: Span {
                    start: span.start,
                    end: closure.span.end,
                    ..span
                },
                kind: Apply(
                    Box::new(Expr {
                        span: cspan,
                        kind: other,
                    }),
                    vec![closure],
                ),
            }),
        }
    }

    /// After `let`: a refutable pattern rather than a plain name. A tuple
    /// pattern keeps its Edition 2026 meaning; a constructor, qualified
    /// variant, literal or alternative can only start a let-else.
    fn let_pattern_ahead(&self) -> bool {
        if self.at("(") || self.at("[") || self.at("-") || self.is_literal() {
            return true;
        }
        self.token().kind == Kind::Ident
            && (matches!(self.next_text(), "(" | "." | "|" | "@" | "..=" | "..<")
                || (self.next_text() == "{" && self.text().starts_with(char::is_uppercase)))
    }

    fn let_else_pattern(
        &mut self,
        mutable: bool,
        annotation: &Option<Type>,
        pattern: Option<Pattern>,
        name: Option<Name>,
    ) -> Fallible<Pattern> {
        if mutable {
            return self.error(
                "let mut cannot have an else block; match with `let pattern = value else { ... }` and then rebind with `let mut`",
            );
        }
        if annotation.is_some() {
            return self.error(
                "a let-else binding takes the type of its value; remove the type annotation",
            );
        }
        Ok(pattern.unwrap_or_else(|| {
            let mut name = name.expect("a name or a pattern follows let");
            let span = name.span;
            // `let None = value else { ... }` names a unit variant or constant.
            let kind = if name.text.starts_with(char::is_uppercase) {
                self.const_use(&mut name, true);
                PatKind::Variant(name, vec![])
            } else {
                PatKind::Bind(name)
            };
            Pattern { span, kind }
        }))
    }

    fn expr(&mut self, min: u8, allow_struct: bool) -> Fallible<Expr> {
        self.nl();
        self.nested(|p| p.pratt(min, allow_struct))
    }
    fn pratt(&mut self, min: u8, allow_struct: bool) -> Fallible<Expr> {
        use ExprKind::*;
        // Only the operand of this await stops at `?`; nested expressions,
        // such as call arguments, parse as usual.
        let stop_at_try = std::mem::take(&mut self.await_operand);
        let stop_at_and = std::mem::take(&mut self.let_value);
        let start = self.token().span.start;
        let mark = self.mark();
        // `'name: while ...`, `'name: for ...` or `'name: loop ...` (ADR 0099).
        let mut label = None;
        if self.token().kind == Kind::Label {
            label = Some(self.label());
            self.expect(":")?;
            if !matches!(self.text(), "while" | "for" | "loop") {
                return self.error(
                    "a loop label must be followed by while, for or loop, as in 'outer: for x in xs { ... }",
                );
            }
        }
        let kind = match self.text() {
            "?" => {
                self.bump();
                let mut hole = self.name()?;
                hole.text.insert(0, '?');
                hole.span.start = start;
                Var(hole)
            }
            "comptime"
                if self.keyword_block() && (allow_struct || !self.locals.contains("comptime")) =>
            {
                self.bump();
                let body = self.block()?;
                let span = self.span(start);
                if let Some(inputs) = &mut self.syntax {
                    inputs.comptime_blocks.push(span);
                    body.kind
                } else if self.deferred || (self.inspect && self.diagnostics.is_none()) {
                    body.kind
                } else if self.in_macro {
                    comptime::evaluate(&body)?
                } else {
                    self.comptime_blocks.insert(self.span(start));
                    body.kind
                }
            }
            "{" => self.block()?.kind,
            "forall" | "exists" if self.quantifier_ahead() => {
                let universal = self.bump().text(self.source) == "forall";
                let name = self.name()?;
                self.expect(":")?;
                let ty = self.ty()?;
                self.expect("::")?;
                // The body extends as far to the right as possible.
                let base = self.locals.len();
                self.locals.push(name.text.clone());
                let body = self.expr(0, allow_struct)?;
                self.locals.truncate(base);
                Quantifier(universal, name, ty, Box::new(body))
            }
            "[" => {
                self.bump();
                Array(self.list("]", |p| p.expr(0, true))?)
            }
            // `async fn(x: T) -> R effects { Async } { ... }` is an async
            // closure, called like an async callback (ADR 0199).
            "fn" | "async"
                if self.at("fn") || (self.next_text() == "fn" && self.nth_text(2) == "(") =>
            {
                let keyword = self.token().span;
                let asynchronous = self.eat("async");
                self.bump();
                self.expect("(")?;
                // An omitted parameter type is inferred from the expected
                // function type (ADR 0099).
                let outer = self.param_patterns.replace(vec![]);
                let mut index = 0;
                let params = self.list(")", |p| {
                    let name = p.parameter_name(index)?;
                    index += 1;
                    let ty = if p.eat(":") { Some(p.ty()?) } else { None };
                    Ok((name, ty))
                });
                let patterns =
                    std::mem::replace(&mut self.param_patterns, outer).unwrap_or_default();
                let params = params?;
                let result = if self.eat("->") {
                    Some(self.type_at(TypePosition::Result)?)
                } else {
                    None
                };
                let mut effects = self.effect_row(true)?;
                if asynchronous && !effects.labels.contains("Async") {
                    return Err(Diagnostic::new(
                        "SHK-E001",
                        keyword,
                        "an async closure requires the Async effect, as in async fn(x: Int) -> Int effects { Async } { ... }",
                    ));
                }
                effects.async_callback = asynchronous;
                let base = self.locals.len();
                self.locals
                    .extend(params.iter().map(|(n, _)| n.text.clone()));
                for (_, pattern) in &patterns {
                    self.bind_pattern(pattern);
                }
                let body = self.block()?;
                let body = self.destructure_parameters(patterns, body);
                self.locals.truncate(base);
                Closure(std::sync::Arc::new(super::Closure {
                    effects,
                    params,
                    result,
                    body,
                    from_use: false,
                }))
            }
            "if" => {
                let keyword = self.bump().span;
                let base = self.locals.len();
                let mut links = self.condition_links()?;
                let mut yes = self.block()?;
                for (pattern, _) in links.iter().rev() {
                    if let Some(pattern) = pattern {
                        yes = self.rebind_body(pattern, yes);
                    }
                }
                self.locals.truncate(base);
                let next = self.tokens[self.pos..]
                    .iter()
                    .find(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
                    .unwrap();
                let no = if next.text(self.source) == "else" {
                    self.nl();
                    self.bump();
                    self.nl();
                    Some(Box::new(if self.at("if") {
                        self.expr(15, true)?
                    } else {
                        self.block()?
                    }))
                } else {
                    None
                };
                if links.len() > 1 {
                    self.if_chain(links, yes, no.map(|n| *n), keyword)
                } else {
                    match links.pop().expect("a condition") {
                        (Some(pattern), cond) => {
                            let fallback = no.map(|expr| *expr).unwrap_or(Expr {
                                kind: Lit(Literal::Unit),
                                span: keyword,
                            });
                            let (cond, guard) = self.let_chain(cond);
                            Self::let_match(cond, pattern, guard, yes, fallback)
                        }
                        (None, cond) => If(Box::new(cond), Box::new(yes), no),
                    }
                }
            }
            "break" => {
                self.bump();
                let target = self.exit_label();
                Break(target, self.exit_value()?)
            }
            "continue" => {
                self.bump();
                Continue(self.exit_label())
            }
            "for" => {
                self.bump();
                let binding = self.pattern()?;
                self.expect("in")?;
                let items = self.expr(0, false)?;
                let mut spec = self.loop_spec()?;
                spec.label = label.take();
                let base = self.locals.len();
                self.bind_pattern(&binding);
                let body = self.block()?;
                let body = self.rebind_body(&binding, body);
                self.locals.truncate(base);
                For(binding, Box::new(items), spec, Box::new(body))
            }
            "loop" => {
                let keyword = self.bump().span;
                let mut spec = self.loop_spec()?;
                spec.form = LoopForm::Loop;
                spec.label = label.take();
                While(
                    Box::new(Expr {
                        kind: Lit(Literal::Bool(true)),
                        span: keyword,
                    }),
                    spec,
                    Box::new(self.block()?),
                )
            }
            "while" => {
                let keyword = self.bump().span;
                let let_span = self.token().span;
                let base = self.locals.len();
                let mut links = self.condition_links()?;
                self.locals.truncate(base);
                let mut spec = self.loop_spec()?;
                spec.label = label.take();
                if links.len() > 1 {
                    spec.form = LoopForm::WhileLet;
                    for (pattern, _) in &links {
                        if let Some(pattern) = pattern {
                            self.bind_pattern(pattern);
                        }
                    }
                    let mut body = self.block()?;
                    for (pattern, _) in links.iter().rev() {
                        if let Some(pattern) = pattern {
                            body = self.rebind_body(pattern, body);
                        }
                    }
                    self.locals.truncate(base);
                    let span = self.span(let_span.start);
                    let steps = self.chain_steps(links);
                    let fallback = || Expr {
                        kind: Break(None, None),
                        span: let_span,
                    };
                    let choice = Self::chain_test(steps, body, &fallback);
                    While(
                        Box::new(Expr {
                            kind: Lit(Literal::Bool(true)),
                            span: keyword,
                        }),
                        spec,
                        Box::new(Expr { span, ..choice }),
                    )
                } else if let Some((Some(pattern), value)) = links.pop_if(|l| l.0.is_some()) {
                    spec.form = LoopForm::WhileLet;
                    let base = self.locals.len();
                    self.bind_pattern(&pattern);
                    let body = self.block()?;
                    let body = self.rebind_body(&pattern, body);
                    self.locals.truncate(base);
                    let span = self.span(pattern.span.start);
                    let fallback = Expr {
                        kind: Break(None, None),
                        span: let_span,
                    };
                    let (value, guard) = self.let_chain(value);
                    let choice = Self::let_match(value, pattern, guard, body, fallback);
                    While(
                        Box::new(Expr {
                            kind: Lit(Literal::Bool(true)),
                            span: keyword,
                        }),
                        spec,
                        Box::new(Expr { kind: choice, span }),
                    )
                } else {
                    let (_, value) = links.pop().expect("a condition");
                    While(Box::new(value), spec, Box::new(self.block()?))
                }
            }
            "match" => {
                self.bump();
                let value = self.expr(0, false)?;
                self.open_block()?;
                let arms = self.members(|p| {
                    let pattern = p.pattern()?;
                    let base = p.locals.len();
                    p.bind_pattern(&pattern);
                    let guard = if p.eat("if") {
                        Some(p.expr(0, true)?)
                    } else {
                        None
                    };
                    p.expect("=>")?;
                    p.nl();
                    // `Var(name) => yield name,` is `Var(name) => { yield name }`,
                    // like the statement (#252).
                    let body = if p.yield_statement() {
                        let keyword = p.bump();
                        let value = p.expr(0, true)?;
                        let span = p.span(keyword.span.start);
                        let statement = Statement::Discard(Expr {
                            span,
                            kind: Unary("yield".into(), Box::new(value)),
                        });
                        Expr {
                            span,
                            kind: Block(vec![statement], None),
                        }
                    } else {
                        p.expr(0, true)?
                    };
                    if matches!(p.text(), "=" | "+=" | "-=" | "*=" | "/=" | "%=") {
                        return p.error(
                            "an assignment is a statement, not a match arm value; wrap it in braces: => { x = value }",
                        );
                    }
                    let body = p.rebind_body(&pattern, body);
                    p.locals.truncate(base);
                    Ok(Arm {
                        implicit: false,
                        let_else: false,
                        pattern,
                        guard,
                        body,
                    })
                })?;
                Match(Box::new(value), arms)
            }
            "return" => {
                self.bump();
                Return(self.exit_value()?)
            }
            "(" => {
                self.bump();
                if self.eat(")") {
                    Lit(Literal::Unit)
                } else {
                    let inner = self.expr(0, true)?;
                    if self.eat(",") {
                        let mut items = vec![inner];
                        items.extend(self.list(")", |p| p.expr(0, true))?);
                        Call(self.tuple(start, items.len())?.into(), items)
                    } else {
                        self.expect(")")?;
                        let span = self.span(start);
                        self.parens.insert((span.start, span.end));
                        inner.kind
                    }
                }
            }
            // `-5` is one literal (so `-9223372036854775808` is Int.MIN),
            // unless a postfix operator follows: `-5.abs()` is `-(5.abs())`
            // as the precedence table says (ADR 0124).
            "-" if {
                let mut next = self.tokens[self.pos + 1..]
                    .iter()
                    .filter(|t| t.kind != Kind::Trivia);
                next.next().unwrap().kind == Kind::Int
                    && !next
                        .next()
                        .is_some_and(|t| matches!(t.text(self.source), "." | "[" | "?" | "("))
            } =>
            {
                self.bump();
                Lit(self.expression_literal(true)?)
            }
            "-" | "!" | "~" | "await" => {
                let op = self.bump().text(self.source);
                self.await_operand = op == "await";
                let operand = self.expr(15, allow_struct);
                self.await_operand = false;
                Unary(op.to_string(), Box::new(operand?))
            }
            "Tensor" | "Quantity" if self.next_text() == "[" => {
                let (ty, mut scale, offset) = self.numeric_type()?;
                let mut csv = false;
                if self.eat(".") {
                    let method = self.name()?;
                    if method.text == "from_csv" {
                        csv = true;
                    } else if matches!(ty, Numeric::Quantity(_)) {
                        let factor = method
                            .text
                            .strip_prefix("from_")
                            .and_then(si_factor)
                            .ok_or_else(|| {
                                Diagnostic::new("SHK-T010", method.span, "unknown SI input prefix")
                            })?;
                        scale *= factor;
                        if !scale.is_finite() || scale <= 0.0 || offset != 0.0 {
                            return Err(Diagnostic::new(
                                "SHK-T010",
                                method.span,
                                "invalid SI input prefix",
                            ));
                        }
                    } else {
                        return self.error("expected from_csv");
                    }
                }
                self.expect("(")?;
                let mut input = self.expr(0, true)?;
                self.expect(")")?;
                for (op, factor, identity) in [("*", scale, 1.0), ("+", offset, 0.0)] {
                    if factor != identity {
                        let span = self.span(start);
                        let rhs = Expr {
                            span,
                            kind: Lit(Literal::Float(factor)),
                        };
                        input = Expr {
                            span,
                            kind: Binary(op.into(), Box::new(input), Box::new(rhs)),
                        };
                    }
                }
                Construct(ty, Box::new(input), csv)
            }
            _ if self.is_literal() => Lit(self.expression_literal(false)?),
            _ if self.trait_object_ahead() && !self.locals.iter().any(|l| l == "dyn") => {
                self.parse_dyn_expr()?
            }
            // Implicit dot enum variant syntax: `.Pending`, `.Running(n)`,
            // `.Rect { w: 1.0, h: 2.0 }` (#447).
            "." if self.next_text().starts_with(char::is_uppercase) => {
                self.bump();
                let ident = self.name()?;
                let name = Name {
                    public: false,
                    text: format!(".{}", ident.text),
                    span: self.span(start),
                };
                if self.eat("(") {
                    let args = self.list(")", |p| p.expr(0, true))?;
                    Call(
                        Callee {
                            name,
                            type_args: vec![],
                        },
                        args,
                    )
                } else if allow_struct && self.at("{") {
                    self.open_block()?;
                    self.struct_body(Callee {
                        name,
                        type_args: vec![],
                    })?
                } else {
                    Var(name)
                }
            }
            // `1 +* 2` or `let y =` at the end of a block.
            _ if self.token().kind != Kind::Ident => return self.error("expected expression"),
            _ => {
                let mut name = self.qualified_name(true)?;
                if !self.nested_functions.is_empty()
                    && let Some(lifted) = self.nested_function_name(&name.text)
                {
                    name.text = lifted.to_owned();
                }
                let mut type_args = self.call_types(&name, allow_struct);
                // `Self(0, 0)` and `Self` in an impl of a tuple or unit
                // struct (#216).
                if let Some(args) = self.positional_self(&mut name)
                    && type_args.is_empty()
                {
                    type_args = args;
                }
                if self.eat("!") {
                    // `clamp!(x)` after `import geo.{clamp}` expands the
                    // macro of that module (#248).
                    if !name.text.contains("::")
                        && !self.meta.contains(&name.text)
                        && let Some(qualified) = self.selected_names.get(&name.text)
                    {
                        name.text.clone_from(qualified);
                    }
                    self.expect("(")?;
                    let args = self.list(")", |p| p.expr(0, true))?;
                    if self.inspect && name.text.contains("::") {
                        self.deferred = true;
                    }
                    let span = self.span(start);
                    if let Some(inputs) = &mut self.syntax {
                        inputs.macro_calls.push(span);
                        Call(Callee { name, type_args }, args)
                    } else if self.deferred {
                        // Discarded after collecting syntax/metadata. No
                        // assumption about the type of a missing template.
                        Call(Callee { name, type_args }, args)
                    } else {
                        self.meta.expand(name, args, self.span(start))?
                    }
                } else if self.tuple_structs.contains(&name.text)
                    && !self.locals.contains(&name.text)
                    && self.eat("(")
                {
                    // `P(1, 2)` is `P { 0: 1, 1: 2 }` (#216).
                    let args = self.list(")", |p| p.expr(0, true))?;
                    let fields = args
                        .into_iter()
                        .enumerate()
                        .map(|(i, arg)| {
                            let field = Name {
                                public: false,
                                text: i.to_string(),
                                span: arg.span,
                            };
                            (field, arg)
                        })
                        .collect();
                    Struct(Callee { name, type_args }, fields)
                } else if self.unit_structs.contains(&name.text)
                    && !self.locals.contains(&name.text)
                    && !self.at("(")
                    && !(allow_struct && self.at("{"))
                {
                    // `U` is `U {}` (#216).
                    Struct(Callee { name, type_args }, vec![])
                } else if self.eat("(") {
                    let mut args = self.list(")", |p| p.expr(0, true))?;
                    // A local closure named `format` keeps its arguments.
                    if name.text == "format"
                        && type_args.is_empty()
                        && !self.declares_format
                        && !self.locals.contains("format")
                    {
                        self.name_format_fields(&mut args);
                    }
                    Call(Callee { name, type_args }, args)
                } else if allow_struct
                    && self.at("{")
                    && let Some((variant, payload)) = self.record_variant(&name)
                {
                    // `Shape.Rect { w: 1.0, h: 2.0 }` builds the hidden
                    // payload struct and wraps it in the variant (ADR 0120).
                    self.open_block()?;
                    let fields = self.struct_body(Callee {
                        name: payload,
                        type_args: vec![],
                    })?;
                    Call(
                        Callee {
                            name: variant,
                            type_args,
                        },
                        vec![Expr {
                            kind: fields,
                            span: self.span(start),
                        }],
                    )
                } else if allow_struct && self.at("{") {
                    let mut constructor = Callee { name, type_args };
                    if constructor.text == "Self"
                        && let Some((target, params)) = &self.self_type
                    {
                        constructor.name.text = target.clone();
                        constructor.type_args = params.clone();
                    }
                    self.open_block()?;
                    self.struct_body(constructor)?
                } else {
                    self.const_use(&mut name, false);
                    Var(name)
                }
            }
        };
        self.finish(mark, "Primary")?;
        let mut lhs = Expr {
            kind,
            span: self.span(start),
        };
        let mut range = false;
        loop {
            // A line that starts with `.name` continues the expression as a
            // method call or field access (#252). No statement can start
            // with `.`, so this gives meaning only to programs that did not
            // parse before.
            if min <= 15 && self.continuation_ahead() {
                self.nl();
            }
            // Binary nullish coalescing `a ?? b` (prec 3, right-associative),
            // disambiguated from double postfix try `expr??` (#447).
            if self.coalesce_ahead(lhs.span.end, allow_struct) {
                if 3 < min {
                    break;
                }
                self.bump();
                self.bump();
                self.nl();
                let rhs = self.expr(3, allow_struct)?;
                lhs = Expr {
                    kind: Binary("??".into(), Box::new(lhs), Box::new(rhs)),
                    span: self.span(start),
                };
                self.finish(mark, "Expression")?;
                continue;
            }
            let op = self.text();
            // Contextual `is` inline pattern test (prec 7, #448):
            // `x is (Ready | Running(_))` -> `match x { pat => true, _ => false }`.
            if op == "is" && self.token().kind == Kind::Ident {
                if 7 < min {
                    break;
                }
                self.bump();
                self.nl();
                let prev_allow = std::mem::replace(&mut self.allow_struct_pattern, allow_struct);
                let pat = self.nested(Self::pattern);
                self.allow_struct_pattern = prev_allow;
                let pat = pat?;
                let span = self.span(start);
                let end_span = Span {
                    start: span.end,
                    ..span
                };
                let arms = vec![
                    Arm {
                        implicit: false,
                        let_else: false,
                        pattern: pat,
                        guard: None,
                        body: Expr {
                            span: end_span,
                            kind: Lit(Literal::Bool(true)),
                        },
                    },
                    Arm {
                        implicit: true,
                        let_else: false,
                        pattern: Pattern {
                            span: end_span,
                            kind: PatKind::Wild,
                        },
                        guard: None,
                        body: Expr {
                            span: end_span,
                            kind: Lit(Literal::Bool(false)),
                        },
                    },
                ];
                lhs = Expr {
                    kind: Match(Box::new(lhs), arms),
                    span,
                };
                self.finish(mark, "Expression")?;
                continue;
            }
            // Contextual `in` membership operator (prec 7, #448):
            // `c in 'a'..='z'`, `role in [Admin, Editor]`, `key in map`.
            if op == "in" && self.token().kind == Kind::Ident {
                if 7 < min {
                    break;
                }
                self.bump();
                self.nl();
                let mut rhs = self.expr(8, allow_struct)?;
                if self.at("..<") || self.at("..=") {
                    let rstart = rhs.span.start;
                    let rop = self.bump().text(self.source);
                    self.nl();
                    let hi = self.expr(8, allow_struct)?;
                    rhs = Expr {
                        span: self.span(rstart),
                        kind: Binary(rop.into(), Box::new(rhs), Box::new(hi)),
                    };
                }
                lhs = Expr {
                    kind: Binary("in".into(), Box::new(lhs), Box::new(rhs)),
                    span: self.span(start),
                };
                self.finish(mark, "Expression")?;
                continue;
            }
            let Some(prec) = binding_power(op) else { break };
            if prec < min {
                break;
            }
            // `await f()?` is `(await f())?`: the prefix await takes the
            // postfix chain up to its first `?` (#252).
            if op == "?" && stop_at_try {
                break;
            }
            // `&& let` continues the let chain of an if or while (#252), and
            // a let value ends before the conditions that guard it.
            if op == "&&" && (stop_at_and || self.let_link_ahead()) {
                break;
            }
            if prec == 3 && op != "==>" {
                if range {
                    return self.error("chained range requires parentheses");
                }
                range = true;
            }
            // Chained comparisons (`0 <= i < n`, `a == b == c`, #448):
            // each middle operand is evaluated once, with short-circuiting `&&`.
            // Keep ordering (`prec 7`) tighter than equality (`prec 6`) so
            // `false == 3 in [1, 2]` and `x < 5 == true` preserve precedence.
            if matches!(prec, 6 | 7) {
                let operand_min = prec + 1;
                let first_op = self.bump().text(self.source);
                let first_rhs = self.expr(operand_min, allow_struct)?;
                let mut chain = vec![(first_op, first_rhs)];
                while binding_power(self.text()) == Some(prec) {
                    let next_op = self.bump().text(self.source);
                    let next_rhs = self.expr(operand_min, allow_struct)?;
                    chain.push((next_op, next_rhs));
                }
                let span = self.span(start);
                lhs = if chain.len() == 1 {
                    let (op, rhs) = chain.pop().unwrap();
                    Expr {
                        kind: Binary(op.into(), Box::new(lhs), Box::new(rhs)),
                        span,
                    }
                } else {
                    self.build_chained_comparison(lhs, chain, span)
                };
                self.finish(mark, "Expression")?;
                continue;
            }
            self.bump();
            let kind = match op {
                "." => {
                    self.nl();
                    let mut method = if self.token().kind == Kind::Int
                        && self.text().bytes().all(|b| b.is_ascii_digit())
                    {
                        Name {
                            text: self.text().into(),
                            public: false,
                            span: self.bump().span,
                        }
                    } else {
                        self.name()?
                    };
                    // `s.parse[T]()`, `x.into[T]()` and `x.try_into[T]()` name
                    // their target type (ADR 0104). They become intrinsic calls
                    // whose first argument is the receiver.
                    let type_args = if matches!(method.text.as_str(), "parse" | "into" | "try_into")
                    {
                        self.method_types()
                    } else {
                        vec![]
                    };
                    if !type_args.is_empty() {
                        self.expect("(")?;
                        let mut args = vec![lhs];
                        args.extend(self.list(")", |p| p.expr(0, true))?);
                        let name = Name {
                            text: format!("@{}", method.text),
                            ..method
                        };
                        Call(Callee { name, type_args }, args)
                    } else if self.eat("(") {
                        let args = self.method_args(&mut method)?;
                        Method(Box::new(lhs), method, args)
                    } else {
                        Field(Box::new(lhs), method)
                    }
                }
                "[" => {
                    let open = self.tokens[self.pos - 1].span.start;
                    let i = self.expr(0, true)?;
                    // `pair[Int, String]` and `Pair[U8, String].of(1, "a")`
                    // list type arguments (ADR 0169); the checker decides
                    // whether the left side takes them.
                    if self.at(",") {
                        let mut items = vec![i];
                        while self.eat(",") {
                            items.push(self.expr(0, true)?);
                        }
                        self.expect("]")?;
                        let span = Span {
                            start: open + 1,
                            end: self.tokens[self.pos - 1].span.start,
                            ..lhs.span
                        };
                        let name = Name {
                            public: false,
                            text: TYPE_LIST.into(),
                            span,
                        };
                        let list = Expr {
                            span,
                            kind: Call(name.into(), items),
                        };
                        Index(Box::new(lhs), Box::new(list))
                    } else {
                        self.expect("]")?;
                        match i.kind {
                            Binary(op, lo, hi) if op == "..<" || op == "..=" => {
                                Self::slice(lhs, *lo, *hi, op == "..=", self.span(open))
                            }
                            kind => Index(Box::new(lhs), Box::new(Expr { kind, ..i })),
                        }
                    }
                }
                "(" => Apply(Box::new(lhs), self.list(")", |p| p.expr(0, true))?),
                "?" => Try(Box::new(lhs)),
                // Implication is right associative; a ==> b means !a || b, so
                // b is only evaluated (and verified) when a holds (ADR 0073).
                "==>" => {
                    let rhs = self.expr(prec, allow_struct)?;
                    let span = lhs.span;
                    let negated = Expr {
                        kind: Unary("!".into(), Box::new(lhs)),
                        span,
                    };
                    Binary("||".into(), Box::new(negated), Box::new(rhs))
                }
                "|>" => self.parse_pipe(lhs, allow_struct)?,
                _ => Binary(
                    op.into(),
                    Box::new(lhs),
                    Box::new(self.expr(
                        if op == "**" {
                            prec
                        } else if matches!(prec, 6 | 7) {
                            8
                        } else {
                            prec + 1
                        },
                        allow_struct,
                    )?),
                ),
            };
            lhs = Expr {
                kind,
                span: self.span(start),
            };
            self.finish(mark, "Expression")?;
        }
        Ok(lhs)
    }

    /// A literal in an expression, noting an `i64` suffix.
    fn expression_literal(&mut self, negative: bool) -> Fallible<Literal> {
        let token = self.bump();
        if token.kind == Kind::Int && token.text(self.source).ends_with("i64") {
            self.suffixed.push(token.span);
        }
        lexer::literal(token, self.source, negative)
    }

    /// `format("{total:>width$}", ...)` reads variables in scope: the
    /// template names positions after the written arguments, and the
    /// names become those arguments (ADR 0123).
    fn name_format_fields(&mut self, args: &mut Vec<Expr>) {
        let Some(Expr {
            kind: ExprKind::Lit(Literal::String(text)),
            span,
        }) = args.first()
        else {
            return;
        };
        let span = *span;
        let (template, names) = crate::format_names(text, args.len() - 1);
        if names.is_empty() {
            return;
        }
        args[0].kind = ExprKind::Lit(Literal::String(template.into()));
        let source = self.source.get(span.start..span.end).unwrap_or("");
        for (text, at) in names {
            let name_span = match source_offset(source, at) {
                Some(start) => Span {
                    start: span.start + start,
                    end: span.start + start + text.len(),
                    ..span
                },
                // A multi-line literal drops its indentation: its opening
                // quote stands for the name.
                None => Span {
                    end: span.start + 1,
                    ..span
                },
            };
            let mut name = Name {
                public: false,
                span: name_span,
                text,
            };
            self.const_use(&mut name, false);
            args.push(Expr {
                span: name.span,
                kind: ExprKind::Var(name),
            });
        }
    }

    /// Record a name that refers to a module-level or imported constant
    /// rather than a local, function or variant.
    /// In a pattern an uppercase name never binds or reads a local, so a
    /// local of the same name does not hide the constant there.
    fn const_use(&mut self, name: &mut Name, pattern: bool) {
        if let Some((_, hidden)) = self
            .local_const_scope
            .iter()
            .rev()
            .find(|(n, _)| *n == name.text)
        {
            name.text = hidden.clone();
            self.const_uses.insert(name.span);
            return;
        }
        // A constant imported by name (`import geo.{LIMIT}`, #216) is read
        // through its module like `geo.LIMIT`.
        if let Some(qualified) = self.selected_consts.get(&name.text)
            && (pattern || !self.locals.contains(&name.text))
            && !self.const_names.contains(&name.text)
        {
            name.text = qualified.clone();
        }
        let constant = if name.text.contains("::") {
            self.meta.imports_const(&name.text)
        } else {
            self.const_names.contains(&name.text) && (pattern || !self.locals.contains(&name.text))
        };
        if constant {
            self.const_uses.insert(name.span);
        }
    }

    fn label(&mut self) -> Name {
        use unicode_normalization::UnicodeNormalization;
        let token = self.bump();
        let text = &token.text(self.source)[1..];
        Name {
            public: false,
            text: if text.is_ascii() {
                text.to_owned()
            } else {
                text.nfc().collect()
            },
            span: token.span,
        }
    }

    fn exit_label(&mut self) -> Option<Name> {
        (self.token().kind == Kind::Label).then(|| self.label())
    }

    fn exit_value(&mut self) -> Fallible<Option<Box<Expr>>> {
        if matches!(self.token().kind, Kind::Newline | Kind::Eof)
            || matches!(self.text(), ";" | "}" | "," | ")" | "]")
        {
            Ok(None)
        } else {
            Ok(Some(Box::new(self.expr(0, true)?)))
        }
    }

    /// `&&` followed by `let`, possibly on the next line.
    fn let_link_ahead(&self) -> bool {
        self.at("&&")
            && self.tokens[self.pos + 1..]
                .iter()
                .find(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
                .is_some_and(|t| t.text(self.source) == "let")
    }

    /// The condition of an if or while: `let P = v && c`, a plain
    /// condition, or several of them joined by `&& let` (#252). Each
    /// pattern's bindings are visible in the links after it; the caller
    /// truncates the locals.
    fn condition_links(&mut self) -> Fallible<Vec<(Option<Pattern>, Expr)>> {
        let mut links = vec![];
        loop {
            let binding = self.let_condition()?;
            self.let_value = binding.is_some();
            let mut value = self.expr(0, false)?;
            self.let_value = false;
            if let Some(pattern) = &binding {
                // The guard `let P = v && c` sees the bindings of P, so it
                // is parsed after they are in scope; let_chain splits it off
                // again.
                self.bind_pattern(pattern);
                while self.at("&&") && !self.let_link_ahead() {
                    self.bump();
                    let rhs = self.expr(binding_power("&&").unwrap_or(5) + 1, false)?;
                    value = Expr {
                        span: Span {
                            end: rhs.span.end,
                            ..value.span
                        },
                        kind: ExprKind::Binary("&&".into(), Box::new(value), Box::new(rhs)),
                    };
                }
                if self.at("||") {
                    return self.error(
                        "`||` cannot join the conditions of `if let` or `while let`; put the condition in parentheses",
                    );
                }
            }
            links.push((binding, value));
            if !self.let_link_ahead() {
                return Ok(links);
            }
            self.bump();
            self.nl();
        }
    }

    /// The links of a let chain as tests in order: a plain condition, or a
    /// pattern with its matched value and the conditions guarding it.
    fn chain_steps(&self, links: Vec<(Option<Pattern>, Expr)>) -> Vec<ChainStep> {
        links
            .into_iter()
            .map(|(pattern, value)| match pattern {
                Some(pattern) => {
                    let (value, guard) = self.let_chain(value);
                    ChainStep::Let(Box::new((pattern, value, guard)))
                }
                None => ChainStep::Cond(value),
            })
            .collect()
    }

    /// Nested matches and ifs that run `success` when every step of a let
    /// chain holds, and a fresh `failure` at the first step that fails.
    fn chain_test(steps: Vec<ChainStep>, success: Expr, failure: &dyn Fn() -> Expr) -> Expr {
        let mut body = success;
        for step in steps.into_iter().rev() {
            body = match step {
                ChainStep::Cond(cond) => Expr {
                    span: Span {
                        end: body.span.end,
                        ..cond.span
                    },
                    kind: ExprKind::If(Box::new(cond), Box::new(body), Some(Box::new(failure()))),
                },
                ChainStep::Let(link) => {
                    let (pattern, value, guard) = *link;
                    Expr {
                        span: Span {
                            end: value.span.end,
                            ..pattern.span
                        },
                        kind: Self::let_match(value, pattern, guard, body, failure()),
                    }
                }
            };
        }
        body
    }

    /// `if let P1 = v1 && let P2 = v2 { yes } else { no }` (#252). Without
    /// an else block the chain is nested matches. Otherwise the matches
    /// produce the bindings, `Some((x, y))` or `true`, and one match runs
    /// `yes` with them or `no`, so `no` appears once. The bindings keep
    /// their declarations' spans; the hidden uses that move them into the
    /// payload are synthetic.
    fn if_chain(
        &mut self,
        links: Vec<(Option<Pattern>, Expr)>,
        yes: Expr,
        no: Option<Expr>,
        keyword: Span,
    ) -> ExprKind {
        let steps = self.chain_steps(links);
        let Some(no) = no else {
            let unit = || Expr {
                kind: ExprKind::Lit(Literal::Unit),
                span: keyword,
            };
            return Self::chain_test(steps, yes, &unit).kind;
        };
        // The innermost binding of each name is the one the body sees.
        let mut names: Vec<Name> = vec![];
        for step in &steps {
            if let ChainStep::Let(link) = step {
                for n in link.0.bindings() {
                    names.retain(|m| m.text != n.text);
                    names.push(n.clone());
                }
            }
        }
        let file = keyword.file;
        let mut synthetic = || {
            self.synthetic += 1;
            let start = Span::SYNTHETIC + (1 << 30) + self.synthetic;
            Span {
                file,
                start,
                end: start,
            }
        };
        let flag = |value: bool, span: Span| Expr {
            kind: ExprKind::Lit(Literal::Bool(value)),
            span,
        };
        if names.is_empty() {
            let (t, f) = (synthetic(), synthetic());
            let test = Self::chain_test(steps, flag(true, t), &|| flag(false, f));
            return ExprKind::If(Box::new(test), Box::new(yes), Some(Box::new(no)));
        }
        let uses: Vec<Expr> = names
            .iter()
            .map(|n| Expr {
                kind: ExprKind::Var(Name {
                    span: synthetic(),
                    ..n.clone()
                }),
                span: synthetic(),
            })
            .collect();
        let binds: Vec<Pattern> = names
            .iter()
            .map(|n| Pattern {
                kind: PatKind::Bind(n.clone()),
                span: n.span,
            })
            .collect();
        let tuple = |span: Span| Name {
            text: TUPLE.into(),
            public: false,
            span,
        };
        let (payload, binding) = if uses.len() == 1 {
            (
                uses.into_iter().next().unwrap(),
                binds.into_iter().next().unwrap(),
            )
        } else {
            let (a, b) = (synthetic(), synthetic());
            (
                Expr {
                    kind: ExprKind::Call(tuple(a).into(), uses),
                    span: a,
                },
                Pattern {
                    kind: PatKind::Variant(tuple(b), binds),
                    span: b,
                },
            )
        };
        let (some, none, some_pattern) = (synthetic(), synthetic(), synthetic());
        let name = |text: &str, span: Span| Name {
            text: text.into(),
            public: false,
            span,
        };
        let success = Expr {
            kind: ExprKind::Call(name("Some", some).into(), vec![payload]),
            span: some,
        };
        let failure = || Expr {
            kind: ExprKind::Var(name("None", none)),
            span: none,
        };
        let test = Self::chain_test(steps, success, &failure);
        let fallback = Pattern {
            span: no.span,
            kind: PatKind::Wild,
        };
        ExprKind::Match(
            Box::new(test),
            vec![
                Arm {
                    implicit: false,
                    let_else: false,
                    pattern: Pattern {
                        kind: PatKind::Variant(name("Some", some_pattern), vec![binding]),
                        span: some_pattern,
                    },
                    guard: None,
                    body: yes,
                },
                Arm {
                    implicit: false,
                    let_else: false,
                    pattern: fallback,
                    guard: None,
                    body: no,
                },
            ],
        )
    }

    fn let_condition(&mut self) -> Fallible<Option<Pattern>> {
        if !self.eat("let") {
            return Ok(None);
        }
        let pattern = self.pattern()?;
        self.expect("=")?;
        Ok(Some(pattern))
    }

    /// `xs[lo..<hi]` and `xs[lo..=hi]` are `xs.slice(lo, hi)` (an Array or
    /// a String) that traps when the range is outside the value, like an
    /// index (#216). `brackets` spans `[...]`, which keeps the inner call's
    /// span distinct from the whole expression's.
    fn slice(base: Expr, lo: Expr, hi: Expr, inclusive: bool, brackets: Span) -> ExprKind {
        let name = |text: &str, span: Span| Name {
            public: false,
            text: text.into(),
            span,
        };
        let hi = if inclusive {
            let one = Span {
                start: hi.span.end,
                ..hi.span
            };
            // `hi.saturating_add(1)`: `xs[0..=Int.MAX]` is out of bounds,
            // not an overflow.
            Expr {
                span: hi.span,
                kind: ExprKind::Method(
                    Box::new(hi),
                    name("saturating_add", one),
                    vec![Expr {
                        span: one,
                        kind: ExprKind::Lit(Literal::Int(1)),
                    }],
                ),
            }
        } else {
            hi
        };
        let range = Span {
            start: lo.span.start,
            end: hi.span.end,
            ..lo.span
        };
        let sliced = Expr {
            span: brackets,
            kind: ExprKind::Method(Box::new(base), name("slice", range), vec![lo, hi]),
        };
        let end = Span {
            start: brackets.end - 1,
            ..brackets
        };
        ExprKind::Method(
            Box::new(sliced),
            name("expect", end),
            vec![Expr {
                span: end,
                kind: ExprKind::Lit(Literal::String("slice range out of bounds".into())),
            }],
        )
    }

    /// `Self` inside an impl of a tuple or unit struct names that struct;
    /// returns the type arguments of `Self`.
    fn positional_self(&self, name: &mut Name) -> Option<Vec<Type>> {
        if name.text != "Self" || self.locals.contains(&name.text) {
            return None;
        }
        let (target, args) = self.self_type.as_ref()?;
        if !self.tuple_structs.contains(target) && !self.unit_structs.contains(target) {
            return None;
        }
        name.text = target.clone();
        Some(args.clone())
    }

    /// The `:` after a const name, with a hint when the type is missing.
    fn const_colon(&mut self, name: &Name) -> Fallible<()> {
        if self.at(":") {
            return self.expect(":");
        }
        Err(Diagnostic::new(
            "SHK-P001",
            name.span,
            format!(
                "a const needs its type, e.g. `const {}: Int = ...`",
                name.text
            ),
        ))
    }

    /// `if let P = v && c1 && c2` and `while let P = v && c`: the
    /// conditions after the first `&&` guard the pattern and see its
    /// bindings (#216). The leftmost operand is the matched value.
    /// A parenthesized scrutinee, `if let P = (a && b)`, is not split.
    fn let_chain(&self, value: Expr) -> (Expr, Option<Expr>) {
        let mut conditions = vec![];
        let mut value = value;
        while let ExprKind::Binary(op, lhs, rhs) = value.kind {
            if op != "&&" || self.parens.contains(&(value.span.start, value.span.end)) {
                value.kind = ExprKind::Binary(op, lhs, rhs);
                break;
            }
            conditions.push(*rhs);
            value = *lhs;
        }
        let guard = conditions.into_iter().rev().reduce(|lhs, rhs| Expr {
            span: Span {
                start: lhs.span.start,
                end: rhs.span.end,
                ..lhs.span
            },
            kind: ExprKind::Binary("&&".into(), Box::new(lhs), Box::new(rhs)),
        });
        (value, guard)
    }

    fn let_match(
        value: Expr,
        pattern: Pattern,
        guard: Option<Expr>,
        yes: Expr,
        no: Expr,
    ) -> ExprKind {
        let fallback = Pattern {
            span: no.span,
            kind: PatKind::Wild,
        };
        ExprKind::Match(
            Box::new(value),
            vec![
                Arm {
                    implicit: false,
                    let_else: false,
                    pattern,
                    guard,
                    body: yes,
                },
                Arm {
                    implicit: true,
                    let_else: false,
                    pattern: fallback,
                    guard: None,
                    body: no,
                },
            ],
        )
    }

    fn bind_pattern(&mut self, pattern: &Pattern) {
        // The checker requires the same names in every alternative.
        for n in pattern.bindings() {
            self.locals.push(n.text.clone());
        }
    }

    // A local always shadows a function, so fs[i](x) keeps indexing even
    // when i is also a type name. Only attempt a type list at a call site.
    #[inline(never)]
    fn parse_dyn_expr(&mut self) -> Fallible<ExprKind> {
        let start = self.bump().span;
        let first = self.path()?;
        let mut bounds = vec![Expr {
            span: first.span,
            kind: ExprKind::Var(first),
        }];
        while self.eat("+") {
            let next = self.path()?;
            bounds.push(Expr {
                span: next.span,
                kind: ExprKind::Var(next),
            });
        }
        let end = bounds.last().map_or(start.end, |e| e.span.end);
        Ok(ExprKind::Call(
            Callee {
                name: Name {
                    text: "@dyn".into(),
                    public: false,
                    span: Span { end, ..start },
                },
                type_args: vec![],
            },
            bounds,
        ))
    }

    /// Desugar a chained comparison `e0 op0 e1 op1 e2 ...` (#448) so each
    /// middle operand is evaluated at most once in left-to-right order with
    /// short-circuiting `&&`. Pure `Var`/`Lit` middle operands stay inline
    /// without a block so contracts (`shiki prove`) and `const` stay flat.
    fn build_chained_comparison(
        &mut self,
        first: Expr,
        chain: Vec<(&str, Expr)>,
        span: Span,
    ) -> Expr {
        fn pure_operand(e: &Expr) -> bool {
            matches!(e.kind, ExprKind::Var(_) | ExprKind::Lit(_))
        }
        fn borrow_copy(e: &Expr, const_uses: &mut std::collections::HashSet<Span>) -> Expr {
            let s = Span {
                file: e.span.file,
                start: e.span.start,
                end: e.span.start,
            };
            match &e.kind {
                ExprKind::Var(n) => {
                    if const_uses.contains(&n.span) {
                        const_uses.insert(s);
                    }
                    Expr {
                        span: s,
                        kind: ExprKind::Var(Name {
                            span: s,
                            ..n.clone()
                        }),
                    }
                }
                _ => e.clone(),
            }
        }
        fn step(
            left: Expr,
            idx: usize,
            rest: &[(&str, Expr)],
            span: Span,
            const_uses: &mut std::collections::HashSet<Span>,
        ) -> Expr {
            let (op, ref right) = rest[0];
            if rest.len() == 1 {
                return Expr {
                    span,
                    kind: ExprKind::Binary(op.into(), Box::new(left), Box::new(right.clone())),
                };
            }
            if pure_operand(right) {
                let cmp = Expr {
                    span: Span {
                        file: left.span.file,
                        start: left.span.start,
                        end: right.span.end,
                    },
                    kind: ExprKind::Binary(
                        op.into(),
                        Box::new(left),
                        Box::new(borrow_copy(right, const_uses)),
                    ),
                };
                let tail = step(right.clone(), idx + 1, &rest[1..], span, const_uses);
                return Expr {
                    span,
                    kind: ExprKind::Binary("&&".into(), Box::new(cmp), Box::new(tail)),
                };
            }
            let rspan = right.span;
            let bind_r = Name {
                public: false,
                text: format!("@cmp{idx}"),
                span: Span {
                    start: rspan.end,
                    ..rspan
                },
            };
            let rvar_first = Expr {
                span: Span {
                    end: rspan.start,
                    ..rspan
                },
                kind: ExprKind::Var(Name {
                    span: Span {
                        end: rspan.start,
                        ..rspan
                    },
                    ..bind_r.clone()
                }),
            };
            let rvar = Expr {
                span: bind_r.span,
                kind: ExprKind::Var(bind_r.clone()),
            };
            let mut stmts = Vec::new();
            let lhs_expr = if pure_operand(&left) {
                left
            } else {
                let lspan = left.span;
                let bind_l = Name {
                    public: false,
                    text: format!("@cmpl{idx}"),
                    span: Span {
                        start: lspan.end,
                        ..lspan
                    },
                };
                let lvar = Expr {
                    span: bind_l.span,
                    kind: ExprKind::Var(bind_l.clone()),
                };
                stmts.push(Statement::Let {
                    local: false,
                    mutable: false,
                    name: bind_l,
                    annotation: None,
                    value: left,
                });
                lvar
            };
            stmts.push(Statement::Let {
                local: false,
                mutable: false,
                name: bind_r,
                annotation: None,
                value: right.clone(),
            });
            let cmp = Expr {
                span: Span {
                    file: lhs_expr.span.file,
                    start: lhs_expr.span.start,
                    end: rspan.end,
                },
                kind: ExprKind::Binary(op.into(), Box::new(lhs_expr), Box::new(rvar_first)),
            };
            let tail = step(rvar, idx + 1, &rest[1..], span, const_uses);
            Expr {
                span,
                kind: ExprKind::Block(
                    stmts,
                    Some(Box::new(Expr {
                        span,
                        kind: ExprKind::Binary("&&".into(), Box::new(cmp), Box::new(tail)),
                    })),
                ),
            }
        }
        step(first, 0, &chain, span, &mut self.const_uses)
    }

    /// Insert the piped value `lhs` into `raw_args`: at the single `_`
    /// placeholder if one is present (#447), otherwise prepended as the first
    /// argument. Preserves left-to-right evaluation order when inserted past
    /// index 0.
    fn finish_pipe(
        lhs: Expr,
        mut raw_args: Vec<Expr>,
        span: Span,
        build: impl FnOnce(Vec<Expr>) -> ExprKind,
    ) -> Fallible<ExprKind> {
        let mut slot = None;
        for (i, arg) in raw_args.iter().enumerate() {
            if let ExprKind::Var(n) = &arg.kind
                && n.text == "_"
            {
                if slot.is_some() {
                    return Err(Diagnostic::new(
                        "SHK-P001",
                        arg.span,
                        "pipeline placeholder '_' can appear at most once in a pipe target",
                    ));
                }
                slot = Some(i);
            }
        }
        match slot {
            None => {
                let mut args = Vec::with_capacity(raw_args.len() + 1);
                args.push(lhs);
                args.extend(raw_args);
                Ok(build(args))
            }
            Some(0) => {
                raw_args[0] = lhs;
                Ok(build(raw_args))
            }
            Some(i) => {
                let lhs_span = lhs.span;
                let bind = Name {
                    public: false,
                    text: "@pipe".into(),
                    span: Span {
                        start: lhs_span.end,
                        ..lhs_span
                    },
                };
                raw_args[i] = Expr {
                    span: raw_args[i].span,
                    kind: ExprKind::Var(bind.clone()),
                };
                let call = Expr {
                    span,
                    kind: build(raw_args),
                };
                Ok(ExprKind::Block(
                    vec![Statement::Let {
                        local: false,
                        mutable: false,
                        name: bind,
                        annotation: None,
                        value: lhs,
                    }],
                    Some(Box::new(call)),
                ))
            }
        }
    }

    #[inline(never)]
    fn parse_pipe(&mut self, lhs: Expr, allow_struct: bool) -> Fallible<ExprKind> {
        let start = lhs.span.start;
        self.nl();
        if self.at("fn") || self.at("(") {
            let callee = self.expr(u8::MAX, allow_struct)?;
            let raw_args = if self.eat("(") {
                self.list(")", |p| p.expr(0, true))?
            } else {
                vec![]
            };
            let span = self.span(start);
            return Self::finish_pipe(lhs, raw_args, span, |args| {
                ExprKind::Apply(Box::new(callee), args)
            });
        }
        if self.token().kind == Kind::Ident
            && self.locals.iter().any(|l| l == self.text())
            && self.next_text() == "."
        {
            let first = self.name()?;
            let mut target = Expr {
                span: first.span,
                kind: ExprKind::Var(first),
            };
            while self.eat(".") {
                let field = self.name()?;
                target = Expr {
                    span: Span {
                        end: field.span.end,
                        ..target.span
                    },
                    kind: ExprKind::Field(Box::new(target), field),
                };
            }
            let raw_args = if self.eat("(") {
                self.list(")", |p| p.expr(0, true))?
            } else {
                vec![]
            };
            let span = self.span(start);
            return Self::finish_pipe(lhs, raw_args, span, |args| {
                ExprKind::Apply(Box::new(target), args)
            });
        }
        let mut name = self.path()?;
        if !self.nested_functions.is_empty()
            && let Some(lifted) = self.nested_function_name(&name.text)
        {
            name.text = lifted.to_owned();
        }
        let type_args = self.call_types_inner(&name, false, true);
        let raw_args = if self.eat("(") {
            self.list(")", |p| p.expr(0, true))?
        } else {
            vec![]
        };
        let span = self.span(start);
        Self::finish_pipe(lhs, raw_args, span, |args| {
            ExprKind::Call(Callee { name, type_args }, args)
        })
    }

    fn call_types(&mut self, name: &Name, allow_struct: bool) -> Vec<Type> {
        self.call_types_inner(name, allow_struct, false)
    }

    fn bare_type_ok(&self, ty: &Type, top_level: bool) -> bool {
        match ty {
            Type::Const(..) => !top_level,
            Type::Named(n, args) if n.text == TUPLE => {
                args.iter().all(|a| self.bare_type_ok(a, true))
            }
            Type::Named(n, args) => {
                let leaf = n.text.rsplit("::").next().unwrap_or(&n.text);
                !self.locals.iter().any(|l| l == &n.text || l == leaf)
                    && !self.const_names.contains(n.text.as_str())
                    && !self.const_names.contains(leaf)
                    && leaf.starts_with(|c: char| c.is_ascii_uppercase())
                    && args.iter().all(|a| self.bare_type_ok(a, false))
            }
            Type::Projection(n) => {
                let owner = n.text.split('.').next().unwrap_or(&n.text);
                !self.locals.iter().any(|l| l == owner)
                    && !self.const_names.contains(owner)
                    && owner.starts_with(|c: char| c.is_ascii_uppercase())
            }
            Type::Dyn(..) | Type::Function(..) | Type::Tensor(..) | Type::Numeric(..) => true,
        }
    }

    fn call_types_inner(&mut self, name: &Name, allow_struct: bool, allow_bare: bool) -> Vec<Type> {
        if !self.at("[") || self.locals.contains(&name.text) {
            return vec![];
        }
        // Commit only to a complete [types](...), Type[types]{...}, or bare
        // `x |> f[types]` prefix (#298). Restore both the token cursor and
        // lossless tree for ordinary indices (x |> f[0], x |> f[i], x |> f[K]).
        let (pos, mark, level) = (self.pos, self.mark(), self.delimiters.len());
        self.bump();
        if let Ok(types) = self.nested(|p| p.list("]", Self::ty))
            && !types.is_empty()
            && (allow_bare && types.iter().all(|t| self.bare_type_ok(t, true))
                || self.at("(")
                || allow_struct
                    && self.at("{")
                    && name
                        .text
                        .rsplit("::")
                        .next()
                        .unwrap()
                        .starts_with(char::is_uppercase))
        {
            return types;
        }
        self.pos = pos;
        if self.build_cst {
            self.elements.truncate(mark);
        } else {
            self.heights.truncate(mark);
        }
        self.delimiters.truncate(level);
        vec![]
    }

    /// `[T](` after `.parse`, `.into` or `.try_into`. A bracket holding a
    /// local or constant name stays an index of the field (`x.parse[i](y)`).
    fn method_types(&mut self) -> Vec<Type> {
        let (pos, mark, level) = (self.pos, self.mark(), self.delimiters.len());
        let types = self.call_types(
            &Name {
                text: String::new(),
                public: false,
                span: Span::default(),
            },
            false,
        );
        let indexes = types.iter().any(|t| {
            matches!(t, Type::Named(n, args) if args.is_empty()
                && (self.locals.contains(&n.text) || self.const_names.contains(&n.text)))
        });
        if !indexes {
            return types;
        }
        self.pos = pos;
        if self.build_cst {
            self.elements.truncate(mark);
        } else {
            self.heights.truncate(mark);
        }
        self.delimiters.truncate(level);
        vec![]
    }

    fn path(&mut self) -> Fallible<Name> {
        self.qualified_name(false)
    }

    /// A name in a pattern, where `Self.Variant` names a variant of the
    /// enum of the enclosing impl (ADR 0124).
    fn pattern_path(&mut self) -> Fallible<Name> {
        self.qualified_name_in(false, true)
    }

    fn qualified_name(&mut self, in_expression: bool) -> Fallible<Name> {
        self.qualified_name_in(in_expression, in_expression)
    }

    fn qualified_name_in(&mut self, in_expression: bool, values: bool) -> Fallible<Name> {
        let mut name = self.name()?;
        if !self.at(".") {
            return Ok(name);
        }
        // `Self.Num(n)` inside `impl E` is `E.Num(n)`. A type position keeps
        // `Self.Item`, an associated type.
        if values
            && name.text == "Self"
            && self.next_text().starts_with(char::is_uppercase)
            && let Some((target, _)) = &self.self_type
        {
            name.text = target.clone();
        }
        // A local I8.MIN is a field access. Leave the dot for the postfix
        // parser so field visibility, captures and source spans are preserved.
        if in_expression
            && name
                .text
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_uppercase)
            && ((matches!(self.next_text(), "MIN" | "MAX") && Width::named(&name.text).is_some())
                || (name.text == "F64" && matches!(self.next_text(), "PI" | "E")))
            && self.locals.contains(&name.text)
        {
            return Ok(name);
        }
        if !self.operation_names.is_empty()
            && self.operation_names.contains(&name.text)
            && self.next_text() == "handle"
        {
            return Ok(name);
        }
        // `expr.clamp!(x)` without `import expr`: name the missing import
        // rather than fail at the `!` (#248).
        if in_expression
            && !self.aliases.contains(&name.text)
            && self.nth_text(2) == "!"
            && self.nth_text(3) == "("
        {
            let member = self.next_text();
            return Err(Diagnostic::new(
                "SHK-N001",
                name.span,
                format!(
                    "'{0}' is not an imported module; add `import {0}` to call {0}.{member}!(...), or `import {0}.{{{member}}}` to call {member}!(...)",
                    name.text
                ),
            ));
        }
        // A parameter or local variable shadows a module alias in its
        // scope (#252): `path.len()` then calls a method of the variable.
        if !self.aliases.is_empty()
            && self.aliases.contains(&name.text)
            && !(in_expression && self.locals.contains(&name.text))
            && self.eat(".")
        {
            self.alias_uses.insert(name.text.clone());
            let member = self.name()?;
            name.text.push_str("::");
            name.text.push_str(&member.text);
            name.span.end = member.span.end;
            if !self.at(".") {
                return Ok(name);
            }
        }
        if name
            .text
            .rsplit("::")
            .next()
            .unwrap()
            .starts_with(char::is_uppercase)
            && self.next_text() == "try_from"
        {
            self.bump();
            name.span.end = self.bump().span.end;
            name.text.push_str("@try_from");
            return Ok(name);
        }
        // The static functions of an `@bitfield` or `@packet` record (ADR
        // 0108): one of this file, or an imported one (`net.Header`, resolved as `net::Header`).
        if let Some(member @ ("from_bits" | "from_bytes" | "byte_len")) = Some(self.next_text())
            && self.nth_text(2) == "("
            && name
                .text
                .rsplit("::")
                .next()
                .unwrap()
                .starts_with(char::is_uppercase)
            && (name.text.contains("::")
                || self.layout_records.contains(name.text.as_str())
                    && !self.locals.contains(&name.text))
        {
            self.bump();
            name.span.end = self.bump().span.end;
            name.text.push('@');
            name.text.push_str(member);
            return Ok(name);
        }
        // An associated function of an inherent impl (ADR 0119): `P.new(1)`
        // in this file or `Self.new(1)` inside the impl. The linker rewrites
        // `geo.P.new(1)` through an imported module.
        if in_expression
            && self
                .next_text()
                .starts_with(|c: char| c.is_lowercase() || c == '_')
            && !self.locals.contains(&name.text)
        {
            let owner = if name.text == "Self"
                && let Some((target, _)) = &self.self_type
            {
                target.clone()
            } else {
                name.text.clone()
            };
            let member = self.next_text().to_owned();
            if self
                .associated_functions
                .contains(&(owner.clone(), member.clone()))
            {
                self.bump();
                name.span.end = self.bump().span.end;
                name.text = format!("{owner}@{member}");
                return Ok(name);
            }
            // `Self.zero()` inside an impl calls an associated function of
            // a trait that the target implements (#215).
            if name.text == "Self" && self.self_type.is_some() {
                name.text = owner;
                return Ok(name);
            }
        }
        if name
            .text
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_uppercase)
            && (!self.locals.contains(&name.text)
                && matches!(
                    name.text.as_str(),
                    "Channel"
                        | "Gc"
                        | "Mutex"
                        | "Semaphore"
                        | "Atomic"
                        | "Cell"
                        | "Dns"
                        | "Smtp"
                        | "Sys"
                        | "Signal"
                        | "Https"
                        | "Http2"
                        | "Http3"
                        | "Env"
                        | "Uuid"
                        | "Random"
                        | "Crypto"
                        | "Bytes"
                        | "Compress"
                        | "Hash"
                        | "Digest"
                        | "Regex"
                        | "Safetensors"
                        | "SciFormat"
                        | "Linear"
                        | "Cnn"
                        | "Eis"
                        | "BigInt"
                        | "BigFloat"
                        | "Decimal"
                        | "Rational"
                        | "Interval"
                )
                && self.next_text().starts_with(char::is_lowercase)
                || name.text == "Plot"
                    && !self.locals.contains(&name.text)
                    && matches!(self.next_text(), "paper" | "to_svg")
                || name.text == "WebRtc"
                    && !self.locals.contains(&name.text)
                    && matches!(self.next_text(), "loopback" | "loopback_bytes")
                || name.text == "Console"
                    && !self.locals.contains(&name.text)
                    && matches!(self.next_text(), "capture" | "handle")
                // Database operations of ADR 0102; other `Db.` names stay user paths.
                || name.text == "Db"
                    && !self.locals.contains(&name.text)
                    && matches!(
                        self.next_text(),
                        "query"
                            | "execute"
                            | "begin"
                            | "query_in"
                            | "execute_in"
                            | "commit"
                            | "rollback"
                            | "handle"
                    )
                || !self.locals.contains(&name.text)
                    && matches!(
                        (name.text.as_str(), self.next_text()),
                        ("Map" | "Set" | "SortedMap" | "SortedSet" | "Deque", "new")
                            | ("Map" | "Set" | "SortedMap" | "SortedSet", "from")
                            | ("EnumSet", "empty" | "all" | "single" | "from_array")
                            | ("EnumMap", "from_fn" | "filled")
                            | ("Char", "from_int")
                            // Static builtins of ADR 0115.
                            | ("Array", "filled" | "from_fn")
                            | ("Int", "parse_radix")
                            | ("F64", "from_bits")
                            | (
                                "Soa",
                                "new" | "with_capacity" | "from_array" | "from_columns"
                            )
                            | (
                                "BinaryHeap",
                                "new" | "min" | "max" | "min_by_key" | "max_by_key"
                            )
                    )
                || name.text == "Csv"
                    && !self.locals.contains(&name.text)
                    && matches!(
                        self.next_text(),
                        "encode_with"
                            | "decode_with"
                            | "encode_sorted"
                            | "columns"
                            | "encode_options"
                            | "decode_options"
                            | "decode_record"
                            | "records"
                            | "record_at"
                    )
                || matches!(name.text.as_str(), "Csv" | "Json" | "Toml" | "Yaml")
                    && matches!(self.next_text(), "encode" | "decode")
                || name.text == "Json"
                    && !self.locals.contains(&name.text)
                    && matches!(
                        self.next_text(),
                        "encode_declared" | "encode_pretty" | "decode_lenient" | "parse_value"
                    )
                || matches!(name.text.as_str(), "Io" | "Udp")
                    && !self.locals.contains(&name.text)
                    && self.next_text().starts_with(char::is_lowercase)
                || matches!(
                    name.text.as_str(),
                    "Task"
                        | "Serial"
                        | "Tcp"
                        | "Http"
                        | "WebSocket"
                        | "Rpc"
                        | "EventStore"
                        | "Sql"
                        | "Process"
                        | "Cli"
                        | "Fs"
                        | "Clock"
                        | "Calendar"
                        | "Raster"
                        | "C"
                        | "Wit"
                        | "Ai"
                ) && self.next_text().starts_with(char::is_lowercase))
        {
            self.bump();
            let method = self.name()?;
            name.span.end = method.span.end;
            name.text.push('.');
            name.text.push_str(&method.text);
            return Ok(name);
        }
        // `T.default()`, `P.parse(text)` and `P.from(value)` call a static
        // method of a standard trait (ADR 0104) on a type or type parameter.
        // Like `P.try_from`, the callee is spelled `P@default`.
        if in_expression
            && name
                .text
                .rsplit("::")
                .next()
                .unwrap()
                .starts_with(char::is_uppercase)
            && !self.locals.contains(&name.text)
            && !self.const_names.contains(&name.text)
            && matches!(self.next_text(), "default" | "parse" | "from")
            && self.nth_text(2) == "("
        {
            self.bump();
            let method = self.name()?;
            name.span.end = method.span.end;
            name.text.push('@');
            name.text.push_str(&method.text);
            return Ok(name);
        }
        if name
            .text
            .rsplit("::")
            .next()
            .unwrap()
            .starts_with(char::is_uppercase)
            && self.at(".")
            && self.next_text().starts_with(char::is_uppercase)
        {
            self.bump();
            let tag = self.name()?;
            name.text = self.scoped_tag(&name.text, &tag.text);
            name.span.end = tag.span.end;
        }
        Ok(name)
    }

    /// `Owner.Tag`, or `Owner.Owner@Tag` when `Owner` is one of several
    /// enums of this file that declare `Tag` (#183): the variant is keyed by
    /// its enum, and every backend takes the part after the last `.` as its
    /// runtime tag. An imported owner is left to the linker, which knows
    /// whether its module scopes the tag.
    fn scoped_tag(&self, owner: &str, tag: &str) -> String {
        if !owner.contains("::") && self.scoped_variants.contains(&format!("{owner}@{tag}")) {
            format!("{owner}.{owner}@{tag}")
        } else {
            format!("{owner}.{tag}")
        }
    }
    fn is_literal(&self) -> bool {
        matches!(
            self.token().kind,
            Kind::Int | Kind::Float | Kind::String | Kind::Char
        ) || matches!(self.text(), "true" | "false")
    }
    /// A pattern, including `p | q` alternatives at any nesting level.
    fn pattern(&mut self) -> Fallible<Pattern> {
        let mark = self.mark();
        let start = self.token().span.start;
        let first = self.single_pattern()?;
        if !self.at("|") {
            return Ok(first);
        }
        let mut alternatives = vec![first];
        while self.eat("|") {
            self.nl();
            alternatives.push(self.nested(Self::single_pattern)?);
        }
        if !self.mutable_bindings.is_empty() {
            fn collect_mut(
                p: &Pattern,
                marked: &std::collections::HashSet<Span>,
                out: &mut std::collections::BTreeMap<String, (bool, Span)>,
            ) {
                match &p.kind {
                    PatKind::Bind(n) => {
                        out.insert(n.text.clone(), (marked.contains(&n.span), n.span));
                    }
                    PatKind::At(n, inner) => {
                        out.insert(n.text.clone(), (marked.contains(&n.span), n.span));
                        collect_mut(inner, marked, out);
                    }
                    PatKind::Or(alts) => {
                        if let Some(first) = alts.first() {
                            collect_mut(first, marked, out);
                        }
                    }
                    _ => p
                        .children()
                        .into_iter()
                        .for_each(|c| collect_mut(c, marked, out)),
                }
            }
            let mut first_map = std::collections::BTreeMap::new();
            collect_mut(&alternatives[0], &self.mutable_bindings, &mut first_map);
            for alt in &alternatives[1..] {
                let mut alt_map = std::collections::BTreeMap::new();
                collect_mut(alt, &self.mutable_bindings, &mut alt_map);
                for (name, &(first_mut, _)) in &first_map {
                    if let Some(&(alt_mut, span)) = alt_map.get(name)
                        && first_mut != alt_mut
                    {
                        return Err(Diagnostic::new(
                            "SHK-M004",
                            span,
                            format!(
                                "variable '{name}' must have the same mutability in every alternative of an or-pattern"
                            ),
                        ));
                    }
                }
            }
        }
        self.finish(mark, "OrPattern")?;
        Ok(Pattern {
            kind: PatKind::Or(alternatives),
            span: self.span(start),
        })
    }
    fn with_struct_patterns<T>(&mut self, f: impl FnOnce(&mut Self) -> Fallible<T>) -> Fallible<T> {
        let prev = std::mem::replace(&mut self.allow_struct_pattern, true);
        let res = self.nested(f);
        self.allow_struct_pattern = prev;
        res
    }
    fn single_pattern(&mut self) -> Fallible<Pattern> {
        let mark = self.mark();
        let start = self.token().span.start;
        let kind = if self.eat("_") {
            PatKind::Wild
        } else if self.eat(".") {
            // Implicit dot enum variant pattern: `.Pending`, `.Running(n)`,
            // `.Rect { w, h }` (#447).
            let ident = self.name()?;
            if !ident.text.starts_with(char::is_uppercase) {
                return self.error("expected enum variant name after '.'");
            }
            let name = Name {
                public: false,
                text: format!(".{}", ident.text),
                span: self.span(start),
            };
            if self.eat("(") {
                PatKind::Variant(
                    name,
                    self.with_struct_patterns(|p| p.list(")", Self::pattern))?,
                )
            } else if self.allow_struct_pattern && self.at("{") {
                self.with_struct_patterns(|p| p.struct_pattern(name))?
            } else {
                PatKind::Variant(name, vec![])
            }
        } else if self.eat("(") {
            if self.eat(")") {
                PatKind::Lit(Literal::Unit)
            } else {
                let mut fields = self.with_struct_patterns(|p| p.list(")", Self::pattern))?;
                if fields.len() == 1 {
                    // `(p)` groups, as in `n @ (1 | 2)` (ADR 0118).
                    fields.pop().unwrap().kind
                } else {
                    PatKind::Variant(self.tuple(start, fields.len())?, fields)
                }
            }
        } else if self.eat("[") {
            self.with_struct_patterns(Self::slice_pattern)?
        } else if self.at("-") || self.is_literal() {
            let bound = self.range_bound()?;
            if self.at("..=") || self.at("..<") {
                self.range_pattern(bound)?
            } else if let PatKind::Lit(Literal::String(prefix)) = &bound.kind
                && self.eat("..")
            {
                let rest = self.nested(Self::single_pattern)?;
                PatKind::StrPrefix(prefix.clone(), Box::new(rest))
            } else {
                bound.kind
            }
        } else if self.eat("mut") {
            // `mut x` binds a mutable copy (ADR 0118).
            let name = self.name()?;
            if self.at("@") {
                return self
                    .error("write `name @ pattern` without mut, then rebind with `let mut`");
            }
            self.mutable_bindings.insert(name.span);
            PatKind::Bind(name)
        } else if self.token().kind == Kind::Ident && self.next_text() == "@" {
            // `name @ pattern` (ADR 0118).
            let name = self.name()?;
            self.bump();
            let inner = self.nested(Self::single_pattern)?;
            PatKind::At(name, Box::new(inner))
        } else {
            let mut name = self.pattern_path()?;
            self.positional_self(&mut name);
            if self.tuple_structs.contains(&name.text) && self.eat("(") {
                // `P(x, 0)` matches the fields `0`, `1`, ... (#216).
                let patterns = self.with_struct_patterns(|p| p.list(")", Self::pattern))?;
                let fields = patterns
                    .into_iter()
                    .enumerate()
                    .map(|(i, pattern)| {
                        let field = Name {
                            public: false,
                            text: i.to_string(),
                            span: pattern.span,
                        };
                        (field, pattern)
                    })
                    .collect();
                PatKind::Struct(name, fields, false)
            } else if self.newtypes.contains(&name.text) && self.eat("(") {
                let mut items = self.with_struct_patterns(|p| p.list(")", Self::pattern))?;
                if items.len() != 1 {
                    return Err(Diagnostic::new(
                        "SHK-T002",
                        name.span,
                        format!(
                            "'{}' expects 1 argument(s), found {}",
                            name.text,
                            items.len()
                        ),
                    ));
                }
                let inner = items.pop().unwrap();
                let field = Name {
                    public: false,
                    text: "@inner".into(),
                    span: inner.span,
                };
                PatKind::Struct(name, vec![(field, inner)], false)
            } else if self.unit_structs.contains(&name.text)
                && !(self.allow_struct_pattern && self.at("{"))
            {
                PatKind::Struct(name, vec![], false)
            } else if self.eat("(") {
                PatKind::Variant(
                    name,
                    self.with_struct_patterns(|p| p.list(")", Self::pattern))?,
                )
            } else if self.allow_struct_pattern && self.at("{") {
                if let Some((variant, payload)) = self.record_variant(&name) {
                    // `Shape.Rect { w, .. }` matches the hidden payload
                    // struct of a struct-like variant (ADR 0120).
                    let fields = self.with_struct_patterns(|p| p.struct_pattern(payload))?;
                    PatKind::Variant(
                        variant,
                        vec![Pattern {
                            kind: fields,
                            span: self.span(start),
                        }],
                    )
                } else {
                    self.with_struct_patterns(|p| p.struct_pattern(name))?
                }
            } else if name
                .text
                .rsplit("::")
                .next()
                .unwrap()
                .starts_with(char::is_uppercase)
            {
                let ranged = self.at("..=") || self.at("..<");
                let bound = match integer_limit(&name.text) {
                    Some(limit) if ranged => Pattern {
                        span: name.span,
                        kind: PatKind::Lit(limit),
                    },
                    _ => {
                        self.const_use(&mut name, true);
                        Pattern {
                            span: name.span,
                            kind: PatKind::Variant(name, vec![]),
                        }
                    }
                };
                if ranged {
                    self.range_pattern(bound)?
                } else {
                    bound.kind
                }
            } else {
                PatKind::Bind(name)
            }
        };
        self.finish(mark, "Pattern")?;
        Ok(Pattern {
            kind,
            span: self.span(start),
        })
    }

    /// A literal, a negative integer or a constant name: one end of a range
    /// pattern, or a literal pattern on its own.
    fn range_bound(&mut self) -> Fallible<Pattern> {
        let start = self.token().span.start;
        let kind = if self.eat("-") {
            if self.token().kind != Kind::Int {
                return self.error("expected integer pattern");
            }
            PatKind::Lit(lexer::literal(self.bump(), self.source, true)?)
        } else if self.is_literal() {
            if self.token().kind == Kind::Float {
                return self.error("float patterns are unsupported");
            }
            PatKind::Lit(lexer::literal(self.bump(), self.source, false)?)
        } else if self.token().kind == Kind::Ident {
            let mut name = self.pattern_path()?;
            // `Int.MIN..=-1`: the limits of the integer types that fit an Int.
            if let Some(limit) = integer_limit(&name.text) {
                return Ok(Pattern {
                    kind: PatKind::Lit(limit),
                    span: self.span(start),
                });
            }
            let last = name.text.rsplit("::").next().unwrap();
            if !last.starts_with(char::is_uppercase) {
                return Err(Diagnostic::new(
                    "SHK-P001",
                    name.span,
                    "expected a literal or a constant as the end of a range pattern",
                ));
            }
            self.const_use(&mut name, true);
            PatKind::Variant(name, vec![])
        } else {
            return self.error("expected a literal or a constant as the end of a range pattern");
        };
        Ok(Pattern {
            kind,
            span: self.span(start),
        })
    }

    /// After the lower bound: `..= hi` or `..< hi` (ADR 0118).
    fn range_pattern(&mut self, lo: Pattern) -> Fallible<PatKind> {
        let inclusive = self.bump().text(self.source) == "..=";
        let hi = self.range_bound()?;
        Ok(PatKind::Range(Box::new(lo), Box::new(hi), inclusive))
    }

    /// After `[`: element patterns with at most one `..` or `..rest`.
    fn slice_pattern(&mut self) -> Fallible<PatKind> {
        let mut prefix = vec![];
        let mut rest: Option<Box<Pattern>> = None;
        let mut suffix = vec![];
        while !self.eat("]") {
            if self.at("..") {
                let start = self.token().span.start;
                let mark = self.mark();
                self.bump();
                if rest.is_some() {
                    return self.error("a slice pattern has at most one '..'");
                }
                let kind = if self.at("]") || self.at(",") {
                    PatKind::Wild
                } else {
                    PatKind::Bind(self.name()?)
                };
                self.finish(mark, "Pattern")?;
                rest = Some(Box::new(Pattern {
                    kind,
                    span: self.span(start),
                }));
            } else {
                let item = self.pattern()?;
                if rest.is_some() {
                    suffix.push(item);
                } else {
                    prefix.push(item);
                }
            }
            if self.eat("]") {
                break;
            }
            self.expect(",")?;
        }
        Ok(PatKind::Slice(prefix, rest, suffix))
    }

    /// After the name of a struct: `{ x, y: pattern, .. }` (ADR 0118).
    /// The variant and its hidden payload struct if `name {` starts a
    /// struct-like enum variant (ADR 0120): `Shape.Rect` or `geo.Shape.Rect`
    /// is the variant of payload `Shape@Rect`, and an unqualified `Rect`
    /// is one of an enum of this file.
    fn record_variant(&self, name: &Name) -> Option<(Name, Name)> {
        let qualified = match name.text.rsplit_once('.') {
            Some((owner, tag)) if tag.starts_with(char::is_uppercase) => {
                Some((owner.to_owned(), tag.to_owned()))
            }
            Some(_) => None,
            None => self
                .record_variants
                .get(&name.text)
                .filter(|_| !self.locals.contains(&name.text))
                .map(|owner| (owner.clone(), name.text.clone())),
        };
        let (owner, tag) = qualified?;
        // `Shape.Rect` already reads as `Shape.Shape@Rect` when the variant
        // is scoped to its enum (#183).
        let tag = tag.rsplit('@').next().unwrap_or(&tag).to_owned();
        let variant = Name {
            text: self.scoped_tag(&owner, &tag),
            ..name.clone()
        };
        let payload = Name {
            text: format!("{owner}@{tag}"),
            ..name.clone()
        };
        Some((variant, payload))
    }
    fn struct_pattern(&mut self, name: Name) -> Fallible<PatKind> {
        self.open_block()?;
        let mut fields = vec![];
        let mut rest = false;
        while !self.eat("}") {
            if rest {
                return self.error("expected '}' after '..'");
            }
            if self.eat("..") {
                rest = true;
            } else {
                let start = self.token().span.start;
                let mark = self.mark();
                let mutable = self.eat("mut");
                let field = self.name()?;
                let pattern = if !mutable && self.eat(":") {
                    self.pattern()?
                } else {
                    if mutable {
                        self.mutable_bindings.insert(field.span);
                    }
                    self.finish(mark, "Pattern")?;
                    Pattern {
                        span: self.span(start),
                        kind: PatKind::Bind(field.clone()),
                    }
                };
                fields.push((field, pattern));
            }
            if !self.separators() && !self.at("}") {
                return self.error("expected separator or '}'");
            }
        }
        Ok(PatKind::Struct(name, fields, rest))
    }

    /// A parameter name, or a pattern in a function or closure with a body
    /// (`fn f((a, b): (Int, Int))`), which stands for a hidden parameter
    /// `param$index` destructured at the start of the body (ADR 0118).
    fn parameter_name(&mut self, index: usize) -> Fallible<Name> {
        let plain = self.token().kind == Kind::Ident
            && self.text() != "mut"
            && matches!(self.next_text(), ":" | "," | ")");
        if plain || self.param_patterns.is_none() {
            return self.name();
        }
        // `mut self` stays the receiver `self`, rebound as mutable at the
        // start of the body (ADR 0124).
        let receiver = self.text() == "mut" && self.next_text() == "self";
        let pattern = self.single_pattern()?;
        let name = Name {
            public: false,
            text: if receiver {
                "self".into()
            } else {
                format!("param${index}")
            },
            span: pattern.span,
        };
        if let Some(patterns) = &mut self.param_patterns {
            patterns.push((name.clone(), pattern));
        }
        Ok(name)
    }

    /// `{ let pattern = param$i; ...; body }` for each destructured parameter.
    fn destructure_parameters(&self, patterns: Vec<(Name, Pattern)>, body: Expr) -> Expr {
        if patterns.is_empty() {
            return body;
        }
        let mut statements = vec![];
        for (name, pattern) in patterns {
            let rebinds = self.mutable_rebinds(&pattern);
            let value = Expr {
                span: name.span,
                kind: ExprKind::Var(name),
            };
            statements.push(Statement::Bind(pattern, None, value));
            statements.extend(rebinds);
        }
        Expr {
            span: body.span,
            kind: ExprKind::Block(statements, Some(Box::new(body))),
        }
    }

    /// `let mut x = x` for every `mut x` the pattern binds: the pattern's own
    /// bindings stay immutable, so every backend matches as before (ADR 0118).
    fn mutable_rebinds(&self, pattern: &Pattern) -> Vec<Statement> {
        fn walk(p: &Pattern, marked: &std::collections::HashSet<Span>, out: &mut Vec<String>) {
            match &p.kind {
                PatKind::Bind(n) if marked.contains(&n.span) => out.push(n.text.clone()),
                PatKind::Or(alts) => alts.iter().for_each(|a| walk(a, marked, out)),
                _ => p.children().into_iter().for_each(|c| walk(c, marked, out)),
            }
        }
        if self.mutable_bindings.is_empty() {
            return vec![];
        }
        let mut texts = vec![];
        walk(pattern, &self.mutable_bindings, &mut texts);
        pattern
            .bindings()
            .into_iter()
            .filter(|n| texts.contains(&n.text))
            .map(|n| Statement::Let {
                mutable: true,
                local: false,
                name: n.clone(),
                annotation: None,
                value: Expr {
                    span: n.span,
                    kind: ExprKind::Var(n.clone()),
                },
            })
            .collect()
    }

    /// The body of an arm, loop or branch whose pattern binds `mut` names.
    fn rebind_body(&self, pattern: &Pattern, body: Expr) -> Expr {
        let lets = self.mutable_rebinds(pattern);
        if lets.is_empty() {
            return body;
        }
        Expr {
            span: body.span,
            kind: ExprKind::Block(lets, Some(Box::new(body))),
        }
    }
}

/// One link of an if or while let chain (#252).
enum ChainStep {
    Cond(Expr),
    Let(Box<(Pattern, Expr, Option<Expr>)>),
}

/// Split an assignment target such as `p.items[i].x` into its variable and
/// projections, outermost first. Anything else cannot be assigned.
fn place(mut target: Expr) -> Option<(Name, Vec<Place>)> {
    let mut path = vec![];
    loop {
        match target.kind {
            ExprKind::Var(name) => {
                path.reverse();
                return Some((name, path));
            }
            ExprKind::Field(base, field) => {
                path.push(Place::Field(field));
                target = *base;
            }
            ExprKind::Index(base, index) => {
                path.push(Place::Index(*index));
                target = *base;
            }
            _ => return None,
        }
    }
}

fn param_types(names: &[TypeParam]) -> Vec<Type> {
    names
        .iter()
        .map(|n| Type::Named(n.name.clone(), vec![]))
        .collect()
}

// A private, unspellable field makes it impossible to bypass the predicate with
// a struct literal. Both backends see ordinary, type-checked constructors.
// The public constructor follows the same Result convention as newtype.
// Record literals in user code never receive the Validated node.
fn checked_record(
    record: &Name,
    generics: &[TypeParam],
    bounds: &[(Name, Name)],
    fields: &[(Name, Type)],
    predicate: Expr,
) -> Function {
    let span = record.span;
    let named = |s: &str| Name {
        text: s.into(),
        span,
        public: false,
    };
    let expr = |kind| Expr { kind, span };
    let values = fields
        .iter()
        .map(|(field, _)| {
            (
                field.clone(),
                Expr {
                    span: field.span,
                    kind: ExprKind::Var(field.clone()),
                },
            )
        })
        .collect();
    let ok = expr(ExprKind::Call(
        named("Ok").into(),
        vec![expr(ExprKind::Validated(
            Callee {
                name: record.clone(),
                type_args: param_types(generics),
            },
            values,
        ))],
    ));
    let message = expr(ExprKind::Lit(Literal::String(
        format!("{} invariant failed", record.text).into(),
    )));
    let err = expr(ExprKind::Call(named("Err").into(), vec![message]));
    let mut name = record.clone();
    name.text.push_str("@try_from");
    let result = Type::Named(
        named("Result"),
        vec![
            Type::Named(record.clone(), param_types(generics)),
            Type::Named(named("String"), vec![]),
        ],
    );
    Function {
        name,
        params: fields.to_vec(),
        local_params: vec![],
        result: Some(result),
        body: expr(ExprKind::If(
            Box::new(predicate),
            Box::new(ok),
            Some(Box::new(err)),
        )),
        test: false,
        testing: None,
        ghost: false,
        lemma: false,
        asynchronous: false,
        extern_c: false,
        generator: false,
        no_alloc: false,
        effects: EffectRow::default(),
        generics: generics.to_vec(),
        // The constructor builds a literal, which requires the record's
        // bounds (ADR 0119).
        bounds: bounds.to_vec(),
        equations: vec![],
        requires: vec![],
        ensures: vec![],
        decreases: None,
    }
}

fn default_field_fn(
    record: &Name,
    generics: &[TypeParam],
    field: &Name,
    ty: &Type,
    body: Expr,
) -> Function {
    let mut name = record.clone();
    name.public = false;
    name.text = format!("{}@default${}", record.text, field.text);
    // Zero-width span at the end of the field name preserves file ownership
    // without overwriting the field's hover/definition span in LSP.
    name.span = Span {
        start: field.span.end,
        end: field.span.end,
        file: field.span.file,
    };
    Function {
        name,
        test: false,
        testing: None,
        ghost: false,
        lemma: false,
        asynchronous: false,
        extern_c: false,
        generator: false,
        // A default helper is never `@no_alloc` itself; a `@no_alloc`
        // caller rejects the struct literal that would call it (ADR 0106).
        no_alloc: false,
        generics: generics.to_vec(),
        bounds: vec![],
        equations: vec![],
        params: vec![],
        local_params: vec![],
        result: Some(ty.clone()),
        effects: EffectRow::default(),
        requires: vec![],
        ensures: vec![],
        decreases: None,
        body,
    }
}

fn newtype(name: Name, base: Type, predicate: Option<Expr>) -> (Struct, Function, Impl) {
    let span = name.span;
    let named = |s: &str| Name {
        span,
        text: s.into(),
        public: false,
    };
    let ty = |n: &Name| Type::Named(n.clone(), vec![]);
    let expr = |kind| Expr { kind, span };
    let value = || expr(ExprKind::Var(named("self")));
    let field = named("@inner");
    let record = Struct {
        affine: false,
        generics: vec![],
        bounds: vec![],
        name: name.clone(),
        fields: vec![(field.clone(), base.clone())],
        csv_names: Default::default(),
        json: Default::default(),
        defaults: Default::default(),
        serde: None,
        serde_fields: Default::default(),
        cli: Default::default(),
        bitfield: None,
    };
    let wrapped = expr(ExprKind::Validated(
        name.clone().into(),
        vec![(field.clone(), value())],
    ));
    let make = |method: Name, param: Type, result: Type, body: Expr| Function {
        name: method,
        params: vec![(named("self"), param)],
        local_params: vec![],
        result: Some(result),
        body,
        test: false,
        testing: None,
        ghost: false,
        lemma: false,
        effects: EffectRow::default(),
        asynchronous: false,
        extern_c: false,
        generator: false,
        no_alloc: false,
        generics: vec![],
        bounds: vec![],
        equations: vec![],
        requires: vec![],
        ensures: vec![],
        decreases: None,
    };
    let constructor = if let Some(predicate) = predicate {
        let mut ctor = name.clone();
        ctor.text.push_str("@try_from");
        let result = Type::Named(named("Result"), vec![ty(&name), ty(&named("String"))]);
        let ok = expr(ExprKind::Call(named("Ok").into(), vec![wrapped]));
        let err = expr(ExprKind::Call(
            named("Err").into(),
            vec![expr(ExprKind::Lit(Literal::String(
                format!("{} refinement failed", name.text).into(),
            )))],
        ));
        make(
            ctor,
            base.clone(),
            result,
            expr(ExprKind::If(
                Box::new(predicate),
                Box::new(ok),
                Some(Box::new(err)),
            )),
        )
    } else {
        make(name.clone(), base.clone(), ty(&name), wrapped)
    };
    let mut getter = named("value");
    getter.public = name.public;
    let get = make(
        getter,
        ty(&name),
        base,
        expr(ExprKind::Field(Box::new(value()), field)),
    );
    (
        record,
        constructor,
        Impl {
            generics: vec![],
            bounds: vec![],
            interface: None,
            interface_args: vec![],
            associated: vec![],
            target: name,
            methods: vec![get],
            derived: false,
        },
    )
}

// Foreign calls use the same async Result convention as C.abs. The
// declaration spells the C return type; the wrapper supplies host errors.
fn c_import(mut decl: Prototype) -> Fallible<Function> {
    let span = decl.name.span;
    if !decl.effects.labels.contains("Unsafe")
        || decl
            .effects
            .labels
            .iter()
            .any(|e| !matches!(e.as_str(), "Unsafe" | "Async"))
        || decl.effects.tail.is_some()
    {
        return Err(Diagnostic::new(
            "SHK-E001",
            span,
            "extern C requires effects { Unsafe }",
        ));
    }
    let Some(result) = decl.result else {
        return Err(Diagnostic::new(
            "SHK-T002",
            span,
            "extern C requires a return type",
        ));
    };
    decl.effects.labels.insert("Async".into());
    let name = |text: &str| Name {
        text: text.into(),
        span,
        public: false,
    };
    Ok(Function {
        name: decl.name,
        test: false,
        testing: None,
        ghost: false,
        lemma: false,
        asynchronous: true,
        extern_c: true,
        generator: false,
        no_alloc: false,
        generics: vec![],
        bounds: vec![],
        equations: vec![],
        params: decl.params,
        local_params: vec![],
        result: Some(Type::Named(
            name("Result"),
            vec![result, Type::Named(name("String"), vec![])],
        )),
        effects: decl.effects,
        requires: vec![],
        ensures: vec![],
        decreases: None,
        body: Expr {
            span,
            kind: ExprKind::Lit(Literal::Unit),
        },
    })
}

/// 1-based line and column (in Unicode scalars) of a byte offset.
fn line_column(source: &str, offset: usize) -> (usize, usize) {
    let before = &source[..offset.min(source.len())];
    let line = before.matches('\n').count() + 1;
    let start = before.rfind('\n').map_or(0, |i| i + 1);
    (line, before[start..].chars().count() + 1)
}

/// `Int.MIN`, `U8.MAX` and the other integer limits, as written at an end
/// of a range pattern (ADR 0118).
fn integer_limit(name: &str) -> Option<Literal> {
    let (ty, end) = name.split_once('.')?;
    match (ty, end) {
        ("Int" | "I64", "MIN") => Some(Literal::Int(i64::MIN)),
        ("Int" | "I64", "MAX") => Some(Literal::Int(i64::MAX)),
        _ => Width::named(ty)?
            .limit(end)
            .map(|x| Literal::Fixed(Box::new(x))),
    }
}

#[cfg(test)]
mod tests {
    use super::{IMPLICIT_MODULES, RESERVED, frameless, implicit_member};

    /// Whether `source` writes `alias.member` for an implicit module.
    fn names_namespace(source: &str, alias: &str) -> bool {
        crate::lexer::lex_with_file(source, 0, None)
            .is_ok_and(|tokens| super::namespace_site(&tokens, source, alias).is_some())
    }

    #[test]
    fn implicit_modules_name_their_members_and_frames() {
        for &(alias, path, members) in IMPLICIT_MODULES {
            let source = crate::standard_module(path).expect("bundled module");
            for member in members {
                let linked = format!("{}::{member}", path.replace('.', "::"));
                assert_eq!(implicit_member(&linked), Some((alias, *member)));
                assert!(frameless(&linked));
                assert!(
                    source.contains(&format!("pub fn {member}(")),
                    "{path}.{member}"
                );
            }
            assert!(!names_namespace(source, alias), "{path} names itself");
        }
        assert_eq!(implicit_member("std::webformatx::encode"), None);
        assert!(!frameless("std::url::encode"));
        assert!(!frameless("@::encode"));
        assert!(names_namespace(
            "fn f() { WebFormat.encode(s) }",
            "WebFormat"
        ));
        assert!(!names_namespace(
            "// WebFormat.encode\nfn f() { \"WebFormat.x\" }",
            "WebFormat"
        ));
        assert!(!names_namespace(
            "struct WebFormat {}\nfn f() { WebFormat.new() }",
            "WebFormat"
        ));
        assert!(!names_namespace("fn f() { a.WebFormat.b }", "WebFormat"));
    }

    #[test]
    fn reserved_keywords_are_strictly_sorted_for_binary_search() {
        for pair in RESERVED.windows(2) {
            assert!(
                pair[0] < pair[1],
                "RESERVED must stay strictly sorted: {:?} >= {:?}",
                pair[0],
                pair[1]
            );
        }
    }
}

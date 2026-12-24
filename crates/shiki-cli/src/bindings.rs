//! Names that the frozen Stage 0 frontend (ADR 0310) binds differently from
//! Stage 2 (`compiler/parser.shiki`). Rewrite them at the shared host package
//! boundary to a spelling that both frontends bind alike.
use super::rewrite::Rewrite;
use crate::origin::{self, Origin};
use shiki_syntax::{Kind, Token};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;

/// The prefix of the aliases that this pass adds. `shiki lint` counts a name
/// after such an alias as a use of the selected import.
pub const ALIAS: &str = "__shiki_import_";

// The namespaces of built-in functions that are not reserved type names.
// `compiler/parser.shiki` has the same list as `builtin_owner`.
const NAMESPACES: &[&str] = &[
    "Ai",
    "Atomic",
    "BigFloat",
    "BigInt",
    "BinaryHeap",
    "Bytes",
    "C",
    "Calendar",
    "Cell",
    "Channel",
    "Cli",
    "Clock",
    "Cnn",
    "Compress",
    "Console",
    "Crypto",
    "Csv",
    "Db",
    "Decimal",
    "Deque",
    "Digest",
    "Dns",
    "Eis",
    "EnumMap",
    "EnumSet",
    "Env",
    "EventStore",
    "Fs",
    "Gc",
    "Hash",
    "Http",
    "Http2",
    "Http3",
    "Https",
    "Interval",
    "Io",
    "Json",
    "Linear",
    "Mutex",
    "Plot",
    "Process",
    "Random",
    "Raster",
    "Rational",
    "Regex",
    "Rpc",
    "Safetensors",
    "SciFormat",
    "Semaphore",
    "Serial",
    "Signal",
    "Smtp",
    "Soa",
    "SortedMap",
    "SortedSet",
    "Sql",
    "Sys",
    "Task",
    "Tcp",
    "Toml",
    "Udp",
    "Uuid",
    "WebRtc",
    "WebSocket",
    "Wit",
    "Yaml",
];

// Stage 0 reads these as built-in even where a local has the same name.
const ALWAYS_BUILTIN: &[&str] = &[
    "Ai",
    "C",
    "Calendar",
    "Cli",
    "Clock",
    "EventStore",
    "Fs",
    "Http",
    "Process",
    "Raster",
    "Rpc",
    "Serial",
    "Sql",
    "Task",
    "Tcp",
    "WebSocket",
    "Wit",
];

/// Whether `source` declares `effect name`.
pub fn declares_effect(source: &str, name: &str) -> bool {
    source.contains("effect")
        && source.contains(name)
        && words(shiki_syntax::lex_recovering(source).0)
            .windows(2)
            .any(|w| w[0].text(source) == "effect" && w[1].text(source) == name)
}

/// Returns a module's source and the package that its own imports are
/// relative to. `P` is the package of the module that imports it.
type Open<'a, P> = dyn Fn(P, &str) -> Option<(P, &'a str)> + 'a;

/// Find the declaration of an effect that `module` exports under `name`,
/// also through `pub import`.
pub fn exports_effect<'a, P: Copy>(
    open: &Open<'a, P>,
    package: P,
    module: &str,
    name: &str,
) -> bool {
    let (mut package, mut module) = (package, module.to_owned());
    // The linker rejects import cycles and deeper chains.
    for _ in 0..64 {
        let Some((next, source)) = open(package, &module) else {
            return false;
        };
        if declares_effect(source, name) {
            return true;
        }
        let Some(import) = crate::imports::parse_imports(source)
            .unwrap_or_default()
            .into_iter()
            .find(|i| i.names.iter().any(|n| n.public && n.text == name))
        else {
            return false;
        };
        (package, module) = (next, import.path);
    }
    false
}

fn words(tokens: Vec<Token>) -> Vec<Token> {
    tokens
        .into_iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
        .collect()
}

/// The comment before the declarations of `declare_effects`.
pub const DECLARED: &str = "// shiki: imported effects";

/// The frozen parser rejects a selected effect in `effects { Ask }`, because
/// it does not know that `Ask` is one. Return `source` with a declaration
/// of each such name at its end, for a caller that only needs the syntax.
pub fn declare_effects(source: &str) -> Option<String> {
    if !source.contains("import") || !source.contains("effects") {
        return None;
    }
    let imports = crate::imports::parse_imports(source).ok()?;
    let input = Input::new(source)?;
    let mut names = BTreeSet::new();
    for i in input.labels() {
        let name = input.word(i);
        if !shiki_syntax::EFFECTS.contains(&name)
            && imports
                .iter()
                .any(|import| import.names.iter().any(|n| n.text == name))
        {
            names.insert(name);
        }
    }
    if names.is_empty() {
        return None;
    }
    let mut out = format!("{}\n{DECLARED}\n", source.trim_end());
    for name in names {
        out.push_str(&format!("effect {name}() -> Unit\n"));
    }
    Some(out)
}

/// Write the aliases of `adapt` out of a message, as the user wrote them.
pub fn user_names(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut rest = message;
    while let Some(at) = rest.find(ALIAS) {
        out.push_str(&rest[..at]);
        rest =
            rest[at + ALIAS.len()..].trim_start_matches(|c: char| c == '_' || c.is_ascii_digit());
        rest = rest
            .strip_prefix("::")
            .or(rest.strip_prefix('.'))
            .unwrap_or(rest);
    }
    out + rest
}

/// `effect` tells whether a module exports an effect with a name.
pub fn adapt(
    source: &mut String,
    rewrite: &mut Rewrite,
    effect: impl Fn(&str, &str) -> bool,
) -> Origin {
    let selective = source.contains("import") && source.contains('{');
    if !selective && !source.contains('_') {
        return Origin::same(source);
    }
    let Some(mut input) = Input::new(source) else {
        return Origin::same(source);
    };
    if selective {
        input.imports(effect);
    }
    input.parameters();
    let mut edits = input.edits;
    edits.sort_by_key(|(range, _)| range.start);
    let pieces: Vec<_> = edits
        .iter()
        .map(|(range, text)| (range.start, range.end, text.clone()))
        .collect();
    let origin = origin::apply(source, &pieces).1;
    rewrite.apply(source, edits);
    origin
}

struct Input<'a> {
    source: &'a str,
    tokens: Vec<Token>,
    close: HashMap<usize, usize>,
    open: HashMap<usize, usize>,
    edits: Vec<(Range<usize>, String)>,
}

/// The tokens where a name means a parameter or local, or a type parameter.
struct Hidden {
    name: usize,
    scope: Range<usize>,
    value: bool,
}

impl<'a> Input<'a> {
    fn word(&self, i: usize) -> &'a str {
        self.tokens.get(i).map_or("", |t| t.text(self.source))
    }

    fn new(source: &'a str) -> Option<Self> {
        let mut input = Input {
            source,
            tokens: words(shiki_syntax::lex(source).ok()?),
            close: HashMap::new(),
            open: HashMap::new(),
            edits: vec![],
        };
        input.pair().then_some(input)
    }

    // The unqualified labels of effect rows. A row variable after `|` is
    // not a label.
    fn labels(&self) -> BTreeSet<usize> {
        let mut out = BTreeSet::new();
        for i in 0..self.tokens.len() {
            if self.word(i) == "effects" && self.word(i + 1) == "{" {
                out.extend(
                    (i + 2..self.close[&(i + 1)])
                        .take_while(|&j| self.word(j) != "|")
                        .filter(|&j| {
                            self.tokens[j].kind == Kind::Ident
                                && self.word(j - 1) != "."
                                && self.word(j + 1) != "."
                        }),
                );
            }
        }
        out
    }

    fn pair(&mut self) -> bool {
        let mut stack = vec![];
        for i in 0..self.tokens.len() {
            match self.word(i) {
                "(" | "[" | "{" => stack.push(i),
                ")" | "]" | "}" => {
                    let Some(open) = stack.pop() else {
                        return false;
                    };
                    self.close.insert(open, i);
                    self.open.insert(i, open);
                }
                _ => (),
            }
        }
        stack.is_empty()
    }

    fn insert(&mut self, at: usize, text: String) {
        self.edits.push((at..at, text));
    }

    // Stage 0 reads `Cell.new(1)` as a built-in and `effects { Ask }` as an
    // unknown label even if `import geo.{Cell, Ask}` selects the name (#690,
    // #692). The qualified spelling has no such conflict, so qualify these
    // uses with an alias that no module can already use.
    fn imports(&mut self, effect: impl Fn(&str, &str) -> bool) {
        let Ok(imports) = crate::imports::parse_imports(self.source) else {
            return;
        };
        let mut selected = HashMap::new();
        let mut ends = BTreeMap::new();
        for (i, import) in imports.iter().enumerate() {
            let Some(last) = import.names.last() else {
                continue;
            };
            ends.insert(i, last.span.end);
            for n in &import.names {
                selected.insert(n.text.as_str(), (i, import.path.as_str()));
            }
        }
        if selected.is_empty() {
            return;
        }
        let mut prefix = ALIAS.to_owned();
        while self.source.contains(&prefix) {
            prefix.push('_');
        }
        let mut used = BTreeSet::new();
        let mut hidden = None;
        let labels = self.labels();
        for i in 0..self.tokens.len() {
            let Some(&(import, path)) = selected.get(self.word(i)) else {
                continue;
            };
            if self.tokens[i].kind != Kind::Ident || i == 0 || self.word(i - 1) == "." {
                continue;
            }
            let name = self.word(i);
            let label = labels.contains(&i);
            let conflict = if label {
                !shiki_syntax::EFFECTS.contains(&name) && effect(path, name)
            } else {
                NAMESPACES.contains(&name) && !path.starts_with("std.") && self.is_call(i + 1)
            };
            if conflict && !label {
                let hidden =
                    hidden.get_or_insert_with(|| self.hidden(|name| selected.contains_key(name)));
                let local = hidden
                    .iter()
                    .rfind(|h| h.scope.contains(&i) && self.word(h.name) == name);
                if let Some(local) = local {
                    if local.value && ALWAYS_BUILTIN.contains(&name) {
                        let span = self.tokens[i].span;
                        self.insert(span.start, "(".into());
                        self.insert(span.end, ")".into());
                    }
                    continue;
                }
            }
            if conflict {
                used.insert(import);
                self.insert(self.tokens[i].span.start, format!("{prefix}{import}."));
            }
        }
        for import in used {
            let close = self
                .tokens
                .iter()
                .position(|t| t.span.start >= ends[&import] && t.text(self.source) == "}");
            if let Some(close) = close {
                let path = &imports[import].path;
                self.insert(
                    self.tokens[close].span.end,
                    format!("; import {path} as {prefix}{import}"),
                );
            }
        }
    }

    // `.new(...)` or `[Int].new(...)`. Variants (`.On(1)`) have no conflict,
    // and a pattern cannot qualify them twice.
    fn is_call(&self, mut i: usize) -> bool {
        if self.word(i) == "[" {
            i = self.close[&i] + 1;
        }
        self.word(i) == "."
            && self.word(i + 1).starts_with(|c: char| c.is_lowercase())
            && matches!(self.word(i + 2), "(" | "[")
    }

    // Stage 0 binds `_` like any other parameter, so a second one is a
    // duplicate (#697). Give each of them a name of its own. The body still
    // cannot refer to `_`, because then no parameter has that name. The new
    // name is too long for a "did you mean" hint about `_`.
    fn parameters(&mut self) {
        let mut next = 1;
        for i in 0..self.tokens.len() {
            let keyword = self.word(i);
            if keyword == "use"
                && let Some(arrow) = self.arrow(i)
            {
                let items = self.items(i + 1, arrow);
                self.ignore(items, &mut next);
            }
            if !matches!(keyword, "fn" | "effect") {
                continue;
            }
            let named = self.word(i + 1) != "(";
            let mut open = i + 1 + usize::from(named);
            if self.word(open) == "[" {
                open = self.close[&open] + 1;
            }
            if self.word(open) != "(" || !named && !self.is_closure(i, self.close[&open]) {
                continue;
            }
            let items = self.items(open + 1, self.close[&open]);
            self.ignore(items, &mut next);
        }
    }

    // The first token of each part of a list, without `mut` or `local`.
    fn items(&self, mut i: usize, end: usize) -> Vec<usize> {
        let mut items = vec![];
        let mut first = true;
        while i < end {
            let modifier = matches!(self.word(i), "mut" | "local")
                && !matches!(self.word(i + 1), ":" | "," | ")");
            if first && !modifier {
                items.push(i);
                first = false;
            }
            first |= self.word(i) == ",";
            i = self.after(i);
        }
        items
    }

    fn ignore(&mut self, items: Vec<usize>, next: &mut usize) {
        let ignored: Vec<_> = items
            .into_iter()
            .filter(|&i| self.word(i) == "_" && matches!(self.word(i + 1), ":" | "," | ")"))
            .collect();
        if ignored.len() < 2 {
            return;
        }
        for i in ignored {
            while self.source.contains(&format!("_ignored{next}")) {
                *next += 1;
            }
            let span = self.tokens[i].span;
            self.edits
                .push((span.start..span.end, format!("_ignored{next}")));
            *next += 1;
        }
    }

    // The token after `i`, or after the group that it opens.
    fn after(&self, i: usize) -> usize {
        self.close.get(&i).map_or(i, |&end| end) + 1
    }

    fn find(&self, mut i: usize, stops: &[&str]) -> Option<usize> {
        while i < self.tokens.len() && !matches!(self.word(i), ")" | "]" | "}") {
            if stops.contains(&self.word(i)) {
                return Some(i);
            }
            i = self.after(i);
        }
        None
    }

    fn new_line(&self, i: usize) -> bool {
        self.source[self.tokens[i - 1].span.end..self.tokens[i].span.start].contains('\n')
    }

    // The `<-` of `use a, b <- call()`.
    fn arrow(&self, at: usize) -> Option<usize> {
        let arrow = self.find(at + 1, &["<", "=", ";"])?;
        (self.word(arrow) == "<"
            && self.word(arrow + 1) == "-"
            && !(at + 1..=arrow).any(|i| self.new_line(i)))
        .then_some(arrow)
    }

    // The end of the expression that starts at `i`. A line break ends it,
    // except after an operator, and before `else` and `.name` as in the
    // parser's `continuation_ahead`.
    fn expression_end(&self, mut i: usize) -> usize {
        let start = i;
        while i < self.tokens.len() && !matches!(self.word(i), ")" | "]" | "}" | "," | ";") {
            let continues = |i: usize| {
                let last = self.word(i - 1);
                self.word(i) == "else"
                    || self.word(i) == "." && self.is_member(i + 1)
                    || matches!(last, "is" | "in") && i - 1 > start && self.word(i - 2) != "."
                    || last == "?" && self.is_coalesce(i - 2)
                    || self.tokens[i - 1].kind == Kind::Symbol
                        && !matches!(last, ")" | "]" | "}" | "?")
            };
            if i > start && self.new_line(i) && !continues(i) {
                break;
            }
            i = self.after(i);
        }
        i
    }

    // Whether `i` is the `name` or `0` of `.name` on a line of its own. An
    // uppercase name starts a pattern there.
    fn is_member(&self, i: usize) -> bool {
        self.tokens.get(i).is_some_and(|t| match t.kind {
            Kind::Int => true,
            Kind::Ident => !self.word(i).starts_with(char::is_uppercase),
            _ => false,
        })
    }

    // Whether `a ?? b` has its operator at `i`. `a??` tries twice instead.
    fn is_coalesce(&self, i: usize) -> bool {
        self.word(i) == "?"
            && self.tokens[i].span.end == self.tokens[i + 1].span.start
            && self.tokens[i - 1].span.end < self.tokens[i].span.start
    }

    // The end of the innermost group around `i`.
    fn block_end(&self, mut i: usize) -> usize {
        while i < self.tokens.len() && !matches!(self.word(i), ")" | "]" | "}") {
            i = self.after(i);
        }
        i
    }

    // The body of a function, after its result type, effects and contracts.
    // `if` and `match` in a contract have braces of their own.
    fn body(&self, mut i: usize) -> Option<usize> {
        let mut inner = 0u32;
        while i < self.tokens.len() {
            match self.word(i) {
                "{" if inner == 0 => return Some(i),
                "{" => inner -= 1,
                "effects" | "match" | "if" | "else" if self.word(i + 1) != "if" => inner += 1,
                "fn" | "struct" | "enum" | "impl" | "trait" | ";" | ")" | "]" | "}" | "=" => {
                    return None;
                }
                "->" if self.word(i + 1) == "fn" => i += 1,
                _ => (),
            }
            i = self.after(i);
        }
        None
    }

    // Where parameters, locals and type parameters hide the selected names.
    // An uppercase name in a pattern is a variant, unless `mut`, `@` or `..`
    // binds it. The scopes are those of `linked_node` in the resolver.
    fn hidden(&self, name: impl Fn(&str) -> bool) -> Vec<Hidden> {
        let mut out: Vec<Hidden> = vec![];
        let mut bind = |names: Vec<usize>, scope: Range<usize>, value: bool| {
            out.extend(names.into_iter().map(|name| Hidden {
                name,
                scope: scope.clone(),
                value,
            }));
        };
        let pattern = |start: usize, end: usize| -> Vec<usize> {
            (start..end)
                .filter(|&i| {
                    name(self.word(i))
                        && (self.word(i + 1) == "@" || matches!(self.word(i - 1), "mut" | ".."))
                })
                .collect()
        };
        let list = |start: usize, end: usize| -> Vec<usize> {
            let plain = self.items(start, end).into_iter().filter(|&i| {
                name(self.word(i)) && matches!(self.word(i + 1), ":" | "," | ")" | "=" | "]")
            });
            plain.chain(pattern(start, end)).collect()
        };
        for i in 0..self.tokens.len() {
            match self.word(i) {
                "fn" | "macro" => {
                    let mut open = i + 1 + usize::from(self.word(i + 1) != "(");
                    let mut types = vec![];
                    if self.word(open) == "[" {
                        types = list(open + 1, self.close[&open]);
                        open = self.close[&open] + 1;
                    }
                    if self.word(open) == "("
                        && let Some(body) = self.body(self.close[&open] + 1)
                    {
                        let close = self.close[&open];
                        bind(types, open..self.close[&body], false);
                        bind(list(open + 1, close), close..self.close[&body], true);
                    }
                }
                "impl" | "trait" => {
                    let open = i + 1 + usize::from(self.word(i) == "trait");
                    if self.word(open) == "["
                        && let Some(body) = self.find(open, &["{"])
                    {
                        let types = list(open + 1, self.close[&open]);
                        bind(types, open..self.close[&body], false);
                    }
                }
                // `if let P = v && c {`, and `while let`.
                "let" if i > 0 && matches!(self.word(i - 1), "if" | "while" | "&&") => {
                    if let Some(equal) = self.find(i, &["="])
                        && let Some(start) = self.find(equal, &["&&", "{"])
                        && let Some(body) = self.find(start, &["{"])
                    {
                        bind(pattern(i + 1, equal), start..self.close[&body], true);
                    }
                }
                "let" => {
                    if let Some(equal) = self.find(i, &["="]) {
                        let end = self.expression_end(equal + 1);
                        bind(list(i + 1, equal), end..self.block_end(end), true);
                    }
                }
                "for" => {
                    if let Some(keyword) = self.find(i, &["in", "{"])
                        && self.word(keyword) == "in"
                        && let Some(body) = self.find(keyword, &["{"])
                    {
                        bind(pattern(i + 1, keyword), body..self.close[&body], true);
                    }
                }
                "use" => {
                    if let Some(arrow) = self.arrow(i) {
                        let end = self.expression_end(arrow + 2);
                        bind(list(i + 1, arrow), end..self.block_end(end), true);
                    }
                }
                "forall" | "exists" if self.word(i + 2) == ":" => {
                    let end = self.expression_end(i + 3);
                    bind(list(i + 1, i + 2), i + 3..end, true);
                }
                "=>" if i > 0 => {
                    let mut start = i;
                    while start > 0 {
                        let last = start - 1;
                        let joined = self.word(last) == "|" || self.word(start) == "|";
                        if matches!(self.word(last), "{" | "(" | "[" | ",")
                            || start < i && self.new_line(start) && !joined
                        {
                            break;
                        }
                        start = self.open.get(&last).copied().unwrap_or(last);
                    }
                    let guard = self.find(start, &["if", "=>"]).unwrap_or(i);
                    let end = self.expression_end(i + 1);
                    bind(pattern(start, guard), guard..end, true);
                }
                _ => (),
            }
        }
        out
    }

    // A function type has no body. Leave it alone, so that the message for
    // `fn(_, _) -> Int` still names the type that was written.
    fn is_closure(&self, at: usize, close: usize) -> bool {
        if at > 0 && self.word(at - 1) == "->" {
            return false;
        }
        let mut i = close + 1;
        loop {
            match self.word(i) {
                "{" => return true,
                "effects" if self.word(i + 1) == "{" => i = self.close[&(i + 1)] + 1,
                "" | "=" | "," | ";" | ":" | ")" | "]" | "}" => return false,
                "(" | "[" => i = self.close[&i] + 1,
                _ => i += 1,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapted(source: &str) -> String {
        let mut out = source.to_owned();
        adapt(&mut out, &mut Rewrite::default(), |module, name| {
            module == "geo" && name == "Ask"
        });
        out
    }

    #[test]
    fn selected_names_are_qualified_only_where_stage0_misreads_them() {
        assert_eq!(
            adapted(
                "import geo.{Ask, Cell, Point}\nfn f(c: Cell) -> Cell effects { Ask, State } {\n  Ask(1)\n  Point.new(1)\n  Cell[Int].new(2)\n  Cell.new(1) // Cell.new(1)\n}\n"
            ),
            "import geo.{Ask, Cell, Point}; import geo as __shiki_import_0\nfn f(c: Cell) -> Cell effects { __shiki_import_0.Ask, State } {\n  Ask(1)\n  Point.new(1)\n  __shiki_import_0.Cell[Int].new(2)\n  __shiki_import_0.Cell.new(1) // Cell.new(1)\n}\n"
        );
        for same in [
            "import std.data.{Cell}\nfn f() { Cell.new(1) }\n",
            "import geo\nfn f() { geo.Cell.new(1); Cell.new(1) }\n",
            "import geo.{Task}\nfn f(t: Task) { match t { Task.On(x) => x } }\n",
            "import geo.{Point}\nfn f() effects { Point } {}\n",
            "import geo.{Ask}\nfn f(g: fn() -> Int effects { State | Ask }) {}\n",
        ] {
            assert_eq!(adapted(same), same);
        }
    }

    #[test]
    fn names_of_locals_stay_unqualified() {
        // `!` marks the uses that must name the import.
        for code in [
            "fn f(Cell: Array[Int]) -> Int { Cell.len() }\nfn g() { !Cell.len() }",
            "fn f(x: Int, mut Cell: Array[Int]) -> Int requires Cell.len() > 1 { Cell.len() }",
            "fn f() -> Int requires match 1 { _ => true } { let Cell = [1]\n Cell.len() }",
            "fn f() { let g = fn(Cell) { Cell.len() }\n !Cell.len() }",
            "fn f() { let g: fn(Cell) -> Int = h\n !Cell.len() }",
            "fn f() { let Cell = [!Cell.len()]; Cell.len() }",
            "fn f() { let mut Cell: Array[Int] =\n [!Cell.len(),\n !Cell.len()]\n Cell.len() }",
            // One line and several lines have the same scopes.
            "fn f() { let Cell = [0].push(!Cell.new(1).n)\n Cell.len() }",
            "fn f() { let Cell = [0]\n .push(!Cell.new(1).n)\n Cell.len() }",
            "fn f() { let Cell = [0]\n\n // .\n .push(!Cell.new(1).n)\n .push(!Cell.new(2).n)\n Cell.len() }",
            "fn f() { let Cell = (1, x)\n .0 + !Cell.new(1).n\n Cell.len() }",
            "fn f() { let Cell = x ?? !Cell.new(1).n\n Cell.len() }",
            "fn f() { let Cell = x ??\n !Cell.new(1).n\n Cell.len() }",
            "fn f() { let Cell = x??\n Cell.len() }",
            "fn f() { let Cell = x in [!Cell.len()]\n Cell.len() }",
            "fn f() { let Cell = x in\n [!Cell.len()]\n Cell.len() }",
            "fn f() { let Cell = x +\n !Cell.len()\n Cell.len() }",
            "fn f() { let Cell = if x { !Cell.len() }\n else { !Cell.len() }\n Cell.len() }",
            "fn f() {\n use Cell: Array[Int] <- g(1)\n .h(!Cell.len())\n Cell.len()\n}",
            "fn f() { { let Cell = [1]\n Cell.len() }\n !Cell.len() }",
            "fn f() { let (x, mut Cell) = y\n Cell.len() }",
            "fn f() { for mut Cell in [!Cell.len()] { Cell.len() }\n !Cell.len() }",
            "fn f() { match !Cell.len() { Cell @ 1 if Cell.len() > 0 => Cell.len(), _ => !Cell.len() } }",
            "fn f() { match x {\n Cell @ (1 | 2)\n | Cell @ 3 => {\n Cell.len()\n }\n [.. Cell] => Cell.len()\n _ => !Cell.len()\n } }",
            "fn f() { match x { Some(Cell) => !Cell.len() } }",
            "fn f() { if let Some(mut Cell) = !Cell.len() && Cell.len() > 1 { Cell.len() } else { !Cell.len() } }",
            "fn f() { while let Cell @ 1 = !Cell.len() { Cell.len() }\n !Cell.len() }",
            "fn f() {\n use Cell: Array[Int] <- g(!Cell.len())\n Cell.len()\n}",
            "fn f() { assert forall Cell: Int :: Cell.len() == 1\n !Cell.len() }",
            "impl[Cell: Default] P[Cell] { fn f() { Cell.make() } }\nfn f() { !Cell.make() }",
            "trait T { fn f(Cell: Int)\n fn g() { !Cell.len() } }",
            "fn f[Cell: Make](x: Cell) -> Cell { Cell.make() }",
            "import a.{Task}\nfn f(Task: Array[Int]) { (Task).len()\n fn(x) { (Task).len() } }",
        ] {
            let source = format!("import geo.{{Cell}}\n{}", code.replace(['!'], ""));
            let source = source.replace("(Task).", "Task.");
            let alias = if code.contains('!') {
                "; import geo as __shiki_import_0"
            } else {
                ""
            };
            assert_eq!(
                adapted(&source),
                format!(
                    "import geo.{{Cell}}{alias}\n{}",
                    code.replace('!', "__shiki_import_0.")
                ),
            );
        }
    }

    #[test]
    fn messages_have_no_alias() {
        assert_eq!(
            user_names("duplicate effect '__shiki_import_0::Ask' of __shiki_import__12.Cell"),
            "duplicate effect 'Ask' of Cell"
        );
        assert_eq!(user_names("é"), "é");
    }

    #[test]
    fn repeated_ignored_parameters_get_unused_names() {
        assert_eq!(
            adapted("fn f(_: Int, x: Int, _: Int) { fn(_, mut _) { _ignored1 } }"),
            "fn f(_ignored2: Int, x: Int, _ignored3: Int) { fn(_ignored4, mut _ignored5) { _ignored1 } }"
        );
        assert_eq!(
            adapted("fn f() {\n  use _: Int, _: fn(_, _) -> Int, x <- g(_, 1)\n  x\n}"),
            "fn f() {\n  use _ignored1: Int, _ignored2: fn(_, _) -> Int, x <- g(_, 1)\n  x\n}"
        );
        for same in [
            "fn f(_: Int) { fn(_) { fn(_) { 1 } } }",
            "fn f(g: fn(_, _) -> Int) -> fn(_, _) -> Int { g }",
            "fn f() { let (_, _) = (1, 2) }",
            "fn f() { use _: Int, x <- g(_)\n 1 }",
            "fn f() { use _: Int, (_, _): P <- g(_)\n 1 }",
            "fn f(use: Int) { use < -1 }",
        ] {
            assert_eq!(adapted(same), same);
        }
    }

    #[test]
    fn effects_are_found_through_reexports() {
        let open = |_: (), module: &str| match module {
            "a" => Some(((), "pub effect Ask() -> Int")),
            "b" => Some(((), "pub import a.{Ask}\nimport a.{Tell}")),
            _ => None,
        };
        assert!(exports_effect(&open, (), "b", "Ask"));
        assert!(!exports_effect(&open, (), "b", "Tell"));
        assert!(!exports_effect(&open, (), "c", "Ask"));
    }
}

//! Names that the frozen Stage 0 frontend (ADR 0310) binds differently from
//! Stage 2 (`compiler/parser.shiki`). Rewrite them at the shared host package
//! boundary to a spelling that both frontends bind alike.
use shiki_syntax::{Kind, Span, Token};
use std::collections::{BTreeMap, BTreeSet, HashMap};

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

/// `effect` tells whether a module exports an effect with a name.
pub fn adapt(source: &mut String, effect: impl Fn(&str, &str) -> bool) {
    let selective = source.contains("import") && source.contains('{');
    if !selective && !source.contains('_') {
        return;
    }
    let Ok(tokens) = shiki_syntax::lex(source) else {
        return;
    };
    let mut input = Input {
        source,
        tokens: words(tokens),
        close: HashMap::new(),
        edits: vec![],
    };
    if !input.pair() {
        return;
    }
    if selective {
        input.imports(effect);
    }
    input.parameters();
    let mut edits = input.edits;
    if edits.is_empty() {
        return;
    }
    edits.sort_by_key(|(span, _)| span.start);
    let mut out = String::with_capacity(source.len() + edits.len() * 20);
    let mut last = 0;
    for (span, text) in edits {
        out.push_str(&source[last..span.start]);
        out.push_str(&text);
        last = span.end;
    }
    out.push_str(&source[last..]);
    *source = out;
}

struct Input<'a> {
    source: &'a str,
    tokens: Vec<Token>,
    close: HashMap<usize, usize>,
    edits: Vec<(Span, String)>,
}

impl<'a> Input<'a> {
    fn word(&self, i: usize) -> &'a str {
        self.tokens.get(i).map_or("", |t| t.text(self.source))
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
                }
                _ => (),
            }
        }
        stack.is_empty()
    }

    fn insert(&mut self, at: usize, text: String) {
        let at = Span {
            start: at,
            end: at,
            ..self.tokens[0].span
        };
        self.edits.push((at, text));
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
        let mut row_end = 0;
        for i in 0..self.tokens.len() {
            if self.word(i) == "effects" && self.word(i + 1) == "{" {
                // A row variable after `|` is not a label.
                let end = self.close[&(i + 1)];
                row_end = (i + 2..end).find(|&j| self.word(j) == "|").unwrap_or(end);
            }
            let Some(&(import, path)) = selected.get(self.word(i)) else {
                continue;
            };
            if self.tokens[i].kind != Kind::Ident || i == 0 || self.word(i - 1) == "." {
                continue;
            }
            let name = self.word(i);
            let conflict = if i < row_end {
                self.word(i + 1) != "."
                    && !shiki_syntax::EFFECTS.contains(&name)
                    && effect(path, name)
            } else {
                NAMESPACES.contains(&name) && !path.starts_with("std.") && self.is_call(i + 1)
            };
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
            let mut ignored = vec![];
            let mut j = open + 1;
            while j < self.close[&open] {
                let first = matches!(self.word(j - 1), "(" | "," | "mut" | "local");
                if self.word(j) == "_" && first && matches!(self.word(j + 1), ":" | "," | ")") {
                    ignored.push(self.tokens[j].span);
                }
                j = self.close.get(&j).map_or(j, |&end| end) + 1;
            }
            if ignored.len() < 2 {
                continue;
            }
            for span in ignored {
                while self.source.contains(&format!("_ignored{next}")) {
                    next += 1;
                }
                self.edits.push((span, format!("_ignored{next}")));
                next += 1;
            }
        }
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
        adapt(&mut out, |module, name| module == "geo" && name == "Ask");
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
    fn repeated_ignored_parameters_get_unused_names() {
        assert_eq!(
            adapted("fn f(_: Int, x: Int, _: Int) { fn(_, mut _) { _ignored1 } }"),
            "fn f(_ignored2: Int, x: Int, _ignored3: Int) { fn(_ignored4, mut _ignored5) { _ignored1 } }"
        );
        for same in [
            "fn f(_: Int) { fn(_) { fn(_) { 1 } } }",
            "fn f(g: fn(_, _) -> Int) -> fn(_, _) -> Int { g }",
            "fn f() { let (_, _) = (1, 2) }",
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

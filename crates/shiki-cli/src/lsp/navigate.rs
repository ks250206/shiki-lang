//! Definition, references and hover for every named item (ADR 0130).
//!
//! The checker resolves locals, functions, methods and the fields it
//! types. Types, constants (folded while parsing), enum variants and trait
//! method signatures have no resolved uses, so they resolve by spelling:
//! the identifier tokens that name the item where an item can be written.
use super::*;
use shiki_interpreter::Checked;
use shiki_syntax::{Name, Token};
use std::collections::HashMap;

/// What a declaration declares.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Item {
    Type,
    Const,
    Variant,
    Field,
    TraitMethod,
    Function,
}

pub(super) struct Decl {
    pub span: Span,
    pub item: Item,
    /// The declaring type of a variant, field or trait method, as spelled.
    pub owner: Option<String>,
}

/// The identifier tokens of a source, without trivia.
pub(super) fn words(text: &str) -> Vec<Token> {
    lex(text)
        .unwrap_or_default()
        .into_iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline | Kind::Eof))
        .collect()
}

/// The identifier at `cursor`: the one containing it, else the one that
/// ends right before it (`add(base|, 22)` is on `base`).
pub(super) fn ident_at(text: &str, cursor: usize) -> Option<Token> {
    let tokens = words(text);
    let containing = tokens
        .iter()
        .find(|t| t.kind == Kind::Ident && t.span.start <= cursor && cursor < t.span.end);
    containing
        .or_else(|| {
            tokens
                .iter()
                .find(|t| t.kind == Kind::Ident && t.span.end == cursor)
        })
        .copied()
}

/// The cursor moved onto the identifier that ends right before it, so that
/// every query treats `name|` as `name`.
pub(super) fn normalize(text: &str, cursor: usize) -> usize {
    ident_at(text, cursor).map_or(cursor, |t| t.span.start.max(cursor.min(t.span.end - 1)))
}

pub(super) struct Index<'a> {
    pub loaded: &'a Loaded,
    files: &'a Sources,
    pub program: &'a Program,
    pub checked: Option<&'a Checked<'a>>,
    pub decls: Vec<Decl>,
    /// Per file: the import aliases and the file of the module they name.
    aliases: Vec<Vec<(String, Option<usize>)>>,
    /// Per file: the names it re-exports with `pub import` (ADR 0167) and
    /// the file of the module each comes from.
    reexports: Vec<Vec<(String, Option<usize>)>>,
    selected: Vec<Vec<(String, Option<usize>)>>,
    tokens: Vec<Vec<Token>>,
    /// The first declaration at each span, and the declarations by
    /// spelling in declaration order, so a lookup per token stays cheap in a
    /// large file (ADR 0213).
    by_span: HashMap<Span, usize>,
    by_word: HashMap<&'a str, Vec<usize>>,
}

fn spelling(files: &Sources, span: Span) -> Option<&str> {
    files.get(span.file)?.1.get(span.start..span.end)
}

impl<'a> Index<'a> {
    /// `module_file(file, import path)` is the URI of the module an import
    /// of that file names.
    pub fn new(
        loaded: &'a Loaded,
        program: &'a Program,
        checked: Option<&'a Checked<'a>>,
        module_file: &dyn Fn(usize, &str) -> Option<String>,
    ) -> Self {
        let files = &loaded.files;
        let mut decls = vec![];
        let real = |n: &Name| !n.span.is_synthetic() && n.span.start < n.span.end;
        let owner = |n: &Name| spelling(files, n.span).map(str::to_owned);
        for s in &program.structs {
            if real(&s.name) {
                decls.push(Decl {
                    span: s.name.span,
                    item: Item::Type,
                    owner: None,
                });
                for (field, _) in s.fields.iter().filter(|(f, _)| real(f)) {
                    decls.push(Decl {
                        span: field.span,
                        item: Item::Field,
                        owner: owner(&s.name),
                    });
                }
            }
        }
        for e in program.enums.iter().filter(|e| real(&e.name)) {
            decls.push(Decl {
                span: e.name.span,
                item: Item::Type,
                owner: None,
            });
            for (variant, _) in e.variants.iter().filter(|(v, _)| real(v)) {
                decls.push(Decl {
                    span: variant.span,
                    item: Item::Variant,
                    owner: owner(&e.name),
                });
            }
        }
        for t in program.declared_traits().filter(|t| real(&t.name)) {
            decls.push(Decl {
                span: t.name.span,
                item: Item::Type,
                owner: None,
            });
            for m in t.methods.iter().filter(|m| real(&m.name)) {
                decls.push(Decl {
                    span: m.name.span,
                    item: Item::TraitMethod,
                    owner: owner(&t.name),
                });
            }
        }
        for a in program.aliases.iter().filter(|a| real(&a.name)) {
            decls.push(Decl {
                span: a.name.span,
                item: Item::Type,
                owner: None,
            });
        }
        for c in program.consts.iter().filter(|c| real(&c.name)) {
            decls.push(Decl {
                span: c.name.span,
                item: Item::Const,
                owner: None,
            });
        }
        for f in program.functions.iter().filter(|f| real(&f.name)) {
            decls.push(Decl {
                span: f.name.span,
                item: Item::Function,
                owner: None,
            });
        }
        for i in &program.impls {
            for f in i.methods.iter().filter(|f| real(&f.name)) {
                decls.push(Decl {
                    span: f.name.span,
                    item: Item::Function,
                    owner: spelling(files, i.target.span).map(str::to_owned),
                });
            }
        }
        // Standard modules are large and never edited: leave their uses out.
        let editable = |uri: &str| !uri.starts_with("shiki-source:");
        // Each token carries the file it is in, so that a use in a module
        // is not taken for a position in the open document.
        let tokens = files
            .iter()
            .enumerate()
            .map(|(file, (uri, text))| {
                if !editable(uri) {
                    return vec![];
                }
                let mut tokens = words(text);
                for t in &mut tokens {
                    t.span.file = file;
                }
                tokens
            })
            .collect();
        let mut aliases = vec![];
        let mut reexports = vec![];
        let mut selected = vec![];
        for (file, (_, text)) in files.iter().enumerate() {
            let mut own = vec![];
            let mut public = vec![];
            let mut names = vec![];
            for i in crate::imports::parse_imports(text).unwrap_or_default() {
                let target = module_file(file, &i.path)
                    .and_then(|uri| files.iter().position(|(u, _)| *u == uri));
                names.extend(i.names.iter().map(|n| (n.text.clone(), target)));
                public.extend(
                    i.names
                        .iter()
                        .filter(|n| n.public)
                        .map(|n| (n.text.clone(), target)),
                );
                own.push((i.alias.text, target));
            }
            aliases.push(own);
            reexports.push(public);
            selected.push(names);
        }
        let mut by_span = HashMap::new();
        let mut by_word = HashMap::<&str, Vec<usize>>::new();
        for (i, d) in decls.iter().enumerate() {
            by_span.entry(d.span).or_insert(i);
            if let Some(word) = spelling(files, d.span) {
                by_word.entry(word).or_default().push(i);
            }
        }
        Self {
            loaded,
            files,
            program,
            checked,
            decls,
            aliases,
            reexports,
            selected,
            tokens,
            by_span,
            by_word,
        }
    }

    pub(super) fn decl(&self, span: Span) -> Option<&Decl> {
        self.by_span.get(&span).map(|&i| &self.decls[i])
    }

    /// The declarations spelled `word`, in declaration order.
    fn spelled(&self, word: &str) -> impl Iterator<Item = &Decl> {
        let found = self.by_word.get(word).map_or(&[][..], Vec::as_slice);
        found.iter().map(|&i| &self.decls[i])
    }

    fn text(&self, file: usize) -> &str {
        &self.files[file].1
    }

    /// The declarations of `item` kinds spelled `word`, this file's first.
    fn named(&self, file: usize, word: &str, items: &[Item]) -> Vec<&Decl> {
        let mut found: Vec<&Decl> = self
            .spelled(word)
            .filter(|d| items.contains(&d.item))
            .collect();
        found.sort_by_key(|d| d.span.file != file);
        found
    }

    /// Resolve the identifier token `at` of `file`'s token list to the
    /// declaration it names.
    fn resolve_token(&self, file: usize, at: usize) -> Option<Span> {
        let tokens = &self.tokens[file];
        let text = self.text(file);
        let token = tokens[at];
        let word = token.text(text);
        if self.decl(token.span).is_some() {
            return Some(token.span);
        }
        if let Some(checked) = self.checked
            && let Some(decl) = checked.definition(token.span)
        {
            return Some(self.program.origin(decl));
        }
        let symbol = |i: Option<usize>| {
            i.and_then(|i| tokens.get(i))
                .filter(|t| t.kind == Kind::Symbol)
                .map(|t| t.text(text))
        };
        let before = at.checked_sub(1);
        let qualified = symbol(before) == Some(".");
        let found = if qualified {
            self.member(file, at)
        } else if symbol(Some(at + 1)) == Some(":")
            && matches!(symbol(before), Some("{" | "," | "("))
        {
            // A field label (`P { x: 1 }`, `fn f(x: Int)`) is not an item use.
            None
        } else {
            self.unqualified(file, word)
        };
        found.or_else(|| {
            // A qualified call such as `Ctl.from_bits` or `math.double`
            // resolves as a whole.
            let (site, decl, _) = self.checked?.symbol_at(file, token.span.start)?;
            let decl =
                decl.filter(|_| site.start <= token.span.start && token.span.end <= site.end)?;
            Some(self.program.origin(decl))
        })
    }

    /// `name` after `qualifier.`: an item of an imported module
    /// (`geo.Point`), a variant (`Shape.Circle`) or an associated function.
    fn member(&self, file: usize, at: usize) -> Option<Span> {
        let tokens = &self.tokens[file];
        let text = self.text(file);
        let word = tokens[at].text(text);
        let qualifier = at
            .checked_sub(2)
            .map(|i| tokens[i])
            .filter(|t| t.kind == Kind::Ident)?;
        let q = qualifier.text(text);
        if let Some((_, target)) = self.aliases[file].iter().find(|(a, _)| a == q) {
            return self.exported((*target)?, word);
        }
        let declared = self.resolve_token(file, at - 2)?;
        let owner = spelling(self.files, declared)?;
        // Two modules can declare types of one spelling: a member declared
        // in the resolved type's own file comes first.
        self.spelled(word)
            .filter(|d| {
                matches!(d.item, Item::Variant | Item::Function)
                    && d.owner.as_deref() == Some(owner)
            })
            .min_by_key(|d| d.span.file != declared.file)
            .map(|d| d.span)
    }

    /// The item `word` of the module in file `target`: declared there, or
    /// re-exported from another module (ADR 0167), through a chain of
    /// re-exports.
    fn exported(&self, mut target: usize, word: &str) -> Option<Span> {
        for _ in 0..64 {
            let declared = self
                .named(target, word, &[Item::Type, Item::Const, Item::Function])
                .into_iter()
                .find(|d| d.span.file == target);
            if let Some(d) = declared {
                return Some(d.span);
            }
            target = self.reexports[target]
                .iter()
                .find(|(name, _)| name == word)?
                .1?;
        }
        None
    }

    /// A type or constant by its spelling, this file's first; a variant
    /// written alone in a pattern when it is unique; and, without the
    /// checker, a top-level function.
    fn unqualified(&self, file: usize, word: &str) -> Option<Span> {
        if let Some((_, Some(target))) = self.selected[file].iter().find(|(name, _)| name == word) {
            return self.exported(*target, word);
        }
        if let Some(d) = self.named(file, word, &[Item::Type, Item::Const]).first() {
            return Some(d.span);
        }
        let variants = self.named(file, word, &[Item::Variant]);
        if variants.len() == 1 {
            return Some(variants[0].span);
        }
        if self.checked.is_none() {
            return self
                .named(file, word, &[Item::Function])
                .into_iter()
                .find(|d| d.owner.is_none())
                .map(|d| d.span);
        }
        None
    }

    /// The token of `file` at `cursor` and the declaration it names.
    pub fn resolve(&self, file: usize, cursor: usize) -> Option<(Span, Span)> {
        let tokens = &self.tokens[file];
        // The tokens are in source order: skip those that end before the
        // cursor (ADR 0213).
        let from = tokens.partition_point(|t| t.span.end <= cursor);
        let at = from
            + tokens[from..]
                .iter()
                .take_while(|t| t.span.start <= cursor)
                .position(|t| t.kind == Kind::Ident && cursor < t.span.end)?;
        let decl = self.resolve_token(file, at)?;
        Some((tokens[at].span, decl))
    }

    /// Every use of `decl` in the editable sources, without the declaration.
    pub fn uses(&self, decl: Span) -> Vec<Span> {
        let mut sites: Vec<Span> = vec![];
        let word = spelling(self.files, decl).unwrap_or("");
        for (file, tokens) in self.tokens.iter().enumerate() {
            for (at, token) in tokens.iter().enumerate() {
                if token.span != decl
                    && token.kind == Kind::Ident
                    && token.text(self.text(file)) == word
                    && self.resolve_token(file, at) == Some(decl)
                {
                    sites.push(token.span);
                }
            }
        }
        if let Some(checked) = self.checked {
            sites.extend(
                checked
                    .references(decl)
                    .into_iter()
                    .map(|s| self.program.origin(s)),
            );
            // A trait method is implemented and called through its impls.
            if self.decl(decl).is_some_and(|d| d.item == Item::TraitMethod) {
                let owner = self.decl(decl).and_then(|d| d.owner.clone());
                for i in &self.program.impls {
                    let implements = i
                        .interface
                        .as_ref()
                        .is_some_and(|t| spelling(self.files, t.span) == owner.as_deref());
                    for m in i
                        .methods
                        .iter()
                        .filter(|m| implements && spelling(self.files, m.name.span) == Some(word))
                    {
                        sites.push(m.name.span);
                        sites.extend(checked.references(m.name.span));
                    }
                }
            }
        }
        sites.retain(|s| *s != decl && !s.is_synthetic());
        sites.sort_unstable();
        sites.dedup();
        // The checker reports a qualified use (`geo.double`) as a whole and
        // the tokens find its name: keep only the innermost of nested sites.
        let all = sites.clone();
        sites.retain(|s| {
            !all.iter()
                .any(|t| t != s && t.file == s.file && s.start <= t.start && t.end <= s.end)
        });
        sites
    }

    /// The declaration as written: the line of `decl` up to its body.
    pub fn signature(&self, decl: Span) -> String {
        let Some(at) = self.loaded.written(decl) else {
            return String::new();
        };
        let source = self.loaded.text(decl.file);
        let start = source[..at.start].rfind('\n').map_or(0, |i| i + 1);
        let line = source[start..].lines().next().unwrap_or("");
        let head = match self.decl(decl).map(|d| d.item) {
            // `x: Int,` and `Circle(Int),` stand alone.
            Some(Item::Field | Item::Variant) => {
                let from = at.start - start;
                let rest = &line[from..];
                let mut depth = 0i32;
                let end = rest
                    .char_indices()
                    .find(|&(_, c)| {
                        match c {
                            '(' | '[' | '{' => depth += 1,
                            ')' | ']' | '}' => depth -= 1,
                            _ => {}
                        }
                        depth < 0 || (depth == 0 && c == ',')
                    })
                    .map_or(rest.len(), |(i, _)| i);
                let field = rest[..end].trim();
                return match self.decl(decl).and_then(|d| d.owner.as_deref()) {
                    Some(owner) => format!("{owner}.{field}"),
                    None => field.to_owned(),
                };
            }
            _ => line.split_once('{').map_or(line, |(head, _)| head),
        };
        head.trim().to_owned()
    }

    /// `///` comments above the declaration and, for a function, its
    /// contracts, as Markdown paragraphs.
    pub fn documentation(&self, decl: Span) -> String {
        let Some(at) = self.loaded.written(decl) else {
            return String::new();
        };
        let source = self.loaded.text(decl.file);
        // A field or variant has `///` lines of its own only on a line of
        // its own; above the type's line they document the type (ADR 0133).
        let member = self
            .decl(decl)
            .is_some_and(|d| matches!(d.item, Item::Field | Item::Variant));
        let mut parts = comments(source, at.start, member);
        let function = self
            .program
            .functions
            .iter()
            .chain(self.program.impls.iter().flat_map(|i| &i.methods))
            .find(|f| f.name.span == decl);
        if let Some(f) = function {
            let clause = |kind: &str, e: &shiki_syntax::Expr| {
                let text = self.loaded.slice(e.span);
                text.map(|text| format!("{kind} {text}"))
            };
            let clauses: Vec<String> = f
                .requires
                .iter()
                .filter_map(|e| clause("requires", e))
                .chain(f.ensures.iter().filter_map(|e| clause("ensures", e)))
                .chain(f.decreases.iter().filter_map(|e| clause("decreases", e)))
                .collect();
            if !clauses.is_empty() {
                parts.push(clauses.join("\n"));
            }
        }
        parts.join("\n\n")
    }
}

pub(super) fn comments(source: &str, start: usize, member: bool) -> Vec<String> {
    let before = source[..start].rsplit('\n').next().unwrap_or("");
    let own_line = before
        .trim()
        .strip_prefix("pub")
        .unwrap_or(before.trim())
        .trim()
        .is_empty();
    let mut lines = source[..start]
        .rsplit_once('\n')
        .map_or("", |(s, _)| s)
        .lines()
        .rev()
        .map(str::trim)
        .skip_while(|s| s.starts_with('@'))
        .map_while(|s| s.strip_prefix("///").map(str::trim))
        .collect::<Vec<_>>();
    if member && !own_line {
        lines.clear();
    }
    lines.reverse();
    let mut parts = vec![];
    if !lines.is_empty() {
        parts.push(lines.join("\n"));
    }
    parts
}

//! `Simd[T, N]` for the analysis queries (ADR 0328, #1069).
//!
//! The self-hosted checker has no `Simd` type. `shiki check` never shows it
//! one: `shiki_interpreter::simd` types and lowers the vectors first. An
//! analysis query sends the text as written, so [`View`] gives the checker
//! the same typing stub as a hidden last module and imports it where a
//! module means the vector type. Every name that only the request has ends
//! in a suffix that no module contains, so [`View::reply`] can remove it from
//! the whole answer. [`View::restore`] then maps every span back to the
//! written text and removes what belongs to the stub. Callers see neither
//! the module nor the import.
mod counts;

use super::{
    AnalysisDiagnostic, AnalysisModuleInput, AnalysisRequest, AnalysisResponse, SourceLoc,
};
use counts::Constants;
use shiki_interpreter::simd;
use shiki_syntax::{Kind, Name, Span, Token, Type};
use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap},
};

const MODULE: &str = "std.simd";
const TYPE: &str = "Simd";
/// The functions of the type.
const FUNCTIONS: [&str; 7] = [
    "iota",
    "splat",
    "load",
    "from_array",
    "select",
    "store",
    "fma",
];
/// These share their names with a method, and the stub declares them as
/// `fma_static` and `store_static`.
const STATIC: [&str; 2] = ["fma", "store"];

/// A part of a sent module that differs from the written one.
struct Edit {
    /// In the sent text.
    at: usize,
    len: usize,
    /// In the written text. Empty for inserted text.
    from: usize,
    size: usize,
}

/// The edits of one module, by position.
#[derive(Default)]
struct Edits(Vec<Edit>);

impl Edits {
    /// `source` with `parts` replaced: start, end and new text.
    fn apply(source: &str, parts: &[(usize, usize, String)]) -> (String, Self) {
        let mut out = String::with_capacity(source.len() + parts.len() * 8);
        let mut edits = Vec::with_capacity(parts.len());
        let mut last = 0;
        for (start, end, text) in parts {
            out.push_str(&source[last..*start]);
            edits.push(Edit {
                at: out.len(),
                len: text.len(),
                from: *start,
                size: end - start,
            });
            out.push_str(text);
            last = *end;
        }
        out.push_str(&source[last..]);
        (out, Self(edits))
    }

    /// The written range of `start..end` of the sent text, or `None` if
    /// nobody wrote any of it.
    fn written(&self, start: usize, end: usize) -> Option<(usize, usize)> {
        let position = |at: usize, end: bool| {
            // The last edit that begins before (an end) or at (a start) `at`.
            let after = self
                .0
                .partition_point(|e| if end { e.at < at } else { e.at <= at });
            match after.checked_sub(1).map(|i| &self.0[i]) {
                None => at,
                Some(e) if at >= e.at + e.len => at - (e.at + e.len) + e.from + e.size,
                Some(e) if end => e.from + e.size,
                Some(e) => e.from,
            }
        };
        let hidden = start < end
            && self
                .0
                .iter()
                .any(|e| e.size == 0 && e.at <= start && end <= e.at + e.len);
        if hidden {
            return None;
        }
        let from = position(start, false);
        Some((from, position(end, start < end).max(from)))
    }
}

/// A request in which `Simd` has a declaration.
pub struct View {
    request: AnalysisRequest,
    edits: Vec<Edits>,
    /// Vector types with a wrong lane type or lane count. The stub accepts
    /// any, so these errors come from here.
    lanes: Vec<AnalysisDiagnostic>,
    /// Ends every name that only the request has.
    suffix: String,
    /// The import of the type would clash with a function or a local named
    /// `Simd`. If a module has both, whatever is not the type is renamed.
    renamed: bool,
}

impl View {
    /// `None` when no module of the request uses the vector type, or one
    /// declares a type `Simd` of its own, which then keeps its meaning.
    pub fn new(request: &AnalysisRequest) -> Option<Self> {
        if !request.modules.iter().any(|m| m.source.contains(TYPE))
            || request
                .modules
                .iter()
                .any(|m| m.key.split('\0').next() == Some(MODULE))
        {
            return None;
        }
        let written = |text: &str| {
            let mut modules = request.modules.iter();
            modules.any(|m| {
                [&m.source, &m.key, &m.path]
                    .iter()
                    .any(|s| s.contains(text))
            })
        };
        let mut suffixes = (0..).map(|n| format!("__hidden{n}"));
        let suffix = suffixes.find(|s| !written(s))?;
        let mut constants = Constants::new(&request.modules);
        let uses = request
            .modules
            .iter()
            .enumerate()
            .map(|(file, m)| Uses::find(file, &m.source, &suffix, &mut constants))
            .collect::<Option<Vec<_>>>()?;
        if uses.iter().all(|u| u.import.is_none()) {
            return None;
        }
        let renamed = uses
            .iter()
            .any(|u| u.import.is_some() && !u.values.is_empty());
        let mut modules = Vec::with_capacity(request.modules.len() + 1);
        let mut edits = Vec::with_capacity(request.modules.len());
        let mut lanes = Vec::new();
        for (module, uses) in request.modules.iter().zip(uses) {
            let mut parts: Vec<_> = uses.import.into_iter().chain(uses.statics).collect();
            if renamed {
                parts.extend(uses.values);
                parts.sort();
            }
            let (source, changed) = Edits::apply(&module.source, &parts);
            modules.push(AnalysisModuleInput {
                source,
                ..module.clone()
            });
            edits.push(changed);
            lanes.extend(uses.lanes);
        }
        let mut stub = simd::STUB_SOURCE.to_owned();
        for name in STATIC {
            stub = stub.replace(&format!("{name}_static"), &format!("{name}{suffix}"));
        }
        modules.push(AnalysisModuleInput {
            key: format!("{MODULE}{suffix}"),
            path: simd::SOURCE_NAME.into(),
            source: format!("module {MODULE}{suffix}\n{stub}"),
        });
        Some(Self {
            request: AnalysisRequest {
                modules,
                ..*request
            },
            edits,
            lanes,
            suffix,
            renamed,
        })
    }

    /// What to send instead of the request of the caller.
    pub fn request(&self) -> &AnalysisRequest {
        &self.request
    }

    /// The name to look up instead of `name`.
    pub fn name<'a>(&self, name: &'a str) -> Cow<'a, str> {
        if self.renamed && name.rsplit('.').next() == Some(TYPE) {
            format!("{name}{}", self.suffix).into()
        } else {
            name.into()
        }
    }

    /// The JSON answer to [`View::request`] with the names that the user
    /// knows, wherever they are in it.
    pub fn reply<'a>(&self, raw: &'a str) -> Cow<'a, str> {
        let suffix = &self.suffix;
        if !raw.contains(suffix) {
            return raw.into();
        }
        raw.replace(&format!("std::simd{suffix}::{TYPE}"), TYPE)
            .replace(&format!("{MODULE}{suffix}.{TYPE}"), TYPE)
            .replace(suffix, "")
            .into()
    }

    /// Turn the answer to [`View::request`], read from its
    /// [`reply`](View::reply), into the answer to the request of the caller.
    pub fn restore(&self, response: &mut AnalysisResponse) {
        let stub = self.edits.len();
        if response.files.len() == stub + 1 {
            response.files.pop();
        }
        self.diagnostics(&mut response.diagnostics, None);
        if !self.lanes.is_empty() {
            // The checker can report the same type, but not the reason.
            response.diagnostics.retain(|d| {
                d.severity != "error" || !self.lanes.iter().any(|lane| lane.span == d.span)
            });
            response
                .diagnostics
                .splice(0..0, self.lanes.iter().cloned());
            response.views.clear();
            response.docs = None;
            response.lookup = None;
        }
        response.symbols.retain_mut(|s| {
            let Some(selection) = self.written(s.selection_range) else {
                return false;
            };
            let Some(range) = self.written(s.range) else {
                return false;
            };
            s.selection_range = selection;
            s.range = range;
            true
        });
        response.types.retain_mut(|t| self.place(&mut t.span));
        response.references.retain_mut(|group| {
            group.references.retain_mut(|r| self.place(r));
            self.place(&mut group.definition)
        });
        if let Some(editor) = &mut response.editor {
            editor.dependencies.truncate(stub.saturating_sub(1));
            let lists = std::iter::once(&mut editor.tokens).chain(editor.dependencies.iter_mut());
            for (tokens, edits) in lists.zip(&self.edits) {
                tokens.retain_mut(|(start, end, _)| {
                    let place = edits.written(*start, *end);
                    if let Some(place) = place {
                        (*start, *end) = place;
                    }
                    place.is_some()
                });
            }
            editor
                .facts
                .retain_mut(|f| self.place(&mut f.span) && self.place(&mut f.parent));
            editor
                .default_structs
                .retain_mut(|d| self.place(&mut d.span));
        }
        response.docs.iter_mut().for_each(documented);
        for view in &mut response.views {
            self.diagnostics(&mut view.diagnostics, Some(view.file));
            view.docs.iter_mut().for_each(documented);
        }
        if let Some(lookup) = &mut response.lookup {
            lookup.items.retain_mut(|item| {
                item.span = item.span.and_then(|s| self.written(s));
                item.module != MODULE
            });
            lookup
                .impls
                .retain_mut(|i| i.module != MODULE && self.place(&mut i.span));
            let hidden = |name: &str| {
                let rest = name.strip_prefix(MODULE);
                rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
            };
            lookup.reexports.retain(|(a, b)| !hidden(a) && !hidden(b));
        }
    }

    fn written(&self, span: SourceLoc) -> Option<SourceLoc> {
        let (start, end) = self.edits.get(span.file)?.written(span.start, span.end)?;
        Some(SourceLoc {
            file: span.file,
            start,
            end,
        })
    }

    fn place(&self, span: &mut SourceLoc) -> bool {
        let written = self.written(*span);
        if let Some(written) = written {
            *span = written;
        }
        written.is_some()
    }

    /// A view of the module `first` has that module and the entry swapped.
    fn diagnostics(&self, list: &mut Vec<AnalysisDiagnostic>, first: Option<usize>) {
        let swap = |mut span: SourceLoc| {
            if let Some(first) = first {
                if span.file == 0 {
                    span.file = first;
                } else if span.file == first {
                    span.file = 0;
                }
            }
            span
        };
        let written = |span| self.written(swap(span)).map(swap);
        list.retain_mut(|d| {
            // The checker names a function of a type with an at sign.
            for name in FUNCTIONS {
                let linked = format!("'{TYPE}@{name}'");
                if d.message.contains(&linked) {
                    d.message = d.message.replace(&linked, &format!("'{TYPE}.{name}'"));
                }
            }
            d.anchor = d.anchor.and_then(written);
            d.related.retain_mut(|r| {
                let place = written(r.span);
                r.span = place.unwrap_or(r.span);
                place.is_some()
            });
            d.suggested_fixes.retain_mut(|fix| {
                fix.edits.iter_mut().all(|edit| {
                    let place = written(edit.span);
                    edit.span = place.unwrap_or(edit.span);
                    place.is_some()
                })
            });
            let Some(span) = d.span else {
                return true;
            };
            d.span = written(span);
            // A warning about the stub or its import is about nothing the
            // user wrote. An error must not disappear.
            d.span.is_some() || d.severity == "error"
        });
    }
}

/// Without the re-exports of the stub, which a user cannot write.
fn documented(docs: &mut super::AnalysisDocs) {
    docs.reexports
        .retain(|r| r.from != MODULE && r.declared_in != MODULE);
}

/// The tokens of the code of a module, also in the fields of `f"{...}"`.
struct Source<'a> {
    text: &'a str,
    tokens: Vec<Token>,
    /// Whether each token is outside of all brackets.
    top: Vec<bool>,
}

fn tokens(text: &str) -> Source<'_> {
    let mut tokens = shiki_syntax::lex_recovering(&crate::imports::code(text)).0;
    tokens.retain(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline | Kind::Eof));
    let mut depth = 0_usize;
    let top = tokens.iter().map(|t| {
        let top = depth == 0;
        match t.text(text) {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            _ => {}
        }
        top
    });
    let top = top.collect();
    Source { text, tokens, top }
}

impl Source<'_> {
    fn word(&self, i: usize) -> &str {
        self.tokens.get(i).map_or("", |t| t.text(self.text))
    }

    fn before(&self, i: usize) -> &str {
        i.checked_sub(1).map_or("", |i| self.word(i))
    }

    fn top(&self, i: usize) -> bool {
        self.top[i]
    }
}

/// New text for a range of a module.
type Part = (usize, usize, String);

/// What `Simd` means in one module.
#[derive(Default)]
struct Uses {
    /// The import of the stub, if the module uses the type.
    import: Option<Part>,
    statics: Vec<Part>,
    /// Everything of that name that is not the type, to rename.
    values: Vec<Part>,
    lanes: Vec<AnalysisDiagnostic>,
}

impl Uses {
    /// `None` if the module declares a type `Simd`.
    fn find(file: usize, text: &str, suffix: &str, constants: &mut Constants<'_>) -> Option<Self> {
        let mut out = Self::default();
        if !text.contains(TYPE) {
            return Some(out);
        }
        let source = tokens(text);
        let tokens = &source.tokens;
        let word = |i: usize| source.word(i);
        let before = |i: usize| source.before(i);
        let list = |open: usize| Arguments::read(file, &source, open);
        let mut named: Vec<_> = (0..tokens.len()).filter(|&i| word(i) == TYPE).collect();
        // A declaration comes first: `struct Simd[T]` has brackets as well.
        // An associated type is not at the top.
        let declares = |i: usize| {
            matches!(before(i), "struct" | "enum" | "trait" | "type" | "newtype") && source.top(i)
        };
        if named.iter().any(|&i| declares(i)) {
            return None;
        }
        // The path of a module keeps its name. `import a.Simd` and `import a
        // as Simd` give every `Simd.name` the meaning of that module.
        let mut alias = named.iter().any(|&i| before(i) == "as");
        for start in 0..tokens.len() {
            if !source.top(start) || !matches!(word(start), "module" | "import") {
                continue;
            }
            let mut last = start + 1;
            while word(last + 1) == "." && word(last + 2) != "{" {
                last += 2;
            }
            named.retain(|i| !(start..=last).contains(i));
            let bound = word(start) == "import" && !matches!(word(last + 1), "as" | ".");
            if bound && word(last) == TYPE {
                let at = tokens[last].span.end;
                out.values.push((at, at, format!(" as {TYPE}{suffix}")));
                alias = true;
            }
        }
        let shaped = |i: usize| match word(i + 1) {
            "." => !alias,
            "[" => true,
            _ => false,
        };
        let (mut found, values): (Vec<_>, Vec<_>) = named
            .into_iter()
            .partition(|&i| !matches!(before(i), "." | "fn") && shaped(i));
        let mut values: BTreeSet<_> = values.into_iter().collect();
        if alias || values.iter().any(|&i| before(i) != ".") {
            // The brackets can then belong to a use of the value: `Simd[i, j]`
            // or `Simd[A, B](x)`. A type has a lane type and then a count, and
            // nothing is called on it or with it.
            found.retain(|&i| {
                let vector = match word(i + 1) {
                    "." => FUNCTIONS.contains(&word(i + 2)),
                    _ => list(i + 1).is_some_and(|a| {
                        let [Type::Named(lane, _), count, ..] = &a.types[..] else {
                            return false;
                        };
                        let count = !matches!(count, Type::Named(n, _)
                            if simd::LANE_TYPES.contains(&n.text.as_str()));
                        count
                            && !matches!(word(a.end + 1), "(" | ".")
                            && lane.text.starts_with(char::is_uppercase)
                            && constants.value(file, &lane.text).is_none()
                    }),
                };
                if !vector {
                    values.insert(i);
                }
                vector
            });
        }
        out.values.extend(values.into_iter().map(|i| {
            let span = tokens[i].span;
            (span.start, span.end, format!("{TYPE}{suffix}"))
        }));
        if found.is_empty() {
            return Some(out);
        }
        let import = format!("import {MODULE}{suffix}.{{{TYPE}}}");
        out.import = Some(if word(0) == "module" && tokens.len() > 1 {
            let mut last = 1;
            while word(last + 1) == "." && last + 2 < tokens.len() {
                last += 2;
            }
            let at = tokens[last].span.end;
            (at, at, format!("\n{import}"))
        } else {
            // A byte order mark stays first.
            let mark = '\u{feff}';
            let at = usize::from(text.starts_with(mark)) * mark.len_utf8();
            (at, at, format!("{import}\n"))
        });
        let mut seen = BTreeSet::new();
        for i in found {
            let mut open = i + 1;
            if word(open) == "." {
                let member = tokens.get(i + 2).map(|t| t.span);
                if let Some(at) = member.filter(|_| STATIC.contains(&word(i + 2))) {
                    let name = format!("{}{suffix}", word(i + 2));
                    out.statics.push((at.start, at.end, name));
                }
                open = i + 3;
            }
            if word(open) == "["
                && let Some(args) = list(open)
                && let Err(d) = args.check(file, tokens[i].span, constants)
                && seen.insert(d.span.start)
            {
                out.lanes.push(AnalysisDiagnostic {
                    code: d.code.into(),
                    severity: "error".into(),
                    message: d.message,
                    span: Some(SourceLoc {
                        file,
                        start: d.span.start,
                        end: d.span.end,
                    }),
                    related: vec![],
                    suggested_fixes: vec![],
                    anchor: None,
                    span_origin: None,
                });
            }
        }
        Some(out)
    }
}

/// The arguments in `[...]` if each is one name or number. Others, such as a
/// function type, are left to the checker.
struct Arguments {
    types: Vec<Type>,
    /// The token of the closing bracket.
    end: usize,
}

impl Arguments {
    fn read(file: usize, source: &Source<'_>, open: usize) -> Option<Self> {
        let mut types = Vec::new();
        let mut i = open + 1;
        loop {
            let token = source.tokens.get(i)?;
            let mut text = source.word(i).to_owned();
            let mut span = Span { file, ..token.span };
            types.push(match token.kind {
                Kind::Ident => {
                    while source.word(i + 1) == "." {
                        text = format!("{text}.{}", source.word(i + 2));
                        i += 2;
                        span.end = source.tokens.get(i)?.span.end;
                    }
                    let name = Name {
                        public: false,
                        text,
                        span,
                    };
                    Type::Named(name, vec![])
                }
                Kind::Int => Type::Const(text.replace('_', "").parse().ok()?, span),
                _ => return None,
            });
            i += 1;
            if source.word(i) == "," {
                i += 1;
                if source.word(i) != "]" {
                    continue;
                }
            }
            return (source.word(i) == "]").then_some(Self { types, end: i });
        }
    }

    /// The error of `Simd` at `span` with these arguments.
    fn check(
        &self,
        file: usize,
        span: Span,
        constants: &mut Constants<'_>,
    ) -> shiki_syntax::Fallible<()> {
        let mut counts = HashMap::new();
        if let [_, Type::Named(count, _)] = &self.types[..] {
            match constants.value(file, &count.text) {
                Some(n) => _ = counts.insert(count.text.as_str(), n),
                // A constant that only the checker can evaluate.
                None if count.text.contains('.') => return Ok(()),
                None => {}
            }
        }
        simd::check_lanes(span, &self.types, &counts)
    }
}

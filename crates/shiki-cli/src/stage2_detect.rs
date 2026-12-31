//! Stage A (entry) conservative lexical and syntactic detection for Stage 2
//! routing and `requires_stage2` (ADR 0389).
//!
//! All checks operate on lexed tokens (ignoring comments and string literals)
//! and parsed ASTs rather than ad-hoc substring heuristics like
//! `text.contains("dyn")`.
use shiki_syntax::{
    Expr, ExprKind, Kind, PatKind, Pattern, Place, Program, Statement, Type, TypeParam,
};
use std::collections::HashSet;
#[cfg(not(target_family = "wasm"))]
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

struct TokenView<'a> {
    kind: Kind,
    start: usize,
    end: usize,
    /// Whether it is the first token of its line.
    first: bool,
    text: &'a str,
    line: usize,
    end_line: usize,
}

fn lex_code(source: &str) -> Vec<TokenView<'_>> {
    let (tokens, _) = shiki_syntax::lex_recovering(source);
    let mut out = Vec::with_capacity(tokens.len());
    let mut first = true;
    let mut line = 0usize;
    for t in tokens {
        let text = t.text(source);
        if matches!(t.kind, Kind::Trivia | Kind::Newline | Kind::Eof) {
            first |= text.contains('\n');
            if t.kind == Kind::Newline || text.contains('\n') {
                line += text
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .count()
                    .max(usize::from(t.kind == Kind::Newline));
            }
            continue;
        }
        let start_line = line;
        if text.contains('\n') {
            line += text.bytes().filter(|&b| b == b'\n').count();
        }
        out.push(TokenView {
            kind: t.kind,
            start: t.span.start,
            end: t.span.end,
            line: start_line,
            end_line: line,
            first,
            text,
        });
        first = false;
    }
    out
}

/// The number of operations in the effect block that opens at `open`. An
/// operation has a name, unlike the function type in `-> fn() -> Int`.
fn block_operations(tokens: &[TokenView<'_>], open: usize) -> usize {
    let (mut operations, mut depth) = (0, 0usize);
    for (i, t) in tokens.iter().enumerate().skip(open) {
        match t.text {
            "{" | "(" | "[" => depth += 1,
            "}" | ")" | "]" => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            "fn" if depth == 1 && tokens.get(i + 1).is_some_and(|t| t.kind == Kind::Ident) => {
                operations += 1;
            }
            _ => {}
        }
    }
    operations
}

/// The comma-separated parts between the brackets that open at `open`, and the
/// index of the bracket that closes them.
fn bracketed<'t>(tokens: &'t [TokenView<'t>], open: usize) -> (Vec<Vec<&'t TokenView<'t>>>, usize) {
    let (mut parts, mut part, mut depth) = (Vec::new(), Vec::new(), 0usize);
    for (i, t) in tokens.iter().enumerate().skip(open) {
        if matches!(t.text, "]" | ")" | "}") {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                if !part.is_empty() {
                    parts.push(part);
                }
                return (parts, i);
            }
        }
        if t.text == "," && depth == 1 {
            parts.push(std::mem::take(&mut part));
        } else if depth > 0 {
            part.push(t);
        }
        if matches!(t.text, "[" | "(" | "{") {
            depth += 1;
        }
    }
    (parts, tokens.len())
}

fn bounded(params: &[Vec<&TokenView<'_>>]) -> bool {
    params
        .iter()
        .any(|p| p.len() > 1 && p[0].text != "const" && p[1].text == ":")
}

/// Bounds on the type parameters of a trait or of its methods, impls of a trait
/// for certain type arguments (ADR 0393), and supertraits with type arguments
/// (ADR 0395). Stage 0 rejects each of them,
/// so ordinary traits and impls never match. `at` is a `trait` or an `impl`.
fn trait_requires_stage2(tokens: &[TokenView<'_>], at: usize) -> Option<&'static str> {
    let n = tokens.len();
    let text = |i: usize| tokens.get(i).map_or("", |t| t.text);
    let ident = |i: usize| tokens.get(i).is_some_and(|t| t.kind == Kind::Ident);
    let own = text(at) == "trait";
    let mut j = if own { at + 2 } else { at + 1 };
    let mut params = Vec::new();
    if text(j) == "[" {
        let (found, close) = bracketed(tokens, j);
        params = found;
        j = close + 1;
    }
    if !own
        && params
            .iter()
            .any(|p| p.len() > 2 && p[1].text == ":" && p.iter().any(|t| t.text == "["))
    {
        return Some("generic impl bound");
    }
    if !own
        && params.iter().any(|p| {
            p.windows(2)
                .any(|w| matches!(w[0].text, ":" | "+") && w[1].text == "Codec")
        })
    {
        return Some("Codec-bound method");
    }
    if own && bounded(&params) {
        return Some("bounded trait type parameter");
    }
    if own
        && (j..n)
            .take_while(|&k| !matches!(text(k), "{" | "trait" | "impl" | "fn" | "struct" | "enum"))
            .any(|k| text(k) == "[")
    {
        return Some("supertrait with type arguments");
    }
    let mut target = false;
    while j < n && text(j) != "{" {
        if matches!(text(j), "trait" | "impl" | "fn" | "struct" | "enum") {
            return None;
        }
        if text(j) == "for" && !own {
            target = true;
            j += 1;
            while ident(j) && text(j + 1) == "." {
                j += 2;
            }
            if ident(j) {
                j += 1;
            }
            if matches!(text(j), "[" | "(") {
                let (args, close) = bracketed(tokens, j);
                let name = |p: &Vec<&TokenView<'_>>| match p.as_slice() {
                    [first, second, ..] if first.text == "const" => second.text.to_owned(),
                    [first, ..] => first.text.to_owned(),
                    [] => String::new(),
                };
                let names: Vec<_> = params.iter().map(name).collect();
                let written: Vec<_> = args
                    .iter()
                    .map(|a| {
                        if a.len() == 1 {
                            a[0].text.to_owned()
                        } else {
                            String::new()
                        }
                    })
                    .collect();
                if close < n && !written.is_empty() && written != names {
                    return Some("specialized trait impl");
                }
                j = close;
            }
        }
        if text(j) == "[" {
            j = bracketed(tokens, j).1;
        }
        j += 1;
    }
    if j >= n {
        return None;
    }
    let end = bracketed(tokens, j).1;
    let mut depth = 0usize;
    for i in j..end {
        match text(i) {
            "{" => depth += 1,
            "}" => depth = depth.saturating_sub(1),
            "fn" if depth == 1
                && ident(i + 1)
                && text(i + 2) == "["
                && bounded(&bracketed(tokens, i + 2).0) =>
            {
                if own || target {
                    return Some("bounded trait method type parameter");
                }
                if bracketed(tokens, i + 2).0.iter().any(|p| {
                    p.windows(2)
                        .any(|w| matches!(w[0].text, ":" | "+") && w[1].text == "Codec")
                }) {
                    return Some("Codec-bound method");
                }
            }
            _ => {}
        }
    }
    None
}

/// Lexical scan for constructs that definitively require Stage 2 (Phase 17
/// A–G and closed generic `dyn Generic[...]`). Ignores comments and strings.
#[cfg(test)]
pub fn lexical_requires_stage2(source: &str) -> Option<&'static str> {
    let tokens = lex_code(source);
    lexical_requires_stage2_tokens(&tokens)
}

fn lexical_requires_stage2_tokens(tokens: &[TokenView<'_>]) -> Option<&'static str> {
    let n = tokens.len();
    let mut shadowed_oneshot = false;
    let mut shadowed_must_consume = false;
    let mut depth = 0usize;
    let mut idx = 0usize;
    while idx < n {
        let w = tokens[idx].text;
        if w == "budget"
            && idx > 0
            && tokens[idx - 1].text == "@"
            && idx + 1 < n
            && tokens[idx + 1].text == "("
        {
            return Some("@budget requires Native @bench");
        }
        if w == "{" {
            depth += 1;
            idx += 1;
            continue;
        }
        if w == "}" {
            depth = depth.saturating_sub(1);
            idx += 1;
            continue;
        }
        if matches!(
            w,
            "struct" | "enum" | "type" | "newtype" | "trait" | "fn" | "const" | "effect"
        ) && idx + 1 < n
        {
            match tokens[idx + 1].text {
                "Oneshot" => shadowed_oneshot = true,
                "MustConsume" => shadowed_must_consume = true,
                _ => {}
            }
            if w == "enum" {
                let mut j = idx + 2;
                if j < n && tokens[j].text == "[" {
                    let mut bd = 0usize;
                    while j < n {
                        if tokens[j].text == "[" {
                            bd += 1;
                        } else if tokens[j].text == "]" {
                            bd = bd.saturating_sub(1);
                            if bd == 0 {
                                j += 1;
                                break;
                            }
                        }
                        j += 1;
                    }
                }
                if j < n && tokens[j].text == "{" {
                    let mut b = 0usize;
                    let mut p = 0usize;
                    let mut k = 0usize;
                    while j < n {
                        let tw = tokens[j].text;
                        match tw {
                            "{" => b += 1,
                            "}" => {
                                b = b.saturating_sub(1);
                                if b == 0 {
                                    break;
                                }
                            }
                            "(" => p += 1,
                            ")" => p = p.saturating_sub(1),
                            "[" => k += 1,
                            "]" => k = k.saturating_sub(1),
                            _ if b == 1
                                && p == 0
                                && k == 0
                                && tokens[j].kind == Kind::Ident
                                && (j == 0 || tokens[j - 1].text != "@") =>
                            {
                                match tw {
                                    "Oneshot" => shadowed_oneshot = true,
                                    "MustConsume" => shadowed_must_consume = true,
                                    _ => {}
                                }
                            }
                            _ => {}
                        }
                        j += 1;
                    }
                }
            }
        } else if depth == 0 && w == "import" && idx + 1 < n && tokens[idx + 1].kind == Kind::Ident
        {
            let mut j = idx + 1;
            let mut parts = vec![tokens[j].text];
            j += 1;
            while j + 1 < n && tokens[j].text == "." && tokens[j + 1].kind == Kind::Ident {
                parts.push(tokens[j + 1].text);
                j += 2;
            }
            if j + 1 < n && tokens[j].text == "." && tokens[j + 1].text == "{" {
                let is_std_oneshot = parts == ["std", "oneshot"];
                let mut m = j + 2;
                while m < n && tokens[m].text != "}" {
                    if !is_std_oneshot && tokens[m].kind == Kind::Ident {
                        match tokens[m].text {
                            "Oneshot" => shadowed_oneshot = true,
                            "MustConsume" => shadowed_must_consume = true,
                            _ => {}
                        }
                    }
                    m += 1;
                }
                idx = if m < n { m + 1 } else { m };
                continue;
            } else if j + 1 < n && tokens[j].text == "as" && tokens[j + 1].kind == Kind::Ident {
                match tokens[j + 1].text {
                    "Oneshot" => shadowed_oneshot = true,
                    "MustConsume" => shadowed_must_consume = true,
                    _ => {}
                }
                idx = j + 2;
                continue;
            } else if let Some(&last) = parts.last() {
                match last {
                    "Oneshot" => shadowed_oneshot = true,
                    "MustConsume" => shadowed_must_consume = true,
                    _ => {}
                }
                idx = j;
                continue;
            }
        }
        idx += 1;
    }
    let mut brace_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    for i in 0..n {
        let w = tokens[i].text;
        match w {
            "{" => brace_depth += 1,
            "}" => brace_depth = brace_depth.saturating_sub(1),
            "(" => paren_depth += 1,
            ")" => paren_depth = paren_depth.saturating_sub(1),
            "[" => bracket_depth += 1,
            "]" => bracket_depth = bracket_depth.saturating_sub(1),
            _ => {}
        }
        if w == "struct" && i + 2 < n {
            let open = if tokens[i + 2].text == "[" {
                bracketed(tokens, i + 2).1 + 1
            } else {
                i + 2
            };
            if tokens.get(open).is_some_and(|t| t.text == "{")
                && bracketed(tokens, open).0.iter().any(|field| {
                    field
                        .windows(3)
                        .any(|w| w[0].text == ":" && w[1].text == "async" && w[2].text == "fn")
                })
            {
                return Some("async callback field");
            }
        }
        if w == "attr"
            && i > 0
            && tokens[i - 1].text == "@"
            && i + 1 < n
            && tokens[i + 1].text == "("
        {
            return Some("typed derive template");
        }
        if w == "derive"
            && i > 0
            && tokens[i - 1].text == "@"
            && i + 1 < n
            && tokens[i + 1].text == "("
            && tokens[i + 2..]
                .iter()
                .take_while(|t| t.text != ")")
                .any(|t| t.text == ".")
        {
            return Some("typed derive template");
        }
        if w == "derive"
            && i + 2 < n
            && tokens[i + 1].kind == Kind::Ident
            && tokens[i + 2].text == "for"
        {
            return Some("typed derive template");
        }
        if w == "dyn" {
            let mut j = i + 1;
            if j < n && tokens[j].kind == Kind::Ident {
                j += 1;
                while j + 1 < n && tokens[j].text == "." && tokens[j + 1].kind == Kind::Ident {
                    j += 2;
                }
                if j < n && tokens[j].text == "[" {
                    return Some("generic trait object (dyn Generic[...])");
                }
            }
        }
        if matches!(w, "trait" | "impl")
            && let Some(reason) = trait_requires_stage2(tokens, i)
        {
            return Some(reason);
        }
        if w == "linear"
            && i + 1 < n
            && matches!(
                tokens[i + 1].text,
                "struct" | "enum" | "type" | "newtype" | "fn"
            )
        {
            return Some("linear type declaration");
        }
        if w == "affine" && i + 1 < n && tokens[i + 1].text == "newtype" {
            return Some("affine newtype declaration");
        }
        if w == "std" && i + 2 < n && tokens[i + 1].text == "." && tokens[i + 2].text == "oneshot" {
            return Some("standard one-shot wrapper");
        }
        if tokens[i].kind == Kind::Ident
            && ((w == "Oneshot" && !shadowed_oneshot)
                || (w == "MustConsume" && !shadowed_must_consume))
            && (i == 0 || tokens[i - 1].text != ".")
        {
            return Some("standard one-shot wrapper");
        }
        if w == "local"
            && i + 3 < n
            && tokens[i + 1].text == "once"
            && tokens[i + 2].kind == Kind::Ident
            && tokens[i + 3].text == ":"
        {
            return Some("local once callback");
        }
        // `trait Handler[effect e]` or `fn dispatch[effect e, H: Handler[e]]`.
        if w == "effect"
            && i > 0
            && i + 1 < n
            && matches!(tokens[i - 1].text, "[" | ",")
            && tokens[i + 1].kind == Kind::Ident
        {
            return Some("effect parameter");
        }
        if w == "effect" && i + 1 < n {
            let next = tokens.get(i + 2).map_or("", |t| t.text);
            // `effect group() -> Int` is an operation with an invalid name.
            if tokens[i + 1].text == "group" && next != "(" {
                return Some("effect group declaration");
            }
            if tokens[i + 1].kind == Kind::Ident && next == "[" {
                return Some("generic effect declaration");
            }
            if tokens[i + 1].kind == Kind::Ident && next == "{" {
                return Some(if block_operations(tokens, i + 2) == 1 {
                    "effect block with one operation"
                } else {
                    "effect with several operations"
                });
            }
        }
        if w == "effects"
            && i + 1 < n
            && tokens[i + 1].text == "{"
            && tokens[i + 1..]
                .iter()
                .take_while(|t| t.text != "}")
                .any(|t| t.text == "[")
        {
            return Some("generic effect");
        }
        if w == "handle" && group_handler(tokens, i) {
            return Some("effect group handler");
        }
        if brace_depth == 0
            && paren_depth == 0
            && bracket_depth == 0
            && w == "unit"
            && i + 2 < n
            && tokens[i + 1].kind == Kind::Ident
            && matches!(tokens[i + 2].text, "=" | ":")
            && tokens[i].line == tokens[i + 1].line
            && tokens[i + 1].line == tokens[i + 2].line
        {
            let head = if i >= 4
                && tokens[i - 4].text == "pub"
                && tokens[i - 3].text == "("
                && tokens[i - 2].text == "pkg"
                && tokens[i - 1].text == ")"
            {
                i - 4
            } else if i >= 1 && tokens[i - 1].text == "pub" {
                i - 1
            } else {
                i
            };
            let at_item_start = head == 0
                || tokens[head].line > tokens[head - 1].end_line
                || matches!(tokens[head - 1].text, ";" | "}");
            if at_item_start {
                return Some("user-defined SI unit");
            }
        }
        if brace_depth == 0
            && paren_depth == 0
            && bracket_depth == 0
            && w == "dimension"
            && i + 1 < n
            && tokens[i + 1].kind == Kind::Ident
            && tokens[i].line == tokens[i + 1].line
        {
            let head = if i >= 4
                && tokens[i - 4].text == "pub"
                && tokens[i - 3].text == "("
                && tokens[i - 2].text == "pkg"
                && tokens[i - 1].text == ")"
            {
                i - 4
            } else if i >= 1 && tokens[i - 1].text == "pub" {
                i - 1
            } else {
                i
            };
            let at_item_start = head == 0
                || tokens[head].line > tokens[head - 1].end_line
                || matches!(tokens[head - 1].text, ";" | "}");
            if at_item_start {
                return Some("user-defined unit dimension");
            }
        }
        if w == "affine" && i + 1 < n && tokens[i + 1].text == "struct" {
            let mut j = i + 2;
            while j < n && tokens[j].text != "{" && tokens[j].text != ";" {
                j += 1;
            }
            if j < n && tokens[j].text == "{" {
                let mut depth = 0usize;
                for tok in &tokens[j..] {
                    match tok.text {
                        "{" => depth += 1,
                        "}" => {
                            depth = depth.saturating_sub(1);
                            if depth == 0 {
                                break;
                            }
                        }
                        "invariant" if depth == 1 => {
                            return Some("affine struct with invariant");
                        }
                        _ => {}
                    }
                }
            }
        }
        if w == "Quantity"
            && i + 2 < n
            && tokens[i + 1].text == "["
            && matches!(tokens[i + 2].text, "F32" | "F16" | "BF16")
        {
            return Some("non-F64 Quantity type");
        }
    }
    nat_syntax(tokens)
}

/// Reserved words after which a `[` opens an array, not type arguments.
const ARRAY_HEADS: [&str; 13] = [
    "assert",
    "await",
    "break",
    "decreases",
    "else",
    "ensures",
    "if",
    "in",
    "invariant",
    "match",
    "requires",
    "return",
    "while",
];

/// The names one source declares, as far as `nat_syntax` needs them.
#[derive(Default)]
struct NatNames<'a> {
    /// `const N: Nat` parameters.
    params: HashSet<&'a str>,
    /// Functions, methods and types with a const parameter.
    generic: HashSet<&'a str>,
    /// Those of `generic` that are functions or methods.
    functions: HashSet<&'a str>,
    imported: HashSet<&'a str>,
    /// Module constants.
    constants: HashSet<&'a str>,
    /// Locals, function parameters and module constants.
    values: HashSet<&'a str>,
    fields: HashSet<&'a str>,
}

/// The index after the `]` that closes the `[` at `open`.
fn after_brackets(tokens: &[TokenView<'_>], open: usize) -> usize {
    let mut depth = 0usize;
    for (k, t) in tokens.iter().enumerate().skip(open) {
        match t.text {
            "[" => depth += 1,
            "]" => {
                depth -= 1;
                if depth == 0 {
                    return k + 1;
                }
            }
            _ => {}
        }
    }
    tokens.len()
}

fn nat_names<'a>(tokens: &[TokenView<'a>]) -> NatNames<'a> {
    let n = tokens.len();
    let mut names = NatNames::default();
    let mut delimiters: Vec<&str> = Vec::new();
    for i in 0..n {
        let w = tokens[i].text;
        let next = tokens.get(i + 1).map_or("", |t| t.text);
        let prev = i.checked_sub(1).map_or("", |k| tokens[k].text);
        match w {
            "[" | "{" | "(" => delimiters.push(w),
            "]" | "}" | ")" => {
                delimiters.pop();
            }
            "import" => {
                let mut j = i + 1;
                while j < n && (tokens[j].kind == Kind::Ident || tokens[j].text == ".") {
                    // Two names in a row are two items: the import has ended.
                    if tokens[j].kind == Kind::Ident {
                        if j > i + 1 && !matches!(tokens[j - 1].text, "." | "as") {
                            if tokens[j].text != "as" {
                                break;
                            }
                        } else {
                            names.imported.insert(tokens[j].text);
                        }
                    }
                    j += 1;
                }
                if j < n && tokens[j].text == "{" && tokens[j - 1].text == "." {
                    while j < n && tokens[j].text != "}" {
                        if tokens[j].kind == Kind::Ident {
                            names.imported.insert(tokens[j].text);
                        }
                        j += 1;
                    }
                }
            }
            _ => {}
        }
        if tokens[i].kind != Kind::Ident {
            continue;
        }
        // The parameters of a closure need no annotation.
        if w == "fn" && next == "(" {
            let mut j = i + 2;
            while j < n && tokens[j].text != ")" {
                if tokens[j].kind == Kind::Ident && matches!(tokens[j - 1].text, "(" | ",") {
                    names.values.insert(tokens[j].text);
                }
                j += 1;
            }
        }
        if prev == "const" && next == ":" && i >= 2 && matches!(tokens[i - 2].text, "[" | ",") {
            names.params.insert(w);
        } else if matches!(prev, "let" | "mut" | "for" | "const") {
            names.values.insert(w);
            if prev == "const" {
                names.constants.insert(w);
            }
        } else if next == ":" {
            if delimiters.last() == Some(&"(") {
                names.values.insert(w);
            } else {
                names.fields.insert(w);
            }
        }
        if next == "["
            && matches!(prev, "fn" | "struct" | "enum" | "type" | "newtype")
            && tokens[i + 1..after_brackets(tokens, i + 1)]
                .iter()
                .any(|t| t.text == "const")
        {
            names.generic.insert(w);
            if prev == "fn" {
                names.functions.insert(w);
            }
        }
    }
    names
}

/// Whether the brackets at `open` hold Nat arithmetic, and whether they hold
/// more than one argument, which no index does. Every operand must be a
/// decimal, a const parameter, a module constant or an imported name: `i + 1`
/// is an index and `m * s` a unit.
fn nat_argument(
    tokens: &[TokenView<'_>],
    open: usize,
    close: usize,
    names: &NatNames<'_>,
) -> (bool, bool) {
    let (mut found, mut several) = (false, false);
    let (mut brackets, mut parens) = (0usize, 0usize);
    let (mut operator, mut other) = (false, false);
    for k in open + 1..close {
        let t = &tokens[k];
        match t.text {
            "[" | "{" => {
                brackets += 1;
                other = true;
            }
            "]" | "}" => brackets = brackets.saturating_sub(1),
            _ if brackets > 0 => {}
            "(" => parens += 1,
            ")" => parens = parens.saturating_sub(1),
            "," if parens == 0 => {
                found |= operator && !other;
                several |= k + 2 < close;
                (operator, other) = (false, false);
            }
            "+" | "-" | "*" | "/" | "%" => {
                let left = &tokens[k - 1];
                if matches!(left.kind, Kind::Ident | Kind::Int) || left.text == ")" {
                    operator = true;
                } else {
                    other = true;
                }
            }
            "." => {}
            _ if t.kind == Kind::Int => {}
            _ if t.kind == Kind::Ident
                && (tokens[k - 1].text == "."
                    || names.params.contains(t.text)
                    || names.constants.contains(t.text)
                    || names.imported.contains(t.text)) => {}
            _ => other = true,
        }
    }
    (found || operator && !other, several)
}

/// Whether the function header whose name is at `name` has a `where` clause
/// that compares Nats. A `where` in a `newtype` declares a refinement instead.
fn has_nat_where(tokens: &[TokenView<'_>], name: usize) -> bool {
    let n = tokens.len();
    let mut depth = 0usize;
    let mut clause = false;
    let mut k = name + 1;
    while k < n {
        match tokens[k].text {
            "effects" if k + 1 < n && tokens[k + 1].text == "{" => {
                while k < n && tokens[k].text != "}" {
                    k += 1;
                }
            }
            "(" | "[" => depth += 1,
            ")" | "]" => depth = depth.saturating_sub(1),
            "{" | "}" | "newtype" | "requires" | "ensures" | "decreases" => return false,
            "fn" if k + 1 < n && tokens[k + 1].kind == Kind::Ident => return false,
            "where" if depth == 0 => clause = true,
            ":" if clause => return false,
            ">=" | ">" | "<=" | "<" | "==" | "!=" if clause => return true,
            _ => {}
        }
        k += 1;
    }
    false
}

/// Linear arithmetic on `const N: Nat` and its `where` clause (ADR 0402).
///
/// Stage 0 reads `xs[i + 1]` as an index, so arithmetic counts only where no
/// index can be: in a list of several arguments, or after the name of a type or
/// of a function with a const parameter.
fn nat_syntax(tokens: &[TokenView<'_>]) -> Option<&'static str> {
    let n = tokens.len();
    for i in 0..n {
        if tokens[i].text == "fn"
            && i + 1 < n
            && tokens[i + 1].kind == Kind::Ident
            && has_nat_where(tokens, i + 1)
        {
            return Some("const Nat where clause");
        }
    }
    let names = nat_names(tokens);
    for i in 1..n {
        let head = &tokens[i - 1];
        if tokens[i].text != "["
            || head.kind != Kind::Ident
            || head.end != tokens[i].start
            || head.text == "Quantity"
            || ARRAY_HEADS.contains(&head.text)
        {
            continue;
        }
        let after = after_brackets(tokens, i);
        let (found, several) = nat_argument(tokens, i, after - 1, &names);
        if !found {
            continue;
        }
        let name = head.text;
        let called = after < n && tokens[after].text == "(";
        let owner = if i >= 3 && tokens[i - 2].text == "." {
            tokens[i - 3].text
        } else {
            ""
        };
        let upper = name.starts_with(|c: char| c.is_ascii_uppercase());
        let certain = if several {
            true
        } else if i >= 2 && tokens[i - 2].text == "." && !upper {
            called
                && ((names.functions.contains(name) && !names.fields.contains(name))
                    || (names.imported.contains(owner) && !names.values.contains(owner)))
        } else if names.values.contains(name) {
            false
        } else if upper {
            names.generic.contains(name) || name.contains(|c: char| c.is_ascii_lowercase())
        } else {
            // A constant has an uppercase name, so this import is a function.
            names.functions.contains(name) || names.imported.contains(name)
        };
        if certain {
            return Some("const Nat arithmetic");
        }
    }
    None
}

/// Whether the `handle` at `i` is `Store[Int].handle(...)`, or
/// `Store.handle(body, { get: ... })` with named clauses (ADR 0398).
fn group_handler(tokens: &[TokenView<'_>], i: usize) -> bool {
    let text = |k: usize| tokens.get(k).map_or("", |t| t.text);
    let effect =
        |k: usize| tokens[k].kind == Kind::Ident && text(k).starts_with(|c: char| c.is_uppercase());
    if i < 2 || text(i - 1) != "." || text(i + 1) != "(" {
        return false;
    }
    if text(i - 2) == "]" {
        let mut depth = 0usize;
        for k in (0..=i - 2).rev() {
            match text(k) {
                "]" => depth += 1,
                "[" => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                return k > 0 && effect(k - 1);
            }
        }
        return false;
    }
    if !effect(i - 2) {
        return false;
    }
    let mut depth = 0usize;
    for k in i + 1..tokens.len() {
        match text(k) {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            "," if depth == 1 && text(k + 1) == "{" => {
                return tokens.get(k + 2).is_some_and(|t| t.kind == Kind::Ident)
                    && matches!(text(k + 3), ":" | ",");
            }
            _ => {}
        }
        if depth == 0 {
            break;
        }
    }
    false
}

/// Lexical scan for Stage 2-only syntax that Stage 0 cannot parse (used to
/// give a helpful diagnostic on Stage 0-only builds without misclassifying
/// ordinary syntax errors).
fn lexical_stage2_only_syntax(tokens: &[TokenView<'_>]) -> Option<&'static str> {
    let n = tokens.len();
    let mut delimiters: Vec<&str> = Vec::new();
    for i in 0..n {
        let t = &tokens[i];
        match t.text {
            "[" | "{" | "(" => delimiters.push(t.text),
            "]" | "}" | ")" => {
                delimiters.pop();
            }
            _ => {}
        }
        if t.kind == Kind::Ident
            && t.text == "f"
            && i + 1 < n
            && tokens[i + 1].kind == Kind::String
            && t.end == tokens[i + 1].start
        {
            return Some("string interpolation (f\"...\")");
        }
        if t.text == ".."
            && delimiters.last() == Some(&"[")
            && ((i > 0 && matches!(tokens[i - 1].text, "[" | ","))
                || (i + 1 < n && tokens[i + 1].text == "]"))
        {
            return Some("array spread syntax");
        }
        if t.text == ".=" {
            return Some("in-place method assignment (.=)");
        }
        if t.kind == Kind::Ident
            && t.text == "Deque"
            && i + 2 < n
            && tokens[i + 1].text == "."
            && tokens[i + 2].kind == Kind::Ident
            && tokens[i + 2].text == "from"
        {
            return Some("Deque.from");
        }
    }
    None
}

#[cfg(not(target_family = "wasm"))]
fn has_dyn_keyword(tokens: &[TokenView<'_>]) -> bool {
    tokens.iter().any(|t| t.text == "dyn")
}

#[cfg(not(target_family = "wasm"))]
fn has_deque_from(tokens: &[TokenView<'_>]) -> bool {
    tokens.windows(3).any(|w| {
        w[0].kind == Kind::Ident
            && w[0].text == "Deque"
            && w[1].text == "."
            && w[2].kind == Kind::Ident
            && w[2].text == "from"
    })
}

#[cfg(not(target_family = "wasm"))]
fn has_dynamic_decl_tokens(tokens: &[TokenView<'_>]) -> bool {
    let n = tokens.len();
    for i in 0..n {
        let t = &tokens[i];
        if t.text == "macro" || t.text == "comptime" {
            return true;
        }
        if t.text == "@" && i + 1 < n && tokens[i + 1].text == "derive" {
            return true;
        }
        if t.kind == Kind::Ident
            && t.text != "dbg"
            && i + 2 < n
            && tokens[i + 1].text == "!"
            && tokens[i + 2].text == "("
        {
            return true;
        }
    }
    false
}

#[cfg(not(target_family = "wasm"))]
fn has_map_helper_ident(tokens: &[TokenView<'_>]) -> bool {
    tokens.iter().any(|t| {
        t.kind == Kind::Ident
            && matches!(
                t.text,
                "update_or" | "__key" | "__value" | "__entry" | "__seed"
            )
    })
}

/// Only Stage 2 knows element updates of a Map (ADR 0355). Checked via lexed
/// identifiers and AST indexed assignments (never raw substrings).
#[cfg(not(target_family = "wasm"))]
fn updates_maps(tokens: &[TokenView<'_>], program: &Program) -> bool {
    if has_map_helper_ident(tokens) {
        return true;
    }
    let indexed = |e: &Expr| {
        matches!(&e.kind, ExprKind::Block(statements, _) if statements.iter().any(|s| {
            matches!(s, Statement::Assign(_, path, ..)
                if path.iter().any(|p| matches!(p, Place::Index(_))))
        }))
    };
    let defaults =
        |t: &shiki_syntax::Trait| t.defaults.iter().any(|f| f.body.any(&mut |e| indexed(e)));
    program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|i| &i.methods))
        .any(|f| f.body.any(&mut |e| indexed(e)))
        || program
            .traits
            .iter()
            .chain(&program.templates)
            .any(defaults)
}

#[cfg(not(target_family = "wasm"))]
fn has_const_generic_params(params: &[TypeParam]) -> bool {
    params.iter().any(|g| g.constant)
}

#[cfg(not(target_family = "wasm"))]
fn has_any_const_generic(program: &Program) -> bool {
    program
        .functions
        .iter()
        .any(|f| has_const_generic_params(&f.generics))
        || program
            .structs
            .iter()
            .any(|s| has_const_generic_params(&s.generics))
        || program
            .enums
            .iter()
            .any(|e| has_const_generic_params(&e.generics))
        || program
            .aliases
            .iter()
            .any(|a| has_const_generic_params(&a.generics))
        || program.traits.iter().chain(&program.templates).any(|t| {
            has_const_generic_params(&t.generics)
                || t.methods
                    .iter()
                    .any(|m| has_const_generic_params(&m.generics))
                || t.defaults
                    .iter()
                    .any(|d| has_const_generic_params(&d.generics))
        })
        || program.impls.iter().any(|i| {
            has_const_generic_params(&i.generics)
                || i.methods
                    .iter()
                    .any(|m| has_const_generic_params(&m.generics))
        })
}

fn pat_bindings<'a>(p: &'a Pattern, out: &mut HashSet<&'a str>) {
    for n in p.bindings() {
        out.insert(n.text.as_str());
    }
}

fn pat_uses_const_var<'a>(p: &'a Pattern, consts: &HashSet<&'a str>) -> bool {
    use PatKind::*;
    match &p.kind {
        Variant(n, args) => {
            (args.is_empty() && consts.contains(n.text.as_str()))
                || args.iter().any(|a| pat_uses_const_var(a, consts))
        }
        Or(alts) => alts.iter().any(|a| pat_uses_const_var(a, consts)),
        Struct(_, fields, _) => fields.iter().any(|(_, f)| pat_uses_const_var(f, consts)),
        Range(lo, hi, _) => pat_uses_const_var(lo, consts) || pat_uses_const_var(hi, consts),
        Slice(before, rest, after) => {
            before.iter().any(|p| pat_uses_const_var(p, consts))
                || rest
                    .as_deref()
                    .is_some_and(|p| pat_uses_const_var(p, consts))
                || after.iter().any(|p| pat_uses_const_var(p, consts))
        }
        StrPrefix(_, p) | At(_, p) => pat_uses_const_var(p, consts),
        Wild | Bind(_) | Lit(_) => false,
    }
}

fn expr_uses_const_var<'a>(
    e: &'a Expr,
    consts: &HashSet<&'a str>,
    shadowed: &HashSet<&'a str>,
) -> bool {
    use ExprKind::*;
    match &e.kind {
        Var(n) => consts.contains(n.text.as_str()) && !shadowed.contains(n.text.as_str()),
        Block(stmts, tail) => {
            let mut inner = shadowed.clone();
            for s in stmts {
                match s {
                    Statement::Assert(v) | Statement::Discard(v) => {
                        if expr_uses_const_var(v, consts, &inner) {
                            return true;
                        }
                    }
                    Statement::Let { name, value, .. } => {
                        if expr_uses_const_var(value, consts, &inner) {
                            return true;
                        }
                        inner.insert(name.text.as_str());
                    }
                    Statement::Bind(pat, _, value) => {
                        if expr_uses_const_var(value, consts, &inner) {
                            return true;
                        }
                        pat_bindings(pat, &mut inner);
                    }
                    Statement::Assign(target, path, _, value) => {
                        if consts.contains(target.text.as_str())
                            && !inner.contains(target.text.as_str())
                        {
                            return true;
                        }
                        for step in path {
                            if let Place::Index(idx) = step
                                && expr_uses_const_var(idx, consts, &inner)
                            {
                                return true;
                            }
                        }
                        if expr_uses_const_var(value, consts, &inner) {
                            return true;
                        }
                    }
                }
            }
            tail.as_deref()
                .is_some_and(|t| expr_uses_const_var(t, consts, &inner))
        }
        Closure(c) => {
            let mut inner = shadowed.clone();
            for (p, _) in &c.params {
                inner.insert(p.text.as_str());
            }
            expr_uses_const_var(&c.body, consts, &inner)
        }
        Match(v, arms) => {
            if expr_uses_const_var(v, consts, shadowed) {
                return true;
            }
            arms.iter().any(|arm| {
                if pat_uses_const_var(&arm.pattern, consts) {
                    return true;
                }
                let mut inner = shadowed.clone();
                pat_bindings(&arm.pattern, &mut inner);
                arm.guard
                    .as_ref()
                    .is_some_and(|g| expr_uses_const_var(g, consts, &inner))
                    || expr_uses_const_var(&arm.body, consts, &inner)
            })
        }
        For(pat, iter, spec, body) => {
            if expr_uses_const_var(iter, consts, shadowed) {
                return true;
            }
            let mut inner = shadowed.clone();
            pat_bindings(pat, &mut inner);
            spec.invariants
                .iter()
                .any(|inv| expr_uses_const_var(inv, consts, &inner))
                || spec
                    .decreases
                    .as_ref()
                    .is_some_and(|d| expr_uses_const_var(d, consts, &inner))
                || expr_uses_const_var(body, consts, &inner)
        }
        While(cond, spec, body) => {
            expr_uses_const_var(cond, consts, shadowed)
                || spec
                    .invariants
                    .iter()
                    .any(|inv| expr_uses_const_var(inv, consts, shadowed))
                || spec
                    .decreases
                    .as_ref()
                    .is_some_and(|d| expr_uses_const_var(d, consts, shadowed))
                || expr_uses_const_var(body, consts, shadowed)
        }
        If(c, y, n) => {
            expr_uses_const_var(c, consts, shadowed)
                || expr_uses_const_var(y, consts, shadowed)
                || n.as_deref()
                    .is_some_and(|e| expr_uses_const_var(e, consts, shadowed))
        }
        Struct(_, fields) | Validated(_, fields) | DefaultStruct(_, fields) => fields
            .iter()
            .any(|(_, v)| expr_uses_const_var(v, consts, shadowed)),
        Update(_, fields, base) => {
            fields
                .iter()
                .any(|(_, v)| expr_uses_const_var(v, consts, shadowed))
                || expr_uses_const_var(base, consts, shadowed)
        }
        Call(_, args) | Array(args) => args
            .iter()
            .any(|a| expr_uses_const_var(a, consts, shadowed)),
        Method(v, _, args) | Apply(v, args) => {
            expr_uses_const_var(v, consts, shadowed)
                || args
                    .iter()
                    .any(|a| expr_uses_const_var(a, consts, shadowed))
        }
        Index(x, y) | Binary(_, x, y) => {
            expr_uses_const_var(x, consts, shadowed) || expr_uses_const_var(y, consts, shadowed)
        }
        Quantifier(_, name, _, body) => {
            let mut inner = shadowed.clone();
            inner.insert(name.text.as_str());
            expr_uses_const_var(body, consts, &inner)
        }
        Construct(_, x, _)
        | Unary(_, x)
        | Field(x, _)
        | Try(x)
        | Return(Some(x))
        | Break(_, Some(x)) => expr_uses_const_var(x, consts, shadowed),
        Break(_, None) | Continue(_) | Lit(_) | Return(None) => false,
    }
}

fn fn_uses_const_var(f: &shiki_syntax::Function, outer: &[TypeParam]) -> bool {
    let consts: HashSet<&str> = outer
        .iter()
        .chain(&f.generics)
        .filter(|g| g.constant)
        .map(|g| g.name.text.as_str())
        .collect();
    if consts.is_empty() {
        return false;
    }
    let mut shadowed: HashSet<&str> = HashSet::new();
    for (p, _) in &f.params {
        shadowed.insert(p.text.as_str());
    }
    if f.requires
        .iter()
        .chain(&f.decreases)
        .any(|e| expr_uses_const_var(e, &consts, &shadowed))
    {
        return true;
    }
    let mut post_shadowed = shadowed.clone();
    post_shadowed.insert("result");
    if f.ensures
        .iter()
        .any(|e| expr_uses_const_var(e, &consts, &post_shadowed))
    {
        return true;
    }
    expr_uses_const_var(&f.body, &consts, &shadowed)
}

fn type_has_non_f64_quantity(ty: &Type) -> bool {
    match ty {
        Type::Named(n, args) => {
            if n.text == "Quantity"
                && args.len() == 2
                && matches!(&args[0], Type::Named(s, a) if a.is_empty() && matches!(s.text.as_str(), "F32" | "F16" | "BF16"))
            {
                return true;
            }
            args.iter().any(type_has_non_f64_quantity)
        }
        Type::Function(ps, r, _) => {
            ps.iter().any(type_has_non_f64_quantity) || type_has_non_f64_quantity(r)
        }
        Type::Tensor(_, dims, _) => dims.iter().any(type_has_non_f64_quantity),
        _ => false,
    }
}

fn type_mentions_param(ty: &Type, params: &HashSet<&str>) -> bool {
    match ty {
        Type::Named(n, args) => {
            (args.is_empty() && params.contains(n.text.as_str()))
                || args.iter().any(|a| type_mentions_param(a, params))
        }
        Type::Function(ps, r, _) => {
            ps.iter().any(|p| type_mentions_param(p, params)) || type_mentions_param(r, params)
        }
        Type::Tensor(_, dims, _) => dims.iter().any(|d| type_mentions_param(d, params)),
        Type::Projection(n) => n
            .text
            .split('.')
            .next()
            .is_some_and(|base| params.contains(base)),
        _ => false,
    }
}

fn fn_uses_generic_trait_bound(f: &shiki_syntax::Function, outer: &[TypeParam]) -> bool {
    if f.equations.is_empty() {
        return false;
    }
    let params: HashSet<&str> = outer
        .iter()
        .chain(&f.generics)
        .map(|g| g.name.text.as_str())
        .collect();
    if params.is_empty() {
        return false;
    }
    // Positional type arguments of non-operator generic trait bounds (e.g.
    // `X: Conv[T]`, `X: From[T]`) are encoded as `@0`, `@1`, ... equations in
    // `shiki-syntax`. Established Edition 2026 operator bounds (`Add`, `Sub`,
    // `Mul`, `Div`, `Rem`) and associated-type equalities (`Output = T`,
    // `Item = T`) are NOT Stage 2-required (ADR 0149, ADR 0161, ADR 0389).
    f.equations.iter().any(|eq| {
        eq.item.text.starts_with('@')
            && !matches!(
                eq.interface.text.as_str(),
                "Add" | "Sub" | "Mul" | "Div" | "Rem"
            )
            && type_mentions_param(&eq.ty, &params)
    })
}

fn type_mentions_affine(ty: &Type, affines: &HashSet<&str>) -> bool {
    match ty {
        Type::Named(n, args) => {
            let short = n.text.rsplit(['.', ':']).next().unwrap_or(n.text.as_str());
            if affines.contains(n.text.as_str()) || affines.contains(short) {
                return true;
            }
            args.iter().any(|a| type_mentions_affine(a, affines))
        }
        Type::Function(ps, r, _) => {
            ps.iter().any(|p| type_mentions_affine(p, affines)) || type_mentions_affine(r, affines)
        }
        Type::Tensor(_, dims, _) => dims.iter().any(|d| type_mentions_affine(d, affines)),
        _ => false,
    }
}

fn collect_affine_names<'a>(program: &'a Program, out: &mut HashSet<&'a str>) {
    for s in &program.structs {
        if s.affine {
            out.insert(s.name.text.as_str());
        }
    }
    for e in &program.enums {
        if e.affine {
            out.insert(e.name.text.as_str());
        }
    }
}

fn params_have_local_affine(
    params: &[(shiki_syntax::Name, Type)],
    is_local: impl Fn(usize) -> bool,
    affines: &HashSet<&str>,
    self_affine: bool,
) -> bool {
    if affines.is_empty() && !self_affine {
        return false;
    }
    for (idx, (name, ty)) in params.iter().enumerate() {
        if !is_local(idx) {
            continue;
        }
        if self_affine && name.text == "self" {
            return true;
        }
        if self_affine
            && let Type::Named(n, _) = ty
            && n.text == "Self"
        {
            return true;
        }
        if type_mentions_affine(ty, affines) {
            return true;
        }
    }
    false
}

fn program_has_local_affine(program: &Program, affines: &HashSet<&str>) -> bool {
    if affines.is_empty() {
        return false;
    }
    for f in &program.functions {
        if params_have_local_affine(&f.params, |idx| f.is_local_param(idx), affines, false) {
            return true;
        }
    }
    for i in &program.impls {
        let short = i
            .target
            .text
            .rsplit(['.', ':'])
            .next()
            .unwrap_or(i.target.text.as_str());
        let target_affine = affines.contains(i.target.text.as_str()) || affines.contains(short);
        for m in &i.methods {
            if params_have_local_affine(
                &m.params,
                |idx| m.is_local_param(idx),
                affines,
                target_affine,
            ) {
                return true;
            }
        }
    }
    for t in program.traits.iter().chain(&program.templates) {
        for m in &t.methods {
            if params_have_local_affine(&m.params, |idx| m.is_local_param(idx), affines, false) {
                return true;
            }
        }
        for d in &t.defaults {
            if params_have_local_affine(&d.params, |idx| d.is_local_param(idx), affines, false) {
                return true;
            }
        }
    }
    false
}

// Ask Stage B whether a trait receiver forwards a static bound. It has
// the expanded trait definitions needed to identify associated functions.
#[cfg(any(not(target_family = "wasm"), shiki_embedded_stage2, test))]
fn has_bound_receiver(program: &Program) -> bool {
    program.impls.iter().any(|i| {
        i.interface.is_some()
            && !i.bounds.is_empty()
            && i.methods
                .iter()
                .any(|m| m.params.first().is_some_and(|(n, _)| n.text == "self"))
    })
}

fn program_requires_stage2(program: &Program) -> Option<&'static str> {
    let mut affines = HashSet::new();
    collect_affine_names(program, &mut affines);
    if program_has_local_affine(program, &affines) {
        return Some("local affine borrow");
    }
    for f in &program.functions {
        if fn_uses_const_var(f, &[]) {
            return Some("const generic value expression");
        }
        if fn_uses_generic_trait_bound(f, &[]) {
            return Some("generic trait bound");
        }
    }
    for i in &program.impls {
        for m in &i.methods {
            if m.bounds.iter().any(|(_, b)| b.text == "Codec") {
                return Some("Codec-bound method");
            }
            if fn_uses_const_var(m, &i.generics) {
                return Some("const generic value expression");
            }
            if fn_uses_generic_trait_bound(m, &i.generics) {
                return Some("generic trait bound");
            }
        }
    }
    for t in program.traits.iter().chain(&program.templates) {
        for d in &t.defaults {
            if fn_uses_const_var(d, &t.generics) {
                return Some("const generic value expression");
            }
            if fn_uses_generic_trait_bound(d, &t.generics) {
                return Some("generic trait bound");
            }
        }
    }
    for s in &program.structs {
        if s.fields.iter().any(|(_, t)| type_has_non_f64_quantity(t)) {
            return Some("non-F64 Quantity type");
        }
    }
    None
}

/// Stage A entry check for `frontend.rs` fast path and `prepare_host`.
///
/// Returns `false` only for ordinary standalone Stage 0 single-file sources,
/// preserving zero Stage 2 startup overhead for ordinary `shiki run`.
/// Returns `true` whenever imports, macros, `const` generic parameters,
/// Stage 2 translations, or any Phase 17 syntax candidate are present.
#[cfg(test)]
pub fn needs_stage2_frontend(source: &str) -> bool {
    standalone_need(source) != StandaloneNeed::Nothing
}

/// What Stage A knows about a standalone file.
#[cfg(any(not(target_family = "wasm"), test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StandaloneNeed {
    /// Ordinary Stage 0 input.
    Nothing,
    /// Ordinary as written, but a macro, `comptime`, `@derive` or a `const`
    /// parameter can expand to a Stage 2 feature. Only Stage B can tell.
    Confirmation,
    /// The frozen seed cannot take the file, or not alone.
    Stage2,
}

#[cfg(any(not(target_family = "wasm"), test))]
pub fn standalone_need(source: &str) -> StandaloneNeed {
    let tokens = lex_code(source);
    if lexical_requires_stage2_tokens(&tokens).is_some()
        || lexical_stage2_only_syntax(&tokens).is_some()
        || has_dyn_keyword(&tokens)
        || has_deque_from(&tokens)
    {
        return StandaloneNeed::Stage2;
    }
    match shiki_syntax::parse_syntax(source) {
        Err(_) => StandaloneNeed::Stage2,
        Ok(program)
            if !program.imports.is_empty()
                || updates_maps(&tokens, &program)
                || program_requires_stage2(&program).is_some() =>
        {
            StandaloneNeed::Stage2
        }
        Ok(program)
            if has_dynamic_decl_tokens(&tokens)
                || has_any_const_generic(&program)
                || has_bound_receiver(&program) =>
        {
            StandaloneNeed::Confirmation
        }
        Ok(_) => StandaloneNeed::Nothing,
    }
}

/// Whether `source` contains an actual `f"..."` interpolation token pair
/// (not a substring like `"of "` inside an ordinary string or comment).
pub fn has_f_string(source: &str) -> bool {
    let tokens = lex_code(source);
    tokens.windows(2).any(|w| {
        w[0].kind == Kind::Ident
            && w[0].text == "f"
            && w[1].kind == Kind::String
            && w[0].end == w[1].start
    })
}

/// Stage A check for `prepare_host` on an already-gathered package snapshot.
/// Uses lexed tokens and parsed ASTs (no `text.contains("dyn")`).
#[cfg(not(target_family = "wasm"))]
pub fn needs_host_preparation(source: &str) -> bool {
    direct_program(source).is_none()
}

#[cfg(not(target_family = "wasm"))]
fn direct_program(source: &str) -> Option<Program> {
    let tokens = lex_code(source);
    if lexical_requires_stage2_tokens(&tokens).is_some()
        || lexical_stage2_only_syntax(&tokens).is_some()
        || has_dyn_keyword(&tokens)
        || has_deque_from(&tokens)
    {
        return None;
    }
    let p = shiki_syntax::parse_syntax(source).ok()?;
    (!updates_maps(&tokens, &p)).then_some(p)
}

/// Only use the Edition 2026 quick-fix linter for graphs which require
/// neither Stage 2 semantics nor translation to the seed grammar.
#[cfg(not(target_family = "wasm"))]
pub fn seed_lint_compatible(source: &str) -> bool {
    direct_program(source)
        .is_some_and(|p| !has_any_const_generic(&p) && program_requires_stage2(&p).is_none())
}

/// Token-based collection of affine and linear `struct` / `enum` names and
/// transparent `type Alias = ...` declarations. Survives syntax that the
/// frozen Stage 0 parser rejects (such as `f"..."` interpolations).
fn collect_affine_names_tokens(tokens: &[TokenView<'_>], out: &mut HashSet<String>) {
    let n = tokens.len();
    for i in 0..n {
        if tokens[i].kind == Kind::Ident
            && matches!(tokens[i].text, "affine" | "linear")
            && i + 2 < n
            && matches!(tokens[i + 1].text, "struct" | "enum" | "newtype")
            && tokens[i + 2].kind == Kind::Ident
        {
            out.insert(tokens[i + 2].text.to_owned());
        }
    }
}

fn collect_type_aliases_tokens(tokens: &[TokenView<'_>]) -> Vec<(String, Vec<String>)> {
    let n = tokens.len();
    let mut out = Vec::new();
    let mut brace_depth = 0usize;
    let mut i = 0;
    while i < n {
        match tokens[i].text {
            "{" => brace_depth += 1,
            "}" => brace_depth = brace_depth.saturating_sub(1),
            "type" if brace_depth == 0 && i + 2 < n && tokens[i + 1].kind == Kind::Ident => {
                let alias_name = tokens[i + 1].text.to_owned();
                let mut j = i + 2;
                if j < n && tokens[j].text == "[" {
                    let mut bd = 0usize;
                    while j < n {
                        if tokens[j].text == "[" {
                            bd += 1;
                        } else if tokens[j].text == "]" {
                            bd = bd.saturating_sub(1);
                            if bd == 0 {
                                j += 1;
                                break;
                            }
                        }
                        j += 1;
                    }
                }
                if j < n && tokens[j].text == "=" {
                    j += 1;
                    let mut rhs = Vec::new();
                    let mut paren = 0usize;
                    let mut bracket = 0usize;
                    while j < n {
                        let t = tokens[j].text;
                        if paren == 0
                            && bracket == 0
                            && matches!(
                                t,
                                "fn" | "pub"
                                    | "struct"
                                    | "enum"
                                    | "trait"
                                    | "impl"
                                    | "type"
                                    | "import"
                                    | "module"
                                    | "affine"
                                    | "linear"
                                    | "async"
                                    | "const"
                                    | "effect"
                                    | "macro"
                                    | "{"
                                    | "}"
                                    | ";"
                            )
                        {
                            break;
                        }
                        match t {
                            "(" => paren += 1,
                            ")" => paren = paren.saturating_sub(1),
                            "[" => bracket += 1,
                            "]" => bracket = bracket.saturating_sub(1),
                            _ => {
                                if tokens[j].kind == Kind::Ident {
                                    rhs.push(t.to_owned());
                                }
                            }
                        }
                        j += 1;
                    }
                    out.push((alias_name, rhs));
                    i = j;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

fn expand_affine_aliases(aliases: &[(String, Vec<String>)], affines: &mut HashSet<String>) {
    loop {
        let before = affines.len();
        for (name, rhs) in aliases {
            if !affines.contains(name) && rhs.iter().any(|id| affines.contains(id)) {
                affines.insert(name.clone());
            }
        }
        if affines.len() == before {
            break;
        }
    }
}

/// Token-based scan for `local` parameters whose type mentions any name in
/// `affines` (including qualified `handles.Handle` / `handles::Handle`,
/// transparent aliases expanded into `affines`, and `local self` inside an
/// `impl` for an affine target). Survives `f"..."` interpolations.
fn tokens_have_local_affine(tokens: &[TokenView<'_>], affines: &HashSet<String>) -> bool {
    if affines.is_empty() {
        return false;
    }
    let n = tokens.len();
    let mut i = 0;
    let mut brace_depth = 0usize;
    let mut impl_affine_depth: Option<usize> = None;
    while i < n {
        let t = tokens[i].text;
        if t == "{" {
            brace_depth += 1;
            i += 1;
            continue;
        }
        if t == "}" {
            if impl_affine_depth == Some(brace_depth) {
                impl_affine_depth = None;
            }
            brace_depth = brace_depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if t == "impl" && brace_depth == 0 {
            let mut j = i + 1;
            let mut target_affine = false;
            while j < n && tokens[j].text != "{" {
                if tokens[j].kind == Kind::Ident && affines.contains(tokens[j].text) {
                    target_affine = true;
                }
                j += 1;
            }
            if j < n && tokens[j].text == "{" {
                brace_depth += 1;
                if target_affine {
                    impl_affine_depth = Some(brace_depth);
                }
                i = j + 1;
                continue;
            }
        }
        if t == "fn" {
            let mut j = i + 1;
            while j < n && tokens[j].text != "(" && tokens[j].text != "{" && tokens[j].text != ";" {
                j += 1;
            }
            if j < n && tokens[j].text == "(" {
                let mut depth = 0usize;
                let mut k = j;
                while k < n {
                    if tokens[k].text == "(" {
                        depth += 1;
                    } else if tokens[k].text == ")" {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            break;
                        }
                    } else if depth == 1 && tokens[k].text == "local" && k + 1 < n {
                        let param_name = tokens[k + 1].text;
                        if impl_affine_depth.is_some() && param_name == "self" {
                            return true;
                        }
                        // Scan parameter type annotation up to `,` or `)` at depth 1.
                        let mut p = k + 2;
                        if p < n && tokens[p].text == ":" {
                            p += 1;
                            let mut inner_paren = 0usize;
                            let mut inner_bracket = 0usize;
                            while p < n {
                                let pt = tokens[p].text;
                                if inner_paren == 0
                                    && inner_bracket == 0
                                    && (pt == "," || pt == ")")
                                {
                                    break;
                                }
                                match pt {
                                    "(" => inner_paren += 1,
                                    ")" => inner_paren = inner_paren.saturating_sub(1),
                                    "[" => inner_bracket += 1,
                                    "]" => inner_bracket = inner_bracket.saturating_sub(1),
                                    _ => {
                                        if tokens[p].kind == Kind::Ident
                                            && ((impl_affine_depth.is_some() && pt == "Self")
                                                || affines.contains(pt))
                                        {
                                            return true;
                                        }
                                    }
                                }
                                p += 1;
                            }
                        }
                    }
                    k += 1;
                }
                i = k + 1;
                continue;
            }
        }
        i += 1;
    }
    false
}

const CALLBACK_BORROW: &str = "non-escaping callback borrow";

/// The index after the delimiter that closes the one at `open`, up to `end`.
fn closing(ts: &[TokenView<'_>], open: usize, end: usize) -> usize {
    let mut depth = 0usize;
    for (i, t) in ts.iter().enumerate().take(end).skip(open) {
        match t.text {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
    }
    end
}

fn names_any(ts: &[TokenView<'_>], names: &HashSet<String>) -> bool {
    ts.iter()
        .any(|t| t.kind == Kind::Ident && names.contains(t.text))
}

/// The names in the `{...}` parts of an interpolated string.
fn interpolated(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start, mut before) = (0usize, None, ' ');
    for (i, c) in text.char_indices() {
        if c.is_alphanumeric() || c == '_' {
            start.get_or_insert(i);
            continue;
        }
        if let Some(s) = start.take()
            && depth > 0
            && before != '.'
        {
            out.push(&text[s..i]);
        }
        before = c;
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    out
}

/// Whether the token `i` uses a value named in `handles`.
fn mentions(ts: &[TokenView<'_>], i: usize, handles: &HashSet<String>) -> bool {
    let t = &ts[i];
    let interpolates = t.kind == Kind::String
        && (t.text.starts_with('f') || i > 0 && ts[i - 1].text == "f" && ts[i - 1].end == t.start);
    if interpolates && interpolated(t.text).iter().any(|n| handles.contains(*n)) {
        return true;
    }
    let field = i > 0 && ts[i - 1].text == "." || ts.get(i + 1).is_some_and(|n| n.text == ":");
    t.kind == Kind::Ident && !field && handles.contains(t.text)
}

struct Item<'a> {
    name: &'a str,
    /// The index of `(`, of the body and after the body.
    params: usize,
    body: usize,
    end: usize,
    /// Whether the `impl` around it is for a handle.
    owner: bool,
}

/// The functions and methods of a file.
fn items_of<'a>(ts: &[TokenView<'a>], types: &HashSet<String>) -> Vec<Item<'a>> {
    let n = ts.len();
    let mut out = Vec::new();
    let mut owned = 0;
    let mut i = 0;
    while i + 2 < n {
        if ts[i].text == "impl" {
            let mut j = i + 1;
            while j < n && ts[j].text != "{" {
                j += 1;
            }
            owned = if names_any(&ts[i..j], types) {
                closing(ts, j, n)
            } else {
                0
            };
            i = j + 1;
            continue;
        }
        let params = if ts[i + 2].text == "[" {
            closing(ts, i + 2, n)
        } else {
            i + 2
        };
        if ts[i].text != "fn"
            || ts[i + 1].kind != Kind::Ident
            || params >= n
            || ts[params].text != "("
        {
            i += 1;
            continue;
        }
        let mut body = closing(ts, params, n);
        while body < n && !matches!(ts[body].text, "{" | "}" | "fn" | ";") {
            if ts[body].text == "effects" && body + 1 < n && ts[body + 1].text == "{" {
                body = closing(ts, body + 1, n);
            } else {
                body += 1;
            }
        }
        let end = if body < n && ts[body].text == "{" {
            closing(ts, body, n)
        } else {
            body
        };
        out.push(Item {
            name: ts[i + 1].text,
            params,
            body,
            end,
            owner: i < owned,
        });
        i = end.max(i + 1);
    }
    out
}

/// The ranges of the parameters after the `(` at `open`.
fn parameters(ts: &[TokenView<'_>], open: usize) -> Vec<(usize, usize)> {
    let end = closing(ts, open, ts.len()).saturating_sub(1);
    let mut out = Vec::new();
    let mut start = open + 1;
    let mut i = start;
    while i < end {
        if matches!(ts[i].text, "(" | "[" | "{") {
            i = closing(ts, i, end);
            continue;
        }
        if ts[i].text == "," {
            out.push((start, i));
            start = i + 1;
        }
        i += 1;
    }
    if start < end {
        out.push((start, end));
    }
    out
}

/// The names of the function types that `type` declares, given those known.
fn callback_aliases(ts: &[TokenView<'_>], known: &mut HashSet<String>) {
    let mut depth = 0usize;
    for i in 0..ts.len() {
        match ts[i].text {
            "{" => depth += 1,
            "}" => depth = depth.saturating_sub(1),
            "type" if depth == 0 && i + 2 < ts.len() && ts[i + 1].kind == Kind::Ident => {
                let eq = if ts[i + 2].text == "[" {
                    closing(ts, i + 2, ts.len())
                } else {
                    i + 2
                };
                if eq < ts.len() && ts[eq].text == "=" && is_callback(ts, eq + 1, ts.len(), known) {
                    known.insert(ts[i + 1].text.to_owned());
                }
            }
            _ => {}
        }
    }
}

/// Whether the type at `start` is a function type or names one of `aliases`.
fn is_callback(ts: &[TokenView<'_>], start: usize, end: usize, aliases: &HashSet<String>) -> bool {
    let mut k = start;
    while k < end && ts[k].text == "(" {
        k += 1;
    }
    while k + 2 < end && matches!(ts[k + 1].text, "." | "::") {
        k += 2;
    }
    k < end && (ts[k].text == "fn" || aliases.contains(ts[k].text))
}

/// The first of `files` in which a call gives a `local` callback a closure, or
/// the rest of the block after `use`, that uses an affine or linear value.
/// Stage 0 rejects every such closure (ADR 0405). The scan reads tokens, so it
/// also works on sources that Stage 0 cannot parse, and it agrees with
/// `callback_reason` in compiler/stage2_req.shiki.
fn tokens_borrow_in_callback(files: &[&[TokenView<'_>]]) -> Option<usize> {
    let mut types = HashSet::new();
    let mut aliases = Vec::new();
    for ts in files {
        collect_affine_names_tokens(ts, &mut types);
        aliases.extend(collect_type_aliases_tokens(ts));
    }
    expand_affine_aliases(&aliases, &mut types);
    if types.is_empty() {
        return None;
    }
    let mut functions = HashSet::new();
    loop {
        let before = functions.len();
        for ts in files {
            callback_aliases(ts, &mut functions);
        }
        if functions.len() == before {
            break;
        }
    }
    // The functions that return a handle, and those that take a callback.
    let mut makers = types.clone();
    let mut callbacks = HashSet::new();
    for ts in files {
        for f in items_of(ts, &types) {
            let result = &ts[closing(ts, f.params, ts.len()).min(f.body)..f.body];
            if names_any(result, &types) || f.owner && result.iter().any(|t| t.text == "Self") {
                makers.insert(f.name.to_owned());
            }
            for (start, end) in parameters(ts, f.params) {
                let colon = (start..end).find(|&k| ts[k].text == ":").unwrap_or(end);
                if ts[start].text == "local" && is_callback(ts, colon + 1, end, &functions) {
                    callbacks.insert(f.name.to_owned());
                }
            }
        }
    }
    if callbacks.is_empty() {
        return None;
    }
    files.iter().position(|ts| {
        let scan = Scan {
            ts,
            types: &types,
            makers: &makers,
            callbacks: &callbacks,
        };
        items_of(ts, &types).iter().any(|f| scan.item(f))
    })
}

/// A walk over the scopes of a function body. `handles` are the names that
/// hold a handle in the current scope.
struct Scan<'a, 't> {
    ts: &'a [TokenView<'t>],
    types: &'a HashSet<String>,
    makers: &'a HashSet<String>,
    callbacks: &'a HashSet<String>,
}

/// The parts of a match arm: its pattern, its guard and its body.
struct Arm {
    pattern: (usize, usize),
    guard: (usize, usize),
    body: (usize, usize),
}

impl Scan<'_, '_> {
    fn text(&self, i: usize) -> &str {
        self.ts.get(i).map_or("", |t| t.text)
    }

    fn opens(&self, i: usize) -> bool {
        matches!(self.text(i), "(" | "[" | "{")
    }

    /// The first token of `start..end` outside brackets for which `found`.
    fn find(&self, start: usize, end: usize, found: impl Fn(&str) -> bool) -> usize {
        let mut k = start;
        while k < end {
            if found(self.text(k)) {
                return k;
            }
            k = if self.opens(k) {
                closing(self.ts, k, end)
            } else {
                k + 1
            };
        }
        end
    }

    /// The end of the statement or arm body at `start`.
    fn statement(&self, start: usize, end: usize) -> usize {
        let mut k = start;
        while k < end {
            if matches!(self.text(k), ";" | "," | "}" | ")" | "]") {
                return k;
            }
            if k > start && self.ts[k].first && self.breaks(k) {
                return k;
            }
            k = if self.opens(k) {
                closing(self.ts, k, end)
            } else {
                k + 1
            };
        }
        end
    }

    /// Whether the token `k`, the first of its line, starts a statement.
    fn breaks(&self, k: usize) -> bool {
        let ends = matches!(self.ts[k - 1].kind, Kind::Ident | Kind::String)
            || matches!(self.text(k - 1), ")" | "]" | "}" | "?")
            || self.text(k - 1).starts_with(|c: char| c.is_alphanumeric());
        let goes_on = matches!(
            self.text(k),
            "." | "??"
                | "?"
                | "+"
                | "*"
                | "/"
                | "%"
                | "&&"
                | "||"
                | "=="
                | "!="
                | "<="
                | ">="
                | "<"
                | ">"
                | "|>"
                | "else"
                | "="
        );
        ends && !goes_on
    }

    fn item(&self, f: &Item<'_>) -> bool {
        let ts = self.ts;
        let mut handles: HashSet<String> = HashSet::new();
        for (start, end) in parameters(ts, f.params) {
            let k = (start..end).find(|&k| ts[k].text == ":").unwrap_or(end);
            let name = ts[k - 1].text;
            let handle = if k + 1 < end {
                ts[k + 1].text != "fn"
                    && (names_any(&ts[k..end], self.types) || f.owner && ts[k + 1].text == "Self")
            } else {
                name == "self" && f.owner
            };
            if handle {
                handles.insert(name.to_owned());
            }
        }
        f.body < f.end && self.block(f.body + 1, f.end - 1, handles, false)
    }

    /// Bind the names of the pattern `start..end`. They hide outer ones, and
    /// hold a handle when `made`, except that the fields of a struct pattern
    /// are taken as copyable. Inside a callback only outer names count.
    fn bind(&self, start: usize, end: usize, made: bool, handles: &mut HashSet<String>) {
        let mut braces = 0usize;
        for k in start..end {
            let t = &self.ts[k];
            match t.text {
                "{" => braces += 1,
                "}" => braces = braces.saturating_sub(1),
                _ => {}
            }
            let variant = t.text.starts_with(char::is_uppercase)
                || matches!(self.text(k + 1), "(" | "." | "{")
                || k > start && self.text(k - 1) == ".";
            if t.kind != Kind::Ident
                || variant
                || matches!(t.text, "mut" | "local")
                || braces > 0 && self.text(k + 1) == ":"
            {
                continue;
            }
            if made && braces == 0 {
                handles.insert(t.text.to_owned());
            } else {
                handles.remove(t.text);
            }
        }
    }

    /// The bindings after `let` at `k`, whose statement or condition ends at
    /// `stop`.
    fn bind_let(&self, k: usize, stop: usize, watch: bool, handles: &mut HashSet<String>) {
        let eq = self.find(k, stop, |t| t == "=");
        let typed = self.find(k, eq, |t| t == ":");
        let made = !watch
            && (names_any(&self.ts[typed..eq], self.types) || self.makes(eq + 1, stop, handles));
        self.bind(k + 1, typed, made, handles);
    }

    /// Whether the block `start..end` calls a callback function with a closure
    /// that uses one of `handles` or, when `watch`, uses one itself.
    fn block(&self, start: usize, end: usize, handles: HashSet<String>, watch: bool) -> bool {
        let mut handles = handles;
        let mut k = start;
        while k < end {
            let stop = self.statement(k, end).max(k + 1);
            match self.text(k) {
                "let" => {
                    let eq = self.find(k, stop, |t| t == "=");
                    if self.expr(eq, stop, &handles, watch) {
                        return true;
                    }
                    self.bind_let(k, stop, watch, &mut handles);
                }
                "use" => {
                    let arrow = self.find(k, stop, |t| t == "<");
                    if self.expr(arrow, stop, &handles, watch) {
                        return true;
                    }
                    self.bind(k + 1, arrow, false, &mut handles);
                    // The rest of the block is the callback of the call.
                    let callback = !watch && {
                        let open = self.find(arrow, stop, |t| t == "(");
                        self.callbacks.contains(self.text(open.max(1) - 1))
                    };
                    if callback && self.block(stop, end, handles.clone(), true) {
                        return true;
                    }
                }
                _ => {
                    if self.expr(k, stop, &handles, watch) {
                        return true;
                    }
                }
            }
            k = stop;
        }
        false
    }

    /// `block` for an expression.
    fn expr(&self, start: usize, end: usize, handles: &HashSet<String>, watch: bool) -> bool {
        let ts = self.ts;
        let mut i = start;
        while i < end {
            if watch && mentions(ts, i, handles) {
                return true;
            }
            match self.text(i) {
                "fn" => {
                    let open = self.find(i, end, |t| t == "(");
                    // A named function has none of the locals around it.
                    let mut inner = if open == i + 1 {
                        handles.clone()
                    } else {
                        HashSet::new()
                    };
                    for (a, b) in parameters(ts, open) {
                        let colon = self.find(a, b, |t| t == ":");
                        let made = !watch
                            && self.text(colon + 1) != "fn"
                            && names_any(&ts[colon..b], self.types);
                        self.bind(a, colon, made, &mut inner);
                    }
                    let mut body = closing(ts, open, end);
                    while body < end && self.text(body) != "{" {
                        body += if self.text(body) == "effects" { 2 } else { 1 };
                        if self.text(body.max(1) - 1) == "{" {
                            body = closing(ts, body - 1, end);
                        }
                    }
                    let after = closing(ts, body, end);
                    if body < end && self.block(body + 1, after - 1, inner, watch) {
                        return true;
                    }
                    i = after;
                }
                "if" | "while" | "for" => {
                    let open = self.find(i, end, |t| t == "{");
                    let after = closing(ts, open, end);
                    let mut inner = handles.clone();
                    if self.head(i, open, watch, &mut inner)
                        || open < end && self.block(open + 1, after - 1, inner, watch)
                    {
                        return true;
                    }
                    i = after;
                }
                "match" => {
                    let open = self.find(i, end, |t| t == "{");
                    let after = closing(ts, open, end);
                    if self.expr(i + 1, open, handles, watch) {
                        return true;
                    }
                    let made = !watch && self.makes(i + 1, open, handles);
                    for arm in self.arms(open, after) {
                        let mut inner = handles.clone();
                        self.bind(arm.pattern.0, arm.pattern.1, made, &mut inner);
                        if self.expr(arm.guard.0, arm.guard.1, &inner, watch)
                            || self.expr(arm.body.0, arm.body.1, &inner, watch)
                        {
                            return true;
                        }
                    }
                    i = after;
                }
                "{" => {
                    let after = closing(ts, i, end);
                    if self.block(i + 1, after - 1, handles.clone(), watch) {
                        return true;
                    }
                    i = after;
                }
                name => {
                    if !watch && self.callbacks.contains(name) && self.text(i + 1) == "(" {
                        for (a, b) in parameters(ts, i + 1) {
                            let f = self.find(a, b, |t| t == "fn");
                            if self.text(f + 1) == "(" && self.expr(f, b, handles, true) {
                                return true;
                            }
                        }
                    }
                    i += 1;
                }
            }
        }
        false
    }

    /// Bind what `if let`, `while let` or `for` at `start` binds in its block.
    /// The result is that of `expr` for the condition.
    fn head(&self, start: usize, open: usize, watch: bool, handles: &mut HashSet<String>) -> bool {
        if self.text(start) == "for" {
            let within = self.find(start, open, |t| t == "in");
            let found = self.expr(within, open, handles, watch);
            self.bind(start + 1, within, false, handles);
            return found;
        }
        let mut k = start + 1;
        while k < open {
            let stop = self.find(k, open, |t| t == "&&");
            let eq = if self.text(k) == "let" {
                self.find(k, stop, |t| t == "=")
            } else {
                k
            };
            if self.expr(eq, stop, handles, watch) {
                return true;
            }
            if self.text(k) == "let" {
                self.bind_let(k, stop, watch, handles);
            }
            k = stop + 1;
        }
        false
    }

    /// The arms of the match whose braces are `open..after`.
    fn arms(&self, open: usize, after: usize) -> Vec<Arm> {
        let mut out = Vec::new();
        let end = after.saturating_sub(1);
        let mut k = open + 1;
        while k < end {
            let arrow = self.find(k, end, |t| t == "=>");
            if arrow == end {
                break;
            }
            let guard = self.find(k, arrow, |t| t == "if");
            let stop = if self.text(arrow + 1) == "{" {
                closing(self.ts, arrow + 1, end)
            } else {
                self.statement(arrow + 1, end)
            };
            out.push(Arm {
                pattern: (k, guard),
                guard: (guard, arrow),
                body: (arrow + 1, stop),
            });
            k = (if self.text(stop) == "," {
                stop + 1
            } else {
                stop
            })
            .max(arrow + 1);
        }
        out
    }

    /// Whether the value of the expression `start..end` is a handle.
    fn makes(&self, start: usize, end: usize, handles: &HashSet<String>) -> bool {
        let mut k = start;
        while k < end && matches!(self.text(k), "await" | "(") {
            k += 1;
        }
        match self.text(k) {
            "if" => {
                let open = self.find(k, end, |t| t == "{");
                let after = closing(self.ts, open, end);
                let mut inner = handles.clone();
                self.head(k, open, false, &mut inner);
                open < end
                    && (self.block_makes(open + 1, after - 1, inner)
                        || self.text(after) == "else" && self.makes(after + 1, end, handles))
            }
            "match" => {
                let open = self.find(k, end, |t| t == "{");
                let made = self.makes(k + 1, open, handles);
                self.arms(open, closing(self.ts, open, end))
                    .iter()
                    .any(|arm| {
                        let mut inner = handles.clone();
                        self.bind(arm.pattern.0, arm.pattern.1, made, &mut inner);
                        self.makes(arm.body.0, arm.body.1, &inner)
                    })
            }
            "{" => self.block_makes(k + 1, closing(self.ts, k, end) - 1, handles.clone()),
            _ => self.path_makes(k, end, handles),
        }
    }

    fn block_makes(&self, start: usize, end: usize, handles: HashSet<String>) -> bool {
        let mut handles = handles;
        let mut last = end;
        let mut k = start;
        while k < end {
            let stop = self.statement(k, end).max(k + 1);
            if self.text(k) == "let" {
                self.bind_let(k, stop, false, &mut handles);
            }
            if self.text(k) != ";" {
                last = k;
            }
            k = stop;
        }
        self.makes(last, end, &handles)
    }

    /// `makes` for a chain of names, fields and calls, such as `m.open(1)?`.
    fn path_makes(&self, start: usize, end: usize, handles: &HashSet<String>) -> bool {
        let mut k = start;
        let mut made = false;
        while k < end && self.ts[k].kind == Kind::Ident {
            let name = self.text(k);
            let open = k + 1;
            k = open;
            if k < end && self.opens(k) && self.text(k) != "[" {
                k = closing(self.ts, k, end);
                made = match name {
                    "unwrap" | "expect" | "unwrap_or" | "unwrap_or_else" => made,
                    "Some" | "Ok" | "Err" => self.makes(open + 1, k - 1, handles),
                    _ => self.makers.contains(name),
                };
            } else {
                made = handles.contains(name);
            }
            while k < end && self.text(k) == "?" {
                k += 1;
            }
            if k < end && self.text(k) == "." {
                k += 1;
            } else {
                break;
            }
        }
        made && (k >= end || matches!(self.text(k), ")" | "," | ";" | "else"))
    }
}

/// Definitive Stage A `requires_stage2` reason on a single source file.
#[cfg_attr(target_family = "wasm", allow(dead_code))]
pub fn stage_a_requires_stage2_source(source: &str) -> Option<&'static str> {
    let tokens = lex_code(source);
    if let Some(reason) = lexical_requires_stage2_tokens(&tokens) {
        return Some(reason);
    }
    if let Ok(program) = shiki_syntax::parse_syntax(source) {
        return program_requires_stage2(&program)
            .or_else(|| tokens_borrow_in_callback(&[&tokens]).map(|_| CALLBACK_BORROW));
    }
    let mut affines = HashSet::new();
    collect_affine_names_tokens(&tokens, &mut affines);
    let aliases = collect_type_aliases_tokens(&tokens);
    expand_affine_aliases(&aliases, &mut affines);
    if tokens_have_local_affine(&tokens, &affines) {
        return Some("local affine borrow");
    }
    tokens_borrow_in_callback(&[&tokens]).map(|_| CALLBACK_BORROW)
}

/// Which lexical syntax that Stage 0 cannot parse earns the Stage 0-only
/// guidance. `requires_stage2` features always do.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(target_family = "wasm", allow(dead_code))]
pub enum Guidance {
    /// All of it: this build has no Stage 2.
    Syntax,
    /// All but a source with `f"..."`, which the host rewrites for Stage 0.
    ExceptFStrings,
    /// None: the user selected Stage 0, whose parser reports it (ADR 0359).
    FeaturesOnly,
}

/// Stage 0-only / Playground Wasm diagnostic check: returns a Stage 2 reason
/// if the source uses `requires_stage2` features or Stage 2-only syntax that
/// Stage 0 cannot parse, without misclassifying genuine syntax errors.
pub fn stage0_only_reason(source: &str, guidance: Guidance) -> Option<&'static str> {
    let tokens = lex_code(source);
    if let Some(reason) = lexical_requires_stage2_tokens(&tokens) {
        return Some(reason);
    }
    if let Ok(program) = shiki_syntax::parse_syntax(source) {
        return program_requires_stage2(&program)
            .or_else(|| tokens_borrow_in_callback(&[&tokens]).map(|_| CALLBACK_BORROW));
    }
    let mut affines = HashSet::new();
    collect_affine_names_tokens(&tokens, &mut affines);
    let aliases = collect_type_aliases_tokens(&tokens);
    expand_affine_aliases(&aliases, &mut affines);
    if tokens_have_local_affine(&tokens, &affines) {
        return Some("local affine borrow");
    }
    if tokens_borrow_in_callback(&[&tokens]).is_some() {
        return Some(CALLBACK_BORROW);
    }
    match guidance {
        Guidance::Syntax => lexical_stage2_only_syntax(&tokens),
        Guidance::ExceptFStrings if !has_f_string(source) => lexical_stage2_only_syntax(&tokens),
        Guidance::ExceptFStrings | Guidance::FeaturesOnly => None,
    }
}

/// Package-wide Stage 0-only classification across a slice of `(key, source)` pairs.
/// Handles cross-module `local` affine borrows even when either the defining or
/// importing module contains Stage 2 syntax such as `f"..."` interpolations.
#[cfg(any(not(target_family = "wasm"), test))]
pub fn stage0_only_reason_for_sources(
    sources: &[(String, String)],
    guidance: Guidance,
) -> Option<&'static str> {
    for (_, s) in sources {
        if let Some(reason) = stage0_only_reason(s, guidance) {
            return Some(reason);
        }
    }
    let mut all_affines: HashSet<String> = HashSet::new();
    let mut all_aliases: Vec<(String, Vec<String>)> = Vec::new();
    let mut token_lists: Vec<Vec<TokenView<'_>>> = Vec::with_capacity(sources.len());
    for (_, s) in sources {
        let tokens = lex_code(s);
        collect_affine_names_tokens(&tokens, &mut all_affines);
        all_aliases.extend(collect_type_aliases_tokens(&tokens));
        token_lists.push(tokens);
    }
    expand_affine_aliases(&all_aliases, &mut all_affines);
    if !all_affines.is_empty() {
        for tokens in &token_lists {
            if tokens_have_local_affine(tokens, &all_affines) {
                return Some("local affine borrow");
            }
        }
    }
    let files: Vec<&[TokenView<'_>]> = token_lists.iter().map(Vec::as_slice).collect();
    tokens_borrow_in_callback(&files).map(|_| CALLBACK_BORROW)
}

/// Diagnostic message used by the Stage 0 Wasm Playground / Playground notebook
/// when Stage 2 / Phase 17 syntax is encountered (ADR 0408).
#[cfg_attr(not(target_family = "wasm"), allow(dead_code))]
pub fn playground_stage2_unsupported_message(reason: &str) -> String {
    format!(
        "Playground (Stage 0 Wasm) does not support Stage 2 syntax ({reason}) yet; use the distributed Stage 2 CLI"
    )
}

/// Whether Stage A sees any `requires_stage2` candidate or macro/comptime/
/// `@derive` declaration across the given package sources, requiring Stage B
/// confirmation from Stage 2.
#[cfg(not(target_family = "wasm"))]
pub fn stage_a_package_candidate(sources: &[(String, String)]) -> bool {
    let mut any_affine = false;
    let mut any_local = false;
    for (_, text) in sources {
        let tokens = lex_code(text);
        if tokens.iter().any(|t| t.text == "affine") {
            any_affine = true;
        }
        if tokens.iter().any(|t| t.text == "local") {
            any_local = true;
        }
        if lexical_requires_stage2_tokens(&tokens).is_some() || has_dynamic_decl_tokens(&tokens) {
            return true;
        }
        match shiki_syntax::parse_syntax(text) {
            Err(_) => return true,
            Ok(program) => {
                if has_any_const_generic(&program)
                    || has_bound_receiver(&program)
                    || program_requires_stage2(&program).is_some()
                {
                    return true;
                }
            }
        }
    }
    any_affine && any_local
}

/// Best-effort Stage A package-wide candidate check starting from a filesystem
/// entry path (file, directory, or `shiki.toml`), used to preflight commands
/// like `prove` only when Stage 2 features or dynamic declarations are present.
#[cfg(not(target_family = "wasm"))]
pub fn stage_a_package_candidate_for_path(entry: &Path, include_tests: bool) -> bool {
    let mut found = false;
    let cross_module = walk_package_files(entry, include_tests, |_, text| {
        let tokens = lex_code(text);
        if lexical_requires_stage2_tokens(&tokens).is_some() || has_dynamic_decl_tokens(&tokens) {
            found = true;
            return false;
        }
        match shiki_syntax::parse_syntax(text) {
            Err(_) => {
                found = true;
                false
            }
            Ok(program) => {
                if has_any_const_generic(&program)
                    || has_bound_receiver(&program)
                    || program_requires_stage2(&program).is_some()
                {
                    found = true;
                    false
                } else {
                    true
                }
            }
        }
    });
    found || cross_module.is_some()
}

/// Best-effort Stage A package-wide scan starting from a filesystem entry path
/// (file, directory, or `shiki.toml`), traversing local relative imports,
/// sibling `tests/` modules, and transitive `[dependencies]` path dependencies.
/// Used on Stage 0-only builds to detect Stage 2 syntax even in imported
/// modules or dependencies.
#[cfg(not(target_family = "wasm"))]
pub fn stage0_only_reason_for_path(
    entry: &Path,
    include_tests: bool,
    guidance: Guidance,
) -> Option<(PathBuf, &'static str)> {
    let mut hit = None;
    let cross_module = walk_package_files(entry, include_tests, |path, text| {
        if let Some(reason) = stage0_only_reason(text, guidance) {
            hit = Some((path.to_path_buf(), reason));
            false
        } else {
            true
        }
    });
    hit.or(cross_module)
}

#[cfg(not(target_family = "wasm"))]
fn walk_package_files(
    entry: &Path,
    include_tests: bool,
    mut visit: impl FnMut(&Path, &str) -> bool,
) -> Option<(PathBuf, &'static str)> {
    let visited_files =
        visit_package_files(entry, include_tests, |path, text, _| visit(path, text))?;
    let mut all_affines: HashSet<String> = HashSet::new();
    let mut all_aliases: Vec<(String, Vec<String>)> = Vec::new();
    let mut token_lists: Vec<(PathBuf, Vec<TokenView<'_>>)> =
        Vec::with_capacity(visited_files.len());
    for (path, text) in &visited_files {
        let tokens = lex_code(text);
        collect_affine_names_tokens(&tokens, &mut all_affines);
        all_aliases.extend(collect_type_aliases_tokens(&tokens));
        token_lists.push((path.clone(), tokens));
    }
    expand_affine_aliases(&all_aliases, &mut all_affines);
    if !all_affines.is_empty() {
        for (path, tokens) in &token_lists {
            if tokens_have_local_affine(tokens, &all_affines) {
                return Some((path.clone(), "local affine borrow"));
            }
        }
    }
    let files: Vec<&[TokenView<'_>]> = token_lists.iter().map(|(_, t)| t.as_slice()).collect();
    tokens_borrow_in_callback(&files).map(|k| (token_lists[k].0.clone(), CALLBACK_BORROW))
}

/// Select the Rust Core driver before compilation for operations normalized
/// by the seed frontend. Look through imports as well as the entry point.
#[cfg(not(target_family = "wasm"))]
pub fn uses_js_seed_operations(entry: &Path) -> bool {
    let mut found = false;
    visit_package_files(entry, false, |_, source, _| {
        found = js_seed_operations(source);
        !found
    });
    // A named dimension can be shadowed by a const Nat parameter.
    // Never send a package requiring Stage 2 to the seed for normalization.
    found && stage0_only_reason_for_path(entry, false, Guidance::FeaturesOnly).is_none()
}

#[cfg(not(target_family = "wasm"))]
fn js_seed_operations(source: &str) -> bool {
    if source.contains("Simd")
        && match shiki_syntax::parse_syntax(source) {
            Ok(p) => shiki_interpreter::simd::uses(&p),
            Err(_) => {
                // The host normalizes interpolations, dbg! and reassignment
                // before parsing. Inspect code tokens for the same decision.
                let tokens = lex_code(source);
                tokens
                    .windows(2)
                    .any(|w| w[0].text == "Simd" && w[1].text == ".")
                    && !tokens.windows(2).any(|w| {
                        matches!(w[0].text, "struct" | "enum" | "type") && w[1].text == "Simd"
                    })
            }
        }
    {
        return true;
    }
    if !["Vector", "Matrix", "Tensor"]
        .iter()
        .any(|s| source.contains(s))
    {
        return false;
    }
    let tokens = lex_code(source);
    let names = nat_names(&tokens);
    let text = |i: usize| tokens.get(i).map_or("", |t| t.text);
    tokens
        .iter()
        .enumerate()
        .any(|(i, token)| match token.text {
            "Vector" | "Matrix" | "Tensor" if text(i + 1) == "[" => {
                let (args, _) = bracketed(&tokens, i + 1);
                args.iter().skip(1).any(|arg| match arg.as_slice() {
                    [n] => names.constants.contains(n.text) || names.imported.contains(n.text),
                    [module, dot, _] => dot.text == "." && names.imported.contains(module.text),
                    _ => false,
                })
            }
            _ => false,
        })
}

#[cfg(all(test, not(target_family = "wasm")))]
#[test]
fn js_seed_operations_use_code_and_named_dimensions() {
    for source in [
        "const N: Nat = 2\nfn f(v: Vector[F64, N]) {}",
        "import dims\nfn f(m: Matrix[F64, 2, dims.N]) {}",
        "fn f() { Simd.splat[Int, 4](0) }",
        "fn f() { dbg!(Simd.splat[Int, 4](0)) }",
    ] {
        assert!(js_seed_operations(source), "{source}");
    }
    for source in [
        "const X: Int = 1\nfn f(t: Tensor[F64, 2]) {}",
        "fn f[const N: Nat](v: Vector[F64, N]) {}",
        "// Simd.splat[Int, 4](0)",
        "struct Simd { x: Int }\nfn f() { Simd.splat[Int, 4](0) }",
        "fn f() { [1.0].window(\"hann\") }",
        "fn f(k: String) { [1.0].window(k) }",
        "fn f(g: Grid, xs: Array[F64]) { g.window(2) }",
    ] {
        assert!(!js_seed_operations(source), "{source}");
    }
}

/// The independent compiler sees the serial body in std.collections.
/// Dispatch the whole command to the host for the checked parallel leaf.
/// A local function with the same name or a mention in documentation
/// must leave the command on its normal route.
#[cfg(not(target_family = "wasm"))]
pub fn uses_parallel_chunks(entry: &Path, include_tests: bool) -> bool {
    const NAME: &str = "par_flat_map_chunks";
    let mut found = false;
    visit_package_files(entry, include_tests, |_, text, imports| {
        found = text.contains(NAME)
            && imports.iter().any(|import| {
                if import.path != "std.collections" {
                    return false;
                }
                if !import.names.is_empty() {
                    return import.names.iter().any(|name| name.text == NAME);
                }
                let tokens = lex_code(text);
                tokens.windows(3).any(|w| {
                    w[0].text == import.alias.text && w[1].text == "." && w[2].text == NAME
                }) || tokens.windows(2).any(|w| {
                    w[0].text == "f"
                        && w[0].end == w[1].start
                        && w[1].kind == Kind::String
                        && w[1].text.contains(NAME)
                        && interpolated(w[1].text).contains(&import.alias.text.as_str())
                })
            });
        !found
    });
    found
}

// Keep package discovery separate from cross-module affine analysis so
// dispatch can stop at the first matching import without a second lex.
#[cfg(not(target_family = "wasm"))]
fn visit_package_files(
    entry: &Path,
    include_tests: bool,
    mut visit: impl FnMut(&Path, &str, &[shiki_syntax::Import]) -> bool,
) -> Option<Vec<(PathBuf, String)>> {
    let mut visited = BTreeSet::new();
    let mut visited_pkgs = BTreeSet::new();
    let mut queue = Vec::new();
    let base_dir: PathBuf;

    if entry.is_dir() {
        let manifest = entry.join("shiki.toml");
        if manifest.is_file() {
            base_dir = entry.join("src");
            collect_manifest_package(entry, include_tests, &mut visited_pkgs, &mut queue);
        } else {
            base_dir = entry.to_path_buf();
            collect_shiki_files(entry, &mut queue);
        }
    } else if entry.file_name().is_some_and(|n| n == "shiki.toml") {
        let root = entry.parent().unwrap_or_else(|| Path::new("."));
        base_dir = root.join("src");
        collect_manifest_package(root, include_tests, &mut visited_pkgs, &mut queue);
    } else if entry.is_file() {
        base_dir = entry
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        queue.push(entry.to_path_buf());
        if let Ok(canon) = fs::canonicalize(entry)
            && let Some(pkg_root) = canon
                .ancestors()
                .skip(1)
                .find(|d| d.join("shiki.toml").is_file() && canon.starts_with(d.join("src")))
        {
            collect_manifest_deps(pkg_root, &mut visited_pkgs, &mut queue);
        }
    } else {
        return None;
    }

    let mut visited_files: Vec<(PathBuf, String)> = Vec::new();
    while let Some(path) = queue.pop() {
        let key = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !visited.insert(key) {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let imports = if text.contains("import") {
            crate::imports::parse_imports(&text).unwrap_or_default()
        } else {
            Vec::new()
        };
        if !visit(&path, &text, &imports) {
            return None;
        }
        if !imports.is_empty() {
            let owner_dir = path
                .parent()
                .filter(|d| !d.as_os_str().is_empty())
                .unwrap_or(&base_dir);
            for imp in imports {
                if imp.path.starts_with("std.") {
                    continue;
                }
                let rel = imp.path.replace('.', "/");
                for root in [owner_dir, base_dir.as_path()] {
                    let file_cand = root.join(format!("{rel}.shiki"));
                    let mod_cand = root.join(&rel).join("mod.shiki");
                    if file_cand.is_file() {
                        queue.push(file_cand);
                        break;
                    } else if mod_cand.is_file() {
                        queue.push(mod_cand);
                        break;
                    }
                }
            }
        }
        visited_files.push((path, text));
    }
    Some(visited_files)
}

#[cfg(not(target_family = "wasm"))]
fn collect_manifest_package(
    pkg_root: &Path,
    include_tests: bool,
    visited_pkgs: &mut BTreeSet<PathBuf>,
    out: &mut Vec<PathBuf>,
) {
    let key = fs::canonicalize(pkg_root).unwrap_or_else(|_| pkg_root.to_path_buf());
    if !visited_pkgs.insert(key) {
        return;
    }
    collect_shiki_files(&pkg_root.join("src"), out);
    if include_tests {
        let tests_dir = pkg_root.join("tests");
        if tests_dir.is_dir() {
            collect_shiki_files(&tests_dir, out);
        }
    }
    collect_manifest_deps(pkg_root, visited_pkgs, out);
}

#[cfg(not(target_family = "wasm"))]
fn collect_manifest_deps(
    pkg_root: &Path,
    visited_pkgs: &mut BTreeSet<PathBuf>,
    out: &mut Vec<PathBuf>,
) {
    let manifest = pkg_root.join("shiki.toml");
    let Ok(text) = fs::read_to_string(&manifest) else {
        return;
    };
    let Ok(doc) = text.parse::<toml_edit::DocumentMut>() else {
        return;
    };
    let Some(deps) = doc.get("dependencies").and_then(|v| v.as_table_like()) else {
        return;
    };
    for (_, spec) in deps.iter() {
        if let Some(rel) = spec
            .as_table_like()
            .and_then(|t| t.get("path"))
            .and_then(|p| p.as_str())
        {
            let dep_dir = pkg_root.join(rel);
            if dep_dir.join("shiki.toml").is_file() {
                collect_manifest_package(&dep_dir, false, visited_pkgs, out);
            }
        }
    }
}

#[cfg(not(target_family = "wasm"))]
fn collect_shiki_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            if !name.starts_with('.') && name != "__snapshots__" && name != "target" {
                collect_shiki_files(&path, out);
            }
        } else if path.extension().is_some_and(|e| e == "shiki") {
            out.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derive_member_attributes_require_stage2_without_the_library() {
        for source in [
            r#"@derive(Wire) struct S { @attr(Wire, rename = "id") n: Int }"#,
            r#"@derive(Wire) enum E { @attr(Wire, rename = "x") A }"#,
        ] {
            assert_eq!(
                stage_a_requires_stage2_source(source),
                Some("typed derive template")
            );
            assert_eq!(standalone_need(source), StandaloneNeed::Stage2);
        }
        assert_eq!(
            stage_a_requires_stage2_source(
                r#"// @attr(Wire)
fn label() -> String { "@attr(Wire)" }"#
            ),
            None
        );
    }

    #[test]
    fn bound_trait_receivers_need_confirmation() {
        let source = r#"trait Value { fn value(self: Self) -> Int }
struct Adapter[T] { marker: Option[T] }
impl[T: Default] Value for Adapter[T] {
  fn value(self: Self) -> Int { 1 }
}
fn main() {}"#;
        assert_eq!(standalone_need(source), StandaloneNeed::Confirmation);
        assert!(stage0_only_reason(source, Guidance::Syntax).is_none());
    }

    #[test]
    fn comments_and_strings_do_not_trigger_stage2_candidates() {
        let plain = r#"
// dyn Generic[Int] linear struct effect group Deque.from f"hi"
fn main() {
  let dynamic = "dyn linear struct f\"hello\" Deque.from update_or"
  let x = 1 + 2
  ()
}
"#;
        assert!(!needs_stage2_frontend(plain));

        // Only what these generate can need Stage 2, so Stage B confirms.
        for source in [
            "fn main() { let _ = comptime { 1 + 2 } }",
            "@derive(Ord) struct S { n: Int } fn main() {}",
            "macro twice(x: Int) -> Int { x + x } fn main() { let _ = twice!(2) }",
            "fn first[const N: Nat](v: Vector[Int, N]) -> Int { v[0] } fn main() {}",
        ] {
            assert_eq!(
                standalone_need(source),
                StandaloneNeed::Confirmation,
                "{source}"
            );
        }
        assert_eq!(
            standalone_need("import a fn main() { let _ = comptime { 1 } }"),
            StandaloneNeed::Stage2
        );
        assert!(stage_a_requires_stage2_source(plain).is_none());
        assert!(stage0_only_reason(plain, Guidance::Syntax).is_none());
    }

    #[test]
    fn guidance_leaves_projected_and_selected_stage0_syntax_alone() {
        let text = "fn main() effects { Console } { let n = 1\n  println(f\"{n}\") }\n";
        assert_eq!(
            stage0_only_reason(text, Guidance::Syntax),
            Some("string interpolation (f\"...\")")
        );
        assert!(stage0_only_reason(text, Guidance::ExceptFStrings).is_none());
        let spread = "fn main() { let xs = [1]\n  let _ = [0, ..xs] }\n";
        assert_eq!(
            stage0_only_reason(spread, Guidance::ExceptFStrings),
            Some("array spread syntax")
        );
        assert!(stage0_only_reason(spread, Guidance::FeaturesOnly).is_none());
        let linear = format!("linear struct Token {{ id: Int }}\n{text}");
        assert_eq!(
            stage0_only_reason(&linear, Guidance::ExceptFStrings),
            Some("linear type declaration")
        );
        assert_eq!(
            stage0_only_reason(&linear, Guidance::FeaturesOnly),
            Some("linear type declaration")
        );
    }

    #[test]
    fn const_generic_value_expression_never_bypasses_stage2() {
        let src = "fn len[const N: Nat](v: Vector[Int, N]) -> Int { N }\n";
        assert!(needs_stage2_frontend(src));
        assert_eq!(
            stage_a_requires_stage2_source(src),
            Some("const generic value expression")
        );
        // Assigning to const N is also detected as a const generic value reference.
        let assign_src = "fn bad[const N: Nat]() { N = 1 }\n";
        assert_eq!(
            stage_a_requires_stage2_source(assign_src),
            Some("const generic value expression")
        );
        // Shadowed local `let N = 1; N` does NOT trigger requires_stage2.
        let shadowed_src = "fn f[const N: Nat](v: Vector[Int, N]) -> Int { let N = 1\n N }\n";
        assert!(stage_a_requires_stage2_source(shadowed_src).is_none());
        // Quantifier shadowing parity: `forall N: Int :: N == N` shadows N,
        // whereas `forall x: Int :: x < N` references const N.
        let q_shadowed = "fn f[const N: Nat](v: Vector[Int, N]) -> Int\n  requires forall N: Int :: N == N\n{ v.len() }\n";
        assert!(stage_a_requires_stage2_source(q_shadowed).is_none());
        let q_free = "fn f[const N: Nat](v: Vector[Int, N]) -> Int\n  requires forall x: Int :: x < N\n{ v.len() }\n";
        assert_eq!(
            stage_a_requires_stage2_source(q_free),
            Some("const generic value expression")
        );
        // Pattern-position reference to an in-scope `const N: Nat` must route
        // to Stage 2 so Stage 0 never silently substitutes a module `const N`.
        let pat_const = "const N: Int = 999\nfn f[const N: Nat](x: Int) -> Int { match x { N => 1, _ => 0 } }\n";
        assert_eq!(
            stage_a_requires_stage2_source(pat_const),
            Some("const generic value expression")
        );
        // ADR 0099 constant pattern for an ordinary local is unaffected.
        let adr0099 =
            "const K: Int = 7\nfn f(x: Int) -> Int { let K = 99\n match x { K => 1, _ => 0 } }\n";
        assert!(stage_a_requires_stage2_source(adr0099).is_none());
    }

    #[test]
    fn edition_2026_const_generic_type_only_is_stage_a_candidate_but_not_requires_stage2() {
        let src = "fn add[const N: Nat](a: Vector[F64, N], b: Vector[F64, N]) -> Vector[F64, N] { a + b }\n";
        // Conservative Stage A sends it to Stage 2 rather than bypassing...
        assert!(needs_stage2_frontend(src));
        // ...while Stage A's definitive check does NOT falsely reject Edition 2026!
        assert!(stage_a_requires_stage2_source(src).is_none());
    }

    #[test]
    fn phase17_lexical_constructs_detected() {
        assert_eq!(
            lexical_requires_stage2("fn f(x: dyn Show[Int]) {}"),
            Some("generic trait object (dyn Generic[...])")
        );
        assert_eq!(
            lexical_requires_stage2("fn f(x: Array[dyn m.Conv[Int] + Send]) {}"),
            Some("generic trait object (dyn Generic[...])")
        );
        for source in [
            "trait Show[T]: Base[T] {}",
            "trait IntSub: Named + m.Base[Int] {}",
        ] {
            assert_eq!(
                lexical_requires_stage2(source),
                Some("supertrait with type arguments")
            );
        }
        // Each of these is Edition 2026.
        for source in [
            "trait Show: Base { fn show(self: Self) -> Array[Int] }",
            "trait Show[T] { fn show(self: Self) -> T }",
            "fn f(x: dyn Show + Send, y: Array[Int]) {}",
        ] {
            assert_eq!(lexical_requires_stage2(source), None);
        }
        assert_eq!(
            lexical_requires_stage2("linear struct Handle { fd: Int }"),
            Some("linear type declaration")
        );
        assert_eq!(
            lexical_requires_stage2("effect group Net { Network, Clock }"),
            Some("effect group declaration")
        );
        assert_eq!(
            lexical_requires_stage2("effect State[T] { fn get() -> T }"),
            Some("generic effect declaration")
        );
        assert_eq!(
            lexical_requires_stage2("effect Store { fn get(f: fn() -> Int) -> Int }"),
            Some("effect block with one operation")
        );
        assert_eq!(
            lexical_requires_stage2("effect Log { fn make() -> fn() -> Int }"),
            Some("effect block with one operation")
        );
        assert_eq!(
            lexical_requires_stage2("effect Log { fn make() -> fn() -> Int\nfn put(n: Int) }"),
            Some("effect with several operations")
        );
        assert_eq!(
            lexical_requires_stage2("effect Store { fn get() -> Int\nfn put(n: Int) }"),
            Some("effect with several operations")
        );
        assert_eq!(
            lexical_requires_stage2("fn f() effects { Console, Store[Int] } {}"),
            Some("generic effect")
        );
        for handler in [
            "Store[Array[Int]].handle(body, clauses)",
            "a.Store.handle(body(1, 2), { get: f })",
            "Store.handle(fn() effects { Store } { 1 }, { get, put })",
        ] {
            assert_eq!(
                lexical_requires_stage2(handler),
                Some("effect group handler"),
                "{handler}"
            );
        }
        // Edition 2026 handlers, and a name that every stage rejects.
        for source in [
            "effect group(n: Int) -> Int",
            "effect Ask() -> Int fn f() effects { Ask } { let xs = [1] }",
            "Ask.handle(body, fn() { 1 })",
            "Ask.handle(body, { answer })",
            "handlers[0].handle(body, 1)",
            "Router.handle",
        ] {
            assert_eq!(lexical_requires_stage2(source), None, "{source}");
        }
        assert_eq!(
            lexical_requires_stage2("fn f(x: Quantity[F32, Meter]) {}"),
            Some("non-F64 Quantity type")
        );
        for valid_unit in [
            "unit km = 1000 * Meter",
            "pub unit km = 1000 * Meter",
            "pub(pkg) unit km = 1000 * Meter",
            "pub unit USD: Currency",
            "pub(pkg) unit JPY: Currency = 0.0067 * USD",
            "import measures\nunit lane = 2 * measures.km",
            "unit a = Meter; unit b = Second",
        ] {
            assert_eq!(
                lexical_requires_stage2(valid_unit),
                Some("user-defined SI unit"),
                "{valid_unit}"
            );
        }
        for valid_dim in [
            "dimension Currency",
            "pub dimension Currency",
            "pub(pkg) dimension Angle",
            "import a\ndimension Pixel",
            "dimension A; dimension B",
        ] {
            assert_eq!(
                lexical_requires_stage2(valid_dim),
                Some("user-defined unit dimension"),
                "{valid_dim}"
            );
        }
        for not_unit_decl in [
            "x = unit\ny = 1",
            "x = s.unit\ny = 1",
            "fn f() {\n  let unit = 1\n  let mut x = 0\n  let mut y = 0\n  x = unit\n  y = 1\n}",
            "struct S { unit: Int, dimension: Int }\nfn f(s: S) {\n  let mut x = 0\n  let mut y = 0\n  x = s.unit\n  y = 1\n}",
            "fn f() { unit x = 1 }",
            "fn f() { dimension Pixel }",
            "fn f() {\n  let dimension = 1\n  let x = dimension\n}",
            "// dimension Pixel\nfn main() { let s = \"dimension Currency\" }",
        ] {
            assert_eq!(
                lexical_requires_stage2(not_unit_decl),
                None,
                "{not_unit_decl}"
            );
        }
    }

    /// The same tables as `compiler/stage2_req.shiki`.
    #[test]
    fn nat_arithmetic_and_where_clauses_need_stage2() {
        for src in [
            "fn f[const N: Nat, const M: Nat](v: Vector[Int, N + M]) -> Int { 1 }",
            "fn f[const N: Nat](v: Matrix[Int, 3, 2 * N]) -> Int { 1 }",
            "fn f(v: Vector[Int, 2 + 1]) -> Int { 1 }",
            "type Pair[const N: Nat] = Vector[Int, (N + 1) * 2]",
            "struct Buf[const N: Nat] { xs: Vector[Int, N] }\nfn f[const N: Nat](b: Buf[N - 1]) -> Int { 1 }",
            "import a.{Buf}\nfn f(b: Buf[3 + 1]) -> Int { 1 }",
            "fn sz[const N: Nat]() -> Int { 1 }\nfn main() { let a = sz[1 + 2]() }",
            "import a.{sz}\nfn main() { let a = sz[1 + 2]() }",
            "import a.m\nfn main() { let a = m.sz[1 + 2]() }",
            "impl B { fn go[const N: Nat](self) -> Int { 1 } }\nfn main() { let a = b.go[1 + 2]() }",
            "fn f[const N: Nat](v: Vector[Int, N * N]) -> Int { 1 }",
            "const A: Int = 2\nconst B: Int = 3\nfn accept(v: Vector[Int, A + B]) {}",
            "import lib\nfn accept(v: Vector[Int, lib.A + lib.B]) {}",
            "import lib.{A}\nfn accept(v: Buf[A * A]) {}",
            "import lib.{pick}\nfn main() { let g = pick[1 + 2] }",
            "fn main() { print(f\"a\") }\nfn f[const N: Nat](v: Vector[Int, N + 1]) -> Int { 1 }",
        ] {
            assert_eq!(
                stage_a_requires_stage2_source(src),
                Some("const Nat arithmetic"),
                "{src}"
            );
            assert_eq!(
                stage0_only_reason(src, Guidance::FeaturesOnly),
                Some("const Nat arithmetic"),
                "{src}"
            );
            assert!(needs_stage2_frontend(src) && needs_host_preparation(src));
        }
        for src in [
            "fn f[const N: Nat]() -> Int where N >= 1 { 1 }",
            "fn f[const N: Nat]() -> Int effects { Console, Clock } where N > 1 { 1 }",
            "fn f[const N: Nat, const M: Nat]() -> Int\n  where 1 <= N, N >= M\n{ print(f\"a\") }",
        ] {
            assert_eq!(
                stage_a_requires_stage2_source(src),
                Some("const Nat where clause"),
                "{src}"
            );
        }
        for src in [
            "fn main() { let a = xs[i + 1] }",
            "fn main() { let a = hs[i + 1](4) }",
            "import lib.{row}\nfn f(i: Int) { let a = row[i + 1] }",
            "import lib.{row}\nfn f(row: Array[Int]) { let a = row[0 + 1] }",
            "import lib.{row}\nfn f() { let g = fn(row) { row[0 + 1] } }",
            "struct B { hs: Array[fn(Int) -> Int] }\nfn main() { let a = b.hs[i + 1](4) }",
            "const Table: Array[Int] = [1, 2]\nfn f() -> Int { Table[0 + 1] }",
            "const TABLE: Array[Int] = [1, 2]\nfn f() -> Int { TABLE[0 + 1] }",
            "fn f(a: Int) -> Array[Int] { return[a + 1, 3] }",
            "fn f(a: Int) { let b = a\n [a + 1, 3] }",
            "fn f(v: Quantity[F64, m / s]) -> Quantity[F64, kg * m ^ 2] { v }",
            "newtype Age = Int where self >= 0",
            "fn f() -> Int { 1 }\nnewtype Age = Int where self >= 0",
            "trait T { fn f(self) -> Int }\nnewtype Age = Int where self >= 0",
            "fn f[T](x: T) -> Int where T: Show { 1 }",
            "// Vector[Int, N + 1]\nfn main() { let s = \"Vector[Int, 1 + 1] where N >= 1\" }",
        ] {
            assert_eq!(lexical_requires_stage2(src), None, "{src}");
        }
    }

    #[test]
    fn callback_borrows_need_stage2_and_plain_closures_do_not() {
        const HANDLES: &str = "affine struct Fd { id: Int }\nfn open(n: Int) -> Fd { Fd { id: n } }\nfn shut(f: Fd) -> Int { f.id }\nfn with(n: Int, local f: fn(Int) -> Int) -> Int { f(n) }\n";
        let reason = |body: &str| {
            stage_a_requires_stage2_source(&format!("{HANDLES}fn main() {{\n{body}\n}}\n"))
        };
        for body in [
            "let fd = open(1)\n  let n = with(2, fn(x) { x + fd.id })\n  let _ = shut(fd)",
            "let fd = open(1)\n  let n = { use x <- with(2)\n x + fd.id }\n  let _ = shut(fd)",
            "let fd = open(1)\n  let other = fd\n  let n = with(2, fn(x) { x + other.id })",
        ] {
            assert_eq!(reason(body), Some(CALLBACK_BORROW), "{body}");
        }
        for body in [
            "let fd = open(1)\n  let n = with(2, fn(x) { x + 1 })\n  let _ = shut(fd)",
            "let fd = open(1)\n  let n = with(shut(fd), fn(x) { x + 1 })",
            // A parameter or a pattern of `use` hides the handle.
            "let fd = open(1)\n  let _ = shut(fd)\n  let n = with(2, fn(fd) { fd + 1 })",
            "let fd = open(1)\n  let _ = shut(fd)\n  use fd <- with(2)\n  fd + 1",
            // Only the text of a string mentions it.
            "let fd = open(1)\n  let _ = shut(fd)\n  let n = with(2, fn(x) { \"fd.id\".len() })",
        ] {
            assert_eq!(reason(body), None, "{body}");
        }

        // The declarations and the borrow can be in different modules.
        let package_reason = |sources: &[(String, String)]| {
            stage0_only_reason_for_sources(sources, Guidance::Syntax)
        };
        let package = |body: &str| {
            [
                (
                    "handles",
                    HANDLES
                        .replace("affine", "pub affine")
                        .replace("fn ", "pub fn "),
                ),
                (
                    "main",
                    format!("import handles\nfn main() {{\n{body}\n}}\n"),
                ),
            ]
            .map(|(name, text)| (name.to_owned(), text))
        };
        assert_eq!(
            package_reason(&package(
                "let fd = handles.open(1)\n let _ = handles.with(2, fn(x) { x + fd.id })"
            )),
            Some(CALLBACK_BORROW)
        );
        assert_eq!(
            package_reason(&package(
                "let fd = handles.open(1)\n let _ = handles.with(2, fn(x) { x })"
            )),
            None
        );
    }

    /// The same bodies as the test of this name in compiler/stage2_req.shiki.
    #[test]
    fn callback_borrows_follow_aliases_branches_and_scopes() {
        const HANDLES: &str = "affine struct Fd { id: Int }\ntype Callback = fn() -> Int\ntype Again = Callback\ntype Count = Int\nfn open(n: Int) -> Fd { Fd { id: n } }\nfn shut(f: Fd) -> Int { f.id }\nfn with(n: Int, local f: fn(Int) -> Int) -> Int { f(n) }\nfn run(local f: Again) -> Int { f() }\nfn plain(local n: Count, f: fn(Int) -> Int) -> Int { f(n) }\n";
        let reason = |body: &str| {
            let main = format!("fn main() {{ let c = true\n let fd = open(1)\n{body}\n}}\n");
            let sources = [("handles", HANDLES.to_owned()), ("main", main)]
                .map(|(name, text)| (name.to_owned(), text));
            stage0_only_reason_for_sources(&sources, Guidance::FeaturesOnly)
        };
        for body in [
            "let h = if c { open(1) } else { open(2) }\n with(2, fn(x) { x + h.id })",
            "let h = if c { fd } else if c { let o = open(2)\n o } else { panic(\"x\") }\n with(2, fn(x) { x + h.id })",
            "let h = match c { true => open(1), false => { open(2) } }\n with(2, fn(x) { x + h.id })",
            "let h = { let o = open(2)\n o }\n with(2, fn(x) { x + h.id })",
            "{ let fd = 42\n with(fd, fn(x) { x }) }\n with(2, fn(x) { x + fd.id })",
            "match Some(open(2)) { Some(h) => with(2, fn(x) { x + h.id }), None => 0 }",
            "if let Some(h) = Some(fd) { with(2, fn(x) { x + h.id }) } else { 0 }",
            "with(2, fn(x) { let y = x\n let fd = y + fd.id\n fd })",
            "let fd = with(2, fn(x) { x + fd.id })",
            "with(2, fn(x) { f\"{fd.id}\".len() })",
            "with(1, fn(y) { with(2, fn(x) { x + fd.id }) })",
            "run(fn() { fd.id })",
            "use <- run()\n fd.id",
        ] {
            assert_eq!(reason(body), Some(CALLBACK_BORROW), "{body}");
        }
        for body in [
            "let fd = 42\n with(2, fn(x) { x + fd })",
            "let fd: Int = shut(fd)\n use x <- with(2)\n x + fd",
            "with(2, fn(x) { let fd = x\n fd })",
            "let n = if c { shut(open(1)) } else { 0 }\n with(2, fn(x) { x + n })",
            "let n = match c { true => shut(open(1)), false => 0 }\n with(2, fn(x) { x + n })",
            "let Fd { id } = fd\n with(2, fn(x) { x + id })",
            "for fd in 0..<2 { let _ = with(2, fn(x) { x + fd })\n () }",
            "match 3 { fd => with(2, fn(x) { x + fd }) }",
            "with(2, fn(x) { match x { fd => fd } })",
            "let n = fd.id\n run(fn() { n })",
            "plain(2, fn(x) { x })",
        ] {
            assert_eq!(reason(body), None, "{body}");
        }

        // The alias can come from another module.
        let imported = |result: &str| {
            let user = format!(
                "import types\nfn run(local f: types.Callback) -> Int {{ f() }}\nfn main() {{ let fd = types.open(1)\n let _ = run(fn() {{ {result} }})\n}}\n"
            );
            let types = "pub type Callback = fn() -> Int\npub affine struct Fd { id: Int }\npub fn open(n: Int) -> Fd { Fd { id: n } }\n";
            let sources = [("types", types.to_owned()), ("main", user)]
                .map(|(name, text)| (name.to_owned(), text));
            stage0_only_reason_for_sources(&sources, Guidance::Syntax)
        };
        assert_eq!(imported("fd.id"), Some(CALLBACK_BORROW));
        assert_eq!(imported("1"), None);
    }

    #[test]
    fn once_is_a_word_only_after_local_in_a_callback_parameter() {
        assert_eq!(
            stage_a_requires_stage2_source(
                "fn with(local once f: fn() -> Int) -> Int { f() }\nfn main() {}\n"
            ),
            Some("local once callback")
        );
        for source in [
            "fn with(local once: Array[Int]) -> Int { once.len() }\nfn main() {}\n",
            "fn main() { let once = 1\n  let linear = once + 1\n  () }\n",
        ] {
            assert_eq!(stage_a_requires_stage2_source(source), None, "{source}");
        }
    }

    #[test]
    fn generic_trait_bounds_exclude_edition2026_operator_bounds() {
        let op_bound = r#"
fn add_twice[T: Add[T, Output = T]](a: T, b: T) -> T {
  a + b
}
"#;
        assert!(stage_a_requires_stage2_source(op_bound).is_none());
        assert!(stage0_only_reason(op_bound, Guidance::Syntax).is_none());

        let concrete_bound = r#"
trait Conv[T] {
  fn conv(self: Self) -> T
}
fn to_int[X: Conv[Int]](x: X) -> Int {
  x.conv()
}
"#;
        assert!(stage_a_requires_stage2_source(concrete_bound).is_none());

        let generic_bound = r#"
trait Conv[T] {
  fn conv(self: Self) -> T
}
fn convert[T, X: Conv[T]](x: X) -> T {
  x.conv()
}
"#;
        assert!(needs_stage2_frontend(generic_bound));
        assert_eq!(
            stage_a_requires_stage2_source(generic_bound),
            Some("generic trait bound")
        );
        assert_eq!(
            stage0_only_reason(generic_bound, Guidance::Syntax),
            Some("generic trait bound")
        );
    }

    /// The same sources as `malformed_type_parameters_have_no_reason` in
    /// `compiler/stage2_req.shiki`.
    #[test]
    fn malformed_type_parameters_leave_the_error_to_the_parser() {
        let head = "trait Tag { fn tag(self: Self) -> String }\nstruct Box[T] { v: T }\n";
        for source in [
            "impl[,T] Tag for Box[T] {}",
            "impl[T,,U] Tag for Box[T] {}",
            "impl[,] Tag for Box[T] {}",
            "impl[] Tag for Box[T] {}",
            "impl[: Eq] Tag for Box[T] {}",
            "trait P[,T] {}",
            "trait P[,] {}",
            "trait P { fn p[,U](self: Self) }",
        ] {
            let src = format!("{head}{source}\nfn main() {{}}\n");
            let _ = needs_stage2_frontend(&src);
            let _ = stage_a_requires_stage2_source(&src);
            assert!(shiki_syntax::parse_syntax(&src).is_err(), "{source}");
        }
    }

    /// The same cases as `trait_forms_of_adr_0393_need_stage_2` in
    /// `compiler/stage2_req.shiki`.
    #[test]
    fn trait_forms_of_adr_0393_need_stage_2() {
        let head = "trait Tag { fn tag(self: Self) -> String }\nstruct Box[T] { v: T }\nstruct Pair[A, B] { a: A, b: B }\n";
        let body = " { fn tag(self: Self) -> String { \"\" } }\n";
        // Bounded receivers need Stage B confirmation, even when the body
        // does not use the bound. None of these forms requires Stage 2 outright.
        use StandaloneNeed::{Confirmation, Nothing};
        for (ordinary, need) in [
            ("impl[T] Tag for Box[T]", Nothing),
            ("impl[A, B] Tag for Pair[A, B]", Nothing),
            ("impl[T: Eq] Tag for Box[T]", Confirmation),
            ("impl[T: Eq] Tag for T", Confirmation),
            ("impl Tag for Int", Nothing),
            ("impl[A, B] Tag for (A, B)", Nothing),
            ("impl Box[Int]", Nothing),
        ] {
            let src = format!("{head}{ordinary}{body}");
            assert!(shiki_syntax::parse_syntax(&src).is_ok(), "{ordinary}");
            assert_eq!(standalone_need(&src), need, "{ordinary}");
            assert_eq!(stage_a_requires_stage2_source(&src), None, "{ordinary}");
            assert_eq!(
                stage0_only_reason(&src, Guidance::Syntax),
                None,
                "{ordinary}"
            );
        }
        for special in [
            "impl Tag for Box[Int]",
            "impl[T] Tag for Box[Array[T]]",
            "impl[A, B] Tag for Pair[B, A]",
            "impl[A] Tag for Pair[A, A]",
            "impl[A] Tag for Pair[A, Int]",
            "impl Tag for (Int, Int)",
            "impl Tag for Array[Int]",
        ] {
            let src = format!("{head}{special}{body}");
            assert!(shiki_syntax::parse_syntax(&src).is_err(), "{special}");
            assert!(needs_stage2_frontend(&src), "{special}");
            assert_eq!(
                stage_a_requires_stage2_source(&src),
                Some("specialized trait impl"),
                "{special}"
            );
        }
        for (src, reason) in [
            (
                "trait P[T: Eq] { fn p(self: Self) -> T }",
                Some("bounded trait type parameter"),
            ),
            (
                "trait P[T] { fn p(self: Self) -> T\n fn q[U: Eq](self: Self, u: U) -> U }",
                Some("bounded trait method type parameter"),
            ),
            (
                "trait P[T] { fn p(self: Self) -> T\n fn q[U](self: Self, u: U) -> U { u } }",
                None,
            ),
            (
                "struct S {}\nimpl S { fn q[U: Eq](self: Self, u: U) -> U { u } }",
                None,
            ),
            (
                "// impl Tag for Box[Int]\nfn main() { let s = \"trait P[T: Eq]\" }",
                None,
            ),
        ] {
            assert_eq!(stage0_only_reason(src, Guidance::Syntax), reason, "{src}");
            assert_eq!(shiki_syntax::parse_syntax(src).is_err(), reason.is_some());
        }
    }

    /// ADR 0470. `effect` before a name is a parameter only after `[` or `,`.
    #[test]
    fn effect_parameters_require_stage2() {
        let some = Some("effect parameter");
        for (src, expected) in [
            (
                "trait Run[effect e] { fn run(self: Self) -> Int effects { e } }",
                some,
            ),
            (
                "trait Serve[Req, Res, effect e] { fn serve(self: Self, r: Req) -> Res effects { e } }",
                some,
            ),
            (
                "fn go[effect e](f: fn() -> Int effects { e }) -> Int effects { e } { f() }",
                some,
            ),
            ("effect Ask(q: String) -> String\nfn main() {}", None),
            (
                "fn go(f: fn() -> Int effects { | e }) -> Int effects { | e } { f() }",
                None,
            ),
            (
                "// trait Run[effect e] {}\nfn main() { let s = \"[effect e]\" }",
                None,
            ),
        ] {
            assert_eq!(lexical_requires_stage2(src), expected, "{src}");
            assert_eq!(stage0_only_reason(src, Guidance::Syntax), expected, "{src}");
        }
    }

    #[test]
    fn codec_methods_require_stage2() {
        for (src, expected) in [
            (
                "struct S {}\nimpl S { fn read[T: Codec](self: Self) {} }",
                Some("Codec-bound method"),
            ),
            (
                "struct Route { handle: async fn(Int) -> Int effects { Async } }",
                Some("async callback field"),
            ),
            (
                "fn use_it(f: async fn(Int) -> Int effects { Async }) {}",
                None,
            ),
            (
                "impl[T, H: JsonHandler[T]] Handler for Adapter[T, H] {}",
                Some("generic impl bound"),
            ),
            ("fn read[T: Codec]() {}", None),
            (
                "struct S {}\nimpl S { fn read[T: Eq](self: Self) {} }",
                None,
            ),
            ("// impl S { fn read[T: Codec](self: Self) {} }", None),
        ] {
            assert_eq!(lexical_requires_stage2(src), expected);
            assert_eq!(stage0_only_reason(src, Guidance::Syntax), expected);
        }
    }

    /// Stage 0 parses Codec methods but rejects them during checking.
    #[test]
    fn no_file_that_stage_0_parses_has_a_trait_form_of_adr_0393() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut files = Vec::new();
        for dir in ["compiler", "examples", "crates"] {
            collect_shiki_files(&root.join(dir), &mut files);
        }
        assert!(files.len() > 100, "{}", files.len());
        for file in files {
            let Ok(text) = fs::read_to_string(&file) else {
                continue;
            };
            let tokens = lex_code(&text);
            let found = (0..tokens.len())
                .filter(|i| matches!(tokens[*i].text, "trait" | "impl"))
                .find_map(|i| trait_requires_stage2(&tokens, i));
            if found.is_some() && found != Some("Codec-bound method") {
                assert!(
                    shiki_syntax::parse_syntax(&text).is_err(),
                    "{}: {found:?}",
                    file.display()
                );
            }
        }
    }

    #[test]
    fn affine_invariant_and_local_affine_borrow_require_stage2() {
        let inv = "affine struct Session { id: Int, invariant id > 0 }\nfn main() {}\n";
        assert!(needs_stage2_frontend(inv));
        assert_eq!(
            stage_a_requires_stage2_source(inv),
            Some("affine struct with invariant")
        );
        assert_eq!(
            stage0_only_reason(inv, Guidance::FeaturesOnly),
            Some("affine struct with invariant")
        );

        let local_borrow = "affine struct Session { id: Int }\nfn inspect(local s: Session) -> Int { s.id }\nfn main() {}\n";
        assert!(needs_stage2_frontend(local_borrow));
        assert_eq!(
            stage_a_requires_stage2_source(local_borrow),
            Some("local affine borrow")
        );
        assert_eq!(
            stage0_only_reason(local_borrow, Guidance::FeaturesOnly),
            Some("local affine borrow")
        );

        let local_self = "affine struct Session { id: Int }\nimpl Session { fn peek(local self: Self) -> Int { self.id } }\nfn main() {}\n";
        assert_eq!(
            stage_a_requires_stage2_source(local_self),
            Some("local affine borrow")
        );

        // Non-affine local views remain Edition 2026 (do NOT require Stage 2).
        let view = "fn head(local s: StrView) -> Int { s.len() }\nfn main() {}\n";
        assert!(stage_a_requires_stage2_source(view).is_none());
        assert!(stage0_only_reason(view, Guidance::FeaturesOnly).is_none());

        // Cross-module local affine borrow MUST be caught even when either module
        // contains f-strings that prevent Stage 0 parsing (P1-5).
        let handles_fstr = "module handles\npub affine struct Handle { pub id: Int }\npub fn tag(n: Int) -> String { f\"h-{n}\" }\n";
        let main_fstr = "import handles\ntype H = handles.Handle\nfn peek(local h: H) -> Int { let _ = f\"{h.id}\"; h.id }\nfn main() {}\n";
        assert_eq!(
            stage0_only_reason_for_sources(
                &[
                    ("@".into(), main_fstr.into()),
                    ("handles".into(), handles_fstr.into()),
                ],
                Guidance::FeaturesOnly
            ),
            Some("local affine borrow")
        );
    }

    #[test]
    fn affine_linear_newtype_and_oneshot_require_stage2() {
        for (src, expected) in [
            (
                "pub affine newtype Nonce = String where self.len() > 0\nfn main() {}\n",
                Some("affine newtype declaration"),
            ),
            (
                "pub linear newtype Token[T] = T\nfn main() {}\n",
                Some("linear type declaration"),
            ),
            (
                "fn main() { let o = Oneshot(42)\n let _ = o.take() }\n",
                Some("standard one-shot wrapper"),
            ),
            (
                "fn main() { let m = MustConsume(42)\n let _ = m.take() }\n",
                Some("standard one-shot wrapper"),
            ),
            (
                "import std.oneshot\nfn main() { let o = oneshot.Oneshot(1)\n let _ = o.take() }\n",
                Some("standard one-shot wrapper"),
            ),
            (
                "// affine newtype Nonce = String\nfn main() { let _ = \"Oneshot MustConsume\" }\n",
                None,
            ),
            (
                "struct Oneshot { x: Int }\nfn main() { let o = Oneshot { x: 1 }\n let _ = o.x }\n",
                None,
            ),
            (
                "struct MustConsume { x: Int }\nfn main() { let m = MustConsume { x: 1 }\n let _ = m.x }\n",
                None,
            ),
            // P1-1: enum variants, non-std.oneshot selective imports, and import aliases shadow prelude names.
            (
                "enum TimerMode { Oneshot, Periodic }\nfn main() { let _ = TimerMode.Oneshot\n let _ = Oneshot }\n",
                None,
            ),
            (
                "import chan.{Oneshot}\nfn main() { let _ = Oneshot }\n",
                None,
            ),
            (
                "import foo as Oneshot\nfn main() { let _ = Oneshot.make() }\n",
                None,
            ),
            (
                "import foo.MustConsume\nfn main() { let _ = MustConsume.make() }\n",
                None,
            ),
            // Enum variant payload mentioning prelude Oneshot still requires Stage 2.
            (
                "enum Holder { Wrap(Oneshot[Int]) }\nfn main() {}\n",
                Some("standard one-shot wrapper"),
            ),
            (
                "import std.oneshot.{Oneshot}\nfn main() { let o = Oneshot(1)\n let _ = o.take() }\n",
                Some("standard one-shot wrapper"),
            ),
        ] {
            assert_eq!(stage_a_requires_stage2_source(src), expected, "{src}");
            assert_eq!(
                stage0_only_reason(src, Guidance::FeaturesOnly),
                expected,
                "{src}"
            );
            if !src.contains("import ") {
                assert_eq!(needs_stage2_frontend(src), expected.is_some(), "{src}");
            } else if expected.is_some() {
                assert!(needs_stage2_frontend(src), "{src}");
            }
        }
    }
}

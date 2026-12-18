use super::*;
use unicode_ident::{is_xid_continue, is_xid_start};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Trivia,
    Newline,
    Ident,
    Int,
    Float,
    String,
    Char,
    /// A loop label such as `'outer` (ADR 0099).
    Label,
    Symbol,
    Eof,
}

#[derive(Debug, Clone, Copy)]
pub struct Token {
    pub span: Span,
    pub kind: Kind,
}
impl Token {
    pub fn text(self, source: &str) -> &str {
        &source[self.span.start..self.span.end]
    }

    /// The NFC spelling used for identifiers during name resolution.
    pub fn identifier(self, source: &str) -> Option<String> {
        use unicode_normalization::UnicodeNormalization;
        if self.kind != Kind::Ident {
            return None;
        }
        let text = self.text(source);
        Some(if text.is_ascii() {
            text.to_owned()
        } else {
            text.nfc().collect()
        })
    }
}

pub fn lex(source: &str) -> Fallible<Vec<Token>> {
    lex_with(source, None)
}

/// Lex `source` the way the recovering parser does: every `SHK-L001`
/// diagnostic is collected instead of stopping at the first one, and the
/// token stream continues after each error. The self-hosted lexer
/// (`compiler/lexer.shiki`, ADR 0259) is compared against this output.
pub fn lex_recovering(source: &str) -> (Vec<Token>, Vec<Diagnostic>) {
    let mut diagnostics = Vec::new();
    let tokens = lex_with(source, Some(&mut diagnostics))
        .expect("a recovering lexer reports errors through its diagnostics");
    (tokens, diagnostics)
}

/// The value of an `Int`, `Float`, `String` or `Char` token, or its
/// `SHK-L002` diagnostic, exactly as the parser decodes it. `negative`
/// is set for a literal written after a unary minus (in patterns and
/// constants), which widens the signed range by one.
pub fn decode_literal(token: Token, source: &str, negative: bool) -> Fallible<Literal> {
    literal(token, source, negative)
}

pub(crate) fn lex_with(
    source: &str,
    diagnostics: Option<&mut Vec<Diagnostic>>,
) -> Fallible<Vec<Token>> {
    lex_with_file(source, 0, diagnostics)
}

pub(crate) fn lex_with_file(
    source: &str,
    file: usize,
    mut diagnostics: Option<&mut Vec<Diagnostic>>,
) -> Fallible<Vec<Token>> {
    let mut report = |d| match &mut diagnostics {
        Some(errors) => {
            errors.push(d);
            Ok(())
        }
        None => Err(d),
    };
    let mut tokens = Vec::with_capacity(source.len() / 4 + 8);
    let bytes = source.as_bytes();
    let mut pos = 0;
    let mut after_dot = false;
    while pos < bytes.len() {
        let start = pos;
        let b0 = bytes[start];
        let (c, len0) = if b0 < 0x80 {
            (b0 as char, 1)
        } else {
            let ch = source[start..].chars().next().unwrap();
            (ch, ch.len_utf8())
        };
        pos += len0;
        let input = &source[start..];
        let error = |end, msg| Diagnostic::new("SHK-L001", Span { file, start, end }, msg);
        let kind = match c {
            '\u{feff}' if start == 0 => Kind::Trivia,
            '\r' | '\n' => {
                if input.starts_with("\r\n") {
                    pos += 1;
                }
                Kind::Newline
            }
            ' ' | '\t' => {
                while matches!(bytes.get(pos), Some(b' ' | b'\t')) {
                    pos += 1;
                }
                Kind::Trivia
            }
            c if c.is_whitespace() => Kind::Trivia,
            '/' if input.starts_with("//") => {
                pos = start + input.find(['\n', '\r']).unwrap_or(input.len());
                Kind::Trivia
            }
            '/' if input.starts_with("/*") => {
                pos += 1;
                let mut depth = 1;
                while depth > 0 {
                    match source.as_bytes().get(pos..pos + 2) {
                        Some(b"/*") => {
                            depth += 1;
                            pos += 2;
                        }
                        Some(b"*/") => {
                            depth -= 1;
                            pos += 2;
                        }
                        Some(_) => pos += 1,
                        None => {
                            report(error(source.len(), "unterminated comment"))?;
                            pos = source.len();
                            break;
                        }
                    }
                }
                Kind::Trivia
            }
            // `r"..."`, `r#"..."#` and `r"""..."""`: raw text (ADR 0099). An
            // identifier `r` directly before a quote was always a syntax error.
            'r' if raw_string_start(&bytes[pos..]).is_some() => {
                let hashes = raw_string_start(&bytes[pos..]).unwrap();
                pos += hashes + 1;
                let multiline = bytes.get(pos..pos + 2) == Some(b"\"\"");
                let mut close = String::from(if multiline { "\"\"\"" } else { "\"" });
                close.push_str(&"#".repeat(hashes));
                if multiline {
                    pos += 2;
                }
                match source[pos..].find(close.as_str()) {
                    Some(n) if multiline || !source[pos..pos + n].contains(['\n', '\r']) => {
                        pos += n + close.len();
                        Kind::String
                    }
                    Some(n) => {
                        let line = pos + source[pos..pos + n].find(['\n', '\r']).unwrap();
                        report(error(
                            line,
                            "newline in raw string; use r\"\"\"...\"\"\" for multiline raw text",
                        ))?;
                        pos = line;
                        Kind::Symbol
                    }
                    None if !multiline && source[pos..].contains(['\n', '\r']) => {
                        let line = pos + source[pos..].find(['\n', '\r']).unwrap();
                        report(error(
                            line,
                            "newline in raw string; use r\"\"\"...\"\"\" for multiline raw text",
                        ))?;
                        pos = line;
                        Kind::Symbol
                    }
                    None => {
                        report(Diagnostic::new(
                            "SHK-L001",
                            Span {
                                file,
                                start,
                                end: source.len(),
                            },
                            format!("unterminated raw string; close it with {close}"),
                        ))?;
                        pos = source.len();
                        Kind::Symbol
                    }
                }
            }
            '_' | 'a'..='z' | 'A'..='Z' => Kind::Ident,
            c if !c.is_ascii() && is_xid_start(c) => Kind::Ident,
            // A positional field consumes one decimal index. The next dot
            // starts another projection, even in the absence of whitespace.
            '0'..='9' if after_dot => {
                while source.as_bytes().get(pos).is_some_and(u8::is_ascii_digit) {
                    pos += 1;
                }
                Kind::Int
            }
            '0'..='9' => {
                let (len, kind) = number(input);
                pos = start + len;
                kind
            }
            // `"""` starts a multiline string, which ends at the next unescaped
            // `"""`. Before Edition 2026 adopted it, `""` could never be directly
            // followed by another string literal.
            '"' if input.starts_with("\"\"\"") => {
                pos = start + 3;
                let mut escaped = false;
                loop {
                    if !escaped && bytes.get(pos..pos + 3) == Some(b"\"\"\"") {
                        pos += 3;
                        break Kind::String;
                    }
                    let Some(next) = source[pos..].chars().next() else {
                        report(error(
                            pos,
                            "unterminated multiline string; close it with \"\"\"",
                        ))?;
                        break Kind::Symbol;
                    };
                    pos += next.len_utf8();
                    escaped = !escaped && next == '\\';
                }
            }
            // `'name` not closed by a quote is a loop label. A character
            // literal such as `'a'` or `'_'` still closes after one character.
            '\'' if label_end(input).is_some() => {
                pos = start + label_end(input).unwrap();
                Kind::Label
            }
            '"' | '\'' => {
                let mut escaped = false;
                loop {
                    let Some(next) = source[pos..].chars().next() else {
                        report(error(pos, "unterminated literal"))?;
                        break Kind::Symbol;
                    };
                    if matches!(next, '\r' | '\n') {
                        report(error(
                            pos,
                            if c == '"' {
                                "newline in literal; use \\n or a multiline \"\"\"...\"\"\" string"
                            } else {
                                "newline in literal"
                            },
                        ))?;
                        break Kind::Symbol;
                    }
                    pos += next.len_utf8();
                    if !escaped && next == c {
                        break if c == '"' { Kind::String } else { Kind::Char };
                    }
                    escaped = !escaped && next == '\\';
                }
            }
            '(' | ')' | '[' | ']' | '{' | '}' | ';' | ',' | '^' | '~' | '?' | '@' => Kind::Symbol,
            '=' => {
                if bytes.get(start..start + 3) == Some(b"==>") {
                    pos = start + 3;
                } else if matches!(bytes.get(start + 1), Some(b'=' | b'>')) {
                    pos = start + 2;
                }
                Kind::Symbol
            }
            '.' => {
                if matches!(bytes.get(start..start + 3), Some(b"..<" | b"..=")) {
                    pos = start + 3;
                } else if bytes.get(start + 1) == Some(&b'.') {
                    pos = start + 2;
                }
                Kind::Symbol
            }
            '-' => {
                if matches!(bytes.get(start + 1), Some(b'>' | b'=')) {
                    pos = start + 2;
                }
                Kind::Symbol
            }
            '!' => {
                if bytes.get(start + 1) == Some(&b'=') {
                    pos = start + 2;
                }
                Kind::Symbol
            }
            '<' => {
                if matches!(bytes.get(start + 1), Some(b'=' | b'<')) {
                    pos = start + 2;
                }
                Kind::Symbol
            }
            '>' => {
                if matches!(bytes.get(start + 1), Some(b'=' | b'>')) {
                    pos = start + 2;
                }
                Kind::Symbol
            }
            '&' => {
                if bytes.get(start + 1) == Some(&b'&') {
                    pos = start + 2;
                }
                Kind::Symbol
            }
            '|' => {
                if matches!(bytes.get(start + 1), Some(b'|' | b'>')) {
                    pos = start + 2;
                }
                Kind::Symbol
            }
            '+' => {
                if bytes.get(start + 1) == Some(&b'=') {
                    pos = start + 2;
                }
                Kind::Symbol
            }
            '*' => {
                if matches!(bytes.get(start + 1), Some(b'=' | b'*')) {
                    pos = start + 2;
                }
                Kind::Symbol
            }
            '/' | '%' => {
                if bytes.get(start + 1) == Some(&b'=') {
                    pos = start + 2;
                }
                Kind::Symbol
            }
            ':' => {
                if bytes.get(start + 1) == Some(&b':') {
                    pos = start + 2;
                }
                Kind::Symbol
            }
            _ => {
                report(error(pos, "unexpected character"))?;
                Kind::Symbol
            }
        };
        if kind == Kind::Ident {
            while pos < bytes.len() {
                let b = bytes[pos];
                if b < 0x80 {
                    if b.is_ascii_alphanumeric() || b == b'_' {
                        pos += 1;
                    } else {
                        break;
                    }
                } else if let Some(next) = source[pos..]
                    .chars()
                    .next()
                    .filter(|&ch| is_xid_continue(ch))
                {
                    pos += next.len_utf8();
                } else {
                    break;
                }
            }
        }
        if !matches!(kind, Kind::Trivia | Kind::Newline) {
            after_dot = &source[start..pos] == ".";
        }
        tokens.push(Token {
            kind,
            span: Span {
                file,
                start,
                end: pos,
            },
        });
    }
    tokens.push(Token {
        kind: Kind::Eof,
        span: Span {
            file,
            start: pos,
            end: pos,
        },
    });
    Ok(tokens)
}

/// The number of `#` after an `r` that starts a raw string.
fn raw_string_start(rest: &[u8]) -> Option<usize> {
    let hashes = rest.iter().take_while(|&&b| b == b'#').count();
    (hashes <= 255 && rest.get(hashes) == Some(&b'"')).then_some(hashes)
}

/// The byte length of a loop label at the start of `input` (which starts
/// with a quote), or `None` for a character literal.
fn label_end(input: &str) -> Option<usize> {
    let mut chars = input[1..].char_indices();
    let (_, first) = chars.next()?;
    if !(first == '_' || first.is_ascii_alphabetic() || (!first.is_ascii() && is_xid_start(first)))
    {
        return None;
    }
    let end = chars
        .find(|&(_, c)| {
            !(c.is_ascii_alphanumeric() || c == '_' || (!c.is_ascii() && is_xid_continue(c)))
        })
        .map_or(input.len(), |(i, _)| i + 1);
    (input.as_bytes().get(end) != Some(&b'\'')).then_some(end)
}

/// Remove the indentation of a multiline string body (ADR 0099): an
/// opening line break, the closing delimiter's own line, and the longest
/// whitespace prefix common to the non-blank lines and that closing line.
/// Whitespace-only lines become empty. Line breaks are normalized to LF.
fn dedent(body: &str) -> String {
    let text = body.replace("\r\n", "\n").replace('\r', "\n");
    // A single line (`"""  hi"""`) is kept verbatim, spaces included.
    if !text.contains('\n') {
        return text;
    }
    let blank = |l: &str| l.bytes().all(|b| b == b' ' || b == b'\t');
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.len() > 1 && blank(lines[0]) {
        lines.remove(0);
    }
    let closing = if lines.len() > 1 && blank(lines[lines.len() - 1]) {
        lines.pop()
    } else {
        None
    };
    let mut prefix = closing;
    for line in lines.iter().filter(|l| !blank(l)) {
        let indent = &line[..line.len() - line.trim_start_matches([' ', '\t']).len()];
        prefix = Some(match prefix {
            None => indent,
            Some(p) => {
                let n = p
                    .bytes()
                    .zip(indent.bytes())
                    .take_while(|(a, b)| a == b)
                    .count();
                &p[..n]
            }
        });
    }
    let strip = prefix.map_or(0, str::len);
    let mut out = String::with_capacity(text.len());
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if !blank(line) {
            out.push_str(&line[strip..]);
        }
    }
    out
}

fn number(s: &str) -> (usize, Kind) {
    let bytes = s.as_bytes();
    let digits = |i: &mut usize| {
        while bytes
            .get(*i)
            .is_some_and(|c| c.is_ascii_digit() || *c == b'_')
        {
            *i += 1;
        }
    };
    let mut i = 0;
    let mut kind = Kind::Int;
    digits(&mut i);
    if bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i += 1;
        digits(&mut i);
        kind = Kind::Float;
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        digits(&mut i);
        kind = Kind::Float;
    }
    while bytes
        .get(i)
        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
    {
        i += 1;
    }
    (i, kind)
}

pub(crate) fn literal(token: Token, source: &str, negative: bool) -> Fallible<Literal> {
    let s = token.text(source);
    let fail = |message: String| Diagnostic::new("SHK-L002", token.span, message);
    let err = || fail("invalid or out-of-range literal".into());
    Ok(match token.kind {
        Kind::String if s.starts_with('r') => {
            let hashes = s[1..].bytes().take_while(|&b| b == b'#').count();
            let body = &s[1 + hashes..s.len() - hashes];
            Literal::String(
                if body.len() >= 6 && body.starts_with("\"\"\"") {
                    dedent(&body[3..body.len() - 3])
                } else {
                    body[1..body.len() - 1].to_owned()
                }
                .into(),
            )
        }
        Kind::String | Kind::Char => {
            let multiline = s.len() >= 6 && s.starts_with("\"\"\"");
            let dedented;
            let inner = if multiline {
                dedented = dedent(&s[3..s.len() - 3]);
                dedented.as_str()
            } else {
                &s[1..s.len() - 1]
            };
            let text = if !inner.contains('\\') {
                inner.to_owned()
            } else {
                let mut chars = inner.chars();
                let mut text = String::with_capacity(inner.len());
                while let Some(c) = chars.next() {
                    if c != '\\' {
                        text.push(c);
                        continue;
                    }
                    let escape = || {
                        fail(
                            "invalid escape; use \\n, \\r, \\t, \\0, \\\\, \\\", \\' or \\u{hex}"
                                .into(),
                        )
                    };
                    text.push(match chars.next().ok_or_else(escape)? {
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        '0' => '\0',
                        c @ ('\\' | '"' | '\'') => c,
                        'u' if chars.next() == Some('{') => {
                            let mut hex = String::new();
                            loop {
                                match chars.next() {
                                    Some('}') => break,
                                    Some(d) if d.is_ascii_hexdigit() && hex.len() < 6 => {
                                        hex.push(d)
                                    }
                                    _ => return Err(escape()),
                                }
                            }
                            u32::from_str_radix(&hex, 16)
                                .ok()
                                .and_then(char::from_u32)
                                .ok_or_else(|| {
                                    fail(format!("\\u{{{hex}}} is not a Unicode scalar value"))
                                })?
                        }
                        c => {
                            return Err(fail(format!(
                                "invalid escape \\{c}; use \\n, \\r, \\t, \\0, \\\\, \\\", \\' or \\u{{hex}}"
                            )));
                        }
                    });
                }
                text
            };
            if token.kind == Kind::Char {
                let mut it = text.chars();
                let several = || {
                    fail(
                        "a Char literal holds exactly one character; use \"...\" for a String"
                            .into(),
                    )
                };
                let c = it.next().ok_or_else(several)?;
                if it.next().is_some() {
                    return Err(several());
                }
                Literal::Char(c)
            } else {
                Literal::String(text.into())
            }
        }
        Kind::Int | Kind::Float => {
            let (base, digits) = match s.get(..2) {
                Some("0x") => (16, &s[2..]),
                Some("0b") => (2, &s[2..]),
                Some("0o") => (8, &s[2..]),
                _ => (10, s),
            };
            let float = token.kind == Kind::Float;
            let mut width = None;
            let mut dtype = Dtype::F64;
            let mut digits = digits;
            if float {
                for (suffix, dt) in [
                    ("bf16", Dtype::BF16),
                    ("f16", Dtype::F16),
                    ("f32", Dtype::F32),
                    ("f64", Dtype::F64),
                ] {
                    if let Some(n) = digits.strip_suffix(suffix) {
                        digits = n;
                        dtype = dt;
                        break;
                    }
                }
            } else if let Some(n) = digits.strip_suffix("i64") {
                digits = n;
            } else {
                for &w in Width::ALL {
                    if let Some(n) = digits.strip_suffix(w.suffix()) {
                        digits = n;
                        width = Some(w);
                        break;
                    }
                }
            }
            for (i, _) in digits.match_indices('_') {
                if i == 0
                    || !digits
                        .as_bytes()
                        .get(i + 1)
                        .is_some_and(|c| (*c as char).is_digit(base))
                    || !(digits.as_bytes()[i - 1] as char).is_digit(base)
                {
                    return Err(err());
                }
            }
            let repr: std::borrow::Cow<'_, str> = if !negative && !digits.contains('_') {
                std::borrow::Cow::Borrowed(digits)
            } else {
                let mut buf = String::with_capacity(digits.len() + usize::from(negative));
                if negative {
                    buf.push('-');
                }
                for b in digits.bytes() {
                    if b != b'_' {
                        buf.push(b as char);
                    }
                }
                std::borrow::Cow::Owned(buf)
            };
            if float {
                let f = dtype.round(repr.parse::<f64>().map_err(|_| err())?);
                if !f.is_finite() {
                    return Err(err());
                }
                if dtype == Dtype::F64 {
                    Literal::Float(f)
                } else {
                    Literal::Narrow(dtype, f)
                }
            } else if let Some(w) = width {
                Literal::Fixed(Box::new(w.parse(&repr, base).ok_or_else(|| {
                    fail(format!(
                        "{}{s} is out of range for {} ({}..={})",
                        if negative { "-" } else { "" },
                        w.name(),
                        w.limit("MIN").unwrap(),
                        w.limit("MAX").unwrap()
                    ))
                })?))
            } else {
                Literal::Int(i64::from_str_radix(&repr, base).map_err(|_| {
                    fail(format!(
                        "{}{s} is out of range for Int ({}..={})",
                        if negative { "-" } else { "" },
                        i64::MIN,
                        i64::MAX
                    ))
                })?)
            }
        }
        _ => Literal::Bool(s == "true"),
    })
}

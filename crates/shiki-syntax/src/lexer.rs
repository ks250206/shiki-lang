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
            '"' | '\'' => {
                let mut escaped = false;
                loop {
                    let Some(next) = source[pos..].chars().next() else {
                        report(error(pos, "unterminated literal"))?;
                        break Kind::Symbol;
                    };
                    if matches!(next, '\r' | '\n') {
                        report(error(pos, "newline in literal"))?;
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
    let err = || Diagnostic::new("SHK-L002", token.span, "invalid or out-of-range literal");
    Ok(match token.kind {
        Kind::String | Kind::Char => {
            let inner = &s[1..s.len() - 1];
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
                    text.push(match chars.next().ok_or_else(err)? {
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
                                    _ => return Err(err()),
                                }
                            }
                            u32::from_str_radix(&hex, 16)
                                .ok()
                                .and_then(char::from_u32)
                                .ok_or_else(err)?
                        }
                        _ => return Err(err()),
                    });
                }
                text
            };
            if token.kind == Kind::Char {
                let mut it = text.chars();
                let c = it.next().ok_or_else(err)?;
                if it.next().is_some() {
                    return Err(err());
                }
                Literal::Char(c)
            } else {
                Literal::String(text)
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
                Literal::Fixed(Box::new(w.parse(&repr, base).ok_or_else(err)?))
            } else {
                Literal::Int(i64::from_str_radix(&repr, base).map_err(|_| err())?)
            }
        }
        _ => Literal::Bool(s == "true"),
    })
}

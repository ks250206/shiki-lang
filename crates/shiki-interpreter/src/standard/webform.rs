//! Bounded, portable HTTP value adapters. No transport or filesystem access.
use super::{BYTE_LIMIT, Data, array, bytes, string, text};
use crate::value::Value as V;
use shiki_syntax::{Fallible, Span, TUPLE};

fn tuple(data: Vec<V>) -> Data<V> {
    V::variant(TUPLE, data, Span::default()).map_err(|d| d.message)
}

fn list(data: Vec<V>) -> Data<V> {
    V::array(data, Span::default()).map_err(|d| d.message)
}

fn encode(s: &str) -> Data<String> {
    const HEX: &[u8] = b"0123456789ABCDEF";
    let mut out = String::new();
    for c in s.bytes() {
        if c.is_ascii_alphanumeric() || b"-._~".contains(&c) {
            out.push(c as char);
        } else {
            out.push('%');
            out.push(HEX[(c >> 4) as usize] as char);
            out.push(HEX[(c & 15) as usize] as char);
        }
        if out.len() > BYTE_LIMIT {
            return Err("encoded text too large".into());
        }
    }
    Ok(out)
}

fn decode(s: &str, form: bool) -> Data<String> {
    if s.len() > BYTE_LIMIT {
        return Err("encoded text too large".into());
    }
    let mut raw = s.bytes();
    let mut out = Vec::with_capacity(s.len());
    while let Some(c) = raw.next() {
        let byte = match c {
            b'%' => {
                let mut digit = || {
                    raw.next()
                        .and_then(|d| (d as char).to_digit(16))
                        .ok_or("invalid percent encoding")
                };
                (digit()? * 16 + digit()?) as u8
            }
            b'+' if form => b' ',
            _ => c,
        };
        out.push(byte);
    }
    String::from_utf8(out).map_err(|_| "invalid UTF-8".into())
}

fn pairs(s: &str, as_parts: bool) -> Data<V> {
    if s.len() > BYTE_LIMIT {
        return Err("form too large".into());
    }
    let mut out = vec![];
    for item in s.split('&').filter(|s| !s.is_empty()) {
        if out.len() >= 256 {
            return Err("too many query parameters".into());
        }
        let (k, v) = item.split_once('=').unwrap_or((item, ""));
        let name = string(decode(k, true)?);
        let value = decode(v, true)?;
        out.push(if as_parts {
            tuple(vec![
                name,
                string(String::new()),
                string("text/plain".into()),
                array(value.into_bytes())?,
            ])?
        } else {
            tuple(vec![name, string(value)])?
        });
    }
    list(out)
}

fn parameters(s: &str) -> Data<(&str, Vec<(String, String)>)> {
    if s.len() > 8192 || s.chars().any(|c| c.is_control() && c != '\t') {
        return Err("invalid form header".into());
    }
    let (kind, mut tail) = s.split_once(';').unwrap_or((s, ""));
    let mut fields = Vec::new();
    while !tail.trim().is_empty() {
        let (key, rest) = tail.split_once('=').ok_or("invalid form parameter")?;
        let key = key.trim().to_ascii_lowercase();
        if fields.len() >= 32 || !token(&key) || fields.iter().any(|(k, _)| k == &key) {
            return Err("invalid or duplicate form parameter".into());
        }
        let value;
        if let Some(quoted) = rest.trim_start().strip_prefix('"') {
            let mut it = quoted.chars();
            let mut field = String::new();
            loop {
                match it.next().ok_or("unterminated quoted parameter")? {
                    '"' => break,
                    '\\' => field.push(it.next().ok_or("invalid escaped parameter")?),
                    c => field.push(c),
                }
            }
            value = field;
            let after = it.as_str().trim_start();
            tail = if after.is_empty() {
                ""
            } else {
                after.strip_prefix(';').ok_or("invalid form parameter")?
            };
        } else {
            let (unquoted, after) = rest.split_once(';').unwrap_or((rest, ""));
            if !token(unquoted.trim()) {
                return Err("invalid form token".into());
            }
            value = unquoted.trim().to_string();
            tail = after;
        }
        fields.push((key, value));
    }
    Ok((kind.trim(), fields))
}
fn token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c))
}
fn param<'a>(fields: &'a [(String, String)], key: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, v)| v.as_str())
}
fn multipart(boundary: &str, mut input: &[u8]) -> Data<V> {
    if !(1..=70).contains(&boundary.len())
        || boundary.ends_with(' ')
        || !boundary
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"'()+_,-./:=? ".contains(&b))
    {
        return Err("invalid multipart boundary".into());
    }
    let line = format!("\r\n--{boundary}");
    let mark = line.as_bytes();
    input = input
        .strip_prefix(&mark[2..])
        .ok_or("missing multipart start")?;
    let mut out = vec![];
    loop {
        if input == b"--" || input == b"--\r\n" {
            return list(out);
        }
        if out.len() >= 256 {
            return Err("too many form parts".into());
        }
        input = input
            .strip_prefix(b"\r\n")
            .ok_or("malformed multipart boundary")?;
        let head_end = input
            .windows(4)
            .take(8193)
            .position(|w| w == b"\r\n\r\n")
            .ok_or("invalid form headers")?;
        let head =
            std::str::from_utf8(&input[..head_end]).map_err(|_| "invalid form header encoding")?;
        let mut disposition = None;
        let mut kind = None;
        for header in head.split("\r\n") {
            let (key, v) = header.split_once(':').ok_or("malformed form header")?;
            if !token(key) || v.contains(['\r', '\n', '\0']) {
                return Err("invalid form header".into());
            }
            match key.to_ascii_lowercase().as_str() {
                "content-disposition" if disposition.is_none() => disposition = Some(v.trim()),
                "content-type" if kind.is_none() => kind = Some(v.trim()),
                "content-disposition" | "content-type" | "content-transfer-encoding" => {
                    return Err("unsupported or repeated form header".into());
                }
                _ => {}
            }
        }
        let (mode, fields) = parameters(disposition.ok_or("missing content disposition")?)?;
        if !mode.eq_ignore_ascii_case("form-data") {
            return Err("expected form-data".into());
        }
        let name = param(&fields, "name").ok_or("missing field name")?;
        let file = param(&fields, "filename").unwrap_or("");
        let body = &input[head_end + 4..];
        let end = body
            .windows(mark.len() + 2)
            .position(|w| w.starts_with(mark) && matches!(&w[mark.len()..], b"\r\n" | b"--"))
            .ok_or("missing closing boundary")?;
        out.push(tuple(vec![
            string(name.into()),
            string(file.into()),
            string(kind.unwrap_or("text/plain").into()),
            array(body[..end].to_vec())?,
        ])?);
        input = &body[end + mark.len()..];
    }
}
fn run(name: &str, a: &[V]) -> Data<V> {
    match name {
        "WebFormat.encode" => Ok(string(encode(text(&a[0]))?)),
        "WebFormat.decode" => Ok(string(decode(text(&a[0]), false)?)),
        "WebFormat.query" => pairs(text(&a[0]), false),
        "WebFormat.form" => {
            let V::Array(rows, _) = &a[1] else {
                unreachable!()
            };
            let limit = usize::try_from(a[2].integer()).map_err(|_| "invalid form limit")?;
            if rows.len() > limit.min(BYTE_LIMIT) {
                return Err("form too large".into());
            }
            let data = bytes(&a[1])?;
            let (kind, fields) = parameters(text(&a[0]))?;
            if kind.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
                pairs(
                    std::str::from_utf8(&data).map_err(|_| "invalid form encoding")?,
                    true,
                )
            } else if kind.eq_ignore_ascii_case("multipart/form-data") {
                multipart(
                    param(&fields, "boundary").ok_or("missing multipart boundary")?,
                    &data,
                )
            } else {
                Err("unsupported form type".into())
            }
        }
        "WebFormat.cookie" => {
            let (k, v) = (text(&a[0]), text(&a[1]));
            if !token(k)
                || !v
                    .bytes()
                    .all(|c| c.is_ascii_graphic() && !b"\",;\\".contains(&c))
                || k.len() + v.len() > 4000
            {
                return Err("invalid cookie".into());
            }
            Ok(string(format!("{k}={v}")))
        }
        _ => unreachable!(),
    }
}
pub(crate) fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    super::result(run(name, args), span)
}

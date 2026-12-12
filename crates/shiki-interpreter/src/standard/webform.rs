//! Bounded, portable HTTP value adapters. No transport or filesystem access.
use super::{BYTE_LIMIT, Data, array, array_slice, bytes, string, text};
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
    if s.len() > BYTE_LIMIT {
        return Err("encoded text too large".into());
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len().min(BYTE_LIMIT));
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        while i < bytes.len() {
            let c = bytes[i];
            if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_' | b'~') {
                i += 1;
            } else {
                break;
            }
        }
        if i > start {
            if out.len() + (i - start) > BYTE_LIMIT {
                return Err("encoded text too large".into());
            }
            out.extend_from_slice(&bytes[start..i]);
        }
        if i < bytes.len() {
            let c = bytes[i];
            if out.len() + 3 > BYTE_LIMIT {
                return Err("encoded text too large".into());
            }
            out.push(b'%');
            out.push(HEX[(c >> 4) as usize]);
            out.push(HEX[(c & 15) as usize]);
            i += 1;
        }
    }
    Ok(String::from_utf8(out).unwrap())
}

fn decode(s: &str, form: bool) -> Data<String> {
    if s.len() > BYTE_LIMIT {
        return Err("encoded text too large".into());
    }
    let raw_bytes = s.as_bytes();
    if !raw_bytes.iter().any(|&c| c == b'%' || (form && c == b'+')) {
        return Ok(s.to_owned());
    }
    let mut raw = raw_bytes.iter().copied();
    let mut out = Vec::with_capacity(raw_bytes.len());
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
fn find_boundary(body: &[u8], mark: &[u8], shift: &[usize; 256]) -> Option<usize> {
    let m = mark.len();
    if body.len() < m + 2 {
        return None;
    }
    let last = m - 1;
    let limit = body.len() - m - 2;
    let mut i = 0;
    while i <= limit {
        if body[i + last] == mark[last]
            && &body[i..i + m] == mark
            && matches!(&body[i + m..i + m + 2], b"\r\n" | b"--")
        {
            return Some(i);
        }
        i += shift[body[i + last] as usize];
    }
    None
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
    let mut shift = [mark.len(); 256];
    for (idx, &b) in mark[..mark.len() - 1].iter().enumerate() {
        shift[b as usize] = mark.len() - 1 - idx;
    }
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
            if key.eq_ignore_ascii_case("content-disposition") {
                if disposition.is_some() {
                    return Err("unsupported or repeated form header".into());
                }
                disposition = Some(v.trim());
            } else if key.eq_ignore_ascii_case("content-type") {
                if kind.is_some() {
                    return Err("unsupported or repeated form header".into());
                }
                kind = Some(v.trim());
            } else if key.eq_ignore_ascii_case("content-transfer-encoding") {
                return Err("unsupported or repeated form header".into());
            }
        }
        let (mode, fields) = parameters(disposition.ok_or("missing content disposition")?)?;
        if !mode.eq_ignore_ascii_case("form-data") {
            return Err("expected form-data".into());
        }
        let name = param(&fields, "name").ok_or("missing field name")?;
        let file = param(&fields, "filename").unwrap_or("");
        let body = &input[head_end + 4..];
        let end = find_boundary(body, mark, &shift).ok_or("missing closing boundary")?;
        out.push(tuple(vec![
            string(name.into()),
            string(file.into()),
            string(kind.unwrap_or("text/plain").into()),
            array_slice(&body[..end])?,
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

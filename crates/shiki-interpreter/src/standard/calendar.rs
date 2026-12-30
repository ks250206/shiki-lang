use super::{Data, int, string, text};
use crate::value::Value as V;
use jiff::{
    Timestamp,
    civil::{Date, DateTime},
    tz::{AmbiguousOffset, TimeZone},
};
use shiki_syntax::{Span, TUPLE};
use std::{cell::RefCell, fmt::Write as _};

// Millisecond bounds 0000-01-01T00:00:00.000Z..=9999-12-30T22:00:00.999Z.
// The upper bound is the last instant jiff's Timestamp holds; later UTC
// times in 9999 are a documented limit (ADR 0144).
const MIN_RFC3339_MS: i64 = -62_167_219_200_000;
const MAX_RFC3339_MS: i64 = 253_402_207_200_999;
const TZ_CACHE_CAPACITY: usize = 16;

thread_local! {
    static TZ_CACHE: RefCell<Vec<(String, TimeZone)>> = const { RefCell::new(Vec::new()) };
}

fn cached_zone(name: &str) -> Data<TimeZone> {
    if name == "UTC" {
        return Ok(TimeZone::UTC);
    }
    if let Some(found) = TZ_CACHE.with(|cache| {
        let mut entries = cache.borrow_mut();
        let pos = entries.iter().position(|(k, _)| k == name)?;
        let entry = entries.remove(pos);
        let tz = entry.1.clone();
        entries.push(entry);
        Some(tz)
    }) {
        return Ok(found);
    }
    let tz = TimeZone::get(name).map_err(|e| e.to_string())?;
    TZ_CACHE.with(|cache| {
        let mut entries = cache.borrow_mut();
        if entries.len() >= TZ_CACHE_CAPACITY {
            entries.remove(0);
        }
        entries.push((name.to_owned(), tz.clone()));
    });
    Ok(tz)
}
// Restrict the Temporal parser to the documented RFC 3339 profile: 1 to 9
// fractional digits, read down to the millisecond (ADR 0144). Never discard
// an offset or zone annotation.
fn datetime(s: &str, instant: bool) -> Data<()> {
    let bad = || {
        "expected YYYY-MM-DDTHH:MM:SS with an optional fraction of 1 to 9 digits and appropriate offset".to_string()
    };
    if !s.is_ascii() || !(19..=35).contains(&s.len()) || s.as_bytes()[10] != b'T' {
        return Err(bad());
    }
    for (i, b) in s.bytes().take(19).enumerate() {
        let valid = match i {
            4 | 7 => b == b'-',
            10 => b == b'T',
            13 | 16 => b == b':',
            _ => b.is_ascii_digit(),
        };
        if !valid {
            return Err(bad());
        }
    }
    if &s[17..19] >= "60" {
        return Err(bad());
    }
    let mut tail = &s[19..];
    if let Some(frac) = tail.strip_prefix('.') {
        let digits = frac.bytes().take_while(u8::is_ascii_digit).count();
        if !(1..=9).contains(&digits) {
            return Err(bad());
        }
        tail = &frac[digits..];
    }
    if !instant && tail.is_empty() {
        return Ok(());
    }
    if instant
        && (matches!(tail, "Z" | "z")
            || (tail.len() == 6
                && tail.starts_with(['+', '-'])
                && &tail[3..4] == ":"
                && tail[1..3].bytes().all(|b| b.is_ascii_digit())
                && tail[4..6].bytes().all(|b| b.is_ascii_digit())
                && &tail[1..3] < "24"
                && &tail[4..6] < "60"))
    {
        return Ok(());
    }
    Err(bad())
}

pub fn call(name: &str, args: &[V], span: Span) -> shiki_syntax::Fallible<V> {
    super::result(run(name, args, span), span)
}

/// Timestamps outside years -9999..=9999 (ISO 8601 four-digit years). The
/// library's own message names an internal parameter (issue #192).
fn out_of_range() -> String {
    "timestamp outside the supported range: years -9999 to 9999 (milliseconds -377705023201000..=253402207200999)".into()
}

/// A parsed instant outside what `Timestamp` holds. The last instant is
/// 9999-12-30T22:00:00.999Z because every instant must have a local time in
/// years 0000..=9999 at any offset up to 25 hours (ADR 0144).
fn text_out_of_range() -> String {
    "date and time outside the supported range 0000-01-01T00:00:00Z..=9999-12-30T22:00:00.999Z"
        .into()
}

/// Milliseconds since the epoch, rounding toward negative infinity so that
/// sub-millisecond digits are dropped as written, also before 1970.
fn floor_millis(t: Timestamp) -> i64 {
    // In range: |nanoseconds| / 1e6 fits i64 for every jiff timestamp.
    t.as_nanosecond().div_euclid(1_000_000) as i64
}

fn instant_millis(t: Timestamp) -> Data<i64> {
    let ms = floor_millis(t);
    if !(MIN_RFC3339_MS..=MAX_RFC3339_MS).contains(&ms) {
        return Err(text_out_of_range());
    }
    Ok(ms)
}

/// The numbers that `-` prints without padding, as in `%-m` (#1177).
const PADDED: &str = "YymdeHIMSj";

/// strftime-style patterns are limited to a documented subset of
/// conversions so that the language, not the library, defines them.
fn check_pattern(pattern: &str, parse: bool) -> Data<()> {
    if pattern.len() > 256 {
        return Err("time pattern longer than 256 bytes".into());
    }
    let mut rest = pattern;
    while let Some(i) = rest.find('%') {
        rest = &rest[i + 1..];
        let spec = ["%", ".3f", ".f", "3f", ":z"]
            .into_iter()
            .find(|p| rest.starts_with(p))
            .map(str::len)
            .or_else(|| {
                let c = rest.chars().next()?;
                let ok = "YymdeHIMSpPjaAbBFTRzfs".contains(c) || (c == 'Z' && !parse);
                ok.then_some(c.len_utf8())
            })
            .or_else(|| {
                let c = rest.strip_prefix('-')?.chars().next()?;
                (!parse && PADDED.contains(c)).then_some(2)
            });
        match spec {
            Some(n) => rest = &rest[n..],
            None => {
                let length = if rest.starts_with('-') { 2 } else { 3 };
                let shown: String = rest.chars().take(length).collect();
                return Err(if shown.starts_with('Z') {
                    "%Z (zone abbreviation) can only be formatted, not parsed; use %z or %:z".into()
                } else if let Some(c) = shown.strip_prefix('-')
                    && !c.is_empty()
                    && PADDED.contains(c)
                {
                    format!(
                        "%-{c} (without padding) can only be formatted, not parsed; %{c} also reads numbers without padding"
                    )
                } else {
                    format!("unsupported time pattern directive '%{shown}'")
                });
            }
        }
    }
    Ok(())
}

fn ambiguous_instants(dt: DateTime, zone: &TimeZone, span: Span) -> Data<V> {
    // The date and time are already valid, so a failure here is the range.
    let err = |_: jiff::Error| text_out_of_range();
    let t = zone.to_ambiguous_timestamp(dt);
    let instants = match t.offset() {
        AmbiguousOffset::Gap { .. } => vec![],
        AmbiguousOffset::Fold { .. } => {
            vec![t.earlier().map_err(err)?, t.later().map_err(err)?]
        }
        AmbiguousOffset::Unambiguous { .. } => vec![t.unambiguous().map_err(err)?],
    };
    let mut out = Vec::with_capacity(instants.len());
    for v in instants {
        out.push(int(instant_millis(v)?));
    }
    V::array(out, span).map_err(|e| e.message)
}

fn run(name: &str, a: &[V], span: Span) -> Data<V> {
    let err = |e: jiff::Error| e.to_string();
    match name {
        "Calendar.date" => {
            let s = text(&a[0]);
            if s.len() != 10 {
                return Err("expected YYYY-MM-DD".into());
            }
            let d = s.parse::<Date>().map_err(err)?;
            let rendered = d.to_string();
            if rendered != s {
                return Err("expected YYYY-MM-DD".into());
            }
            Ok(string(rendered))
        }
        "Calendar.parse" => {
            let s = text(&a[0]);
            datetime(s, true)?;
            // A valid civil date and time whose instant jiff cannot hold
            // (such as 9999-12-31T23:59:59Z) is a range error, not a syntax
            // error with the library's internal wording.
            let civil = s.len() - if s.ends_with(['Z', 'z']) { 1 } else { 6 };
            s[..civil].parse::<DateTime>().map_err(err)?;
            let ts = s.parse::<Timestamp>().map_err(|_| text_out_of_range())?;
            Ok(int(instant_millis(ts)?))
        }
        "Calendar.strftime" => {
            let ms = a[0].integer();
            let zone = text(&a[1]);
            let pattern = text(&a[2]);
            check_pattern(pattern, false)?;
            let timestamp = Timestamp::from_millisecond(ms).map_err(|_| out_of_range())?;
            if !(MIN_RFC3339_MS..=MAX_RFC3339_MS).contains(&ms) {
                return Err("outside RFC 3339 year range".into());
            }
            let z = timestamp.to_zoned_datetime(cached_zone(zone)?);
            if !(0..=9999).contains(&z.year()) {
                return Err("local date outside years 0000..=9999".into());
            }
            Ok(string(z.strftime(pattern).to_string()))
        }
        "Calendar.strptime" => {
            let s = text(&a[0]);
            let pattern = text(&a[1]);
            check_pattern(pattern, true)?;
            if s.len() > 1024 {
                return Err("date and time text longer than 1024 bytes".into());
            }
            let zone = cached_zone(text(&a[2]))?;
            let tm = jiff::fmt::strtime::parse(pattern, s).map_err(err)?;
            if tm.timestamp().is_some() || tm.offset().is_some() {
                let ts = tm.to_timestamp().map_err(|e| {
                    if tm.to_datetime().is_ok() || tm.timestamp().is_some() {
                        text_out_of_range()
                    } else {
                        e.to_string()
                    }
                })?;
                return V::array(vec![int(instant_millis(ts)?)], span).map_err(|e| e.message);
            }
            let dt = tm.to_datetime().map_err(err)?;
            if !(0..=9999).contains(&dt.year()) {
                return Err(text_out_of_range());
            }
            ambiguous_instants(dt, &zone, span)
        }
        "Calendar.format" | "Calendar.format_millis" => {
            let fixed = name == "Calendar.format_millis";
            let ms = a[0].integer();
            let timestamp = Timestamp::from_millisecond(ms).map_err(|_| out_of_range())?;
            let zone = text(&a[1]);
            if !(MIN_RFC3339_MS..=MAX_RFC3339_MS).contains(&ms) {
                return Err("outside RFC 3339 year range".into());
            }
            if zone == "UTC" {
                return Ok(string(if fixed {
                    format!("{timestamp:.3}")
                } else {
                    timestamp.to_string()
                }));
            }
            let tz = cached_zone(zone)?;
            let z = timestamp.to_zoned_datetime(tz);
            let off_secs = z.offset().seconds();
            if !(0..=9999).contains(&z.year()) || off_secs % 60 != 0 {
                return Err("local date or offset outside RFC 3339 profile".into());
            }
            let mut out = String::with_capacity(29);
            let dt = z.datetime();
            if fixed {
                let _ = write!(out, "{dt:.3}");
            } else {
                let _ = write!(out, "{dt}");
            }
            let sign = if off_secs < 0 { '-' } else { '+' };
            let mins = off_secs.unsigned_abs() / 60;
            let _ = write!(out, "{sign}{:02}:{:02}", mins / 60, mins % 60);
            Ok(string(out))
        }
        "Calendar.resolve" => {
            let s = text(&a[0]);
            datetime(s, false)?;
            let dt = s.parse::<DateTime>().map_err(err)?;
            ambiguous_instants(dt, &cached_zone(text(&a[1]))?, span)
        }
        "Calendar.parts" => {
            let timestamp =
                Timestamp::from_millisecond(a[0].integer()).map_err(|_| out_of_range())?;
            let zone = text(&a[1]);
            let tz = cached_zone(zone)?;
            let z = timestamp.to_zoned_datetime(tz);
            if !(0..=9999).contains(&z.year()) {
                return Err("outside RFC 3339 year range".into());
            }
            let millis = i64::from(z.millisecond());
            V::variant(
                TUPLE,
                vec![
                    int(i64::from(z.year())),
                    int(i64::from(z.month())),
                    int(i64::from(z.day())),
                    int(i64::from(z.hour())),
                    int(i64::from(z.minute())),
                    int(i64::from(z.second())),
                    int(millis),
                ],
                span,
            )
            .map_err(|e| e.message)
        }
        _ => unreachable!(),
    }
}

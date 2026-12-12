use super::{Data, int, string, text};
use crate::value::Value as V;
use jiff::{
    Timestamp,
    civil::{Date, DateTime},
    tz::{AmbiguousOffset, TimeZone},
};
use shiki_syntax::{Span, TUPLE};
// Restrict the Temporal parser to the documented millisecond RFC 3339
// profile. Never discard an offset, zone annotation or fractional digit.
fn datetime(s: &str, instant: bool) -> Data<()> {
    let bad = || {
        "expected YYYY-MM-DDTHH:MM:SS with optional milliseconds and appropriate offset".to_string()
    };
    if !s.is_ascii() || !(19..=29).contains(&s.len()) || s.as_bytes()[10] != b'T' {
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
        if !(1..=3).contains(&digits) {
            return Err(bad());
        }
        tail = &frac[digits..];
    }
    if !instant && tail.is_empty() {
        return Ok(());
    }
    if instant
        && (tail == "Z"
            || (tail.len() == 6
                && tail.starts_with(['+', '-'])
                && &tail[3..4] == ":"
                && &tail[1..3] < "24"
                && &tail[4..6] < "60"
                && tail != "-00:00"))
    {
        return Ok(());
    }
    Err(bad())
}

pub(crate) fn call(name: &str, args: &[V], span: Span) -> shiki_syntax::Fallible<V> {
    super::result(run(name, args, span), span)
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
            if d.to_string() != s {
                return Err("expected YYYY-MM-DD".into());
            }
            Ok(string(d.to_string()))
        }
        "Calendar.parse" => {
            let s = text(&a[0]);
            datetime(s, true)?;
            let ts = s.parse::<Timestamp>().map_err(err)?;
            if !(0..=9999).contains(&ts.to_zoned_datetime(TimeZone::UTC).year()) {
                return Err("outside RFC 3339 year range".into());
            }
            Ok(int(ts.as_millisecond()))
        }
        "Calendar.format" | "Calendar.format_millis" => {
            let fixed = name == "Calendar.format_millis";
            let timestamp = Timestamp::from_millisecond(a[0].integer()).map_err(err)?;
            let zone = text(&a[1]);
            if !(0..=9999).contains(&timestamp.to_zoned_datetime(TimeZone::UTC).year()) {
                return Err("outside RFC 3339 year range".into());
            }
            if zone == "UTC" {
                return Ok(string(if fixed {
                    format!("{timestamp:.3}")
                } else {
                    timestamp.to_string()
                }));
            }
            let z = timestamp.in_tz(zone).map_err(err)?;
            if !(0..=9999).contains(&z.year()) || z.offset().seconds() % 60 != 0 {
                return Err("local date or offset outside RFC 3339 profile".into());
            }
            let local = if fixed {
                format!("{:.3}", z.datetime())
            } else {
                z.datetime().to_string()
            };
            Ok(string(format!("{local}{}", z.strftime("%:z"))))
        }
        "Calendar.resolve" => {
            let s = text(&a[0]);
            datetime(s, false)?;
            let dt = s.parse::<DateTime>().map_err(err)?;
            let zone = TimeZone::get(text(&a[1])).map_err(err)?;
            let t = zone.to_ambiguous_timestamp(dt);
            let instants = match t.offset() {
                AmbiguousOffset::Gap { .. } => vec![],
                AmbiguousOffset::Fold { .. } => {
                    vec![t.earlier().map_err(err)?, t.later().map_err(err)?]
                }
                AmbiguousOffset::Unambiguous { .. } => vec![t.unambiguous().map_err(err)?],
            };
            V::array(
                instants
                    .into_iter()
                    .map(|v| int(v.as_millisecond()))
                    .collect(),
                span,
            )
            .map_err(|e| e.message)
        }
        "Calendar.parts" => {
            let timestamp = Timestamp::from_millisecond(a[0].integer()).map_err(err)?;
            let zone = text(&a[1]);
            let z = if zone == "UTC" {
                timestamp.to_zoned_datetime(TimeZone::UTC)
            } else {
                timestamp.in_tz(zone).map_err(err)?
            };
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

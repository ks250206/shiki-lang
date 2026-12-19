use super::abi::{Output, text};
use jiff::{Timestamp, civil::DateTime, tz::TimeZone};

// Match ADR 0144. Jiff's general Temporal parser also accepts annotations
// and can silently discard offsets on civil dates.
fn datetime(bytes: &[u8], instant: bool) -> Option<&str> {
    let s = text(bytes)?;
    if !s.is_ascii() || !(19..=35).contains(&s.len()) || &s[17..19] >= "60" {
        return None;
    }
    for (b, prototype) in s.bytes().zip(b"0000-00-00T00:00:00") {
        if (*prototype == b'0' && !b.is_ascii_digit()) || (*prototype != b'0' && b != *prototype) {
            return None;
        }
    }
    let mut rest = &s[19..];
    if let Some(fraction) = rest.strip_prefix('.') {
        let n = fraction.bytes().take_while(u8::is_ascii_digit).count();
        if !(1..=9).contains(&n) {
            return None;
        }
        rest = &fraction[n..];
    }
    let valid = if instant {
        matches!(rest, "Z" | "z")
            || (rest.len() == 6
                && rest.starts_with(['+', '-'])
                && &rest[3..4] == ":"
                && &rest[1..3] < "24"
                && &rest[4..6] < "60")
    } else {
        rest.is_empty()
    };
    valid.then_some(s)
}

fn instant(ms: &[u8]) -> Option<Timestamp> {
    Timestamp::from_millisecond(text(ms)?.parse().ok()?).ok()
}

pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    let value = match (op, args) {
        ("parse", [s]) => datetime(s, true)?
            .parse::<Timestamp>()
            .ok()?
            .as_millisecond()
            .to_string(),
        ("format", [ms]) => instant(ms)?.to_string(),
        ("zone", [name]) => TimeZone::get(text(name)?).ok()?.iana_name()?.to_owned(),
        ("to_timestamp", [name, civil]) => {
            let dt = datetime(civil, false)?.parse::<DateTime>().ok()?;
            TimeZone::get(text(name)?)
                .ok()?
                .to_ambiguous_timestamp(dt)
                .unambiguous()
                .ok()?
                .as_millisecond()
                .to_string()
        }
        (_, [name, ms]) => {
            let tz = TimeZone::get(text(name)?).ok()?;
            let ts = instant(ms)?;
            match op {
                "to_civil" => tz.to_datetime(ts).to_string(),
                "offset" => tz.to_offset(ts).seconds().to_string(),
                "next_transition" => tz
                    .following(ts)
                    .next()?
                    .timestamp()
                    .as_millisecond()
                    .to_string(),
                "previous_transition" => tz
                    .preceding(ts)
                    .next()?
                    .timestamp()
                    .as_millisecond()
                    .to_string(),
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(value.into_bytes())
}

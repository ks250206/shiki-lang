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
                && rest[1..3].bytes().all(|b| b.is_ascii_digit())
                && rest[4..6].bytes().all(|b| b.is_ascii_digit())
                && &rest[1..3] < "24"
                && &rest[4..6] < "60")
    } else {
        rest.is_empty()
    };
    valid.then_some(s)
}

const MIN_RFC3339_MS: i64 = -62_167_219_200_000;
const MAX_RFC3339_MS: i64 = 253_402_300_799_999;

fn checked(ms: i64) -> Option<i64> {
    (MIN_RFC3339_MS..=MAX_RFC3339_MS)
        .contains(&ms)
        .then_some(ms)
}

fn instant(ms: &[u8]) -> Option<Timestamp> {
    Timestamp::from_millisecond(checked(text(ms)?.parse().ok()?)?).ok()
}

fn millis(t: Timestamp) -> Option<i64> {
    checked(t.as_nanosecond().div_euclid(1_000_000) as i64)
}

fn resolve(dt: DateTime, zone: TimeZone) -> Option<String> {
    use jiff::tz::AmbiguousOffset;
    if !(0..=9999).contains(&dt.year()) {
        return None;
    }
    let t = zone.to_ambiguous_timestamp(dt);
    Some(match t.offset() {
        AmbiguousOffset::Gap { .. } => "[]".into(),
        AmbiguousOffset::Fold { .. } => format!(
            "[{},{}]",
            millis(t.earlier().ok()?)?,
            millis(t.later().ok()?)?
        ),
        AmbiguousOffset::Unambiguous { .. } => format!("[{}]", millis(t.unambiguous().ok()?)?),
    })
}

fn pattern(bytes: &[u8], parse: bool) -> Option<&str> {
    if bytes.len() > 256 {
        return None;
    }
    let pattern = text(bytes)?;
    let mut rest = pattern;
    while let Some((_, tail)) = rest.split_once('%') {
        let len = ["%", ".3f", ".f", "3f", ":z"]
            .into_iter()
            .find(|p| tail.starts_with(p))
            .map(str::len)
            .or_else(|| {
                let c = tail.chars().next()?;
                ("YymdeHIMSpPjaAbBFTRzfs".contains(c) || (!parse && c == 'Z')).then_some(1)
            })
            .or_else(|| {
                let c = tail.strip_prefix('-')?.chars().next()?;
                (!parse && "YymdeHIMSj".contains(c)).then_some(2)
            })?;
        rest = &tail[len..];
    }
    Some(pattern)
}

pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    #[cfg(feature = "science")]
    if op.starts_with("Calendar.") {
        return super::science::calendar(op, args);
    }
    let zone = |name: &[u8]| TimeZone::get(text(name)?).ok();
    let value = match (op, args) {
        ("parse", [s]) => millis(datetime(s, true)?.parse().ok()?)?.to_string(),
        ("format", [ms]) => instant(ms)?.to_string(),
        ("zone", [name]) => zone(name)?.iana_name()?.to_owned(),
        ("to_timestamp", [name, civil]) => {
            let dt = datetime(civil, false)?.parse().ok()?;
            millis(zone(name)?.to_ambiguous_timestamp(dt).unambiguous().ok()?)?.to_string()
        }
        ("resolve", [civil, name]) => resolve(datetime(civil, false)?.parse().ok()?, zone(name)?)?,
        ("strftime", [ms, name, fmt]) => {
            let z = instant(ms)?.to_zoned_datetime(zone(name)?);
            if !(0..=9999).contains(&z.year()) {
                return None;
            }
            z.strftime(pattern(fmt, false)?).to_string()
        }
        ("strptime", [s, fmt, name]) if s.len() <= 1024 => {
            let tz = zone(name)?;
            let tm = jiff::fmt::strtime::parse(pattern(fmt, true)?, text(s)?).ok()?;
            if tm.timestamp().is_some() || tm.offset().is_some() {
                format!("[{}]", millis(tm.to_timestamp().ok()?)?)
            } else {
                resolve(tm.to_datetime().ok()?, tz)?
            }
        }
        (_, [name, ms]) => {
            let tz = zone(name)?;
            let ts = instant(ms)?;
            match op {
                "to_civil" => {
                    let dt = tz.to_datetime(ts);
                    if dt.year() < 0 {
                        return None;
                    }
                    dt.to_string()
                }
                "offset" => tz.to_offset(ts).seconds().to_string(),
                "next_transition" => millis(tz.following(ts).next()?.timestamp())?.to_string(),
                "previous_transition" => millis(tz.preceding(ts).next()?.timestamp())?.to_string(),
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(value.into_bytes())
}

#[test]
fn check_bounds_and_offsets() {
    for s in ["1970-01-01T00:00:00+0!:00", "1970-01-01T00:00:00+00:0!"] {
        assert!(datetime(s.as_bytes(), true).is_none());
    }
    assert_eq!(
        run("format", &[b"-62167219200000"]).unwrap(),
        b"0000-01-01T00:00:00Z"
    );
    assert!(run("format", &[b"253402300800000"]).is_none());
    assert!(run("to_civil", &[b"America/New_York", b"-62167219200000"]).is_none());
    assert_eq!(
        run("to_timestamp", &[b"UTC", b"1969-12-31T23:59:59.999999"]).unwrap(),
        b"-1"
    );
    assert_eq!(
        run(
            "strptime",
            &[b"1970-01-01 01:00:00+01:00", b"%F %T%:z", b"UTC"]
        )
        .unwrap(),
        b"[0]"
    );
    assert!(run("strptime", &[b"UTC", b"%Z", b"UTC"]).is_none());
    // `-` drops the padding of a number, and only of a number.
    assert_eq!(
        run("strftime", &[b"1798729500000", b"Asia/Tokyo", b"%-m/%-d"]).unwrap(),
        b"1/1"
    );
    for fmt in [&b"%-Z"[..], b"%-", b"%-%", b"%--m"] {
        assert!(run("strftime", &[b"0", b"UTC", fmt]).is_none());
    }
    assert!(run("strptime", &[b"1", b"%-m", b"UTC"]).is_none());
}

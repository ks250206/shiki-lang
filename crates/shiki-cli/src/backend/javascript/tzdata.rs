//! The time zone data of the interpreter's bundled IANA database, emitted
//! for the JavaScript std.time runtime so that both backends resolve zones
//! from the same TZif files (ADR 0178).

use std::collections::HashMap;

/// A JavaScript declaration of the packed database, which `calDatabase` in
/// calendar.mjs reads (ADR 0483).
pub(super) fn module() -> String {
    let packed = shiki_interpreter::deflate(&columns());
    format!("const TZ_DATA_BLOB = \"{}\";\n", base64(&packed))
}

/// What a zone's rules are read from: the 64-bit block of a TZif file (RFC
/// 9636) without the parts that `std.time` does not use.
struct Zone {
    /// Seconds since the epoch, in ascending order.
    times: Vec<i64>,
    /// The type from each time on.
    kinds: Vec<u8>,
    /// Offset in seconds, whether it is daylight saving time and where its
    /// abbreviation starts.
    types: Vec<(i32, u8, u8)>,
    /// Each ends with a NUL.
    abbreviations: Vec<u8>,
    /// The POSIX rule after the last time.
    footer: Vec<u8>,
}

fn zone(data: &[u8]) -> Zone {
    fn number<const N: usize>(data: &mut &[u8]) -> [u8; N] {
        let (first, rest) = data.split_first_chunk().expect("whole TZif file");
        *data = rest;
        *first
    }
    // Leap seconds would need a field of their own.
    fn header(data: &mut &[u8]) -> [usize; 4] {
        let start: [u8; 20] = number(data);
        assert!(start.starts_with(b"TZif") && start[4] >= b'2');
        let [isut, isstd, leap, time, kind, chars] =
            std::array::from_fn(|_| u32::from_be_bytes(number(data)) as usize);
        assert_eq!(leap, 0);
        [isut + isstd, time, kind, chars]
    }
    let mut data = data;
    let [marks, time, kind, chars] = header(&mut data);
    data = &data[time * 5 + kind * 6 + chars + marks..];
    let [marks, time, kind, chars] = header(&mut data);
    let times = (0..time).map(|_| i64::from_be_bytes(number(&mut data)));
    let times = times.collect();
    let kinds = data[..time].to_vec();
    data = &data[time..];
    let types = (0..kind)
        .map(|_| {
            let offset = i32::from_be_bytes(number(&mut data));
            let [dst, name] = number(&mut data);
            (offset, dst, name)
        })
        .collect();
    let abbreviations = data[..chars].to_vec();
    let footer = data[chars + marks..]
        .strip_prefix(b"\n")
        .and_then(|rest| rest.strip_suffix(b"\n"))
        .expect("TZif footer")
        .to_vec();
    Zone {
        times,
        kinds,
        types,
        abbreviations,
        footer,
    }
}

/// The database with like values next to each other: transitions repeat
/// after the same number of quarter hours in many years and zones. A number
/// has seven bits in each byte, lowest first, and a text ends with a newline.
fn columns() -> Vec<u8> {
    let mut indices: HashMap<&[u8], usize> = HashMap::new();
    let mut zones = vec![];
    let mut names = vec![];
    for name in jiff_tzdb::available() {
        let Some((_, data)) = jiff_tzdb::get(name) else {
            continue;
        };
        let index = *indices.entry(data).or_insert_with(|| {
            zones.push(zone(data));
            zones.len() - 1
        });
        names.push((name, index));
    }
    let mut out = vec![];
    number(&mut out, zones.len() as u64);
    for zone in &zones {
        number(&mut out, zone.times.len() as u64);
        number(&mut out, zone.types.len() as u64);
    }
    for (offset, dst, name) in zones.iter().flat_map(|zone| &zone.types) {
        number(&mut out, zigzag((*offset).into()));
        out.extend([*dst, *name]);
    }
    for zone in &zones {
        out.extend(&zone.kinds);
    }
    for text in zones.iter().flat_map(|z| [&z.abbreviations, &z.footer]) {
        out.extend(text);
        out.push(b'\n');
    }
    for zone in &zones {
        let mut last = 0;
        for time in &zone.times {
            let seconds = time - last;
            number(
                &mut out,
                if seconds % 900 == 0 {
                    2 * zigzag(seconds / 900)
                } else {
                    2 * zigzag(seconds) + 1
                },
            );
            last = *time;
        }
    }
    // The names are sorted: each starts like the one before.
    number(&mut out, names.len() as u64);
    let mut last = "";
    for (name, index) in names {
        let shared = name.bytes().zip(last.bytes()).take_while(|(a, b)| a == b);
        let shared = shared.count();
        number(&mut out, shared as u64);
        out.extend(name[shared..].bytes());
        out.push(b'\n');
        number(&mut out, index as u64);
        last = name;
    }
    out
}

fn number(out: &mut Vec<u8>, mut n: u64) {
    while n > 127 {
        out.push((n & 127) as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
}

/// Even for zero and above, odd below.
fn zigzag(n: i64) -> u64 {
    ((n << 1) ^ (n >> 63)) as u64
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[(n >> (18 - 6 * i) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

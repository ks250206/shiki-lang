//! The time zone data of the interpreter's bundled IANA database, emitted
//! for the JavaScript std.time runtime so that both backends resolve zones
//! from the same TZif files (ADR 0178).

use std::collections::HashMap;

/// JavaScript declarations: the zone names in the database's sorted order,
/// a `[start, end)` byte range per name into one base64 blob of the
/// de-duplicated TZif files.
pub(super) fn module() -> String {
    let mut blob = Vec::new();
    let mut starts: HashMap<(usize, usize), usize> = HashMap::new();
    let mut names = Vec::new();
    let mut spans = Vec::new();
    for name in jiff_tzdb::available() {
        let Some((_, data)) = jiff_tzdb::get(name) else {
            continue;
        };
        let start = *starts
            .entry((data.as_ptr() as usize, data.len()))
            .or_insert_with(|| {
                blob.extend_from_slice(data);
                blob.len() - data.len()
            });
        names.push(name);
        spans.push(format!("{start},{}", start + data.len()));
    }
    format!(
        "const TZ_DATA_NAMES = {};\nconst TZ_DATA_SPANS = [{}];\nconst TZ_DATA_BLOB = \"{}\";\n",
        serde_json::to_string(&names).unwrap_or_default(),
        spans.join(","),
        base64(&blob)
    )
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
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

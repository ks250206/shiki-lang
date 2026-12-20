//! Classic TIFF 6.0 reader and writer (ADR 0100). Little- and big-endian
//! files, IFD chains (multi-page stacks), strips or tiles, chunky or planar
//! samples, no compression, Deflate (8 and 32946), PackBits and LZW, the
//! horizontal-differencing predictor, and 8/16/32/64-bit unsigned, signed or
//! IEEE floating-point samples. BigTIFF and JPEG compression are rejected.
use super::sciformat::{
    Codec, Cursor, DECODED_LIMIT, Dtype, ELEMENT_LIMIT, Sample, charge, deflate, fields, floats,
    inflate, int_value, items, list, to_usize, tuple,
};
use super::{BYTE_LIMIT, Data, string, text};
use crate::value::Value as V;
use std::collections::{BTreeMap, BTreeSet};

const MAX_PAGES: usize = 4096;
const MAX_ENTRIES: usize = 1024;
const MAX_DIMENSION: u64 = 65_536;

#[derive(Clone)]
struct Entry {
    kind: u16,
    numbers: Vec<f64>,
    raw: Vec<u8>,
}

fn type_size(kind: u16) -> Option<usize> {
    Some(match kind {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 => 8,
        _ => return None,
    })
}

fn read_entry(c: &mut Cursor, kind: u16, count: u64, decoded: &mut usize) -> Data<Option<Entry>> {
    let Some(size) = type_size(kind) else {
        // Unknown field types are skipped, as TIFF 6.0 requires.
        c.take(4)?;
        return Ok(None);
    };
    let count = to_usize(count, "TIFF tag count")?;
    let total = count
        .checked_mul(size)
        .filter(|&n| count <= BYTE_LIMIT && n <= BYTE_LIMIT)
        .ok_or("TIFF tag value too large")?;
    // Tags may all point at the same bytes; charge every copy and every number.
    let numeric = if kind == 2 || kind == 7 { 0 } else { count };
    charge(decoded, total + numeric * 8, "TIFF tags")?;
    let raw = if total <= 4 {
        let s = c.take(4)?;
        s[..total].to_vec()
    } else {
        let offset = c.uint(4)? as usize;
        let end = offset
            .checked_add(total)
            .filter(|&e| e <= c.data.len())
            .ok_or("TIFF tag value out of bounds")?;
        c.data[offset..end].to_vec()
    };
    let mut r = Cursor::new(&raw, c.big);
    let mut numbers = Vec::new();
    if kind != 2 && kind != 7 {
        for _ in 0..count {
            let v = match kind {
                1 => f64::from(r.u8()?),
                6 => f64::from(r.u8()? as i8),
                3 => r.uint(2)? as f64,
                8 => f64::from(r.uint(2)? as u16 as i16),
                4 | 13 => r.uint(4)? as f64,
                9 => f64::from(r.uint(4)? as u32 as i32),
                11 => f64::from(f32::from_bits(r.uint(4)? as u32)),
                12 => f64::from_bits(r.uint(8)?),
                5 => {
                    let (n, d) = (r.uint(4)?, r.uint(4)?);
                    n as f64 / d as f64
                }
                _ => {
                    let n = r.uint(4)? as u32 as i32;
                    let d = r.uint(4)? as u32 as i32;
                    f64::from(n) / f64::from(d)
                }
            };
            numbers.push(v);
        }
    }
    Ok(Some(Entry { kind, numbers, raw }))
}

struct Page {
    width: usize,
    height: usize,
    samples: usize,
    bits: usize,
    format: Sample,
    photometric: i64,
    compression: i64,
    planar: i64,
    tags: BTreeMap<u16, Entry>,
    // Canonical interleaved little-endian samples, including NaN payloads.
    data: Vec<u8>,
}

fn uint_tag(tags: &BTreeMap<u16, Entry>, tag: u16) -> Option<u64> {
    let v = *tags.get(&tag)?.numbers.first()?;
    (v >= 0.0 && v.fract() == 0.0).then_some(v as u64)
}

fn list_tag(tags: &BTreeMap<u16, Entry>, tag: u16) -> Data<Vec<usize>> {
    let e = tags
        .get(&tag)
        .ok_or_else(|| format!("missing TIFF tag {tag}"))?;
    e.numbers
        .iter()
        .map(|&v| {
            if v >= 0.0 && v.fract() == 0.0 && v <= BYTE_LIMIT as f64 * 16.0 {
                Ok(v as usize)
            } else {
                Err(format!("invalid TIFF tag {tag}"))
            }
        })
        .collect()
}

fn read_page(
    data: &[u8],
    tags: BTreeMap<u16, Entry>,
    budget: &mut usize,
    decoded: &mut usize,
) -> Data<Page> {
    let width = uint_tag(&tags, 256).ok_or("missing TIFF ImageWidth")?;
    let height = uint_tag(&tags, 257).ok_or("missing TIFF ImageLength")?;
    if width == 0 || height == 0 || width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err("invalid TIFF image dimensions".into());
    }
    let (width, height) = (width as usize, height as usize);
    let samples = to_usize(uint_tag(&tags, 277).unwrap_or(1), "TIFF SamplesPerPixel")?;
    if !(1..=16).contains(&samples) {
        return Err("unsupported TIFF SamplesPerPixel".into());
    }
    let bits_list = list_tag(&tags, 258).unwrap_or_else(|_| vec![1]);
    let bits = *bits_list.first().ok_or("invalid TIFF BitsPerSample")?;
    // One value per sample; a single shared value is also common in the wild.
    if (bits_list.len() != samples && bits_list.len() != 1) || bits_list.iter().any(|&b| b != bits)
    {
        return Err("TIFF samples with mixed bit depths are unsupported".into());
    }
    let format = match uint_tag(&tags, 339).unwrap_or(1) {
        1 => Sample::Uint,
        2 => Sample::Int,
        3 => Sample::Float,
        _ => return Err("unsupported TIFF SampleFormat".into()),
    };
    let valid = match format {
        Sample::Float => matches!(bits, 16 | 32 | 64),
        _ => matches!(bits, 8 | 16 | 32 | 64),
    };
    if !valid {
        return Err(format!("unsupported TIFF bit depth {bits}"));
    }
    let compression = uint_tag(&tags, 259).unwrap_or(1) as i64;
    let photometric = uint_tag(&tags, 262).unwrap_or(1) as i64;
    let planar = uint_tag(&tags, 284).unwrap_or(1) as i64;
    if planar != 1 && planar != 2 {
        return Err("unsupported TIFF PlanarConfiguration".into());
    }
    let predictor = uint_tag(&tags, 317).unwrap_or(1);
    if predictor != 1 && (predictor != 2 || format == Sample::Float) {
        return Err("unsupported TIFF Predictor".into());
    }
    // Checked: usize is 32 bits on WASM.
    let count = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(samples))
        .ok_or("TIFF exceeds element limit")?;
    if count > *budget {
        return Err("TIFF exceeds element limit".into());
    }
    *budget -= count;
    let bps = bits / 8;
    let dtype = Dtype {
        kind: format,
        size: bps,
        big: data.starts_with(b"MM"),
    };
    // Segments are strips (full width) or tiles; planar files repeat them per sample.
    let tiled = tags.contains_key(&322);
    let (seg_w, seg_h, offsets, counts) = if tiled {
        let tw = to_usize(
            uint_tag(&tags, 322).ok_or("invalid TIFF TileWidth")?,
            "TIFF tile",
        )?;
        let th = to_usize(
            uint_tag(&tags, 323).ok_or("missing TIFF TileLength")?,
            "TIFF tile",
        )?;
        if tw == 0 || th == 0 || tw > 65_536 || th > 65_536 {
            return Err("invalid TIFF tile size".into());
        }
        (tw, th, list_tag(&tags, 324)?, list_tag(&tags, 325)?)
    } else {
        let rows = uint_tag(&tags, 278)
            .unwrap_or(height as u64)
            .min(height as u64) as usize;
        if rows == 0 {
            return Err("invalid TIFF RowsPerStrip".into());
        }
        (width, rows, list_tag(&tags, 273)?, list_tag(&tags, 279)?)
    };
    let across = width.div_ceil(seg_w);
    let down = height.div_ceil(seg_h);
    let planes = if planar == 2 { samples } else { 1 };
    let per_seg = if planar == 2 { 1 } else { samples };
    let segments = across
        .checked_mul(down)
        .and_then(|n| n.checked_mul(planes))
        .ok_or("TIFF strip or tile count mismatch")?;
    if offsets.len() != segments || counts.len() != offsets.len() {
        return Err("TIFF strip or tile count mismatch".into());
    }
    let length = count
        .checked_mul(bps)
        .filter(|&n| n <= DECODED_LIMIT)
        .ok_or("TIFF exceeds decoded size limit")?;
    let mut out = vec![0u8; length];
    for (i, (&off, &len)) in offsets.iter().zip(&counts).enumerate() {
        let plane = i / (across * down);
        let k = i % (across * down);
        let (sx, sy) = ((k % across) * seg_w, (k / across) * seg_h);
        let rows = if tiled { seg_h } else { seg_h.min(height - sy) };
        let expected = seg_w
            .checked_mul(per_seg * bps)
            .and_then(|n| n.checked_mul(rows))
            .filter(|&n| n <= DECODED_LIMIT)
            .ok_or("TIFF strip exceeds decoded size limit")?;
        let raw = data
            .get(off..off.checked_add(len).ok_or("TIFF strip out of bounds")?)
            .ok_or("TIFF strip out of bounds")?;
        charge(decoded, expected, "TIFF strips")?;
        let mut seg = decompress(raw, compression, expected)?;
        if seg.len() < expected {
            return Err("truncated TIFF strip".into());
        }
        seg.truncate(expected);
        if predictor == 2 {
            undo_predictor(&mut seg, dtype, seg_w * per_seg, per_seg);
        }
        for y in 0..rows {
            let gy = sy + y;
            if gy >= height {
                break;
            }
            for x in 0..seg_w {
                let gx = sx + x;
                if gx >= width {
                    break;
                }
                for s in 0..per_seg {
                    let at = ((y * seg_w + x) * per_seg + s) * bps;
                    let offset = ((gy * width + gx) * samples + plane + s) * bps;
                    let dest = &mut out[offset..offset + bps];
                    dest.copy_from_slice(&seg[at..at + bps]);
                    if dtype.big {
                        dest.reverse();
                    }
                }
            }
        }
    }
    Ok(Page {
        width,
        height,
        samples,
        bits,
        format,
        photometric,
        compression,
        planar,
        tags,
        data: out,
    })
}

fn undo_predictor(seg: &mut [u8], dtype: Dtype, row_len: usize, stride: usize) {
    let size = dtype.size;
    let rows = seg.len() / (row_len * size);
    for r in 0..rows {
        let row = &mut seg[r * row_len * size..(r + 1) * row_len * size];
        for i in stride..row_len {
            let (prev, cur) = ((i - stride) * size, i * size);
            let a = read_word(&row[prev..prev + size], dtype.big);
            let b = read_word(&row[cur..cur + size], dtype.big);
            let sum = a.wrapping_add(b);
            write_word(&mut row[cur..cur + size], sum, dtype.big);
        }
    }
}

fn read_word(s: &[u8], big: bool) -> u64 {
    let mut w = 0u64;
    if big {
        for &b in s {
            w = (w << 8) | u64::from(b);
        }
    } else {
        for &b in s.iter().rev() {
            w = (w << 8) | u64::from(b);
        }
    }
    w
}

fn write_word(s: &mut [u8], w: u64, big: bool) {
    let n = s.len();
    for (i, b) in s.iter_mut().enumerate() {
        let shift = if big { (n - 1 - i) * 8 } else { i * 8 };
        *b = (w >> shift) as u8;
    }
}

fn decompress(raw: &[u8], compression: i64, expected: usize) -> Data<Vec<u8>> {
    if expected > DECODED_LIMIT {
        return Err("TIFF strip exceeds decoded size limit".into());
    }
    match compression {
        1 => Ok(raw.to_vec()),
        8 | 32946 => inflate(raw, Codec::Zlib, expected),
        32773 => unpackbits(raw, expected),
        5 => lzw(raw, expected),
        _ => Err(format!("unsupported TIFF compression {compression}")),
    }
}

fn unpackbits(raw: &[u8], expected: usize) -> Data<Vec<u8>> {
    let mut out = Vec::with_capacity(expected);
    let mut i = 0;
    while i < raw.len() && out.len() < expected {
        let n = raw[i] as i8;
        i += 1;
        if n >= 0 {
            let len = n as usize + 1;
            let s = raw.get(i..i + len).ok_or("truncated PackBits run")?;
            out.extend_from_slice(s);
            i += len;
        } else if n != -128 {
            let b = *raw.get(i).ok_or("truncated PackBits run")?;
            out.extend(std::iter::repeat_n(b, (1 - isize::from(n)) as usize));
            i += 1;
        }
    }
    if out.len() > expected {
        out.truncate(expected);
    }
    Ok(out)
}

/// TIFF LZW (MSB-first codes, early change, Clear 256, EOI 257).
fn lzw(raw: &[u8], expected: usize) -> Data<Vec<u8>> {
    let mut out: Vec<u8> = Vec::with_capacity(expected);
    let mut table: Vec<(u16, u8, u16)> = Vec::with_capacity(4096); // (prefix, last, len)
    let reset = |t: &mut Vec<(u16, u8, u16)>| {
        t.clear();
        for b in 0..=255u8 {
            t.push((u16::MAX, b, 1));
        }
        t.push((0, 0, 0));
        t.push((0, 0, 0));
    };
    reset(&mut table);
    let (mut bitpos, mut width, mut prev): (usize, usize, Option<u16>) = (0, 9, None);
    let emit = |t: &Vec<(u16, u8, u16)>, code: u16, out: &mut Vec<u8>| -> u8 {
        let len = t[code as usize].2 as usize;
        let start = out.len();
        out.resize(start + len, 0);
        let mut c = code;
        for k in (0..len).rev() {
            out[start + k] = t[c as usize].1;
            c = t[c as usize].0;
        }
        out[start]
    };
    loop {
        if bitpos + width > raw.len() * 8 {
            break;
        }
        let mut code = 0usize;
        for k in 0..width {
            let bit = bitpos + k;
            code = (code << 1) | usize::from((raw[bit / 8] >> (7 - bit % 8)) & 1);
        }
        bitpos += width;
        if code == 257 {
            break;
        }
        if code == 256 {
            reset(&mut table);
            width = 9;
            prev = None;
            continue;
        }
        let Some(p) = prev else {
            if code > 255 {
                return Err("invalid LZW code".into());
            }
            out.push(code as u8);
            prev = Some(code as u16);
            continue;
        };
        let first = if code < table.len() {
            emit(&table, code as u16, &mut out)
        } else if code == table.len() {
            let f = emit(&table, p, &mut out);
            out.push(f);
            f
        } else {
            return Err("invalid LZW code".into());
        };
        if table.len() < 4096 {
            let len = table[p as usize].2 + 1;
            table.push((p, first, len));
        }
        prev = Some(code as u16);
        if out.len() > expected.max(1) * 2 || out.len() > DECODED_LIMIT {
            return Err("LZW data exceeds decoded size limit".into());
        }
        width = match table.len() + 1 {
            n if n >= 2048 => 12,
            n if n >= 1024 => 11,
            n if n >= 512 => 10,
            _ => 9,
        };
    }
    Ok(out)
}

pub(crate) fn decode(data: &[u8], max_pages: i64, packed: bool) -> Data<V> {
    let max_pages = usize::try_from(max_pages)
        .ok()
        .filter(|&n| (1..=MAX_PAGES).contains(&n))
        .ok_or("page limit must be in 1..=4096")?;
    let big = match data.get(..4) {
        Some(b"II*\0") => false,
        Some(b"MM\0*") => true,
        Some(b"II+\0" | b"MM\0+") => return Err("BigTIFF is unsupported".into()),
        _ => return Err("not a TIFF file".into()),
    };
    let mut c = Cursor::new(data, big);
    c.pos = 4;
    let mut next = c.uint(4)? as usize;
    let mut seen = BTreeSet::new();
    let mut pages = Vec::new();
    let mut budget = ELEMENT_LIMIT;
    let mut decoded = DECODED_LIMIT;
    while next != 0 {
        if pages.len() == max_pages {
            break;
        }
        if !seen.insert(next) || next < 8 {
            return Err("TIFF IFD chain loops".into());
        }
        c.pos = next;
        let n = c.uint(2)? as usize;
        if n == 0 || n > MAX_ENTRIES {
            return Err("invalid TIFF IFD entry count".into());
        }
        let mut tags = BTreeMap::new();
        for _ in 0..n {
            let tag = c.uint(2)? as u16;
            let kind = c.uint(2)? as u16;
            let count = c.uint(4)?;
            if let Some(e) = read_entry(&mut c, kind, count, &mut decoded)? {
                if matches!(tag, 282 | 283)
                    && (kind != 5 || e.numbers.len() != 1 || !e.numbers[0].is_finite())
                {
                    return Err("invalid TIFF resolution".into());
                }
                tags.insert(tag, e);
            }
        }
        next = c.uint(4)? as usize;
        pages.push(read_page(data, tags, &mut budget, &mut decoded)?);
    }
    if pages.is_empty() {
        return Err("TIFF has no images".into());
    }
    list(
        pages
            .into_iter()
            .map(|p| page_value(p, packed))
            .collect::<Data<Vec<_>>>()?,
    )
}

fn format_name(s: Sample) -> &'static str {
    match s {
        Sample::Uint | Sample::Bool => "uint",
        Sample::Int => "int",
        Sample::Float => "float",
    }
}

fn page_value(p: Page, packed: bool) -> Data<V> {
    let mut tags = Vec::new();
    for (tag, e) in &p.tags {
        let label = if e.kind == 2 {
            String::from_utf8_lossy(&e.raw)
                .trim_end_matches('\0')
                .to_owned()
        } else {
            String::new()
        };
        let numbers = if e.kind == 7 {
            e.raw.iter().map(|&b| f64::from(b)).collect()
        } else {
            e.numbers.clone()
        };
        tags.push(tuple(vec![
            int_value(i64::from(*tag)),
            int_value(i64::from(e.kind)),
            V::packed_floats(numbers),
            string(label),
        ])?);
    }
    tuple(vec![
        int_value(p.width as i64),
        int_value(p.height as i64),
        int_value(p.samples as i64),
        int_value(p.bits as i64),
        string(format_name(p.format).into()),
        int_value(p.photometric),
        int_value(p.compression),
        int_value(p.planar),
        list(tags)?,
        if packed {
            super::array(p.data)?
        } else {
            let dtype = Dtype {
                kind: p.format,
                size: p.bits / 8,
                big: false,
            };
            V::packed_floats(dtype.unpack_floats(&p.data)?)
        },
    ])
}

// ------------------------------------------------------------------ writer

struct Out {
    buf: Vec<u8>,
    big: bool,
}

impl Out {
    fn put(&mut self, w: u64, n: usize) {
        for i in 0..n {
            let shift = if self.big { (n - 1 - i) * 8 } else { i * 8 };
            self.buf.push((w >> shift) as u8);
        }
    }
    fn align(&mut self) {
        if self.buf.len() % 2 == 1 {
            self.buf.push(0);
        }
    }
}

enum Value {
    Short(Vec<u16>),
    Long(Vec<u32>),
    Rational(u32, u32),
    Ascii(Vec<u8>),
}

fn packbits(data: &[u8], row: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for line in data.chunks(row.max(1)) {
        let mut i = 0;
        while i < line.len() {
            let mut run = 1;
            while i + run < line.len() && run < 128 && line[i + run] == line[i] {
                run += 1;
            }
            if run >= 2 {
                out.push((1 - run as i32) as u8);
                out.push(line[i]);
                i += run;
                continue;
            }
            let start = i;
            while i < line.len()
                && i - start < 128
                && !(i + 1 < line.len() && line[i + 1] == line[i])
            {
                i += 1;
            }
            if i == start {
                i += 1;
            }
            out.push((i - start - 1) as u8);
            out.extend_from_slice(&line[start..i]);
        }
    }
    out
}

/// `pages`: Array[(width, height, samples, bits, format, description, data)].
// Classic TIFF has two unsigned 32-bit words per RATIONAL.
// Use the shortest decimal fraction that fits, down to one micro-DPI.
fn resolution(dpi: f64) -> Data<Value> {
    if !dpi.is_finite() || !(0.000001..=u32::MAX as f64).contains(&dpi) {
        return Err("invalid TIFF resolution".into());
    }
    let mut denominator = 1u32;
    while denominator < 1_000_000
        && dpi * f64::from(denominator * 10) <= u32::MAX as f64
        && (dpi * f64::from(denominator)).fract() != 0.0
    {
        denominator *= 10;
    }
    let numerator = (dpi * f64::from(denominator)).round() as u32;
    let (mut a, mut b) = (numerator, denominator);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    Ok(Value::Rational(numerator / a, denominator / a))
}

pub(crate) fn encode(pages: &V, compression: &str, big: bool, packed: bool) -> Data<V> {
    let pages = items(pages);
    if pages.is_empty() || pages.len() > MAX_PAGES {
        return Err("expected 1..4096 TIFF pages".into());
    }
    let code: u16 = match compression {
        "none" => 1,
        "deflate" => 8,
        "packbits" => 32773,
        _ => return Err("TIFF compression must be none, deflate or packbits".into()),
    };
    let mut out = Out {
        buf: if big {
            b"MM\0*".to_vec()
        } else {
            b"II*\0".to_vec()
        },
        big,
    };
    out.put(0, 4);
    let mut link = 4usize;
    let mut total = 0usize;
    for page in &pages {
        let f = fields(page);
        let dim = |v: &V, what: &str| -> Data<usize> {
            usize::try_from(v.integer())
                .ok()
                .filter(|&n| n >= 1 && n as u64 <= MAX_DIMENSION)
                .ok_or_else(|| format!("invalid TIFF {what}"))
        };
        let (width, height) = (dim(&f[0], "width")?, dim(&f[1], "height")?);
        let samples = dim(&f[2], "samples per pixel")?;
        if samples > 16 {
            return Err("invalid TIFF samples per pixel".into());
        }
        let bits = f[3].integer();
        let kind = match text(&f[4]) {
            "uint" => Sample::Uint,
            "int" => Sample::Int,
            "float" => Sample::Float,
            _ => return Err("TIFF sample format must be uint, int or float".into()),
        };
        let ok = match kind {
            Sample::Float => matches!(bits, 16 | 32 | 64),
            _ => matches!(bits, 8 | 16 | 32),
        };
        if !ok {
            return Err(format!(
                "unsupported TIFF bit depth {bits} for {}",
                text(&f[4])
            ));
        }
        let description = text(&f[5]).as_bytes().to_vec();
        if description.contains(&0) || description.len() > 65_536 {
            return Err("invalid TIFF description".into());
        }
        let expected = width
            .checked_mul(height)
            .and_then(|n| n.checked_mul(samples))
            .ok_or("TIFF exceeds element limit")?;
        total = total
            .checked_add(expected)
            .ok_or("TIFF exceeds element limit")?;
        if total > ELEMENT_LIMIT {
            return Err("TIFF exceeds element limit".into());
        }
        let dtype = Dtype {
            kind,
            size: bits as usize / 8,
            big,
        };
        let raw = if packed {
            let mut bytes = super::common::byte_view(&f[6])?;
            if bytes.len() != expected * dtype.size {
                return Err("TIFF data length does not match width × height × samples".into());
            }
            if big && dtype.size > 1 {
                for sample in bytes.to_mut().chunks_exact_mut(dtype.size) {
                    sample.reverse();
                }
            }
            bytes
        } else {
            let values = floats(&f[6])?;
            if values.len() != expected {
                return Err("TIFF data length does not match width × height × samples".into());
            }
            std::borrow::Cow::Owned(dtype.pack_floats(&values)?)
        };
        let row = width * samples * dtype.size;
        let (rows, x, y) = if f.len() > 7 {
            (
                dim(&f[7], "RowsPerStrip")?.min(height),
                f[8].float().unwrap(),
                f[9].float().unwrap(),
            )
        } else {
            (height, 0.0, 0.0)
        };
        let (x, y, unit) = if x == 0.0 && y == 0.0 {
            (Value::Rational(1, 1), Value::Rational(1, 1), 1)
        } else {
            (resolution(x)?, resolution(y)?, 2)
        };
        let mut offsets = Vec::new();
        let mut counts = Vec::new();
        for chunk in raw.chunks(row * rows) {
            let encoded;
            let strip = match code {
                1 => chunk,
                8 => {
                    encoded = deflate(chunk, Codec::Zlib)?;
                    &encoded
                }
                _ => {
                    encoded = packbits(chunk, row);
                    &encoded
                }
            };
            out.align();
            if out.buf.len() + strip.len() > BYTE_LIMIT {
                return Err("TIFF exceeds byte limit".into());
            }
            offsets.push(out.buf.len() as u32);
            counts.push(strip.len() as u32);
            out.buf.extend_from_slice(strip);
        }
        let photometric: u16 = if samples >= 3 { 2 } else { 1 };
        let mut entries: Vec<(u16, Value)> = vec![
            (256, Value::Long(vec![width as u32])),
            (257, Value::Long(vec![height as u32])),
            (258, Value::Short(vec![bits as u16; samples])),
            (259, Value::Short(vec![code])),
            (262, Value::Short(vec![photometric])),
        ];
        if !description.is_empty() {
            let mut d = description;
            d.push(0);
            entries.push((270, Value::Ascii(d)));
        }
        entries.extend([
            (273, Value::Long(offsets)),
            (277, Value::Short(vec![samples as u16])),
            (278, Value::Long(vec![rows as u32])),
            (279, Value::Long(counts)),
            (282, x),
            (283, y),
            (284, Value::Short(vec![1])),
            (296, Value::Short(vec![unit])),
        ]);
        let extra = if photometric == 2 {
            samples - 3
        } else {
            samples - 1
        };
        if extra > 0 {
            // Unassociated alpha for the first extra sample, unspecified after it.
            let mut kinds = vec![0u16; extra];
            kinds[0] = 2;
            entries.push((338, Value::Short(kinds)));
        }
        let format_code = match kind {
            Sample::Int => 2,
            Sample::Float => 3,
            _ => 1,
        };
        entries.push((339, Value::Short(vec![format_code; samples])));
        // Out-of-line values first, then the IFD itself.
        let mut offsets = Vec::new();
        for (_, v) in &entries {
            let bytes = match v {
                Value::Short(xs) => xs.len() * 2,
                Value::Long(xs) => xs.len() * 4,
                Value::Rational(..) => 8,
                Value::Ascii(s) => s.len(),
            };
            if bytes > 4 {
                out.align();
                offsets.push(Some(out.buf.len() as u32));
                match v {
                    Value::Short(xs) => xs.iter().for_each(|&x| out.put(u64::from(x), 2)),
                    Value::Long(xs) => xs.iter().for_each(|&x| out.put(u64::from(x), 4)),
                    Value::Rational(n, d) => {
                        out.put(u64::from(*n), 4);
                        out.put(u64::from(*d), 4);
                    }
                    Value::Ascii(s) => out.buf.extend_from_slice(s),
                }
            } else {
                offsets.push(None);
            }
        }
        out.align();
        let ifd = out.buf.len();
        let at = link;
        let w = ifd as u64;
        for i in 0..4 {
            let shift = if big { (3 - i) * 8 } else { i * 8 };
            out.buf[at + i] = (w >> shift) as u8;
        }
        out.put(entries.len() as u64, 2);
        for ((tag, v), off) in entries.iter().zip(&offsets) {
            out.put(u64::from(*tag), 2);
            let (kind, count) = match v {
                Value::Short(xs) => (3, xs.len()),
                Value::Long(xs) => (4, xs.len()),
                Value::Rational(..) => (5, 1),
                Value::Ascii(s) => (2, s.len()),
            };
            out.put(kind, 2);
            out.put(count as u64, 4);
            if let Some(o) = off {
                out.put(u64::from(*o), 4);
            } else {
                let start = out.buf.len();
                match v {
                    Value::Short(xs) => xs.iter().for_each(|&x| out.put(u64::from(x), 2)),
                    Value::Long(xs) => xs.iter().for_each(|&x| out.put(u64::from(x), 4)),
                    Value::Ascii(s) => out.buf.extend_from_slice(s),
                    Value::Rational(..) => unreachable!(),
                }
                while out.buf.len() < start + 4 {
                    out.buf.push(0);
                }
            }
        }
        link = out.buf.len();
        out.put(0, 4);
        if out.buf.len() > BYTE_LIMIT {
            return Err("TIFF exceeds byte limit".into());
        }
    }
    super::array(out.buf)
}

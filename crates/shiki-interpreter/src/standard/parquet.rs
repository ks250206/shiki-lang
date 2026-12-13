//! Flat Apache Parquet reader and writer (ADR 0100). The footer is Thrift
//! compact protocol. Columns are required or optional leaves of a flat
//! schema: BOOLEAN, INT32, INT64, FLOAT, DOUBLE and BYTE_ARRAY (UTF-8).
//! Pages are DATA_PAGE (v1), DATA_PAGE_V2 and DICTIONARY_PAGE with PLAIN,
//! PLAIN_DICTIONARY / RLE_DICTIONARY and RLE encodings, uncompressed, SNAPPY
//! or GZIP. Nested (repeated) columns, INT96, FIXED_LEN_BYTE_ARRAY, DELTA
//! encodings and other codecs are rejected with a message.
use super::sciformat::{
    Codec, DECODED_LIMIT, ELEMENT_LIMIT, bool_value, bools, bools_value, charge, deflate, fields,
    floats, inflate, int_value, ints, items, list, strings, strings_value, to_usize, tuple,
};
use super::{BYTE_LIMIT, Data, string, text};
use crate::value::Value as V;

const MAX_COLUMNS: usize = 1024;
const MAX_DEPTH: usize = 32;
const MAX_LIST: usize = 1 << 20;
/// Thrift values per footer or page header. Every value also consumes at
/// least one input byte, so this only tightens the bound.
const MAX_NODES: usize = 1 << 20;

// ------------------------------------------------------- thrift compact

#[derive(Clone, Debug)]
enum T {
    Bool(bool),
    Int(i64),
    Double,
    Bin(Vec<u8>),
    List(Vec<T>),
    Struct(Vec<(i16, T)>),
}

impl T {
    fn field(&self, id: i16) -> Option<&T> {
        match self {
            T::Struct(fs) => fs.iter().find(|(i, _)| *i == id).map(|(_, v)| v),
            _ => None,
        }
    }
    fn int(&self, id: i16) -> Option<i64> {
        match self.field(id)? {
            T::Int(n) => Some(*n),
            _ => None,
        }
    }
    fn need(&self, id: i16, what: &str) -> Data<i64> {
        self.int(id)
            .ok_or_else(|| format!("Parquet metadata is missing {what}"))
    }
    fn text(&self, id: i16) -> Option<String> {
        match self.field(id)? {
            T::Bin(b) => Some(String::from_utf8_lossy(b).into_owned()),
            _ => None,
        }
    }
    fn list(&self, id: i16) -> &[T] {
        match self.field(id) {
            Some(T::List(xs)) => xs,
            _ => &[],
        }
    }
    fn boolean(&self, id: i16) -> Option<bool> {
        match self.field(id)? {
            T::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    nodes: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8], pos: usize) -> Self {
        Self {
            data,
            pos,
            nodes: 0,
        }
    }
    fn byte(&mut self) -> Data<u8> {
        let b = *self
            .data
            .get(self.pos)
            .ok_or("truncated Parquet metadata")?;
        self.pos += 1;
        Ok(b)
    }
    fn varint(&mut self) -> Data<u64> {
        let mut v = 0u64;
        for shift in (0..70).step_by(7) {
            let b = self.byte()?;
            if shift == 63 && b > 1 {
                return Err("Parquet varint overflow".into());
            }
            v |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err("Parquet varint overflow".into())
    }
    fn zigzag(&mut self) -> Data<i64> {
        let v = self.varint()?;
        Ok((v >> 1) as i64 ^ -((v & 1) as i64))
    }
    fn value(&mut self, kind: u8, depth: usize) -> Data<T> {
        if depth > MAX_DEPTH {
            return Err("Parquet metadata nesting limit exceeded".into());
        }
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err("Parquet metadata has too many values".into());
        }
        Ok(match kind {
            1 => T::Bool(true),
            2 => T::Bool(false),
            3 => T::Int(i64::from(self.byte()? as i8)),
            4..=6 => T::Int(self.zigzag()?),
            7 => {
                self.data
                    .get(self.pos..self.pos + 8)
                    .ok_or("truncated Parquet metadata")?;
                self.pos += 8;
                T::Double
            }
            8 => {
                let n = to_usize(self.varint()?, "Parquet metadata length")?;
                let end = self
                    .pos
                    .checked_add(n)
                    .filter(|&e| e <= self.data.len())
                    .ok_or("truncated Parquet metadata")?;
                let b = self.data[self.pos..end].to_vec();
                self.pos = end;
                T::Bin(b)
            }
            9 | 10 => {
                let head = self.byte()?;
                let mut n = usize::from(head >> 4);
                if n == 15 {
                    n = to_usize(self.varint()?, "Parquet metadata list")?;
                }
                if n > MAX_LIST || n > self.data.len() - self.pos {
                    return Err("Parquet metadata list too long".into());
                }
                let elem = head & 0x0f;
                let mut xs = Vec::with_capacity(n);
                for _ in 0..n {
                    xs.push(self.element(elem, depth + 1)?);
                }
                T::List(xs)
            }
            11 => {
                let n = to_usize(self.varint()?, "Parquet metadata map")?;
                if n > MAX_LIST || n > self.data.len() - self.pos {
                    return Err("Parquet metadata map too long".into());
                }
                let mut xs = Vec::new();
                if n > 0 {
                    let kinds = self.byte()?;
                    for _ in 0..n {
                        let k = self.element(kinds >> 4, depth + 1)?;
                        let v = self.element(kinds & 0x0f, depth + 1)?;
                        xs.push(T::List(vec![k, v]));
                    }
                }
                T::List(xs)
            }
            12 => self.structure(depth + 1)?,
            _ => return Err("invalid Parquet metadata type".into()),
        })
    }
    /// A list, set or map element. Booleans inside collections take one
    /// byte each (1 = true); only struct fields fold them into the header.
    fn element(&mut self, kind: u8, depth: usize) -> Data<T> {
        if kind == 1 || kind == 2 {
            self.nodes += 1;
            if self.nodes > MAX_NODES {
                return Err("Parquet metadata has too many values".into());
            }
            return Ok(T::Bool(self.byte()? == 1));
        }
        self.value(kind, depth)
    }
    fn structure(&mut self, depth: usize) -> Data<T> {
        let mut out = Vec::new();
        let mut last: i16 = 0;
        loop {
            let head = self.byte()?;
            if head == 0 {
                return Ok(T::Struct(out));
            }
            let delta = head >> 4;
            let id = if delta == 0 {
                i16::try_from(self.zigzag()?).map_err(|_| "invalid Parquet field id")?
            } else {
                last.checked_add(i16::from(delta))
                    .ok_or("invalid Parquet field id")?
            };
            last = id;
            let v = self.value(head & 0x0f, depth)?;
            out.push((id, v));
            if out.len() > 4096 {
                return Err("Parquet metadata struct too large".into());
            }
        }
    }
}

#[derive(Default)]
struct Writer {
    buf: Vec<u8>,
    last: Vec<i16>,
}

impl Writer {
    fn varint(&mut self, mut v: u64) {
        while v >= 0x80 {
            self.buf.push((v as u8) | 0x80);
            v >>= 7;
        }
        self.buf.push(v as u8);
    }
    fn zigzag(&mut self, v: i64) {
        self.varint(((v << 1) ^ (v >> 63)) as u64);
    }
    fn head(&mut self, id: i16, kind: u8) {
        let last = self.last.last_mut().unwrap();
        let delta = id - *last;
        *last = id;
        if (1..=15).contains(&delta) {
            self.buf.push(((delta as u8) << 4) | kind);
        } else {
            self.buf.push(kind);
            self.zigzag(i64::from(id));
        }
    }
    fn begin(&mut self) {
        self.last.push(0);
    }
    fn end(&mut self) {
        self.buf.push(0);
        self.last.pop();
    }
    fn i32(&mut self, id: i16, v: i64) {
        self.head(id, 5);
        self.zigzag(v);
    }
    fn i64(&mut self, id: i16, v: i64) {
        self.head(id, 6);
        self.zigzag(v);
    }
    fn bin(&mut self, id: i16, v: &[u8]) {
        self.head(id, 8);
        self.varint(v.len() as u64);
        self.buf.extend_from_slice(v);
    }
    fn structure(&mut self, id: i16) {
        self.head(id, 12);
        self.begin();
    }
    fn list(&mut self, id: i16, elem: u8, n: usize) {
        self.head(id, 9);
        if n < 15 {
            self.buf.push(((n as u8) << 4) | elem);
        } else {
            self.buf.push(0xf0 | elem);
            self.varint(n as u64);
        }
    }
}

// ------------------------------------------------------------- encodings

/// RLE / bit-packed hybrid decoding of exactly `count` values.
fn hybrid(data: &[u8], width: usize, count: usize) -> Data<Vec<u32>> {
    if width > 32 {
        return Err("invalid Parquet bit width".into());
    }
    let mut r = Reader::new(data, 0);
    let mut out = Vec::with_capacity(count.min(ELEMENT_LIMIT));
    let bytes = width.div_ceil(8);
    while out.len() < count {
        let head = r.varint()?;
        if head & 1 == 1 {
            let groups = to_usize(head >> 1, "Parquet bit-packed run")?;
            let n = groups
                .checked_mul(8)
                .filter(|&n| n <= ELEMENT_LIMIT * 8)
                .ok_or("invalid Parquet bit-packed run")?;
            let len = groups * width;
            let s = data
                .get(r.pos..r.pos + len)
                .ok_or("truncated Parquet bit-packed run")?;
            r.pos += len;
            for i in 0..n {
                if out.len() == count {
                    break;
                }
                let mut v = 0u32;
                for b in 0..width {
                    let bit = i * width + b;
                    v |= u32::from((s[bit / 8] >> (bit % 8)) & 1) << b;
                }
                out.push(v);
            }
        } else {
            let n = to_usize(head >> 1, "Parquet RLE run")?;
            if n == 0 {
                return Err("invalid Parquet RLE run".into());
            }
            let s = data
                .get(r.pos..r.pos + bytes)
                .ok_or("truncated Parquet RLE run")?;
            r.pos += bytes;
            let mut v = 0u32;
            for (i, &b) in s.iter().enumerate() {
                v |= u32::from(b) << (8 * i);
            }
            if width < 32 && v >> width != 0 {
                return Err("Parquet RLE value exceeds bit width".into());
            }
            let take = n.min(count - out.len());
            out.extend(std::iter::repeat_n(v, take));
        }
    }
    Ok(out)
}

/// Hybrid encoding: RLE runs for repeats of 8 or more, bit-packed otherwise.
fn encode_hybrid(values: &[u32], width: usize) -> Vec<u8> {
    let mut w = Writer::default();
    let bytes = width.div_ceil(8);
    let mut i = 0;
    let mut pending: Vec<u32> = Vec::new();
    let flush = |w: &mut Writer, pending: &mut Vec<u32>| {
        if pending.is_empty() {
            return;
        }
        let groups = pending.len().div_ceil(8);
        w.varint(((groups as u64) << 1) | 1);
        let mut packed = vec![0u8; groups * width];
        for (k, &v) in pending.iter().enumerate() {
            for b in 0..width {
                if (v >> b) & 1 == 1 {
                    let bit = k * width + b;
                    packed[bit / 8] |= 1 << (bit % 8);
                }
            }
        }
        w.buf.extend_from_slice(&packed);
        pending.clear();
    };
    while i < values.len() {
        let mut run = 1;
        while i + run < values.len() && values[i + run] == values[i] {
            run += 1;
        }
        // Bit-packed runs hold multiples of 8; only start RLE on a group boundary.
        if run >= 8 && pending.len().is_multiple_of(8) {
            flush(&mut w, &mut pending);
            w.varint((run as u64) << 1);
            for k in 0..bytes {
                w.buf.push((values[i] >> (8 * k)) as u8);
            }
            i += run;
        } else {
            pending.push(values[i]);
            i += 1;
        }
    }
    flush(&mut w, &mut pending);
    w.buf
}

fn bit_width(max: u32) -> usize {
    (32 - max.leading_zeros()) as usize
}

fn snappy(data: &[u8], limit: usize) -> Data<Vec<u8>> {
    let mut r = Reader::new(data, 0);
    let len = to_usize(r.varint()?, "snappy length")?;
    if len > limit.min(DECODED_LIMIT) {
        return Err("decompressed data exceeds limit".into());
    }
    let mut out = Vec::with_capacity(len);
    while r.pos < data.len() {
        let tag = r.byte()?;
        match tag & 3 {
            0 => {
                let mut n = usize::from(tag >> 2);
                if n >= 60 {
                    let k = n - 59;
                    let s = data
                        .get(r.pos..r.pos + k)
                        .ok_or("truncated snappy literal")?;
                    r.pos += k;
                    n = s
                        .iter()
                        .rev()
                        .fold(0usize, |a, &b| (a << 8) | usize::from(b));
                }
                n = n.checked_add(1).ok_or("truncated snappy literal")?;
                let s = data
                    .get(r.pos..r.pos.saturating_add(n))
                    .ok_or("truncated snappy literal")?;
                r.pos += n;
                if out.len() + s.len() > len {
                    return Err("snappy output exceeds declared length".into());
                }
                out.extend_from_slice(s);
            }
            kind => {
                let (n, offset) = match kind {
                    1 => (
                        usize::from((tag >> 2) & 7) + 4,
                        (usize::from(tag >> 5) << 8) | usize::from(r.byte()?),
                    ),
                    2 => {
                        let s = data.get(r.pos..r.pos + 2).ok_or("truncated snappy copy")?;
                        r.pos += 2;
                        (
                            usize::from(tag >> 2) + 1,
                            usize::from(u16::from_le_bytes([s[0], s[1]])),
                        )
                    }
                    _ => {
                        let s = data.get(r.pos..r.pos + 4).ok_or("truncated snappy copy")?;
                        r.pos += 4;
                        (
                            usize::from(tag >> 2) + 1,
                            u32::from_le_bytes(s.try_into().unwrap()) as usize,
                        )
                    }
                };
                if offset == 0 || offset > out.len() {
                    return Err("invalid snappy copy offset".into());
                }
                let start = out.len() - offset;
                for k in 0..n {
                    let b = out[start + k];
                    out.push(b);
                }
            }
        }
        if out.len() > len {
            return Err("snappy output exceeds declared length".into());
        }
    }
    if out.len() != len {
        return Err("snappy output length mismatch".into());
    }
    Ok(out)
}

fn decompress(data: &[u8], codec: i64, size: usize, decoded: &mut usize) -> Data<Vec<u8>> {
    if size > DECODED_LIMIT {
        return Err("Parquet page exceeds decoded size limit".into());
    }
    charge(decoded, size, "Parquet pages")?;
    let out = match codec {
        0 => data.to_vec(),
        1 => snappy(data, size)?,
        2 => inflate(data, Codec::Gzip, size)?,
        3 => return Err("Parquet LZO compression is unsupported".into()),
        4 => return Err("Parquet BROTLI compression is unsupported".into()),
        5 | 7 => return Err("Parquet LZ4 compression is unsupported".into()),
        6 => return Err("Parquet ZSTD compression is unsupported".into()),
        _ => return Err("unknown Parquet compression codec".into()),
    };
    if out.len() != size {
        return Err("Parquet page size mismatch".into());
    }
    Ok(out)
}

// ----------------------------------------------------------------- values

#[derive(Clone, Copy, PartialEq, Eq)]
enum Physical {
    Boolean,
    Int32,
    Int64,
    Float,
    Double,
    ByteArray,
}

#[derive(Clone)]
enum Cell {
    Int(i64),
    Float(f64),
    Text(String),
    Bool(bool),
}

fn plain(data: &[u8], ty: Physical, count: usize) -> Data<(Vec<Cell>, usize)> {
    // Every value takes at least one bit, so the input bounds the allocation.
    let mut out = Vec::with_capacity(count.min(data.len().saturating_mul(8)));
    let mut pos = 0usize;
    let take = |pos: &mut usize, n: usize| -> Data<&[u8]> {
        let s = data
            .get(*pos..pos.checked_add(n).ok_or("truncated Parquet values")?)
            .ok_or("truncated Parquet values")?;
        *pos += n;
        Ok(s)
    };
    for i in 0..count {
        out.push(match ty {
            Physical::Boolean => {
                let b = *data.get(i / 8).ok_or("truncated Parquet values")?;
                pos = i / 8 + 1;
                Cell::Bool((b >> (i % 8)) & 1 == 1)
            }
            Physical::Int32 => Cell::Int(i64::from(i32::from_le_bytes(
                take(&mut pos, 4)?.try_into().unwrap(),
            ))),
            Physical::Int64 => {
                Cell::Int(i64::from_le_bytes(take(&mut pos, 8)?.try_into().unwrap()))
            }
            Physical::Float => Cell::Float(f64::from(f32::from_le_bytes(
                take(&mut pos, 4)?.try_into().unwrap(),
            ))),
            Physical::Double => {
                Cell::Float(f64::from_le_bytes(take(&mut pos, 8)?.try_into().unwrap()))
            }
            Physical::ByteArray => {
                let n = u32::from_le_bytes(take(&mut pos, 4)?.try_into().unwrap()) as usize;
                let s = take(&mut pos, n)?;
                Cell::Text(
                    std::str::from_utf8(s)
                        .map_err(|_| "Parquet BYTE_ARRAY value is not UTF-8")?
                        .to_owned(),
                )
            }
        });
    }
    Ok((out, pos))
}

struct Column {
    name: String,
    physical: Physical,
    optional: bool,
    logical: String,
    valid: Vec<bool>,
    cells: Vec<Cell>,
}

fn physical(code: i64) -> Data<Physical> {
    Ok(match code {
        0 => Physical::Boolean,
        1 => Physical::Int32,
        2 => Physical::Int64,
        4 => Physical::Float,
        5 => Physical::Double,
        6 => Physical::ByteArray,
        3 => return Err("Parquet INT96 columns are unsupported".into()),
        7 => return Err("Parquet FIXED_LEN_BYTE_ARRAY columns are unsupported".into()),
        _ => return Err("invalid Parquet physical type".into()),
    })
}

fn logical_name(e: &T, ty: Physical) -> String {
    if let Some(T::Struct(fs)) = e.field(10)
        && let Some((id, _)) = fs.first()
    {
        return match id {
            1 => "STRING",
            4 => "ENUM",
            5 => "DECIMAL",
            6 => "DATE",
            7 => "TIME",
            8 => "TIMESTAMP",
            10 => "INTEGER",
            12 => "JSON",
            14 => "UUID",
            _ => "OTHER",
        }
        .into();
    }
    match e.int(6) {
        Some(0) => "STRING",
        Some(5) => "DECIMAL",
        Some(6) => "DATE",
        Some(7 | 8) => "TIME",
        Some(9 | 10) => "TIMESTAMP",
        Some(11..=18) => "INTEGER",
        Some(19) => "JSON",
        _ if ty == Physical::ByteArray => "BYTES",
        _ => "",
    }
    .into()
}

fn read_chunk(
    file: &[u8],
    meta: &T,
    col: &mut Column,
    rows: usize,
    decoded: &mut usize,
) -> Data<()> {
    let codec = meta.need(4, "codec")?;
    let count =
        usize::try_from(meta.need(5, "num_values")?).map_err(|_| "invalid Parquet value count")?;
    if count != rows {
        return Err("repeated Parquet columns are unsupported".into());
    }
    let data_at = meta.need(9, "data_page_offset")?;
    let start = meta
        .int(11)
        .filter(|&d| d > 0 && d < data_at)
        .unwrap_or(data_at);
    let size = meta.need(7, "total_compressed_size")?;
    let start = usize::try_from(start).map_err(|_| "invalid Parquet offset")?;
    let end = usize::try_from(size)
        .ok()
        .and_then(|s| start.checked_add(s))
        .filter(|&e| e <= file.len().saturating_sub(8))
        .ok_or("Parquet column chunk out of bounds")?;
    let mut r = Reader::new(&file[..end], start);
    let mut dictionary: Option<Vec<Cell>> = None;
    let mut seen = 0usize;
    while seen < count {
        if r.pos >= end {
            return Err("truncated Parquet column chunk".into());
        }
        let header = r.structure(0)?;
        let kind = header.need(1, "page type")?;
        let raw_size = usize::try_from(header.need(2, "uncompressed_page_size")?)
            .map_err(|_| "invalid Parquet page size")?;
        let comp_size = usize::try_from(header.need(3, "compressed_page_size")?)
            .map_err(|_| "invalid Parquet page size")?;
        let body = file
            .get(
                r.pos
                    ..r.pos
                        .checked_add(comp_size)
                        .ok_or("Parquet page out of bounds")?,
            )
            .filter(|_| r.pos + comp_size <= end)
            .ok_or("Parquet page out of bounds")?;
        r.pos += comp_size;
        match kind {
            2 => {
                let h = header.field(7).ok_or("missing Parquet dictionary header")?;
                let n = usize::try_from(h.need(1, "dictionary size")?)
                    .map_err(|_| "invalid Parquet dictionary")?;
                if n > ELEMENT_LIMIT {
                    return Err("Parquet dictionary exceeds element limit".into());
                }
                if dictionary.is_some() {
                    return Err("more than one Parquet dictionary page in a column chunk".into());
                }
                let enc = h.int(2).unwrap_or(0);
                if enc != 0 && enc != 2 {
                    return Err("unsupported Parquet dictionary encoding".into());
                }
                let page = decompress(body, codec, raw_size, decoded)?;
                dictionary = Some(plain(&page, col.physical, n)?.0);
            }
            0 | 3 => {
                let v2 = kind == 3;
                let h = header
                    .field(if v2 { 8 } else { 5 })
                    .ok_or("missing Parquet data page header")?;
                let n = usize::try_from(h.need(1, "page value count")?)
                    .map_err(|_| "invalid Parquet page")?;
                if n > count - seen {
                    return Err("Parquet page holds more values than the column".into());
                }
                if n == 0 {
                    return Err("empty Parquet data page".into());
                }
                let encoding = h.need(if v2 { 4 } else { 2 }, "page encoding")?;
                let (levels, values) = if v2 {
                    let dl = usize::try_from(h.need(5, "definition level length")?)
                        .map_err(|_| "invalid Parquet page")?;
                    let rl = usize::try_from(h.need(6, "repetition level length")?)
                        .map_err(|_| "invalid Parquet page")?;
                    if rl != 0 {
                        return Err("repeated Parquet columns are unsupported".into());
                    }
                    let levels = body.get(..dl).ok_or("truncated Parquet page")?;
                    let rest = &body[dl..];
                    let values = if h.boolean(7).unwrap_or(true) {
                        decompress(
                            rest,
                            codec,
                            raw_size
                                .checked_sub(dl)
                                .ok_or("invalid Parquet page size")?,
                            decoded,
                        )?
                    } else {
                        charge(decoded, rest.len(), "Parquet pages")?;
                        rest.to_vec()
                    };
                    (levels.to_vec(), values)
                } else {
                    let page = decompress(body, codec, raw_size, decoded)?;
                    if col.optional {
                        let len = page.get(..4).ok_or("truncated Parquet levels")?;
                        let len = u32::from_le_bytes(len.try_into().unwrap()) as usize;
                        let end = len.checked_add(4).ok_or("truncated Parquet levels")?;
                        let levels = page.get(4..end).ok_or("truncated Parquet levels")?.to_vec();
                        (levels, page[end..].to_vec())
                    } else {
                        (Vec::new(), page)
                    }
                };
                let defined: Vec<bool> = if col.optional {
                    let lv = hybrid(&levels, 1, n)?;
                    lv.into_iter().map(|l| l == 1).collect()
                } else {
                    vec![true; n]
                };
                let present = defined.iter().filter(|&&d| d).count();
                let cells = if present == 0 {
                    Vec::new()
                } else {
                    match encoding {
                        0 => plain(&values, col.physical, present)?.0,
                        2 | 8 => {
                            let dict = dictionary
                                .as_ref()
                                .ok_or("Parquet dictionary page missing")?;
                            let width =
                                usize::from(*values.first().ok_or("truncated Parquet indices")?);
                            let idx = hybrid(&values[1..], width, present)?;
                            let mut cells = Vec::with_capacity(idx.len());
                            for i in idx {
                                let cell = dict
                                    .get(i as usize)
                                    .ok_or("Parquet dictionary index out of range")?;
                                // Repeating one long dictionary string must not multiply memory.
                                if let Cell::Text(t) = cell {
                                    charge(decoded, t.len(), "Parquet dictionary strings")?;
                                }
                                cells.push(cell.clone());
                            }
                            cells
                        }
                        3 if col.physical == Physical::Boolean => {
                            let len = values.get(..4).ok_or("truncated Parquet values")?;
                            let len = u32::from_le_bytes(len.try_into().unwrap()) as usize;
                            let end = len.checked_add(4).ok_or("truncated Parquet values")?;
                            let body = values.get(4..end).ok_or("truncated Parquet values")?;
                            hybrid(body, 1, present)?
                                .into_iter()
                                .map(|v| Cell::Bool(v == 1))
                                .collect()
                        }
                        5..=7 => return Err("Parquet DELTA encodings are unsupported".into()),
                        9 => return Err("Parquet BYTE_STREAM_SPLIT encoding is unsupported".into()),
                        _ => return Err("unsupported Parquet encoding".into()),
                    }
                };
                let mut it = cells.into_iter();
                for d in defined {
                    col.valid.push(d);
                    col.cells.push(if d {
                        it.next().ok_or("Parquet page is missing values")?
                    } else {
                        default_cell(col.physical)
                    });
                }
                seen += n;
            }
            1 => {}
            _ => return Err("unknown Parquet page type".into()),
        }
    }
    Ok(())
}

fn default_cell(p: Physical) -> Cell {
    match p {
        Physical::Boolean => Cell::Bool(false),
        Physical::Int32 | Physical::Int64 => Cell::Int(0),
        Physical::Float | Physical::Double => Cell::Float(0.0),
        Physical::ByteArray => Cell::Text(String::new()),
    }
}

pub(crate) fn decode(file: &[u8]) -> Data<V> {
    if file.len() < 12 || !file.starts_with(b"PAR1") || !file.ends_with(b"PAR1") {
        return Err("not a Parquet file".into());
    }
    let n = file.len();
    let len = u32::from_le_bytes(file[n - 8..n - 4].try_into().unwrap()) as usize;
    if len == 0 || len > n - 12 {
        return Err("invalid Parquet footer length".into());
    }
    let mut r = Reader::new(&file[n - 8 - len..n - 8], 0);
    let meta = r.structure(0)?;
    let rows =
        usize::try_from(meta.need(3, "num_rows")?).map_err(|_| "invalid Parquet row count")?;
    let schema = meta.list(2);
    if schema.is_empty() {
        return Err("empty Parquet schema".into());
    }
    let leaves = &schema[1..];
    if usize::try_from(schema[0].int(5).unwrap_or(0)).ok() != Some(leaves.len())
        || leaves.len() > MAX_COLUMNS
    {
        return Err("nested Parquet schemas are unsupported".into());
    }
    if rows
        .checked_mul(leaves.len().max(1))
        .is_none_or(|c| c > ELEMENT_LIMIT)
    {
        return Err("Parquet table exceeds element limit".into());
    }
    let mut columns = Vec::new();
    for e in leaves {
        if e.int(5).unwrap_or(0) != 0 {
            return Err("nested Parquet schemas are unsupported".into());
        }
        let ty = physical(e.need(1, "column type")?)?;
        let rep = e.int(3).unwrap_or(0);
        if rep == 2 {
            return Err("repeated Parquet columns are unsupported".into());
        }
        columns.push(Column {
            name: e.text(4).ok_or("Parquet column without a name")?,
            physical: ty,
            optional: rep == 1,
            logical: logical_name(e, ty),
            valid: Vec::new(),
            cells: Vec::new(),
        });
    }
    let mut total = 0usize;
    // One budget for every page of every chunk and row group.
    let mut decoded = DECODED_LIMIT;
    for g in meta.list(4) {
        let g_rows = usize::try_from(g.need(3, "row group size")?)
            .map_err(|_| "invalid Parquet row group")?;
        total = total
            .checked_add(g_rows)
            .filter(|&t| t <= rows)
            .ok_or("Parquet row groups exceed num_rows")?;
        let chunks = g.list(1);
        if chunks.len() != columns.len() {
            return Err("Parquet row group column count mismatch".into());
        }
        for (chunk, col) in chunks.iter().zip(columns.iter_mut()) {
            if chunk.text(1).is_some() {
                return Err("external Parquet column chunks are unsupported".into());
            }
            let m = chunk.field(3).ok_or("missing Parquet column metadata")?;
            read_chunk(file, m, col, g_rows, &mut decoded)?;
        }
    }
    if total != rows {
        return Err("Parquet row groups do not cover num_rows".into());
    }
    let mut metadata = Vec::new();
    for kv in meta.list(5) {
        metadata.push(tuple(vec![
            string(kv.text(1).unwrap_or_default()),
            string(kv.text(2).unwrap_or_default()),
        ])?);
    }
    let mut out = Vec::new();
    for c in columns {
        let (kind, mut is, mut fs, mut ss, mut bs) = (
            match c.physical {
                Physical::Boolean => "Bool",
                Physical::Int32 | Physical::Int64 => "Int",
                Physical::Float | Physical::Double => "F64",
                Physical::ByteArray => "String",
            },
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        for cell in c.cells {
            match cell {
                Cell::Int(v) => is.push(v),
                Cell::Float(v) => fs.push(v),
                Cell::Text(v) => ss.push(v),
                Cell::Bool(v) => bs.push(v),
            }
        }
        let physical = match c.physical {
            Physical::Boolean => "BOOLEAN",
            Physical::Int32 => "INT32",
            Physical::Int64 => "INT64",
            Physical::Float => "FLOAT",
            Physical::Double => "DOUBLE",
            Physical::ByteArray => "BYTE_ARRAY",
        };
        out.push(tuple(vec![
            string(c.name),
            string(kind.into()),
            string(physical.into()),
            string(c.logical),
            bool_value(c.optional),
            bools_value(c.valid),
            V::packed_ints(is),
            V::packed_floats(fs),
            strings_value(std::mem::take(&mut ss))?,
            bools_value(bs),
        ])?);
    }
    tuple(vec![
        int_value(rows as i64),
        list(out)?,
        list(metadata)?,
        string(meta.text(6).unwrap_or_default()),
    ])
}

// ----------------------------------------------------------------- writer

struct Out {
    name: String,
    physical: Physical,
    optional: bool,
    valid: Vec<bool>,
    cells: Vec<Cell>,
}

fn plain_bytes(cells: &[Cell], ty: Physical) -> Vec<u8> {
    let mut out = Vec::new();
    if ty == Physical::Boolean {
        out = vec![0u8; cells.len().div_ceil(8)];
        for (i, c) in cells.iter().enumerate() {
            if let Cell::Bool(true) = c {
                out[i / 8] |= 1 << (i % 8);
            }
        }
        return out;
    }
    for c in cells {
        match c {
            Cell::Int(v) => out.extend_from_slice(&v.to_le_bytes()),
            Cell::Float(v) => out.extend_from_slice(&v.to_le_bytes()),
            Cell::Text(s) => {
                out.extend_from_slice(&(s.len() as u32).to_le_bytes());
                out.extend_from_slice(s.as_bytes());
            }
            Cell::Bool(_) => unreachable!(),
        }
    }
    out
}

fn key(c: &Cell) -> Vec<u8> {
    match c {
        Cell::Int(v) => v.to_le_bytes().to_vec(),
        Cell::Float(v) => v.to_bits().to_le_bytes().to_vec(),
        Cell::Text(s) => s.as_bytes().to_vec(),
        Cell::Bool(b) => vec![u8::from(*b)],
    }
}

fn page_header(w: &mut Writer, kind: i64, raw: usize, comp: usize, values: usize, encoding: i64) {
    w.begin();
    w.i32(1, kind);
    w.i32(2, raw as i64);
    w.i32(3, comp as i64);
    if kind == 2 {
        w.structure(7);
        w.i32(1, values as i64);
        w.i32(2, encoding);
        w.end();
    } else {
        w.structure(5);
        w.i32(1, values as i64);
        w.i32(2, encoding);
        w.i32(3, 3);
        w.i32(4, 3);
        w.end();
    }
    w.end();
}

fn compress(page: &[u8], codec: i64) -> Data<Vec<u8>> {
    if codec == 2 {
        deflate(page, Codec::Gzip)
    } else {
        Ok(page.to_vec())
    }
}

/// `columns`: Array[(name, kind, nullable, valid, ints, floats, strings, bools)].
pub(crate) fn encode(columns: &V, compression: &str, dictionary: bool, metadata: &V) -> Data<V> {
    let codec = match compression {
        "none" => 0,
        "gzip" => 2,
        _ => return Err("Parquet compression must be none or gzip".into()),
    };
    let cols = items(columns);
    if cols.is_empty() || cols.len() > MAX_COLUMNS {
        return Err("expected 1..1024 Parquet columns".into());
    }
    let mut outs = Vec::new();
    let mut rows = None;
    for c in &cols {
        let f = fields(c);
        let name = text(&f[0]).to_owned();
        if name.is_empty() || name.len() > 256 {
            return Err("invalid Parquet column name".into());
        }
        if outs.iter().any(|o: &Out| o.name == name) {
            return Err(format!("duplicate Parquet column: {name}"));
        }
        let valid = bools(&f[3])?;
        let (physical, cells): (Physical, Vec<Cell>) = match text(&f[1]) {
            "Int" => (
                Physical::Int64,
                ints(&f[4])?.into_iter().map(Cell::Int).collect(),
            ),
            "F64" => (
                Physical::Double,
                floats(&f[5])?.into_iter().map(Cell::Float).collect(),
            ),
            "String" => (
                Physical::ByteArray,
                strings(&f[6])?.into_iter().map(Cell::Text).collect(),
            ),
            "Bool" => (
                Physical::Boolean,
                bools(&f[7])?.into_iter().map(Cell::Bool).collect(),
            ),
            k => return Err(format!("unsupported Parquet column kind {k}")),
        };
        if valid.len() != cells.len() {
            return Err(format!("validity length mismatch in column {name}"));
        }
        let optional = f[2].truth();
        if !optional && valid.iter().any(|v| !v) {
            return Err(format!("null in required Parquet column {name}"));
        }
        if *rows.get_or_insert(cells.len()) != cells.len() {
            return Err(format!("Parquet column length mismatch: {name}"));
        }
        outs.push(Out {
            name,
            physical,
            optional,
            valid,
            cells,
        });
    }
    let rows = rows.unwrap_or(0);
    if rows.saturating_mul(outs.len()) > ELEMENT_LIMIT {
        return Err("Parquet table exceeds element limit".into());
    }
    let mut kv = Vec::new();
    for pair in items(metadata) {
        let f = fields(&pair);
        kv.push((text(&f[0]).to_owned(), text(&f[1]).to_owned()));
    }
    let mut file = b"PAR1".to_vec();
    let mut chunk_meta = Vec::new();
    for o in &outs {
        let start = file.len();
        let present: Vec<Cell> = o
            .cells
            .iter()
            .zip(&o.valid)
            .filter(|(_, v)| **v)
            .map(|(c, _)| c.clone())
            .collect();
        let mut levels = Vec::new();
        if o.optional {
            let lv: Vec<u32> = o.valid.iter().map(|&v| u32::from(v)).collect();
            let enc = encode_hybrid(&lv, 1);
            levels.extend_from_slice(&(enc.len() as u32).to_le_bytes());
            levels.extend_from_slice(&enc);
        }
        let mut dict_at = None;
        let mut raw_total = 0;
        let use_dict = dictionary && o.physical != Physical::Boolean;
        let (values, encoding) = if use_dict {
            let mut unique: Vec<Cell> = Vec::new();
            let mut index = std::collections::HashMap::new();
            let mut ids = Vec::with_capacity(present.len());
            for c in &present {
                let id = *index.entry(key(c)).or_insert_with(|| {
                    unique.push(c.clone());
                    unique.len() as u32 - 1
                });
                ids.push(id);
            }
            let dict = plain_bytes(&unique, o.physical);
            let comp = compress(&dict, codec)?;
            let mut h = Writer::default();
            page_header(&mut h, 2, dict.len(), comp.len(), unique.len(), 0);
            dict_at = Some(file.len());
            raw_total += h.buf.len() + dict.len();
            file.extend_from_slice(&h.buf);
            file.extend_from_slice(&comp);
            let width = bit_width(unique.len().saturating_sub(1) as u32).max(1);
            let mut v = vec![width as u8];
            v.extend_from_slice(&encode_hybrid(&ids, width));
            (v, 8)
        } else {
            (plain_bytes(&present, o.physical), 0)
        };
        let mut page = levels;
        page.extend_from_slice(&values);
        let comp = compress(&page, codec)?;
        let mut h = Writer::default();
        page_header(&mut h, 0, page.len(), comp.len(), rows, encoding);
        let data_at = file.len();
        raw_total += h.buf.len() + page.len();
        file.extend_from_slice(&h.buf);
        file.extend_from_slice(&comp);
        if file.len() > BYTE_LIMIT {
            return Err("Parquet file exceeds byte limit".into());
        }
        let total = file.len() - start;
        chunk_meta.push((start, data_at, dict_at, total, raw_total, encoding));
    }
    let mut w = Writer::default();
    w.begin();
    w.i32(1, 1);
    w.list(2, 12, outs.len() + 1);
    w.begin();
    w.bin(4, b"schema");
    w.i32(5, outs.len() as i64);
    w.end();
    for o in &outs {
        w.begin();
        w.i32(1, physical_code(o.physical));
        w.i32(3, i64::from(o.optional));
        w.bin(4, o.name.as_bytes());
        if o.physical == Physical::ByteArray {
            w.i32(6, 0);
            w.structure(10);
            w.structure(1);
            w.end();
            w.end();
        }
        w.end();
    }
    w.i64(3, rows as i64);
    w.list(4, 12, 1);
    w.begin();
    w.list(1, 12, outs.len());
    let mut byte_total = 0;
    for (o, (start, data_at, dict_at, total, raw_total, encoding)) in outs.iter().zip(&chunk_meta) {
        byte_total += total;
        w.begin();
        w.i64(2, *start as i64);
        w.structure(3);
        w.i32(1, physical_code(o.physical));
        let mut encs = vec![0, 3];
        if *encoding == 8 {
            encs.push(8);
        }
        w.list(2, 5, encs.len());
        for e in encs {
            w.zigzag(e);
        }
        w.list(3, 8, 1);
        w.varint(o.name.len() as u64);
        w.buf.extend_from_slice(o.name.as_bytes());
        w.i32(4, codec);
        w.i64(5, rows as i64);
        w.i64(6, *raw_total as i64);
        w.i64(7, *total as i64);
        w.i64(9, *data_at as i64);
        if let Some(d) = dict_at {
            w.i64(11, *d as i64);
        }
        w.end();
        w.end();
    }
    w.i64(2, byte_total as i64);
    w.i64(3, rows as i64);
    w.end();
    if !kv.is_empty() {
        w.list(5, 12, kv.len());
        for (k, v) in &kv {
            w.begin();
            w.bin(1, k.as_bytes());
            w.bin(2, v.as_bytes());
            w.end();
        }
    }
    w.bin(6, b"shiki std.parquet");
    w.end();
    file.extend_from_slice(&w.buf);
    file.extend_from_slice(&(w.buf.len() as u32).to_le_bytes());
    file.extend_from_slice(b"PAR1");
    if file.len() > BYTE_LIMIT {
        return Err("Parquet file exceeds byte limit".into());
    }
    super::array(file)
}

fn physical_code(p: Physical) -> i64 {
    match p {
        Physical::Boolean => 0,
        Physical::Int32 => 1,
        Physical::Int64 => 2,
        Physical::Float => 4,
        Physical::Double => 5,
        Physical::ByteArray => 6,
    }
}

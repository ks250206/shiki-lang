//! Bounded scientific and binary container codecs (ADR 0100): TIFF, Parquet,
//! NetCDF classic, HDF5 (ADR 0379) and the typed sample packing used by Zarr chunks. Every
//! decoder validates offsets, counts and decompressed sizes against fixed
//! limits before it allocates, and returns plain tuples that the pure
//! `std.tiff`, `std.parquet`, `std.netcdf`, `std.hdf5` and `std.zarr` modules
//! wrap in typed records. Only the Rust standard library and `flate2` are used.
use super::{BYTE_LIMIT, Data, bytes, result, string, text};
use crate::array::{Buffer, Kind};
use crate::value::Value as V;
use shiki_syntax::{Fallible, Literal as L, Span, TUPLE};

/// Decoded samples per call, across all pages, columns or variables.
pub(crate) const ELEMENT_LIMIT: usize = if cfg!(target_family = "wasm") {
    65_536
} else {
    1_048_576
};
/// Bytes produced by decompression or reassembly inside one call.
pub(crate) const DECODED_LIMIT: usize = if cfg!(target_family = "wasm") {
    524_288
} else {
    8_388_608
};

pub fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    result(run(name, args), span)
}

fn run(name: &str, a: &[V]) -> Data<V> {
    match name {
        "SciFormat.tiff_decode" | "SciFormat.tiff_decode_raw" => super::tiff::decode(
            &super::common::byte_view(&a[0])?,
            a[1].integer(),
            name.ends_with("_raw"),
        ),
        "SciFormat.tiff_encode" | "SciFormat.tiff_encode_strips" | "SciFormat.tiff_encode_raw" => {
            super::tiff::encode(&a[0], text(&a[1]), a[2].truth(), name.ends_with("_raw"))
        }
        "SciFormat.parquet_decode" => super::parquet::decode(&bytes(&a[0])?),
        "SciFormat.parquet_encode" => {
            super::parquet::encode(&a[0], text(&a[1]), a[2].truth(), &a[3])
        }
        "SciFormat.netcdf_decode" => super::netcdf::decode(&bytes(&a[0])?),
        "SciFormat.hdf5_inspect" => super::hdf5::inspect(&super::common::byte_view(&a[0])?),
        "SciFormat.hdf5_decode" => {
            super::hdf5::decode(&super::common::byte_view(&a[0])?, text(&a[1]))
        }
        "SciFormat.netcdf_encode" => super::netcdf::encode(a[0].integer(), &a[1], &a[2], &a[3]),
        "SciFormat.unpack" => {
            let ty = Dtype::parse(text(&a[1]))?;
            Ok(V::packed_floats(
                ty.unpack_floats(&super::common::byte_view(&a[0])?)?,
            ))
        }
        "SciFormat.unpack_int" => {
            let ty = Dtype::parse(text(&a[1]))?;
            Ok(V::packed_ints(ty.unpack_ints(&bytes(&a[0])?)?))
        }
        "SciFormat.pack" => {
            let ty = Dtype::parse(text(&a[1]))?;
            super::array(ty.pack_floats(&floats(&a[0])?)?)
        }
        "SciFormat.pack_int" => {
            let ty = Dtype::parse(text(&a[1]))?;
            super::array(ty.pack_ints(&ints(&a[0])?)?)
        }
        _ => unreachable!(),
    }
}

// ---------------------------------------------------------------- budgets

/// Take `n` bytes from a per-call budget shared by every page, tag, chunk
/// or variable, so repeated references to the same input cannot multiply
/// the memory a small file makes the decoder allocate.
pub(crate) fn charge(budget: &mut usize, n: usize, what: &str) -> Data<()> {
    *budget = budget
        .checked_sub(n)
        .ok_or_else(|| format!("decoded size limit exceeded by {what}"))?;
    Ok(())
}

/// A 64-bit count or offset from a file, without truncation on 32-bit targets.
pub(crate) fn to_usize(v: u64, what: &str) -> Data<usize> {
    usize::try_from(v).map_err(|_| format!("{what} is too large"))
}

// ---------------------------------------------------------------- values

pub(crate) fn tuple(items: Vec<V>) -> Data<V> {
    V::variant(TUPLE, items, Span::default()).map_err(|e| e.message)
}

pub(crate) fn list(items: Vec<V>) -> Data<V> {
    V::array(items, Span::default()).map_err(|e| e.message)
}

pub(crate) fn int_value(n: i64) -> V {
    V::Lit(L::Int(n))
}

pub(crate) fn bool_value(b: bool) -> V {
    V::Lit(L::Bool(b))
}

pub(crate) fn strings_value(items: Vec<String>) -> Data<V> {
    list(items.into_iter().map(string).collect())
}

pub(crate) fn bools_value(items: Vec<bool>) -> V {
    V::Array(
        Buffer::packed(Kind::Bool, items.into_iter().map(u64::from).collect()),
        1,
    )
}

pub(crate) fn items(v: &V) -> Vec<V> {
    let V::Array(xs, _) = v else {
        unreachable!("checked array")
    };
    (0..xs.len()).map(|i| xs.item(i)).collect()
}

pub(crate) fn fields(v: &V) -> &[V] {
    let V::Variant(_, args, _) = v else {
        unreachable!("checked tuple")
    };
    args
}

pub(crate) fn floats(v: &V) -> Data<Vec<f64>> {
    let V::Array(xs, _) = v else {
        unreachable!("checked array")
    };
    if xs.len() > ELEMENT_LIMIT {
        return Err("element limit exceeded".into());
    }
    match xs {
        Buffer::Packed(p) if p.kind == Kind::Float => {
            Ok(p.data.iter().map(|&w| f64::from_bits(w)).collect())
        }
        _ => (0..xs.len())
            .map(|i| {
                xs.item(i)
                    .float()
                    .ok_or_else(|| "expected F64 samples".to_string())
            })
            .collect(),
    }
}

pub(crate) fn ints(v: &V) -> Data<Vec<i64>> {
    let V::Array(xs, _) = v else {
        unreachable!("checked array")
    };
    if xs.len() > ELEMENT_LIMIT {
        return Err("element limit exceeded".into());
    }
    match xs {
        Buffer::Packed(p) if p.kind == Kind::Int => Ok(p.data.iter().map(|&w| w as i64).collect()),
        _ => Ok((0..xs.len()).map(|i| xs.item(i).integer()).collect()),
    }
}

pub(crate) fn bools(v: &V) -> Data<Vec<bool>> {
    let V::Array(xs, _) = v else {
        unreachable!("checked array")
    };
    if xs.len() > ELEMENT_LIMIT {
        return Err("element limit exceeded".into());
    }
    Ok((0..xs.len()).map(|i| xs.item(i).truth()).collect())
}

pub(crate) fn strings(v: &V) -> Data<Vec<String>> {
    let V::Array(xs, _) = v else {
        unreachable!("checked array")
    };
    if xs.len() > ELEMENT_LIMIT {
        return Err("element limit exceeded".into());
    }
    Ok((0..xs.len())
        .map(|i| text(&xs.item(i)).to_owned())
        .collect())
}

// ------------------------------------------------------------ compression

pub(crate) fn inflate(data: &[u8], kind: Codec, limit: usize) -> Data<Vec<u8>> {
    inflate_to(data, kind, limit.min(DECODED_LIMIT))
}

/// `inflate` for a caller that bounds `limit` itself, since a checksum may
/// follow the elements.
pub(crate) fn inflate_to(data: &[u8], kind: Codec, limit: usize) -> Data<Vec<u8>> {
    use flate2::read::{GzDecoder, ZlibDecoder};
    use std::io::Read;
    let mut out = Vec::new();
    let read = match kind {
        Codec::Zlib => ZlibDecoder::new(data)
            .take(limit as u64 + 1)
            .read_to_end(&mut out),
        Codec::Gzip => GzDecoder::new(data)
            .take(limit as u64 + 1)
            .read_to_end(&mut out),
    };
    read.map_err(|_| "invalid compressed data".to_string())?;
    if out.len() > limit {
        return Err("decompressed data exceeds limit".into());
    }
    Ok(out)
}

pub(crate) fn deflate(data: &[u8], kind: Codec) -> Data<Vec<u8>> {
    use flate2::{
        Compression,
        write::{GzEncoder, ZlibEncoder},
    };
    use std::io::Write;
    let failed = |_| "compression failed".to_string();
    let level = Compression::default();
    match kind {
        Codec::Zlib => {
            let mut e = ZlibEncoder::new(Vec::new(), level);
            e.write_all(data).map_err(failed)?;
            e.finish().map_err(failed)
        }
        Codec::Gzip => {
            let mut e = GzEncoder::new(Vec::new(), level);
            e.write_all(data).map_err(failed)?;
            e.finish().map_err(failed)
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Codec {
    Zlib,
    Gzip,
}

// ------------------------------------------------------------ typed samples

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Sample {
    Uint,
    Int,
    Float,
    Bool,
}

/// One fixed-width element type: kind, width in bytes and byte order.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Dtype {
    pub kind: Sample,
    pub size: usize,
    pub big: bool,
}

impl Dtype {
    /// NumPy-style `<f8`, `>i2`, `|u1`, `|b1` and the Zarr v3 names
    /// `float64`, `int16`, `uint8`, `bool`, optionally prefixed by `>`
    /// or `<` for byte order (little-endian by default).
    pub(crate) fn parse(text: &str) -> Data<Self> {
        let bad = || format!("unsupported dtype: {text}");
        let (big, rest) = match text.as_bytes().first() {
            Some(b'>') => (true, &text[1..]),
            Some(b'<' | b'|' | b'=') => (false, &text[1..]),
            _ => (false, text),
        };
        let (kind, size) = match rest {
            "bool" | "b1" => (Sample::Bool, 1),
            "float16" | "f2" => (Sample::Float, 2),
            "float32" | "f4" => (Sample::Float, 4),
            "float64" | "f8" => (Sample::Float, 8),
            "int8" | "i1" => (Sample::Int, 1),
            "int16" | "i2" => (Sample::Int, 2),
            "int32" | "i4" => (Sample::Int, 4),
            "int64" | "i8" => (Sample::Int, 8),
            "uint8" | "u1" => (Sample::Uint, 1),
            "uint16" | "u2" => (Sample::Uint, 2),
            "uint32" | "u4" => (Sample::Uint, 4),
            "uint64" | "u8" => (Sample::Uint, 8),
            _ => return Err(bad()),
        };
        Ok(Self { kind, size, big })
    }

    fn word(self, chunk: &[u8]) -> u64 {
        let mut w = 0u64;
        if self.big {
            for &b in chunk {
                w = (w << 8) | u64::from(b);
            }
        } else {
            for &b in chunk.iter().rev() {
                w = (w << 8) | u64::from(b);
            }
        }
        w
    }

    fn put(self, out: &mut Vec<u8>, w: u64) {
        for i in 0..self.size {
            let shift = if self.big {
                (self.size - 1 - i) * 8
            } else {
                i * 8
            };
            out.push((w >> shift) as u8);
        }
    }

    fn count(self, data: &[u8]) -> Data<usize> {
        if !data.len().is_multiple_of(self.size) {
            return Err("byte length is not a multiple of the element size".into());
        }
        let n = data.len() / self.size;
        if n > ELEMENT_LIMIT {
            return Err("element limit exceeded".into());
        }
        Ok(n)
    }

    /// Decode one element. Integers wider than 53 bits may round.
    pub(crate) fn float_at(self, chunk: &[u8]) -> Data<f64> {
        let w = self.word(chunk);
        Ok(match (self.kind, self.size) {
            (Sample::Float, 2) => half(w as u16),
            (Sample::Float, 4) => f64::from(f32::from_bits(w as u32)),
            (Sample::Float, 8) => f64::from_bits(w),
            (Sample::Int, _) => sign_extend(w, self.size) as f64,
            (Sample::Uint | Sample::Bool, _) => w as f64,
            _ => return Err("unsupported sample width".into()),
        })
    }

    pub(crate) fn unpack_floats(self, data: &[u8]) -> Data<Vec<f64>> {
        self.count(data)?;
        data.chunks_exact(self.size)
            .map(|c| self.float_at(c))
            .collect()
    }

    pub(crate) fn unpack_ints(self, data: &[u8]) -> Data<Vec<i64>> {
        self.count(data)?;
        if self.kind == Sample::Float {
            return Err("expected an integer dtype".into());
        }
        data.chunks_exact(self.size)
            .map(|c| {
                let w = self.word(c);
                match self.kind {
                    Sample::Int => Ok(sign_extend(w, self.size)),
                    _ => i64::try_from(w).map_err(|_| "uint64 value exceeds Int".to_string()),
                }
            })
            .collect()
    }

    pub(crate) fn pack_floats(self, values: &[f64]) -> Data<Vec<u8>> {
        let mut out = Vec::with_capacity(values.len() * self.size);
        for &x in values {
            let w = match (self.kind, self.size) {
                (Sample::Float, 2) => u64::from(to_half(x)),
                (Sample::Float, 4) => u64::from((x as f32).to_bits()),
                (Sample::Float, 8) => x.to_bits(),
                _ => {
                    if x.fract() != 0.0 || !x.is_finite() {
                        return Err("expected integral samples for an integer dtype".into());
                    }
                    self.int_word(x as i128)?
                }
            };
            self.put(&mut out, w);
        }
        check_output(out)
    }

    pub(crate) fn pack_ints(self, values: &[i64]) -> Data<Vec<u8>> {
        if self.kind == Sample::Float {
            return self.pack_floats(&values.iter().map(|&v| v as f64).collect::<Vec<_>>());
        }
        let mut out = Vec::with_capacity(values.len() * self.size);
        for &v in values {
            let w = self.int_word(i128::from(v))?;
            self.put(&mut out, w);
        }
        check_output(out)
    }

    fn int_word(self, v: i128) -> Data<u64> {
        let bits = self.size as u32 * 8;
        let (lo, hi) = match self.kind {
            Sample::Bool => (0, 1),
            Sample::Uint => (0, (1i128 << bits) - 1),
            _ => (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1),
        };
        if v < lo || v > hi {
            return Err(format!("sample {v} out of range for the dtype"));
        }
        Ok(v as u64)
    }
}

fn check_output(out: Vec<u8>) -> Data<Vec<u8>> {
    if out.len() > BYTE_LIMIT {
        return Err("byte limit exceeded".into());
    }
    Ok(out)
}

pub(crate) fn sign_extend(w: u64, size: usize) -> i64 {
    let shift = 64 - size as u32 * 8;
    ((w << shift) as i64) >> shift
}

/// IEEE 754 binary16 to binary64, including subnormals, infinities and NaN.
pub(crate) fn half(h: u16) -> f64 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = (h >> 10) & 0x1f;
    let frac = f64::from(h & 0x3ff);
    sign * match exp {
        0 => frac * 2f64.powi(-24),
        31 if frac == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        e => (1.0 + frac / 1024.0) * 2f64.powi(i32::from(e) - 15),
    }
}

/// binary64 to binary16 with round-to-nearest-even.
pub(crate) fn to_half(x: f64) -> u16 {
    let f = x as f32;
    let bits = f.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    if f.is_nan() {
        return sign | 0x7e00;
    }
    let a = f.abs();
    if a >= 65520.0 {
        return sign | 0x7c00;
    }
    if a < 2f32.powi(-25) {
        return sign;
    }
    let e = ((bits >> 23) & 0xff) as i32 - 127;
    if e < -14 {
        // Subnormal: value / 2^-24, rounded to nearest even.
        let m = f64::from(a) / 2f64.powi(-24);
        let r = m.round_ties_even();
        return sign | r as u16;
    }
    let mant = bits & 0x7f_ffff;
    let mut h = (((e + 15) as u32) << 10) | (mant >> 13);
    let rest = mant & 0x1fff;
    if rest > 0x1000 || (rest == 0x1000 && h & 1 == 1) {
        h += 1;
    }
    sign | h as u16
}

/// A bounds-checked cursor over an in-memory file.
pub(crate) struct Cursor<'a> {
    pub data: &'a [u8],
    pub pos: usize,
    pub big: bool,
}

impl<'a> Cursor<'a> {
    pub(crate) fn new(data: &'a [u8], big: bool) -> Self {
        Self { data, pos: 0, big }
    }
    pub(crate) fn take(&mut self, n: usize) -> Data<&'a [u8]> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.data.len());
        let end = end.ok_or("truncated data")?;
        let s = &self.data[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    pub(crate) fn uint(&mut self, n: usize) -> Data<u64> {
        let s = self.take(n)?;
        Ok(Dtype {
            kind: Sample::Uint,
            size: n,
            big: self.big,
        }
        .word(s))
    }
    pub(crate) fn u8(&mut self) -> Data<u8> {
        Ok(self.take(1)?[0])
    }
}

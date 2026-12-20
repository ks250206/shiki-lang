//! Bounded, portable compression adapters (gzip, zlib, raw deflate).
//! Output size is strictly bounded to prevent decompression bombs.
use super::{BYTE_LIMIT, Data, array, bytes};
use crate::value::Value as V;
use flate2::{
    Compression,
    read::{DeflateDecoder, MultiGzDecoder, ZlibDecoder},
    write::{DeflateEncoder, GzEncoder, ZlibEncoder},
};
use shiki_syntax::{Fallible, Span};
use std::io::{Read, Write};

pub fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    super::result(run(name, args), span)
}

fn bounded_read(mut reader: impl Read, hint: usize, limit: usize) -> Data<Vec<u8>> {
    let mut out = Vec::with_capacity(hint.min(limit));
    reader
        .by_ref()
        .take(limit as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|_| "invalid compressed data".to_string())?;
    if out.len() > limit {
        return Err("decompressed data exceeds limit".into());
    }
    Ok(out)
}

fn check_limit(raw: i64) -> Data<usize> {
    let limit = usize::try_from(raw).map_err(|_| "invalid decompression limit".to_string())?;
    if limit == 0 || limit > BYTE_LIMIT {
        return Err("decompression limit out of range".into());
    }
    Ok(limit)
}

fn run(name: &str, a: &[V]) -> Data<V> {
    let input = bytes(&a[0])?;
    let comp_cap = (input.len() / 2 + 32).min(BYTE_LIMIT);
    let decomp_hint = input.len().saturating_mul(2);
    let out = match name {
        "Compress.zstd_compress" => ruzstd::encoding::compress_to_vec(
            input.as_slice(),
            ruzstd::encoding::CompressionLevel::Fastest,
        ),
        "Compress.zstd_decompress" => {
            let limit = check_limit(a[1].integer())?;
            let mut decoder = ruzstd::decoding::StreamingDecoder::new(input.as_slice())
                .map_err(|_| "invalid compressed data".to_string())?;
            let data = bounded_read(&mut decoder, decomp_hint, limit)?;
            if !decoder.into_inner().is_empty() {
                return Err("trailing compressed data".into());
            }
            data
        }
        "Compress.gzip_compress" => {
            let mut enc = GzEncoder::new(Vec::with_capacity(comp_cap), Compression::default());
            enc.write_all(&input)
                .map_err(|_| "gzip compression failed".to_string())?;
            enc.finish()
                .map_err(|_| "gzip compression failed".to_string())?
        }
        "Compress.gzip_decompress" => {
            let limit = check_limit(a[1].integer())?;
            if input.is_empty() {
                return Err("invalid compressed data".into());
            }
            // RFC 1952 multi-member gzip: decodes every concatenated member
            // and fails on trailing non-gzip garbage bytes (#353).
            bounded_read(MultiGzDecoder::new(input.as_slice()), decomp_hint, limit)?
        }
        "Compress.zlib_compress" => {
            let mut enc = ZlibEncoder::new(Vec::with_capacity(comp_cap), Compression::default());
            enc.write_all(&input)
                .map_err(|_| "zlib compression failed".to_string())?;
            enc.finish()
                .map_err(|_| "zlib compression failed".to_string())?
        }
        "Compress.zlib_decompress" => {
            let limit = check_limit(a[1].integer())?;
            bounded_read(ZlibDecoder::new(input.as_slice()), decomp_hint, limit)?
        }
        "Compress.deflate_compress" => {
            let mut enc = DeflateEncoder::new(Vec::with_capacity(comp_cap), Compression::default());
            enc.write_all(&input)
                .map_err(|_| "deflate compression failed".to_string())?;
            enc.finish()
                .map_err(|_| "deflate compression failed".to_string())?
        }
        "Compress.deflate_decompress" => {
            let limit = check_limit(a[1].integer())?;
            bounded_read(DeflateDecoder::new(input.as_slice()), decomp_hint, limit)?
        }
        _ => unreachable!(),
    };
    array(out)
}

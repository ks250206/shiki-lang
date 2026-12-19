use super::abi::{Output, text};
use flate2::{
    Compression, Decompress, FlushDecompress, Status,
    read::{DeflateEncoder, GzEncoder, MultiGzDecoder, ZlibEncoder},
};
use std::io::Read;

const MAX: usize = 64 << 20;
fn bounded(reader: impl Read, limit: usize) -> Output {
    let mut out = Vec::new();
    reader.take(limit as u64 + 1).read_to_end(&mut out).ok()?;
    (out.len() <= limit).then_some(out)
}

// Require an actual end marker. A short read alone can mean truncated input.
fn inflate(input: &[u8], limit: usize, zlib: bool) -> Output {
    let mut decoder = Decompress::new(zlib);
    let mut out = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let start = decoder.total_in() as usize;
        let before = decoder.total_out() as usize;
        let status = decoder
            .decompress(&input[start..], &mut chunk, FlushDecompress::None)
            .ok()?;
        let end = decoder.total_out() as usize;
        if end > limit {
            return None;
        }
        out.extend_from_slice(&chunk[..end - before]);
        let consumed = decoder.total_in() as usize;
        if status == Status::StreamEnd {
            return (consumed == input.len()).then_some(out);
        }
        if start == consumed && before == end {
            return None;
        }
    }
}

pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    let level = Compression::default();
    match (op, args) {
        ("gzip_compress", [data]) => bounded(GzEncoder::new(*data, level), MAX),
        ("deflate_compress", [data]) => bounded(DeflateEncoder::new(*data, level), MAX),
        ("zlib_compress", [data]) => bounded(ZlibEncoder::new(*data, level), MAX),
        (_, [data, n]) if !data.is_empty() => {
            let limit = text(n)?.parse().ok()?;
            if !(1..=MAX).contains(&limit) {
                return None;
            }
            match op {
                "gzip_decompress" => bounded(MultiGzDecoder::new(*data), limit),
                "deflate_decompress" => inflate(data, limit, false),
                "zlib_decompress" => inflate(data, limit, true),
                _ => None,
            }
        }
        _ => None,
    }
}

use super::abi::{Output, text};
use flate2::{
    Compression, Decompress, FlushDecompress, Status,
    read::{DeflateDecoder, DeflateEncoder, GzEncoder, MultiGzDecoder, ZlibDecoder, ZlibEncoder},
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

const EXCEEDED: u8 = 1;
const TRAILING: u8 = 2;
const INVALID: u8 = 3;

/// The rules of the interpreter's `standard/compress.rs`. A provider call only
/// succeeds or fails, so the first byte tells the outcome: 0 before the data,
/// or one of the codes above alone.
fn checked(op: &str, data: &[u8], limit: usize) -> Output {
    let read = |reader: &mut dyn Read| {
        let mut out = vec![0];
        let n = reader.take(limit as u64 + 1).read_to_end(&mut out);
        match n {
            Err(_) => Err(INVALID),
            Ok(n) if n > limit => Err(EXCEEDED),
            Ok(_) => Ok(out),
        }
    };
    let result = match op {
        "zstd" => ruzstd::decoding::StreamingDecoder::new(data)
            .map_err(|_| INVALID)
            .and_then(|mut decoder| {
                let out = read(&mut decoder)?;
                if decoder.into_inner().is_empty() {
                    Ok(out)
                } else {
                    Err(TRAILING)
                }
            }),
        "gzip" if data.is_empty() => Err(INVALID),
        "gzip" => read(&mut MultiGzDecoder::new(data)),
        "zlib" => read(&mut ZlibDecoder::new(data)),
        "deflate" => read(&mut DeflateDecoder::new(data)),
        _ => return None,
    };
    Some(result.unwrap_or_else(|code| vec![code]))
}

pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    let level = Compression::default();
    match (op, args) {
        ("zstd_compress", [data]) => {
            let out = ruzstd::encoding::compress_to_vec(
                *data,
                ruzstd::encoding::CompressionLevel::Fastest,
            );
            (out.len() <= MAX).then_some(out)
        }
        ("gzip_compress", [data]) => bounded(GzEncoder::new(*data, level), MAX),
        ("deflate_compress", [data]) => bounded(DeflateEncoder::new(*data, level), MAX),
        ("zlib_compress", [data]) => bounded(ZlibEncoder::new(*data, level), MAX),
        (_, [data, n]) if let Some(op) = op.strip_suffix("_decompress_checked") => {
            let limit = text(n)?.parse().ok()?;
            (1..=MAX)
                .contains(&limit)
                .then(|| checked(op, data, limit))
                .flatten()
        }
        (_, [data, n]) if !data.is_empty() => {
            let limit = text(n)?.parse().ok()?;
            if !(1..=MAX).contains(&limit) {
                return None;
            }
            match op {
                "zstd_decompress" => {
                    let mut decoder = ruzstd::decoding::StreamingDecoder::new(*data).ok()?;
                    let out = bounded(&mut decoder, limit)?;
                    decoder.into_inner().is_empty().then_some(out)
                }
                "gzip_decompress" => bounded(MultiGzDecoder::new(*data), limit),
                "deflate_decompress" => inflate(data, limit, false),
                "zlib_decompress" => inflate(data, limit, true),
                _ => None,
            }
        }
        _ => None,
    }
}

#[test]
fn checked_decompression_tells_the_reason() {
    let input = vec![7u8; 1000];
    for op in ["zstd", "gzip", "zlib", "deflate"] {
        let packed = run(&format!("{op}_compress"), &[&input]).unwrap();
        let unpack =
            |data: &[u8], n: &[u8]| run(&format!("{op}_decompress_checked"), &[data, n]).unwrap();
        assert_eq!(
            unpack(&packed, b"1000"),
            [&[0][..], &input].concat(),
            "{op}"
        );
        assert_eq!(unpack(&packed, b"999"), [EXCEEDED], "{op}");
        assert_eq!(unpack(&[255; 8], b"9"), [INVALID], "{op}");
    }
    let packed = run("zstd_compress", &[&input]).unwrap();
    assert_eq!(
        run(
            "zstd_decompress_checked",
            &[&[&packed[..], &[1]].concat(), b"1000"]
        ),
        Some(vec![TRAILING])
    );
}

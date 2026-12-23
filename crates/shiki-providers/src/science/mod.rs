//! Container formats, typed sample packing and seeded random numbers. The
//! codecs are the interpreter's own source files, compiled here against the
//! small `value` module, so a native program cannot disagree with `run`.
//!
//! A packet field holds one value without tags: `i` is a little-endian i64,
//! `f` the bits of an F64, `b` one byte, `s` and `y` text and bytes after a
//! u64 length, `[x]` a counted list and `(x…)` a tuple. The operation fixes
//! the types on both sides (`std.science`).
#[allow(dead_code)]
mod standard;
pub(crate) mod value;

use super::abi::Output;
use value::{Value, decode, encode};

fn arguments(name: &str) -> Option<&'static str> {
    Some(match name {
        "SciFormat.tiff_decode" | "SciFormat.tiff_decode_raw" => "yi",
        "SciFormat.tiff_encode_strips" => "[(iiiiss[f]iff)]sb",
        "SciFormat.tiff_encode_raw" => "[(iiiissyiff)]sb",
        "SciFormat.parquet_decode" | "SciFormat.netcdf_decode" => "y",
        "SciFormat.parquet_encode" => "[(ssb[b][i][f][s][b])]sb[(ss)]",
        "SciFormat.netcdf_encode" => "i[(sib)][(ss[f]s)][(s[i][(ss[f]s)]s[f]s)]",
        "SciFormat.unpack" => "ys",
        "SciFormat.pack" => "[f]s",
        "Digest.init" => "si",
        "Digest.update" => "yy",
        "Digest.finish" => "y",
        "Random.next_u64" | "Random.next_f64" => "i",
        "Random.uniform" | "Random.fill_uniform" => "ii",
        "Random.next_int" | "Random.sample_indices" | "Random.fill_sample_indices" => "iii",
        "Random.integers" | "Random.fill_integers" => "iiii",
        "Random.next_bernoulli" | "Random.next_exponential" | "Random.next_poisson" => "if",
        "Random.next_range" | "Random.next_normal" => "iff",
        "Random.next_weighted" => "i[f]",
        "Random.bernoulli"
        | "Random.fill_bernoulli"
        | "Random.fill_exponential"
        | "Random.fill_poisson" => "iif",
        "Random.normal" | "Random.fill_normal" => "iiff",
        "Random.fill_weighted" => "ii[f]",
        _ => return builtin(name),
    })
}

#[cfg(any(target_family = "wasm", test))]
fn builtin(name: &str) -> Option<&'static str> {
    include_str!("builtins.txt")
        .lines()
        .map(|line| line.split(' '))
        .find_map(|mut line| (line.next() == Some(name)).then(|| line.next())?)
}
#[cfg(not(any(target_family = "wasm", test)))]
fn builtin(_: &str) -> Option<&'static str> {
    None
}

/// The first byte tells Ok (0) from Err (1), whose payload is the message.
pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    let [packet] = args else { return None };
    let args = decode(arguments(op)?, packet)?;
    let span = shiki_syntax::Span::default();
    let call = match op.split_once('.')?.0 {
        "Digest" => standard::digest::call,
        "Random" => standard::random::call,
        "SciFormat" => standard::sciformat::call,
        #[cfg(any(target_family = "wasm", test))]
        "Bytes" | "Hash" | "Uuid" => standard::binary::call,
        #[cfg(any(target_family = "wasm", test))]
        "Calendar" => standard::calendar::call,
        #[cfg(any(target_family = "wasm", test))]
        "Compress" => standard::compress::call,
        #[cfg(any(target_family = "wasm", test))]
        "Crypto" => standard::crypto::call,
        #[cfg(any(target_family = "wasm", test))]
        "Raster" => standard::raster::call,
        #[cfg(any(target_family = "wasm", test))]
        "Regex" => standard::pattern::call,
        #[cfg(any(target_family = "wasm", test))]
        "BigInt" | "BigFloat" | "Rational" | "Decimal" | "Interval" => standard::exact::call,
        _ => return None,
    };
    let result = call(op, &args, span);
    let Value::Variant(tag, fields, _) = result.ok()? else {
        return None;
    };
    let mut out = vec![u8::from(tag == "Err")];
    encode(&fields[0], &mut out);
    Some(out)
}

#[test]
fn packets_and_errors() {
    let n = |x: i64| x.to_le_bytes().to_vec();
    let s = |x: &str| [n(x.len() as i64), x.as_bytes().to_vec()].concat();
    let floats = [
        n(2),
        1.0f64.to_bits().to_le_bytes().into(),
        2.5f64.to_bits().to_le_bytes().into(),
    ]
    .concat();
    let packed = run("SciFormat.pack", &[&[floats.clone(), s("<f4")].concat()]).unwrap();
    assert_eq!(
        packed,
        [
            vec![0],
            n(8),
            1f32.to_le_bytes().into(),
            2.5f32.to_le_bytes().into()
        ]
        .concat()
    );
    let unpacked = run("SciFormat.unpack", &[&[&packed[1..], &s("<f4")].concat()]).unwrap();
    assert_eq!(unpacked, [vec![0], floats.clone()].concat());
    let error = run("SciFormat.pack", &[&[floats, s("i2")].concat()]).unwrap();
    assert_eq!(
        error,
        [vec![1], s("expected integral samples for an integer dtype")].concat()
    );
    // Malformed packets are provider errors, not panics.
    for bad in [&b""[..], &[1], &[255; 8], &[255; 24]] {
        for op in [
            "SciFormat.pack",
            "SciFormat.netcdf_encode",
            "SciFormat.tiff_decode",
        ] {
            assert_eq!(run(op, &[bad]), None);
        }
    }
    assert_eq!(run("SciFormat.pack", &[]), None);
    assert_eq!(run("Random.unknown", &[b""]), None);
}

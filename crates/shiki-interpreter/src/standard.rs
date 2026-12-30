//! Signatures stay in the checker. The evaluator and AOT targets share
//! the same pure implementations and value/error conversions.
mod binary;
mod bytetext;
mod calendar;
mod cnn;
mod common;
pub mod compress;
#[cfg_attr(target_family = "wasm", path = "standard/crypto_portable.rs")]
mod crypto;
mod digest;
mod discrete;
mod eis;
mod evolution;
pub(crate) mod exact;
mod formats;
mod hdf5;
mod inference;
mod interval_math;
mod netcdf;
mod onnx;
mod parquet;
mod pattern;
pub(crate) mod plot;
mod random;
mod raster;
mod safetensors;
mod sciformat;
mod serde;
mod sparse;
mod tiff;
mod unicode;
use crate::{types::Ty, value::Value as V};
#[cfg(not(target_family = "wasm"))]
pub(crate) use binary::TextEncoding;
pub(crate) use bytetext::packed_utf8;
#[cfg(not(target_family = "wasm"))]
pub(crate) use common::array_slice;
use common::*;
/// An interpreter compiled to Wasm (the Playground) has lower limits. The
/// provider archive compiles the same files with the ordinary limits.
const PLAYGROUND: bool = cfg!(target_family = "wasm");
pub(crate) use common::{BYTE_LIMIT, array, bytes};
pub(crate) use formats::convert;
use shiki_syntax::{Fallible, Span, TUPLE};
mod packet;
pub(crate) use packet::packet as provider_packet;
#[cfg(not(target_family = "wasm"))]
pub(crate) use packet::{jit_format_bigint, jit_packet};

/// The linked name of `std.serde.Value`, the result of `Json.parse_value`.
pub const JSON_VALUE: &str = "std::serde::Value";

pub fn is_format(name: &str) -> bool {
    matches!(
        name,
        "Toml.encode" | "Toml.decode" | "Yaml.encode" | "Yaml.decode"
    )
}

// Closed set of feature names used by both checking and standalone lowering.
// Uppercase members are user-defined variants, never builtins.
pub fn runtime(name: &str) -> Option<&'static str> {
    let (prefix, member) = name.split_once('.')?;
    if !member.starts_with(char::is_lowercase) {
        return None;
    }
    Some(match prefix {
        "Linear" => "discrete",
        "Crypto" => "crypto",
        "Random"
            if matches!(
                member,
                "uniform"
                    | "integers"
                    | "normal"
                    | "bernoulli"
                    | "sample_indices"
                    | "next_u64"
                    | "next_f64"
                    | "next_int"
                    | "next_range"
                    | "next_bernoulli"
                    | "next_normal"
                    | "next_exponential"
                    | "next_poisson"
                    | "next_weighted"
                    | "fill_uniform"
                    | "fill_integers"
                    | "fill_normal"
                    | "fill_bernoulli"
                    | "fill_exponential"
                    | "fill_poisson"
                    | "fill_weighted"
                    | "fill_sample_indices"
            ) =>
        {
            "random"
        }
        "Ai" if matches!(
            member,
            "logits" | "logits_i8" | "quantize_i8" | "multi_head"
        ) =>
        {
            "inference"
        }
        "Cnn" => "cnn",
        "Eis" if matches!(member, "impedance" | "fit") => "eis",
        "Calendar" => "calendar",
        "Plot" => "plot",
        "Raster" => "raster",
        "Safetensors" => "safetensors",
        "SciFormat" => "sciformat",
        "Digest" => "digest",
        "Bytes" if bytetext::member(member) => "bytetext",
        // The host operations of `std.text` (ADR 0385).
        "Bytes" if unicode::member(member) => "unicode",
        "Bytes" | "Hash" | "Uuid" => "binary",
        "Compress" => "compress",
        "Regex" => "pattern",
        // The reader of `std.serde.parse_json` (ADR 0221).
        "Json" if member == "parse_value" => "serde",
        "BigInt" | "BigFloat" | "Rational" | "Decimal" | "Interval" => "exact",
        _ => return None,
    })
}

pub fn signature(name: &str) -> Option<(Vec<Ty>, Ty)> {
    use Ty::{Array, Bool, F64, Int, String as Str};
    let bytes = || Array(Box::new(Int));
    let floats = || Array(Box::new(F64));
    let csr = || Ty::Named(TUPLE.into(), vec![Int, Int, bytes(), bytes(), floats()]);
    let interval = || Ty::Named(TUPLE.into(), vec![F64, F64]);
    let pair = |t: Ty| Ty::Named(TUPLE.into(), vec![t, Int]);
    Some(match name {
        // `std.serde.Value`; the checker requires the module (ADR 0221).
        "Json.parse_value" => (vec![Str], Ty::Named(JSON_VALUE.into(), vec![])),
        "Linear.solve" | "Linear.least_squares" => {
            (vec![bytes(), floats(), bytes(), floats()], floats())
        }
        "Linear.svd" => (
            vec![Int, Int, floats()],
            Ty::Named(TUPLE.into(), vec![floats(), floats(), floats()]),
        ),
        "Linear.eig" => (
            vec![Int, floats(), Bool],
            Ty::Named(TUPLE.into(), vec![floats(), floats(), floats(), floats()]),
        ),
        "Linear.tridiagonal" => (vec![floats(), floats(), floats(), floats()], floats()),
        "Linear.banded" => (vec![Int, Int, floats(), floats()], floats()),
        "Linear.csr" | "Linear.coo" => (
            vec![Int, Int, bytes(), bytes(), floats()],
            Ty::Named(TUPLE.into(), vec![bytes(), bytes(), floats()]),
        ),
        "Linear.spmv" => (vec![csr(), floats()], floats()),
        "Linear.cg" | "Linear.mean_zero_cg" | "Linear.bicgstab" => (
            vec![csr(), floats(), F64, Int, Int],
            Ty::Named(TUPLE.into(), vec![floats(), Int, F64]),
        ),
        "Linear.sparse_ordering" => (vec![csr(), Int], bytes()),
        "Linear.sparse_cholesky" => (
            vec![csr(), Int],
            Ty::Named(TUPLE.into(), vec![bytes(), bytes(), floats(), bytes()]),
        ),
        "Linear.sparse_cholesky_solve" => (vec![csr(), bytes(), floats()], floats()),
        "Linear.sparse_lu" => (
            vec![csr(), Int],
            Ty::Named(
                TUPLE.into(),
                vec![
                    bytes(),
                    bytes(),
                    floats(),
                    bytes(),
                    bytes(),
                    floats(),
                    bytes(),
                    bytes(),
                ],
            ),
        ),
        "Linear.sparse_lu_solve" => (vec![csr(), csr(), bytes(), bytes(), floats()], floats()),
        "Linear.mean_zero_direct" => (vec![csr(), floats(), Int], floats()),
        "Linear.laplacian" => (
            vec![bytes(), floats(), bytes(), floats()],
            Ty::Named(TUPLE.into(), vec![bytes(), bytes(), floats(), floats()]),
        ),
        "Linear.evolve" => (
            vec![
                csr(),
                floats(),
                floats(),
                F64,
                F64,
                Int,
                Bool,
                F64,
                Int,
                Int,
            ],
            floats(),
        ),
        "Plot.paper" | "Plot.to_svg" => (vec![Str], Str),
        "Cnn.softmax_fit" => (
            vec![Int, Array(Box::new(floats())), bytes(), Int, F64, Int],
            floats(),
        ),
        "Cnn.batch" => (vec![Int, bytes(), floats()], Ty::Unit),
        "Cnn.initialize" => (vec![Int, bytes(), bytes(), Int], floats()),
        "Cnn.validate" => (vec![Int, bytes(), bytes(), floats()], Ty::Unit),
        "Cnn.forward" => (
            vec![Int, bytes(), bytes(), floats(), floats()],
            Ty::Named(TUPLE.into(), vec![bytes(), floats()]),
        ),
        "Cnn.backward" => (
            vec![Int, bytes(), bytes(), floats(), floats(), bytes()],
            Ty::Named(TUPLE.into(), vec![F64, floats(), floats()]),
        ),
        "Cnn.backward_mse" => (
            vec![Int, bytes(), bytes(), floats(), floats(), floats()],
            Ty::Named(TUPLE.into(), vec![F64, floats(), floats()]),
        ),
        "Cnn.train" => (
            vec![
                Int,
                bytes(),
                bytes(),
                floats(),
                floats(),
                bytes(),
                floats(),
                bytes(),
                bytes(),
                F64,
            ],
            Ty::Named(TUPLE.into(), vec![floats(), floats(), floats()]),
        ),
        "Cnn.train_regression" => (
            vec![
                Int,
                bytes(),
                bytes(),
                floats(),
                floats(),
                floats(),
                floats(),
                floats(),
                bytes(),
                F64,
            ],
            Ty::Named(TUPLE.into(), vec![floats(), floats(), floats()]),
        ),
        "Cnn.cross_entropy" => (
            vec![Int, bytes(), floats(), bytes()],
            Ty::Named(TUPLE.into(), vec![F64, floats()]),
        ),
        "Cnn.onnx" => (
            vec![Int, bytes()],
            Ty::Named(TUPLE.into(), vec![bytes(), bytes(), floats(), Int]),
        ),
        "Eis.impedance" => (
            vec![bytes(), floats(), F64],
            Ty::Named(TUPLE.into(), vec![F64, F64]),
        ),
        "Eis.fit" => (
            vec![bytes(), floats(), floats(), floats(), floats(), floats()],
            Ty::Named(
                TUPLE.into(),
                vec![floats(), floats(), floats(), floats(), F64, Int],
            ),
        ),
        "Random.uniform" => (vec![Int, Int], floats()),
        "Random.integers" => (vec![Int, Int, Int, Int], Array(Box::new(Int))),
        "Random.normal" => (vec![Int, Int, F64, F64], floats()),
        "Random.bernoulli" => (vec![Int, Int, F64], Array(Box::new(Bool))),
        "Random.sample_indices" => (vec![Int, Int, Int], Array(Box::new(Int))),
        // Stateful forms take and return a SplitMix64 state (std.random.Rng).
        "Random.next_u64" => (vec![Int], pair(Int)),
        "Random.next_f64" => (vec![Int], pair(F64)),
        "Random.next_int" => (vec![Int, Int, Int], pair(Int)),
        "Random.next_range" | "Random.next_normal" => (vec![Int, F64, F64], pair(F64)),
        "Random.next_bernoulli" => (vec![Int, F64], pair(Bool)),
        "Random.next_exponential" => (vec![Int, F64], pair(F64)),
        "Random.next_poisson" => (vec![Int, F64], pair(Int)),
        "Random.next_weighted" => (vec![Int, floats()], pair(Int)),
        "Random.fill_uniform" => (vec![Int, Int], pair(floats())),
        "Random.fill_integers" => (vec![Int, Int, Int, Int], pair(Array(Box::new(Int)))),
        "Random.fill_normal" => (vec![Int, Int, F64, F64], pair(floats())),
        "Random.fill_bernoulli" => (vec![Int, Int, F64], pair(Array(Box::new(Bool)))),
        "Random.fill_exponential" => (vec![Int, Int, F64], pair(floats())),
        "Random.fill_poisson" => (vec![Int, Int, F64], pair(Array(Box::new(Int)))),
        "Random.fill_weighted" => (vec![Int, Int, floats()], pair(Array(Box::new(Int)))),
        "Random.fill_sample_indices" => (vec![Int, Int, Int], pair(Array(Box::new(Int)))),
        "Crypto.hmac_sha256"
        | "Crypto.hmac_sha512"
        | "Crypto.rs256_sign"
        | "Crypto.es256_sign"
        | "Crypto.ed25519_sign"
        | "Crypto.password_hash" => (vec![bytes(), bytes()], bytes()),
        "Crypto.rs256_verify" => (vec![bytes(), bytes(), bytes(), bytes()], Bool),
        "Crypto.es256_verify"
        | "Crypto.hmac_sha256_verify"
        | "Crypto.hmac_sha512_verify"
        | "Crypto.ed25519_verify"
        | "Crypto.password_verify" => (vec![bytes(), bytes(), bytes()], Bool),
        "Digest.hash" => (vec![Str, Int, bytes()], bytes()),
        "Digest.init" => (vec![Str, Int], bytes()),
        "Digest.update" => (vec![bytes(), bytes()], bytes()),
        "Digest.finish" => (vec![bytes()], bytes()),
        "Digest.algorithm" => (vec![bytes()], Str),
        "Digest.length" => (vec![bytes()], Int),
        "Digest.hmac" => (vec![Str, bytes(), bytes()], bytes()),
        "Digest.hmac_verify" => (vec![Str, bytes(), bytes(), bytes()], Bool),
        "Digest.siphash24" => (vec![bytes(), bytes()], Int),
        "Digest.blake3_keyed" => (vec![bytes(), bytes()], bytes()),
        "Digest.blake3_derive_key" => (vec![Str, bytes()], bytes()),
        "Digest.blake3_xof" => (vec![bytes(), Int], bytes()),
        "Crypto.hkdf_sha256" => (vec![bytes(), bytes(), bytes(), Int], bytes()),
        "Crypto.aes256gcm_seal" | "Crypto.aes256gcm_open" => {
            (vec![bytes(), bytes(), bytes(), bytes()], bytes())
        }
        "Crypto.ed25519_public" => (vec![bytes()], bytes()),
        "Ai.quantize_i8" => (vec![floats()], Ty::Named(TUPLE.into(), vec![bytes(), F64])),
        "Ai.multi_head" => (
            vec![floats(), floats(), floats(), Int, Int, Int, Ty::Bool],
            floats(),
        ),
        "Ai.logits" => (vec![floats(), floats(), Int, Int, bytes()], floats()),
        "Ai.logits_i8" => (
            vec![bytes(), bytes(), Int, Int, bytes(), F64, F64],
            floats(),
        ),
        "Regex.escape" => (vec![Str], Str),
        "Regex.is_match" => (vec![Str, Str], Bool),
        "Regex.find" => (vec![Str, Str], Ty::Option(Box::new(Str))),
        // (text, start, end, byte_start, byte_end); positions in scalars.
        "Regex.find_span" => (
            vec![Str, Str],
            Ty::Option(Box::new(Ty::Named(
                TUPLE.into(),
                vec![Str, Int, Int, Int, Int],
            ))),
        ),
        "Regex.find_all_spans" => (
            vec![Str, Str],
            Array(Box::new(Ty::Named(
                TUPLE.into(),
                vec![Str, Int, Int, Int, Int],
            ))),
        ),
        "Regex.segments" => (
            vec![Str, Str],
            Ty::Named(
                TUPLE.into(),
                vec![
                    Array(Box::new(Ty::Named(
                        TUPLE.into(),
                        vec![Str, Array(Box::new(Ty::Option(Box::new(Str))))],
                    ))),
                    Str,
                ],
            ),
        ),
        "Regex.captures" => (
            vec![Str, Str],
            Ty::Option(Box::new(Array(Box::new(Ty::Option(Box::new(Str)))))),
        ),
        "Regex.captures_all" => (
            vec![Str, Str],
            Array(Box::new(Array(Box::new(Ty::Option(Box::new(Str)))))),
        ),
        "Regex.capture" => (vec![Str, Str, Int], Ty::Option(Box::new(Str))),
        "Regex.capture_named" => (vec![Str, Str, Str], Ty::Option(Box::new(Str))),
        "Regex.split" | "Regex.find_all" => (vec![Str, Str], Array(Box::new(Str))),
        "Regex.replace"
        | "Regex.replace_all"
        | "Regex.replace_expand"
        | "Regex.replace_all_expand" => (vec![Str, Str, Str], Str),
        "Bytes.normalize" => (vec![Str, Str], Str),
        "Bytes.is_normalized" => (vec![Str, Str], Bool),
        "Bytes.utf8"
        | "Bytes.to_latin1"
        | "Bytes.to_windows1252"
        | "Bytes.to_shift_jis"
        | "Bytes.from_hex"
        | "Bytes.from_base64"
        | "Bytes.from_base64url"
        | "Uuid.bytes" => (vec![Str], bytes()),
        "Bytes.from_utf8"
        | "Bytes.from_latin1"
        | "Bytes.from_windows1252"
        | "Bytes.from_shift_jis"
        | "Bytes.hex"
        | "Bytes.base64"
        | "Bytes.base64url"
        | "Hash.sha256"
        | "Hash.sha512"
        | "Uuid.from_bytes" => (vec![bytes()], Str),
        "Bytes.f32_to_be" | "Bytes.f32_to_le" | "Bytes.f64_to_be" | "Bytes.f64_to_le" => {
            (vec![F64], bytes())
        }
        "Bytes.f32_from_be" | "Bytes.f32_from_le" | "Bytes.f64_from_be" | "Bytes.f64_from_le" => {
            (vec![bytes()], F64)
        }
        "Hash.sha256_bytes" | "Hash.sha512_bytes" => (vec![bytes()], bytes()),
        "Hash.crc32" => (vec![bytes()], Int),
        "Compress.zstd_compress"
        | "Compress.gzip_compress"
        | "Compress.zlib_compress"
        | "Compress.deflate_compress" => (vec![bytes()], bytes()),
        "Compress.zstd_decompress"
        | "Compress.gzip_decompress"
        | "Compress.zlib_decompress"
        | "Compress.deflate_decompress" => (vec![bytes(), Int], bytes()),
        "Uuid.v7" => (vec![Int, bytes()], Str),
        "Uuid.parse" | "BigInt.parse" | "Rational.parse" | "Decimal.parse" => (vec![Str], Str),
        "BigInt.isqrt" => (vec![Str], Str),
        "BigInt.pow" => (vec![Str, Int], Str),
        "BigInt.add" | "BigInt.sub" | "BigInt.mul" | "BigInt.div" | "BigInt.rem" | "BigInt.gcd"
        | "Rational.add" | "Rational.sub" | "Rational.mul" | "Rational.div" | "Decimal.add"
        | "Decimal.sub" | "Decimal.mul" => (vec![Str, Str], Str),
        "BigInt.compare" | "Rational.compare" | "Decimal.compare" | "BigFloat.compare" => {
            (vec![Str, Str], Int)
        }
        "Decimal.round"
        | "Rational.to_decimal"
        | "Rational.to_bigfloat"
        | "BigFloat.parse"
        | "BigFloat.to_decimal" => (vec![Str, Int, Str], Str),
        "Decimal.div" | "BigFloat.add" | "BigFloat.sub" | "BigFloat.mul" | "BigFloat.div" => {
            (vec![Str, Str, Int, Str], Str)
        }
        "Interval.new" | "Interval.sqr" | "Interval.sqrt" | "Interval.exp" | "Interval.ln"
        | "Interval.sin" | "Interval.cos" | "Interval.atan" | "Interval.sinh" | "Interval.cosh" => {
            (vec![F64, F64], interval())
        }
        "Interval.powi" => (vec![F64, F64, Int], interval()),
        "Interval.add" | "Interval.sub" | "Interval.mul" | "Interval.div" => {
            (vec![F64, F64, F64, F64], interval())
        }
        "Calendar.date" => (vec![Str], Str),
        "Calendar.parse" => (vec![Str], Int),
        "Calendar.format" | "Calendar.format_millis" => (vec![Int, Str], Str),
        "Calendar.resolve" => (vec![Str, Str], Ty::Array(Box::new(Int))),
        "Calendar.strftime" => (vec![Int, Str, Str], Str),
        "Calendar.strptime" => (vec![Str, Str, Str], Ty::Array(Box::new(Int))),
        "Calendar.parts" => (
            vec![Int, Str],
            Ty::Named(TUPLE.into(), vec![Int, Int, Int, Int, Int, Int, Int]),
        ),
        "Safetensors.save_cnn" => (vec![Str, floats()], bytes()),
        "Safetensors.load_cnn" => (vec![bytes()], Ty::Named(TUPLE.into(), vec![Str, floats()])),
        "Safetensors.load" => (
            vec![bytes(), Str],
            Ty::Named(TUPLE.into(), vec![Str, bytes(), Array(Box::new(F64))]),
        ),
        _ => return raster_signature(name).or_else(|| sciformat_signature(name)),
    })
}

fn sciformat_signature(name: &str) -> Option<(Vec<Ty>, Ty)> {
    use Ty::{Array, Bool, F64, Int, Named, String as Str};
    let arr = |t: Ty| Array(Box::new(t));
    let tup = |ts: Vec<Ty>| Named(TUPLE.into(), ts);
    let bytes = || arr(Int);
    let floats = || arr(F64);
    let pairs = || arr(tup(vec![Str, Str]));
    // (name, type, numbers, text): NetCDF attributes and TIFF tags share a shape.
    let attr = || tup(vec![Str, Str, floats(), Str]);
    let tag = tup(vec![Int, Int, floats(), Str]);
    let dim = || tup(vec![Str, Int, Bool]);
    // (path, node, type, shape, limits, layout, chunk, filters, attributes,
    // detail), where an attribute is (name, type, shape, numbers, integers,
    // texts, detail).
    let node = || {
        let ints = || arr(Int);
        let value = tup(vec![Str, Str, ints(), floats(), ints(), arr(Str), Str]);
        tup(vec![
            Str,
            Str,
            Str,
            ints(),
            ints(),
            Str,
            ints(),
            arr(Str),
            arr(value),
            Str,
        ])
    };
    Some(match name {
        "SciFormat.tiff_decode" | "SciFormat.tiff_decode_raw" => (
            vec![bytes(), Int],
            arr(tup(vec![
                Int,
                Int,
                Int,
                Int,
                Str,
                Int,
                Int,
                Int,
                arr(tag),
                if name.ends_with("_raw") {
                    bytes()
                } else {
                    floats()
                },
            ])),
        ),
        "SciFormat.tiff_encode_strips" | "SciFormat.tiff_encode_raw" => (
            vec![
                arr(tup(vec![
                    Int,
                    Int,
                    Int,
                    Int,
                    Str,
                    Str,
                    if name.ends_with("_raw") {
                        bytes()
                    } else {
                        floats()
                    },
                    Int,
                    F64,
                    F64,
                ])),
                Str,
                Bool,
            ],
            bytes(),
        ),
        "SciFormat.tiff_encode" => (
            vec![
                arr(tup(vec![Int, Int, Int, Int, Str, Str, floats()])),
                Str,
                Bool,
            ],
            bytes(),
        ),
        "SciFormat.parquet_decode" => (
            vec![bytes()],
            tup(vec![
                Int,
                arr(tup(vec![
                    Str,
                    Str,
                    Str,
                    Str,
                    Bool,
                    arr(Bool),
                    arr(Int),
                    floats(),
                    arr(Str),
                    arr(Bool),
                ])),
                pairs(),
                Str,
            ]),
        ),
        "SciFormat.parquet_encode" => (
            vec![
                arr(tup(vec![
                    Str,
                    Str,
                    Bool,
                    arr(Bool),
                    arr(Int),
                    floats(),
                    arr(Str),
                    arr(Bool),
                ])),
                Str,
                Bool,
                pairs(),
            ],
            bytes(),
        ),
        "SciFormat.netcdf_decode" => (
            vec![bytes()],
            tup(vec![
                Int,
                arr(dim()),
                arr(attr()),
                arr(tup(vec![
                    Str,
                    arr(Int),
                    arr(Int),
                    arr(attr()),
                    Str,
                    floats(),
                    Str,
                ])),
            ]),
        ),
        "SciFormat.netcdf_encode" => (
            vec![
                Int,
                arr(dim()),
                arr(attr()),
                arr(tup(vec![Str, arr(Int), arr(attr()), Str, floats(), Str])),
            ],
            bytes(),
        ),
        "SciFormat.hdf5_inspect" => (vec![bytes()], tup(vec![Int, arr(node())])),
        "SciFormat.hdf5_decode" => (
            vec![bytes(), Str],
            tup(vec![node(), floats(), arr(Int), arr(Str)]),
        ),
        "SciFormat.unpack" => (vec![bytes(), Str], floats()),
        "SciFormat.unpack_int" => (vec![bytes(), Str], arr(Int)),
        "SciFormat.pack" => (vec![floats(), Str], bytes()),
        "SciFormat.pack_int" => (vec![arr(Int), Str], bytes()),
        _ => return None,
    })
}

fn raster_signature(name: &str) -> Option<(Vec<Ty>, Ty)> {
    use Ty::{Array, F64, Int, Named};
    let bytes = || Array(Box::new(Int));
    let image = || Named(TUPLE.into(), vec![Int, Int, bytes()]);
    let mut params = vec![Int, Int, bytes()];
    match name {
        "Raster.decode" => return Some((vec![bytes()], image())),
        "Raster.png" | "Raster.jpeg" => return Some((params, bytes())),
        "Raster.crop" => params.extend([Int, Int, Int, Int]),
        "Raster.resize" => params.extend([Int, Int]),
        "Raster.convolve" => params.push(Array(Box::new(F64))),
        "Raster.gray" | "Raster.rgb" => (),
        _ => return None,
    }
    Some((params, image()))
}

pub fn call(name: &str, args: &[V], span: Span) -> Option<Fallible<V>> {
    Some(match runtime(name)? {
        "crypto" => crypto::call(name, args, span),
        "random" => random::call(name, args, span),
        "digest" => digest::call(name, args, span),
        "discrete" => discrete::call(name, args, span),
        "cnn" => cnn::call(name, args, span),
        "eis" => eis::call(name, args, span),
        "inference" => inference::call(name, args, span),
        "binary" => binary::call(name, args, span),
        "bytetext" => bytetext::call(name, args, span),
        "unicode" => unicode::call(name, args, span),
        "compress" => compress::call(name, args, span),
        "calendar" => calendar::call(name, args, span),
        "raster" => raster::call(name, args, span),
        "safetensors" => safetensors::call(name, args, span),
        "sciformat" => sciformat::call(name, args, span),
        "plot" => plot::call(name, args, span),
        "pattern" => pattern::call(name, args, span),
        "serde" => serde::call(name, args, span),
        "exact" => exact::call(name, args, span),
        _ => unreachable!(),
    })
}

/// `compiler/compute_std.shiki` writes the signatures again for the Wasm
/// targets (#643): `i`, `f`, `b` and `s` are scalars, `y` is Array[Int].
#[test]
fn wasm_signatures_agree() {
    fn ty(t: &mut std::iter::Peekable<std::str::Chars>) -> Ty {
        match t.next().unwrap() {
            'i' => Ty::Int,
            'f' => Ty::F64,
            'b' => Ty::Bool,
            's' => Ty::String,
            'y' => Ty::Array(Box::new(Ty::Int)),
            '?' => Ty::Option(Box::new(ty(t))),
            '[' => {
                let item = ty(t);
                assert_eq!(t.next(), Some(']'));
                Ty::Array(Box::new(item))
            }
            '(' => {
                let mut items = vec![];
                while t.next_if_eq(&')').is_none() {
                    items.push(ty(t));
                }
                Ty::Named(TUPLE.into(), items)
            }
            c => panic!("unknown type {c}"),
        }
    }
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../compiler/compute_std.shiki"
    );
    let source = std::fs::read_to_string(path).unwrap();
    let mut count = 0;
    for table in ["TABLE", "PURE"] {
        let start = format!("const {table}: String = r\"\"\"");
        let text = source.split(&start).nth(1).unwrap();
        for line in text.split("\"\"\"").next().unwrap().trim().lines() {
            let [name, args, result] = line.split(' ').collect::<Vec<_>>()[..] else {
                panic!("{line}");
            };
            let mut args = args.chars().peekable();
            let mut wanted = vec![];
            while args.peek().is_some() {
                wanted.push(ty(&mut args));
            }
            let result = ty(&mut result.chars().peekable());
            assert_eq!(signature(name), Some((wanted, result)), "{name}");
            count += 1;
        }
    }
    assert!(count > 100, "{count}");
}

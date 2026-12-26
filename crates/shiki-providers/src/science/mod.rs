//! Container formats, typed sample packing and seeded random numbers. The
//! codecs are the interpreter's own source files, compiled here against the
//! small `value` module, so a native program cannot disagree with `run`.
//!
//! A packet field holds one value without tags: `i` is a little-endian i64,
//! `f` the bits of an F64, `b` one byte, `s` and `y` text and bytes after a
//! u64 length, `[x]` a counted list and `(x…)` a tuple. The operation fixes
//! the types on both sides (`std.science`).
#[cfg(feature = "science")]
#[allow(dead_code)]
#[path = "../../../shiki-interpreter/src/fmath.rs"]
pub(crate) mod fmath;
#[cfg(feature = "science")]
#[allow(dead_code)]
#[path = "../../../shiki-interpreter/src/linear.rs"]
pub(crate) mod linear;
#[allow(dead_code)]
mod standard;
#[allow(dead_code)]
pub(crate) mod value;

use super::abi::Output;
use value::{Value, decode, encode};

/// Rounding of the shared matrix kernels.
#[cfg(feature = "science")]
pub(crate) fn round(dtype: shiki_syntax::Dtype, x: f64) -> f64 {
    dtype.round(x)
}

#[cfg(feature = "science")]
pub(crate) use linear::transpose;

#[cfg(feature = "science")]
pub(crate) fn matmul(
    _: shiki_syntax::Dtype,
    a: &[f64],
    b: &[f64],
    dims: [usize; 3],
) -> Result<Vec<f64>, &'static str> {
    Ok(linear::matmul(a, b, dims))
}

#[cfg(feature = "science")]
fn arguments(name: &str) -> Option<&'static str> {
    Some(match name {
        "SciFormat.tiff_decode" | "SciFormat.tiff_decode_raw" => "yi",
        "SciFormat.tiff_encode_strips" => "[(iiiiss[f]iff)]sb",
        "SciFormat.tiff_encode_raw" => "[(iiiissyiff)]sb",
        "SciFormat.parquet_decode" | "SciFormat.netcdf_decode" | "SciFormat.hdf5_inspect" => "y",
        "SciFormat.hdf5_decode" => "ys",
        "SciFormat.parquet_encode" => "[(ssb[b][i][f][s][b])]sb[(ss)]",
        "SciFormat.netcdf_encode" => "i[(sib)][(ss[f]s)][(s[i][(ss[f]s)]s[f]s)]",
        "SciFormat.unpack" => "ys",
        "SciFormat.pack" => "[f]s",
        "Digest.init" => "si",
        "Digest.update" => "yy",
        "Digest.finish" | "Digest.length" => "y",
        "Digest.hash" => "siy",
        "Digest.hmac" => "syy",
        "Digest.hmac_verify" => "syyy",
        "Digest.siphash24" | "Digest.blake3_keyed" => "yy",
        "Digest.blake3_derive_key" => "sy",
        "Digest.blake3_xof" => "yi",
        "Linear.solve" | "Linear.least_squares" => "[i][f][i][f]",
        "Linear.svd" => "ii[f]",
        "Linear.eig" => "i[f]b",
        "Linear.tridiagonal" => "[f][f][f][f]",
        "Linear.banded" => "ii[f][f]",
        "Linear.csr" | "Linear.coo" => "ii[i][i][f]",
        "Linear.spmv" => "(ii[i][i][f])[f]",
        "Linear.cg" | "Linear.mean_zero_cg" | "Linear.bicgstab" => "(ii[i][i][f])[f]fii",
        "Linear.sparse_ordering" | "Linear.sparse_cholesky" | "Linear.sparse_lu" => {
            "(ii[i][i][f])i"
        }
        "Linear.sparse_cholesky_solve" => "(ii[i][i][f])[i][f]",
        "Linear.sparse_lu_solve" => "(ii[i][i][f])(ii[i][i][f])[i][i][f]",
        "Linear.mean_zero_direct" => "(ii[i][i][f])[f]i",
        "Linear.laplacian" => "[i][f][i][f]",
        "Linear.evolve" => "(ii[i][i][f])[f][f]ffibfii",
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
        "Eis.impedance" => "[i][f]f",
        "Eis.fit" => "[i][f][f][f][f][f]",
        "Cnn.softmax_fit" => "i[[f]][i]ifi",
        "Cnn.initialize" => "i[i][i]i",
        "Cnn.validate" => "i[i][i][f]",
        "Cnn.forward" => "i[i][i][f][f]",
        "Cnn.backward" => "i[i][i][f][f][i]",
        "Cnn.backward_mse" => "i[i][i][f][f][f]",
        "Cnn.train" => "i[i][i][f][f][i][f][i][i]f",
        "Cnn.train_regression" => "i[i][i][f][f][f][f][f][i]f",
        "Cnn.cross_entropy" => "i[i][f][i]",
        "Cnn.onnx" => "iy",
        "Safetensors.save_cnn" => "s[f]",
        "Safetensors.load_cnn" => "y",
        "Safetensors.load" => "ys",
        _ => return builtin(name),
    })
}

#[cfg(not(feature = "science"))]
fn arguments(name: &str) -> Option<&'static str> {
    builtin(name)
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

/// Internal entry point used by `packet.rs` in single-domain WASI reactors
/// compiled with `wasm-builtins` instead of full `science` (ADR 0414).
#[cfg(all(not(feature = "science"), feature = "wasm-builtins"))]
pub(crate) unsafe extern "C" fn wasm_invoke(
    inputs: *const super::Input,
    count: usize,
    out: *mut super::Buffer,
) -> u32 {
    unsafe { super::abi::invoke(inputs, count, out, run) }
}

/// The first byte tells Ok (0) from Err (1), whose payload is the message.
fn answer(
    op: &str,
    types: &str,
    args: &[&[u8]],
    call: fn(&str, &[Value], shiki_syntax::Span) -> shiki_syntax::Fallible<Value>,
) -> Output {
    let [packet] = args else { return None };
    let args = decode(types, packet)?;
    let Value::Variant(tag, fields, _) = call(op, &args, shiki_syntax::Span::default()).ok()?
    else {
        return None;
    };
    let mut out = vec![u8::from(tag == "Err")];
    encode(&fields[0], &mut out);
    Some(out)
}

pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    let call: fn(&str, &[Value], shiki_syntax::Span) -> shiki_syntax::Fallible<Value> =
        match op.split_once('.')?.0 {
            #[cfg(feature = "science")]
            "Digest" => standard::digest::call,
            #[cfg(feature = "science")]
            "Random" => standard::random::call,
            #[cfg(feature = "science")]
            "Linear" => standard::discrete::call,
            #[cfg(feature = "science")]
            "Eis" => standard::eis::call,
            #[cfg(feature = "science")]
            "Cnn" => standard::cnn::call,
            #[cfg(feature = "science")]
            "Safetensors" => standard::safetensors::call,
            #[cfg(feature = "science")]
            "SciFormat" => standard::sciformat::call,
            #[cfg(all(
                feature = "binary",
                feature = "crypto",
                any(target_family = "wasm", test)
            ))]
            "Bytes" | "Hash" | "Uuid" => standard::binary::call,
            #[cfg(all(
                feature = "crypto",
                not(feature = "binary"),
                any(target_family = "wasm", test)
            ))]
            "Hash" => standard::hash_call,
            #[cfg(all(feature = "calendar", any(target_family = "wasm", test)))]
            "Calendar" => standard::calendar::call,
            #[cfg(all(feature = "compress", any(target_family = "wasm", test)))]
            "Compress" => standard::compress::call,
            #[cfg(all(feature = "crypto", any(target_family = "wasm", test)))]
            "Crypto" => standard::crypto::call,
            #[cfg(all(feature = "raster", any(target_family = "wasm", test)))]
            "Raster" => standard::raster::call,
            #[cfg(all(feature = "pattern", any(target_family = "wasm", test)))]
            "Regex" => standard::pattern::call,
            #[cfg(all(feature = "exact", any(target_family = "wasm", test)))]
            "BigInt" | "BigFloat" | "Rational" | "Decimal" | "Interval" => standard::exact::call,
            _ => return None,
        };
    answer(op, arguments(op)?, args, call)
}

/// The operations of `std.time`, for the `calendar` provider.
#[cfg(all(feature = "calendar", feature = "science"))]
pub(super) fn calendar(op: &str, args: &[&[u8]]) -> Output {
    let types = match op {
        "Calendar.date" | "Calendar.parse" => "s",
        "Calendar.resolve" => "ss",
        "Calendar.format" | "Calendar.format_millis" | "Calendar.parts" => "is",
        "Calendar.strftime" => "iss",
        "Calendar.strptime" => "sss",
        _ => return None,
    };
    answer(op, types, args, standard::calendar::call)
}

/// The operations of `std.image`, for the `raster` provider.
#[cfg(all(feature = "raster", feature = "science"))]
pub(super) fn raster(op: &str, args: &[&[u8]]) -> Output {
    let types = match op {
        "Raster.decode" => "y",
        "Raster.rgb" | "Raster.png" | "Raster.jpeg" | "Raster.gray" => "iiy",
        "Raster.resize" => "iiyii",
        "Raster.crop" => "iiyiiii",
        "Raster.convolve" => "iiy[f]",
        _ => return None,
    };
    answer(op, types, args, standard::raster::call)
}

#[cfg(feature = "science")]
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
    let two = |a: f64, b: f64| [n(2), a.to_le_bytes().into(), b.to_le_bytes().into()].concat();
    let empty = n(0);
    assert_eq!(
        run(
            "Linear.tridiagonal",
            &[&[empty.clone(), two(2., 4.)[..].into(), empty, two(2., 2.)].concat()]
        )
        .map(|out| out[0]),
        Some(1)
    );
}

#[cfg(all(feature = "calendar", feature = "raster", feature = "science"))]
#[test]
fn calendar_and_raster_packets() {
    let n = |x: i64| x.to_le_bytes().to_vec();
    let s = |x: &str| [n(x.len() as i64), x.as_bytes().to_vec()].concat();
    let ok = |x: Vec<u8>| Some([vec![0], x].concat());
    let err = |x: &str| Some([vec![1], s(x)].concat());
    assert_eq!(
        calendar("Calendar.format_millis", &[&[n(5), s("UTC")].concat()]),
        ok(s("1970-01-01T00:00:00.005Z"))
    );
    assert_eq!(
        calendar("Calendar.date", &[&s("2026-2-1")]),
        err("expected YYYY-MM-DD")
    );
    let image = [n(2), n(1), n(6), vec![1, 2, 3, 4, 5, 6]].concat();
    let crop = |x: i64| {
        raster(
            "Raster.crop",
            &[&[image.clone(), n(x), n(0), n(1), n(1)].concat()],
        )
    };
    assert_eq!(crop(1), ok([n(1), n(1), n(3), vec![4, 5, 6]].concat()));
    assert_eq!(crop(2), err("crop outside image"));
    // `std.image` has the interpreter's limits, not those of the raw codecs.
    let png = raster("Raster.png", &[&image]).unwrap();
    assert_eq!(png[0], 0);
    assert_eq!(raster("Raster.decode", &[&png[1..]]), ok(image.clone()));
    let wide = [n(4097), n(1), n(0)].concat();
    let limit = if cfg!(target_family = "wasm") {
        4096
    } else {
        65_536
    };
    assert_eq!(
        raster("Raster.rgb", &[&wide]),
        err(&format!(
            "expected positive dimensions up to 4096, at most {limit} pixels"
        ))
    );
    assert_eq!(
        raster("Raster.decode", &[&[n(1), vec![0]].concat()]),
        err("invalid image format")
    );
    assert_eq!(raster("Raster.unknown", &[&image]), None);
    assert_eq!(calendar("Calendar.date", &[b"\xff"]), None);
}

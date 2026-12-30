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

#[cfg(any(feature = "science", target_os = "wasi", test))]
use super::abi::Output;
#[cfg(any(feature = "science", target_os = "wasi", test))]
mod codec;
#[cfg(any(feature = "science", target_os = "wasi", test))]
use codec::answer;
#[cfg(any(feature = "science", target_os = "wasi", test))]
use value::{Value, array, bytes};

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

#[cfg(any(feature = "science", target_os = "wasi", test))]
fn arguments(name: &str) -> Option<&'static str> {
    if cfg!(feature = "science") {
        codec::arguments(name).or_else(|| builtin(name))
    } else {
        builtin(name)
    }
}

/// The rows of `builtins.txt`. A single-domain reactor refuses the families
/// below in `run`, so it does not carry their signatures.
#[cfg(all(feature = "science", any(target_family = "wasm", test)))]
fn rows() -> &'static str {
    include_str!("builtins.txt")
}
#[cfg(all(not(feature = "science"), any(target_family = "wasm", test)))]
fn rows() -> &'static str {
    const TABLE: &[u8] = include_bytes!("builtins.txt");
    const REFUSED: [&[u8]; 5] = [
        b"Digest.",
        b"Linear.",
        b"Random.",
        b"Safetensors.",
        b"SciFormat.",
    ];
    const fn refused(row: usize) -> bool {
        let mut family = 0;
        while family < REFUSED.len() {
            let name = REFUSED[family];
            let mut i = 0;
            while i < name.len() && row + i < TABLE.len() && TABLE[row + i] == name[i] {
                i += 1;
            }
            if i == name.len() {
                return true;
            }
            family += 1;
        }
        false
    }
    /// The first `N` bytes of the other rows, and the length of all of them.
    const fn kept<const N: usize>() -> ([u8; N], usize) {
        let (mut out, mut len, mut at, mut skip) = ([0; N], 0, 0, refused(0));
        while at < TABLE.len() {
            if !skip {
                if len < N {
                    out[len] = TABLE[at];
                }
                len += 1;
            }
            at += 1;
            if TABLE[at - 1] == b'\n' {
                skip = refused(at);
            }
        }
        (out, len)
    }
    static ROWS: [u8; kept::<0>().1] = kept().0;
    std::str::from_utf8(&ROWS).unwrap_or_default()
}

#[cfg(any(target_family = "wasm", test))]
fn builtin(name: &str) -> Option<&'static str> {
    rows()
        .lines()
        .map(|line| line.split(' '))
        .find_map(|mut line| (line.next() == Some(name)).then(|| line.next())?)
}
#[cfg(all(feature = "science", not(any(target_family = "wasm", test))))]
fn builtin(_: &str) -> Option<&'static str> {
    None
}

/// Internal entry point used by `packet.rs` in single-domain WASI reactors
/// compiled with `wasm-builtins` instead of full `science` (ADR 0414).
#[cfg(all(
    not(feature = "science"),
    feature = "wasm-builtins",
    any(target_os = "wasi", test)
))]
pub(crate) unsafe extern "C" fn wasm_invoke(
    inputs: *const super::Input,
    count: usize,
    out: *mut super::Buffer,
) -> u32 {
    unsafe { super::abi::invoke(inputs, count, out, run) }
}

#[cfg(any(feature = "science", target_os = "wasi", test))]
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
            #[cfg(any(
                all(feature = "wasm-binary", target_family = "wasm"),
                all(feature = "binary", feature = "crypto", test)
            ))]
            "Bytes" | "Hash" | "Uuid" => standard::binary::call,
            #[cfg(all(
                feature = "crypto",
                any(
                    all(target_family = "wasm", not(feature = "wasm-binary")),
                    all(test, not(feature = "binary"))
                )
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
    answer(op, codec::raster_types(op)?, args, standard::raster::call)
}

#[cfg(not(feature = "science"))]
#[test]
fn single_domain_rows() {
    let wanted: String = include_str!("builtins.txt")
        .split_inclusive('\n')
        .filter(|row| {
            let family = row.split('.').next().unwrap();
            !["Digest", "Linear", "Random", "Safetensors", "SciFormat"].contains(&family)
        })
        .collect();
    assert_eq!(rows(), wanted);
    assert_eq!(builtin("BigInt.add"), Some("ss"));
    assert_eq!(builtin("Linear.sparse_lu"), None);
}

// The full reactor consults the native codec before the Wasm manifest.
// Keep the two argument layouts in sync for every exposed numerical call.
#[cfg(feature = "science")]
#[test]
fn wasm_numeric_packets() {
    for line in include_str!("builtins.txt").lines() {
        let mut fields = line.split(' ');
        let op = fields.next().unwrap();
        if op.starts_with("Linear.") || op.starts_with("Safetensors.") {
            assert_eq!(codec::arguments(op), fields.next(), "{op}");
            assert_eq!(run(op, &[b""]), None, "empty packet for {op}");
        }
    }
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

//! The native slot runtime and WasmGC use the same byte envelope. Each
//! argument (including domain and operation) has a little-endian u32 length.
use super::*;
type Call = unsafe extern "C" fn(*const Input, usize, *mut Buffer) -> u32;
fn decode(
    bytes: &[u8],
    out: &mut Buffer,
    select: impl FnOnce(&[u8], &[&[u8]]) -> Option<Call>,
) -> Option<u32> {
    let mut fields = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        if fields.len() == 9 {
            return None;
        }
        let (size, tail) = rest.split_at_checked(4)?;
        let (field, tail) =
            tail.split_at_checked(u32::from_le_bytes(size.try_into().ok()?) as usize)?;
        fields.push(field);
        rest = tail;
    }
    let (domain, args) = fields.split_first()?;
    let call = select(domain, args)?;
    let inputs = args
        .iter()
        .map(|x| Input {
            data: x.as_ptr(),
            len: x.len(),
        })
        .collect::<Vec<_>>();
    // SAFETY: all descriptors borrow bytes for the duration of this call.
    Some(unsafe { call(inputs.as_ptr(), inputs.len(), out) })
}

/// The byte limit of the standard library on the Wasm targets (ADR 0357).
/// Native executables keep the 64 MiB of ADR 0313, so the limit belongs to
/// this boundary and not to the codecs and hashes themselves.
#[cfg(any(test, target_os = "wasi"))]
const WASM_LIMIT: usize = 16 << 20;

/// Whether `compress` and `crypto` may take these arguments on Wasm: each one
/// is within the limit, and so is the output limit of a decompression.
#[cfg(any(test, target_os = "wasi"))]
fn within_limit(args: &[&[u8]]) -> bool {
    let output = match args {
        [op, _, limit] if op.ends_with(b"_decompress") => str::from_utf8(limit)
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(usize::MAX),
        _ => 0,
    };
    output <= WASM_LIMIT && args.iter().all(|x| x.len() <= WASM_LIMIT)
}

#[cfg(any(test, target_os = "wasi"))]
fn dispatch(bytes: &[u8], out: &mut Buffer) -> Option<u32> {
    let mut limited = false;
    let status = decode(bytes, out, |domain, args| {
        limited = matches!(domain, b"compress" | b"crypto");
        if limited && !within_limit(args) {
            return None;
        }
        Some(match domain {
            #[cfg(feature = "crypto")]
            b"crypto" => shiki_provider_v1_crypto,
            #[cfg(feature = "calendar")]
            b"calendar" => shiki_provider_v1_calendar,
            #[cfg(feature = "pattern")]
            b"pattern" => shiki_provider_v1_pattern,
            #[cfg(feature = "formats")]
            b"formats" => shiki_provider_v1_formats,
            #[cfg(feature = "compress")]
            b"compress" => shiki_provider_v1_compress,
            #[cfg(feature = "binary")]
            b"binary" => shiki_provider_v1_binary,
            #[cfg(feature = "raster")]
            b"raster" => shiki_provider_v1_raster,
            #[cfg(feature = "exact")]
            b"exact" => shiki_provider_v1_exact,
            #[cfg(feature = "science")]
            b"science" => shiki_provider_v1_science,
            #[cfg(all(not(feature = "science"), feature = "wasm-builtins"))]
            b"science" => science::wasm_invoke,
            #[cfg(feature = "unicode")]
            b"unicode" => shiki_provider_v1_unicode,
            _ => return None,
        })
    })?;
    if limited && out.len > WASM_LIMIT {
        // SAFETY: the call above allocated this output and nothing else has it.
        unsafe { shiki_provider_v1_free(out) };
        return None;
    }
    Some(status)
}

#[cfg(target_os = "wasi")]
/// # Safety
/// Input addresses len readable bytes. Out is a fresh disjoint descriptor.
unsafe fn shiki_provider_v1_packet(input: *const u8, len: usize, out: *mut Buffer) -> u32 {
    if input.is_null() || out.is_null() || len > isize::MAX as usize {
        return 1;
    }
    let bytes = unsafe { std::slice::from_raw_parts(input, len) };
    let out = unsafe { &mut *out };
    *out = Buffer {
        data: ptr::null_mut(),
        len: 0,
    };
    dispatch(bytes, out).unwrap_or(1)
}

// Keep the native entry points independent so a single-domain executable
// never takes a reference to the full reactor dispatch table.
#[cfg(all(
    not(target_os = "wasi"),
    any(
        feature = "unicode",
        all(
            feature = "crypto",
            feature = "pattern",
            feature = "formats",
            feature = "calendar",
            feature = "compress",
            feature = "raster",
            feature = "exact",
            feature = "binary",
            feature = "science"
        )
    )
))]
macro_rules! packet {
    ($name:ident,$domain:literal,$call:ident) => {
        /// # Safety
        /// Input addresses len readable bytes. Out is a fresh disjoint descriptor.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(input: *const u8, len: usize, out: *mut Buffer) -> u32 {
            if input.is_null() || out.is_null() || len > isize::MAX as usize {
                return 1;
            }
            let bytes = unsafe { std::slice::from_raw_parts(input, len) };
            let out = unsafe { &mut *out };
            *out = Buffer {
                data: ptr::null_mut(),
                len: 0,
            };
            decode(bytes, out, |d, _| (d == $domain).then_some($call as Call)).unwrap_or(1)
        }
    };
}
#[cfg(all(
    not(target_os = "wasi"),
    feature = "crypto",
    feature = "pattern",
    feature = "formats",
    feature = "calendar",
    feature = "compress",
    feature = "raster",
    feature = "exact",
    feature = "binary",
    feature = "science"
))]
mod native {
    use super::*;
    packet!(
        shiki_provider_v1_packet_crypto,
        b"crypto",
        shiki_provider_v1_crypto
    );
    packet!(
        shiki_provider_v1_packet_calendar,
        b"calendar",
        shiki_provider_v1_calendar
    );
    packet!(
        shiki_provider_v1_packet_pattern,
        b"pattern",
        shiki_provider_v1_pattern
    );
    packet!(
        shiki_provider_v1_packet_formats,
        b"formats",
        shiki_provider_v1_formats
    );
    packet!(
        shiki_provider_v1_packet_compress,
        b"compress",
        shiki_provider_v1_compress
    );
    packet!(
        shiki_provider_v1_packet_binary,
        b"binary",
        shiki_provider_v1_binary
    );
    packet!(
        shiki_provider_v1_packet_raster,
        b"raster",
        shiki_provider_v1_raster
    );
    packet!(
        shiki_provider_v1_packet_exact,
        b"exact",
        shiki_provider_v1_exact
    );
    packet!(
        shiki_provider_v1_packet_science,
        b"science",
        shiki_provider_v1_science
    );
}
#[cfg(all(not(target_os = "wasi"), feature = "unicode"))]
packet!(
    shiki_provider_v1_packet_unicode,
    b"unicode",
    shiki_provider_v1_unicode
);
/// # Safety
/// Consume exactly one input allocated by shiki_provider_v1_alloc. Return a
/// descriptor whose first two words are the output slice, followed by status.
#[cfg(target_os = "wasi")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_provider_v1_exchange(input: *mut u8, len: usize) -> *mut Buffer {
    let mut out = Box::new([
        Buffer {
            data: ptr::null_mut(),
            len: 0,
        },
        Buffer {
            data: ptr::null_mut(),
            len: 0,
        },
    ]);
    let status = unsafe { shiki_provider_v1_packet(input, len, &mut out[0]) };
    unsafe { shiki_provider_v1_free(&mut Buffer { data: input, len }) };
    out[1].len = status as usize;
    Box::into_raw(out).cast()
}
/// # Safety
/// Pass a live exchange descriptor exactly once.
#[cfg(target_os = "wasi")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_provider_v1_release(out: *mut Buffer) {
    let mut desc = unsafe { Box::from_raw(out.cast::<[Buffer; 2]>()) };
    unsafe { shiki_provider_v1_free(&mut desc[0]) };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(parts: &[&[u8]]) -> Vec<u8> {
        let mut data = Vec::new();
        for part in parts {
            data.extend((part.len() as u32).to_le_bytes());
            data.extend_from_slice(part);
        }
        data
    }

    #[cfg(feature = "unicode")]
    #[test]
    fn the_unicode_domain_stands_alone() {
        let mut out = Buffer {
            data: ptr::null_mut(),
            len: 0,
        };
        let data = packet(&[b"unicode", b"normalize", b"NFKC", "①".as_bytes()]);
        for end in 0..data.len() {
            assert_ne!(dispatch(&data[..end], &mut out), Some(0));
        }
        assert_eq!(dispatch(&data, &mut out), Some(0));
        // SAFETY: a successful call owns its nonempty output until free.
        unsafe {
            assert_eq!(std::slice::from_raw_parts(out.data, out.len), b"1");
            shiki_provider_v1_free(&mut out);
        }
    }

    #[cfg(feature = "crypto")]
    #[test]
    fn rejects_truncated_and_unknown_fields() {
        let mut out = Buffer {
            data: ptr::null_mut(),
            len: 0,
        };
        let data = packet(&[b"crypto", b"sha256", b"abc"]);
        for end in 0..data.len() {
            assert_ne!(dispatch(&data[..end], &mut out), Some(0));
            assert!(out.data.is_null());
            assert_eq!(out.len, 0);
        }
        assert_eq!(dispatch(&packet(&[b"invalid", b"parse"]), &mut out), None);
        assert_eq!(dispatch(&[255; 4], &mut out), None);
    }

    #[cfg(feature = "formats")]
    #[test]
    fn formats_share_one_canonical_representation() {
        for (kind, input) in [("json", r#"{"a":1}"#), ("toml", "a = 1"), ("yaml", "a: 1")] {
            let data = packet(&[b"formats", b"parse", kind.as_bytes(), input.as_bytes()]);
            let mut out = Buffer {
                data: ptr::null_mut(),
                len: 0,
            };
            assert_eq!(dispatch(&data, &mut out), Some(0));
            // SAFETY: a successful parse owns a nonempty output until free.
            unsafe {
                assert_eq!(std::slice::from_raw_parts(out.data, out.len), br#"{"a":1}"#);
                shiki_provider_v1_free(&mut out);
            }
            assert!(out.data.is_null());
        }
    }

    /// Status and output of one call through the Wasm dispatch.
    #[cfg(all(feature = "compress", feature = "crypto"))]
    fn call(parts: &[&[u8]]) -> Option<Vec<u8>> {
        let mut out = Buffer {
            data: ptr::null_mut(),
            len: 0,
        };
        let status = dispatch(&packet(parts), &mut out);
        if status != Some(0) {
            assert!(out.data.is_null());
            return None;
        }
        // SAFETY: a successful call owns its output until free.
        unsafe {
            let bytes = std::slice::from_raw_parts(out.data, out.len).to_vec();
            shiki_provider_v1_free(&mut out);
            Some(bytes)
        }
    }

    #[cfg(all(feature = "compress", feature = "crypto"))]
    #[test]
    fn wasm_dispatch_limits_compress_and_crypto_to_16_mib() {
        const LIMIT: usize = 16 << 20;
        let over = vec![0; LIMIT + 1];
        let full = &over[..LIMIT];
        for op in ["sha256", "sha384", "sha512"] {
            assert!(call(&[b"crypto", op.as_bytes(), full]).is_some(), "{op}");
            assert!(call(&[b"crypto", op.as_bytes(), &over]).is_none(), "{op}");
        }
        for name in ["gzip", "deflate", "zlib", "zstd"] {
            let pack = format!("{name}_compress");
            let unpack = format!("{name}_decompress");
            let run = |data: &[u8], limit: usize| {
                let limit = limit.to_string();
                call(&[b"compress", unpack.as_bytes(), data, limit.as_bytes()])
            };
            let packed = call(&[b"compress", pack.as_bytes(), full]).unwrap();
            assert!(run(&packed, LIMIT).unwrap() == full, "{name}");
            assert!(run(&packed, LIMIT - 1).is_none(), "{name}");
            assert!(run(&packed, LIMIT + 1).is_none(), "{name}");
            assert!(run(&over, LIMIT).is_none(), "{name}");
            assert!(
                call(&[b"compress", pack.as_bytes(), &over]).is_none(),
                "{name}"
            );
        }
        // The result of an incompressible input counts as well.
        let mut state = 1u64;
        let noise: Vec<u8> = (0..LIMIT)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect();
        assert!(call(&[b"compress", b"deflate_compress", &noise]).is_none());
        assert!(call(&[b"compress", b"deflate_compress", &noise[..LIMIT / 2]]).is_some());
    }

    /// The native entry point and its 64 MiB (ADR 0313) are unchanged.
    #[cfg(all(
        not(target_os = "wasi"),
        feature = "crypto",
        feature = "pattern",
        feature = "formats",
        feature = "calendar",
        feature = "compress",
        feature = "raster",
        feature = "exact",
        feature = "binary",
        feature = "science"
    ))]
    #[test]
    fn native_packets_keep_their_limit() {
        let over = vec![0; (16 << 20) + 1];
        let limit = over.len().to_string();
        let mut data = packet(&[b"compress", b"zlib_compress", &over]);
        for expected in [None, Some(&over)] {
            let mut out = Buffer {
                data: ptr::null_mut(),
                len: 0,
            };
            // SAFETY: the packet and the descriptor live across the call.
            let status = unsafe {
                native::shiki_provider_v1_packet_compress(data.as_ptr(), data.len(), &mut out)
            };
            assert_eq!(status, 0);
            // SAFETY: a successful call owns its output until free.
            let bytes = unsafe { std::slice::from_raw_parts(out.data, out.len) }.to_vec();
            unsafe { shiki_provider_v1_free(&mut out) };
            match expected {
                None => {
                    data = packet(&[b"compress", b"zlib_decompress", &bytes, limit.as_bytes()]);
                }
                Some(over) => assert!(bytes == *over),
            }
        }
    }
}

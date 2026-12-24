//! The native slot runtime and WasmGC use the same byte envelope. Each
//! argument (including domain and operation) has a little-endian u32 length.
use super::*;
use std::slice;
type Call = unsafe extern "C" fn(*const Input, usize, *mut Buffer) -> u32;
fn decode(
    bytes: &[u8],
    out: &mut Buffer,
    select: impl FnOnce(&[u8]) -> Option<Call>,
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
    let call = select(domain)?;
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

#[cfg(any(test, target_os = "wasi"))]
fn dispatch(bytes: &[u8], out: &mut Buffer) -> Option<u32> {
    decode(bytes, out, |domain| {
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
            #[cfg(feature = "unicode")]
            b"unicode" => shiki_provider_v1_unicode,
            _ => return None,
        })
    })
}

#[cfg(target_os = "wasi")]
/// # Safety
/// Input addresses len readable bytes. Out is a fresh disjoint descriptor.
unsafe fn shiki_provider_v1_packet(input: *const u8, len: usize, out: *mut Buffer) -> u32 {
    if input.is_null() || out.is_null() || len > isize::MAX as usize {
        return 1;
    }
    let bytes = unsafe { slice::from_raw_parts(input, len) };
    let out = unsafe { &mut *out };
    *out = Buffer {
        data: ptr::null_mut(),
        len: 0,
    };
    dispatch(bytes, out).unwrap_or(1)
}

// Keep the native entry points independent so a single-domain executable
// never takes a reference to the full reactor dispatch table.
#[cfg(not(target_os = "wasi"))]
macro_rules! packet {
    ($name:ident,$domain:literal,$call:ident) => {
        /// # Safety
        /// Input addresses len readable bytes. Out is a fresh disjoint descriptor.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(input: *const u8, len: usize, out: *mut Buffer) -> u32 {
            if input.is_null() || out.is_null() || len > isize::MAX as usize {
                return 1;
            }
            let bytes = unsafe { slice::from_raw_parts(input, len) };
            let out = unsafe { &mut *out };
            *out = Buffer {
                data: ptr::null_mut(),
                len: 0,
            };
            decode(bytes, out, |d| (d == $domain).then_some($call as Call)).unwrap_or(1)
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
            assert_eq!(slice::from_raw_parts(out.data, out.len), b"1");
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
                assert_eq!(slice::from_raw_parts(out.data, out.len), br#"{"a":1}"#);
                shiki_provider_v1_free(&mut out);
            }
            assert!(out.data.is_null());
        }
    }
}

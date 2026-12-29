//! Stateless provider ABI. See ADR 0313 for operations and wire formats.
use std::ptr;

#[cfg(all(not(target_family = "wasm"), feature = "c-ffi"))]
mod c_ffi;

#[cfg(feature = "binary")]
mod binary;
#[cfg(feature = "calendar")]
mod calendar;
#[cfg(feature = "compress")]
mod compress;
#[cfg(feature = "crypto")]
mod crypto;
#[cfg(feature = "exact")]
mod exact;
#[cfg(feature = "formats")]
mod formats;
#[cfg(feature = "exact")]
#[path = "../../shiki-interpreter/src/standard/interval_math.rs"]
pub(crate) mod interval_math;
#[cfg(feature = "pattern")]
mod pattern;
#[cfg(feature = "raster")]
mod raster;
#[cfg(any(feature = "science", feature = "wasm-builtins"))]
mod science;
#[cfg(feature = "compress")]
mod stream;
#[cfg(feature = "compress")]
mod stream_abi;
#[cfg(all(test, feature = "compress"))]
mod stream_tests;
#[cfg(feature = "unicode")]
mod unicode;
#[cfg(any(feature = "science", feature = "wasm-builtins"))]
#[allow(unused_imports)]
use science::value::{self, array, autodiff, bytes};
#[cfg(feature = "science")]
use science::{fmath, linear};

pub const SHIKI_PROVIDER_ABI_VERSION: u32 = 1;

#[unsafe(no_mangle)]
pub extern "C" fn shiki_provider_v1_abi_version() -> u32 {
    SHIKI_PROVIDER_ABI_VERSION
}

#[repr(C)]
pub struct Input {
    pub data: *const u8,
    pub len: usize,
}
#[repr(C)]
pub struct Buffer {
    pub data: *mut u8,
    pub len: usize,
}

/// # Safety
/// Pass a writable descriptor returned by a successful call, once per allocation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_provider_v1_free(out: *mut Buffer) {
    if let Err(payload) = std::panic::catch_unwind(|| {
        if let Some(out) = unsafe { out.as_mut() }
            && !out.data.is_null()
        {
            let raw = ptr::slice_from_raw_parts_mut(out.data, out.len);
            *out = Buffer {
                data: ptr::null_mut(),
                len: 0,
            };
            let bytes = unsafe { Box::from_raw(raw) };
            #[cfg(feature = "crypto")]
            {
                use zeroize::Zeroize;
                let mut bytes = bytes;
                // Use zeroize's bulk slice implementation for large replies.
                // Box<[T]>::zeroize visits each element separately.
                bytes.as_mut().zeroize();
            }
            #[cfg(not(feature = "crypto"))]
            drop(bytes);
        }
    }) {
        std::mem::forget(payload);
    }
}

#[cfg(any(
    test,
    feature = "crypto",
    feature = "pattern",
    feature = "binary",
    feature = "raster",
    feature = "calendar",
    feature = "exact",
    feature = "formats",
    feature = "compress",
    feature = "science",
    feature = "unicode"
))]
mod abi {
    use super::{Buffer, Input};
    use std::{ptr, slice};
    const MAX_INPUTS: usize = 8;
    fn owned(bytes: Vec<u8>) -> Box<[u8]> {
        #[cfg(feature = "crypto")]
        if bytes.len() != bytes.capacity() {
            // Shrinking may reallocate, leaving the old bytes behind. Clear the
            // entire allocation, including slack. Vec::zeroize would visit
            // each element separately, unlike these slice implementations.
            use zeroize::Zeroize;
            let mut bytes = bytes;
            let result = Box::from(bytes.as_slice());
            bytes.as_mut_slice().zeroize();
            bytes.spare_capacity_mut().zeroize();
            return result;
        }
        bytes.into_boxed_slice()
    }
    pub(super) type Output = Option<Vec<u8>>;
    pub(super) fn text(input: &[u8]) -> Option<&str> {
        str::from_utf8(input).ok()
    }

    pub(super) unsafe fn invoke(
        inputs: *const Input,
        count: usize,
        out: *mut Buffer,
        run: fn(&str, &[&[u8]]) -> Output,
    ) -> u32 {
        if out.is_null() {
            return 1;
        }
        unsafe {
            out.write(Buffer {
                data: ptr::null_mut(),
                len: 0,
            })
        };
        if inputs.is_null() || !(1..=MAX_INPUTS).contains(&count) {
            return 1;
        }
        let result = std::panic::catch_unwind(|| {
            let mut args: [&[u8]; MAX_INPUTS] = [&[]; MAX_INPUTS];
            for (slot, input) in args
                .iter_mut()
                .zip(unsafe { slice::from_raw_parts(inputs, count) })
            {
                if input.len != 0 {
                    if input.data.is_null() || input.len > isize::MAX as usize {
                        return None;
                    }
                    *slot = unsafe { slice::from_raw_parts(input.data, input.len) };
                }
            }
            run(text(args[0])?, &args[1..count]).map(owned)
        });
        match result {
            Ok(Some(bytes)) => {
                let len = bytes.len();
                if len != 0 {
                    unsafe {
                        out.write(Buffer {
                            data: Box::into_raw(bytes).cast(),
                            len,
                        })
                    }
                }
                0
            }
            Ok(None) => 1,
            Err(payload) => {
                std::mem::forget(payload);
                2
            }
        }
    }
}

/// Optional AOT entry, separate from the v1 packet interface. Keep the
/// matcher, limits and replacement policy shared with the portable facade.
/// Only the two range operations need a different representation.
///
/// # Safety
/// Each input borrows readable bytes for the call. The disjoint output
/// descriptor must be writable and freed with shiki_provider_v1_free.
#[cfg(all(feature = "pattern", not(target_family = "wasm")))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_regex_native(
    inputs: *const Input,
    count: usize,
    out: *mut Buffer,
) -> u32 {
    // SAFETY: the caller provides the same descriptors as abi::invoke.
    unsafe {
        abi::invoke(inputs, count, out, |op, args| {
            pattern::execute(op, args, true).ok()
        })
    }
}

macro_rules! provider {
    ($feature:literal,$module:ident,$symbol:ident) => {
        /// # Safety
        /// Inputs and their nonempty byte ranges must remain readable for the call.
        /// Provide a disjoint, aligned, writable output descriptor with no live allocation.
        #[cfg(feature=$feature)]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $symbol(
            inputs: *const Input,
            count: usize,
            out: *mut Buffer,
        ) -> u32 {
            unsafe { abi::invoke(inputs, count, out, $module::run) }
        }
    };
}
provider!("crypto", crypto, shiki_provider_v1_crypto);
provider!("pattern", pattern, shiki_provider_v1_pattern);
provider!("calendar", calendar, shiki_provider_v1_calendar);
provider!("compress", compress, shiki_provider_v1_compress);
provider!("raster", raster, shiki_provider_v1_raster);
provider!("exact", exact, shiki_provider_v1_exact);
provider!("formats", formats, shiki_provider_v1_formats);
provider!("binary", binary, shiki_provider_v1_binary);
provider!("science", science, shiki_provider_v1_science);
provider!("unicode", unicode, shiki_provider_v1_unicode);

#[cfg(all(test, panic = "unwind"))]
#[test]
fn catches_panics() {
    let input = Input {
        data: ptr::null(),
        len: 0,
    };
    let mut out = Buffer {
        data: ptr::null_mut(),
        len: 1,
    };
    assert_eq!(
        unsafe { abi::invoke(&input, 1, &mut out, |_, _| panic!("provider")) },
        2
    );
    assert!(out.data.is_null() && out.len == 0);
}

/// Allocate a zeroed input or descriptor area in the provider reactor.
/// Release with shiki_provider_v1_free using the same pointer and length.
#[cfg(target_os = "wasi")]
#[unsafe(no_mangle)]
pub extern "C" fn shiki_provider_v1_alloc(len: usize) -> *mut u8 {
    let mut bytes = Vec::new();
    if len == 0 || bytes.try_reserve_exact(len).is_err() {
        return ptr::null_mut();
    }
    bytes.resize(len, 0);
    Box::into_raw(bytes.into_boxed_slice()).cast()
}

// Packet dispatch works with any single domain feature on WASI (for
// domain-split WASI reactors, ADR 0414), standalone `unicode`, or the full
// native provider set.
#[cfg(any(
    all(
        any(test, target_os = "wasi"),
        any(
            feature = "crypto",
            feature = "pattern",
            feature = "formats",
            feature = "calendar",
            feature = "compress",
            feature = "raster",
            feature = "exact",
            feature = "binary",
            feature = "science",
            feature = "unicode"
        )
    ),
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
))]
mod packet;

//! ADR 0357: every successful provider result and every error path releases
//! its temporary buffers. This binary contains a single test so the counting
//! allocator observes no concurrent test allocations.
use shiki_providers::{
    Buffer, Input, shiki_provider_v1_binary, shiki_provider_v1_calendar,
    shiki_provider_v1_compress, shiki_provider_v1_crypto, shiki_provider_v1_exact,
    shiki_provider_v1_formats, shiki_provider_v1_free, shiki_provider_v1_pattern,
    shiki_provider_v1_raster, shiki_provider_v1_science,
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    ptr, slice,
    sync::atomic::{AtomicIsize, Ordering},
};

struct Tracking;

static LIVE_BLOCKS: AtomicIsize = AtomicIsize::new(0);
static LIVE_BYTES: AtomicIsize = AtomicIsize::new(0);

unsafe impl GlobalAlloc for Tracking {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            LIVE_BLOCKS.fetch_add(1, Ordering::Relaxed);
            LIVE_BYTES.fetch_add(layout.size() as isize, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if !ptr.is_null() {
            LIVE_BLOCKS.fetch_sub(1, Ordering::Relaxed);
            LIVE_BYTES.fetch_sub(layout.size() as isize, Ordering::Relaxed);
        }
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOC: Tracking = Tracking;

type Provider = unsafe extern "C" fn(*const Input, usize, *mut Buffer) -> u32;

fn invoke_bytes(provider: Provider, args: &[&[u8]]) -> (u32, Vec<u8>) {
    let inputs: Vec<Input> = args
        .iter()
        .map(|arg| Input {
            data: if arg.is_empty() {
                ptr::null()
            } else {
                arg.as_ptr()
            },
            len: arg.len(),
        })
        .collect();
    let mut out = Buffer {
        data: ptr::null_mut(),
        len: 0,
    };
    let status = unsafe { provider(inputs.as_ptr(), inputs.len(), &mut out) };
    let reply = if status == 0 && out.len != 0 {
        assert!(!out.data.is_null());
        let copy = unsafe { slice::from_raw_parts(out.data, out.len) }.to_vec();
        assert_eq!(copy.len(), out.len);
        copy
    } else {
        assert!(out.data.is_null() && out.len == 0);
        Vec::new()
    };
    unsafe { shiki_provider_v1_free(&mut out) };
    assert!(out.data.is_null() && out.len == 0);
    (status, reply)
}

fn invoke(provider: Provider, args: &[&[u8]]) -> u32 {
    invoke_bytes(provider, args).0
}

fn ok_packet(provider: Provider, args: &[&[u8]]) -> Vec<u8> {
    let (status, reply) = invoke_bytes(provider, args);
    assert_eq!(status, 0);
    assert_eq!(reply.first(), Some(&0), "expected science Ok packet");
    reply
}

fn sci_packet(values: &[f64], dtype: &[u8]) -> Vec<u8> {
    let mut packet = Vec::new();
    packet.extend((values.len() as u64).to_le_bytes());
    for value in values {
        packet.extend(value.to_bits().to_le_bytes());
    }
    packet.extend((dtype.len() as u64).to_le_bytes());
    packet.extend(dtype);
    packet
}

#[test]
fn repeated_calls_release_all_temporaries() {
    let key = [9u8; 32];
    let nonce = [4u8; 12];
    let png = {
        let inputs = [
            Input {
                data: b"png".as_ptr(),
                len: 3,
            },
            Input {
                data: b"1".as_ptr(),
                len: 1,
            },
            Input {
                data: b"1".as_ptr(),
                len: 1,
            },
            Input {
                data: [1u8, 2, 3].as_ptr(),
                len: 3,
            },
        ];
        let mut out = Buffer {
            data: ptr::null_mut(),
            len: 0,
        };
        assert_eq!(
            unsafe { shiki_provider_v1_raster(inputs.as_ptr(), 4, &mut out) },
            0
        );
        let bytes = unsafe { slice::from_raw_parts(out.data, out.len) }.to_vec();
        unsafe { shiki_provider_v1_free(&mut out) };
        bytes
    };
    let pack_packet = sci_packet(&[1.5, -2.25], b"<f4");
    let f32_bytes: Vec<u8> = [1.5f32, -2.25f32]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    let unpack_packet = {
        let mut packet = Vec::new();
        packet.extend((f32_bytes.len() as u64).to_le_bytes());
        packet.extend(&f32_bytes);
        packet.extend((b"<f4".len() as u64).to_le_bytes());
        packet.extend(b"<f4");
        packet
    };

    // Warm every provider and its lazy caches before taking the baseline.
    assert_eq!(invoke(shiki_provider_v1_crypto, &[b"sha256", b"x"]), 0);
    assert_eq!(
        invoke(
            shiki_provider_v1_crypto,
            &[b"aes256gcm_seal", &key, &nonce, b"", b"x"]
        ),
        0
    );
    assert_eq!(
        invoke(
            shiki_provider_v1_crypto,
            &[b"hmac_sha256_verify", b"\x01", b"", &[0u8; 32]]
        ),
        0
    );
    assert_eq!(
        invoke(
            shiki_provider_v1_crypto,
            &[b"hmac_sha256_verify", b"\x01", b"", &[0u8; 31]]
        ),
        1
    );
    assert_eq!(
        invoke(shiki_provider_v1_pattern, &[b"is_match", b"a+", b"aaa"]),
        0
    );
    assert_eq!(
        invoke(shiki_provider_v1_pattern, &[b"is_match", b"[", b"x"]),
        1
    );
    assert_eq!(
        invoke(shiki_provider_v1_binary, &[b"decode", b"base64", b"hello"]),
        0
    );
    assert_eq!(
        invoke(shiki_provider_v1_compress, &[b"gzip_compress", b"payload"]),
        0
    );
    assert_eq!(
        invoke(
            shiki_provider_v1_compress,
            &[b"gzip_decompress", b"bad", b"1"]
        ),
        1
    );
    assert_eq!(
        invoke(shiki_provider_v1_exact, &[b"add", b"bigint", b"1", b"2"]),
        0
    );
    assert_eq!(
        invoke(shiki_provider_v1_exact, &[b"div", b"bigint", b"1", b"0"]),
        1
    );
    assert_eq!(
        invoke(
            shiki_provider_v1_calendar,
            &[b"parse", b"2020-01-01T00:00:00Z"]
        ),
        0
    );
    assert_eq!(
        invoke(
            shiki_provider_v1_formats,
            &[b"parse", b"json", b"{\"a\":1}"]
        ),
        0
    );
    assert_eq!(invoke(shiki_provider_v1_raster, &[b"dimensions", &png]), 0);
    let packed = ok_packet(
        shiki_provider_v1_science,
        &[b"SciFormat.pack", &pack_packet],
    );
    assert!(packed.len() > 1);
    ok_packet(
        shiki_provider_v1_science,
        &[b"SciFormat.unpack", &unpack_packet],
    );

    let blocks = LIVE_BLOCKS.load(Ordering::Relaxed);
    let bytes = LIVE_BYTES.load(Ordering::Relaxed);

    for _ in 0..200 {
        assert_eq!(invoke(shiki_provider_v1_crypto, &[b"sha256", b"x"]), 0);
        assert_eq!(
            invoke(
                shiki_provider_v1_crypto,
                &[b"aes256gcm_seal", &key, &nonce, b"", b"message"]
            ),
            0
        );
        assert_eq!(
            invoke(
                shiki_provider_v1_crypto,
                &[b"hmac_sha256_verify", b"\x01", b"", &[0u8; 32]]
            ),
            0
        );
        assert_eq!(
            invoke(
                shiki_provider_v1_crypto,
                &[b"hmac_sha256_verify", b"\x01", b"", &[0u8; 31]]
            ),
            1
        );
        assert_eq!(
            invoke(shiki_provider_v1_pattern, &[b"is_match", b"a+", b"aaa"]),
            0
        );
        assert_eq!(
            invoke(shiki_provider_v1_pattern, &[b"is_match", b"[", b"x"]),
            1
        );
        assert_eq!(
            invoke(shiki_provider_v1_binary, &[b"decode", b"base64", b"hello"]),
            0
        );
        assert_eq!(
            invoke(shiki_provider_v1_compress, &[b"gzip_compress", b"payload"]),
            0
        );
        assert_eq!(
            invoke(
                shiki_provider_v1_compress,
                &[b"gzip_decompress", b"bad", b"1"]
            ),
            1
        );
        assert_eq!(
            invoke(shiki_provider_v1_exact, &[b"add", b"bigint", b"1", b"2"]),
            0
        );
        assert_eq!(
            invoke(shiki_provider_v1_exact, &[b"div", b"bigint", b"1", b"0"]),
            1
        );
        assert_eq!(
            invoke(
                shiki_provider_v1_calendar,
                &[b"parse", b"2020-01-01T00:00:00Z"]
            ),
            0
        );
        assert_eq!(
            invoke(
                shiki_provider_v1_formats,
                &[b"parse", b"json", b"{\"a\":1}"]
            ),
            0
        );
        assert_eq!(invoke(shiki_provider_v1_raster, &[b"dimensions", &png]), 0);
        assert_eq!(
            invoke(
                shiki_provider_v1_science,
                &[b"SciFormat.pack", &pack_packet]
            ),
            0
        );
        assert_eq!(
            invoke(
                shiki_provider_v1_science,
                &[b"SciFormat.unpack", &unpack_packet]
            ),
            0
        );
    }

    assert_eq!(LIVE_BLOCKS.load(Ordering::Relaxed), blocks);
    assert_eq!(LIVE_BYTES.load(Ordering::Relaxed), bytes);
}

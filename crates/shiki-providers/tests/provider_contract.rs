//! ADR 0313 / ADR 0357: the compute provider boundary contract.
//! Exercises empty inputs, maximum sizes, invalid inputs, provider-side
//! errors, and release of every successful result through the C ABI.
use shiki_providers::{
    Buffer, Input, SHIKI_PROVIDER_ABI_VERSION, shiki_provider_v1_abi_version,
    shiki_provider_v1_binary, shiki_provider_v1_calendar, shiki_provider_v1_compress,
    shiki_provider_v1_crypto, shiki_provider_v1_exact, shiki_provider_v1_formats,
    shiki_provider_v1_free, shiki_provider_v1_pattern, shiki_provider_v1_raster,
    shiki_provider_v1_science, shiki_provider_v1_unicode,
};
use std::{ptr, slice};

type Provider = unsafe extern "C" fn(*const Input, usize, *mut Buffer) -> u32;

/// Call one provider with borrow arguments. Empty arguments are passed as
/// `(NULL, 0)` to cover the documented zero-length representation. Copies and
/// releases a successful result and verifies the release resets `out`.
fn call(provider: Provider, args: &[&[u8]]) -> (u32, Vec<u8>) {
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
    let inputs_ptr = if inputs.is_empty() {
        ptr::null()
    } else {
        inputs.as_ptr()
    };
    let mut out = Buffer {
        data: ptr::null_mut(),
        len: 0,
    };
    let status = unsafe { provider(inputs_ptr, inputs.len(), &mut out) };
    if status != 0 {
        assert!(out.data.is_null() && out.len == 0, "error left output");
        return (status, Vec::new());
    }
    if out.len == 0 {
        assert!(out.data.is_null(), "empty result must be (NULL, 0)");
        unsafe { shiki_provider_v1_free(&mut out) };
        assert!(out.data.is_null() && out.len == 0);
        return (0, Vec::new());
    }
    assert!(!out.data.is_null(), "nonempty result needs data");
    let bytes = unsafe { slice::from_raw_parts(out.data, out.len) }.to_vec();
    unsafe { shiki_provider_v1_free(&mut out) };
    assert!(out.data.is_null() && out.len == 0);
    (0, bytes)
}

fn ok(provider: Provider, args: &[&[u8]]) -> Vec<u8> {
    let (status, bytes) = call(provider, args);
    assert_eq!(status, 0, "unexpected provider error for {args:?}");
    bytes
}

fn err(provider: Provider, args: &[&[u8]]) {
    let (status, bytes) = call(provider, args);
    assert_eq!(status, 1, "expected provider error for {args:?}");
    assert!(bytes.is_empty());
}

fn decode_base64url(text: &str) -> Vec<u8> {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0u32;
    for b in text.bytes() {
        let v = TABLE.iter().position(|&c| c == b).unwrap() as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    out
}

fn sci_floats_packet(values: &[f64], dtype: &[u8]) -> Vec<u8> {
    let mut packet = Vec::new();
    packet.extend((values.len() as u64).to_le_bytes());
    for value in values {
        packet.extend(value.to_bits().to_le_bytes());
    }
    packet.extend((dtype.len() as u64).to_le_bytes());
    packet.extend(dtype);
    packet
}

fn sci_bytes_packet(data: &[u8], dtype: &[u8]) -> Vec<u8> {
    let mut packet = Vec::new();
    packet.extend((data.len() as u64).to_le_bytes());
    packet.extend(data);
    packet.extend((dtype.len() as u64).to_le_bytes());
    packet.extend(dtype);
    packet
}

fn read_u64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

#[test]
fn abi_and_empty_inputs() {
    assert_eq!(shiki_provider_v1_abi_version(), SHIKI_PROVIDER_ABI_VERSION);
    assert_eq!(SHIKI_PROVIDER_ABI_VERSION, 1);

    // Zero-length output: a successful provider call returns (NULL, 0).
    let (status, escaped) = call(shiki_provider_v1_pattern, &[b"escape", b""]);
    assert_eq!(status, 0);
    assert!(escaped.is_empty());
    let (status, copied) = call(shiki_provider_v1_binary, &[b"decode", b"base64", b""]);
    assert_eq!(status, 0);
    assert!(copied.is_empty());
    let (status, encoded) = call(shiki_provider_v1_binary, &[b"encode", b"base64", b""]);
    assert_eq!(status, 0);
    assert!(encoded.is_empty());

    // Zero-length input fields through the non-dense array path.
    let digest = ok(shiki_provider_v1_crypto, &[b"sha256", b""]);
    assert_eq!(
        digest,
        [
            0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f,
            0xb9, 0x24, 0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b,
            0x78, 0x52, 0xb8, 0x55,
        ]
    );
    let tag = ok(shiki_provider_v1_crypto, &[b"hmac_sha256", b"\x01", b""]);
    assert_eq!(tag.len(), 32);
    let (status, plain) = call(
        shiki_provider_v1_crypto,
        &[b"aes256gcm_seal", &[0u8; 32], &[0u8; 12], b"", b""],
    );
    assert_eq!(status, 0);
    assert_eq!(plain.len(), 16); // empty plaintext leaves only the GCM tag

    let (status, compressed) = call(shiki_provider_v1_compress, &[b"gzip_compress", b""]);
    assert_eq!(status, 0);
    assert!(!compressed.is_empty());
    let (status, unpacked) = call(
        shiki_provider_v1_compress,
        &[b"gzip_decompress", &compressed, b"1"],
    );
    assert_eq!(status, 0);
    assert!(unpacked.is_empty());

    assert!(!ok(shiki_provider_v1_exact, &[b"parse", b"bigint", b"0"]).is_empty());
    assert_eq!(
        ok(shiki_provider_v1_exact, &[b"add", b"bigint", b"0", b"0"]),
        b"0"
    );
    assert_eq!(
        ok(shiki_provider_v1_calendar, &[b"format", b"0"]),
        b"1970-01-01T00:00:00Z"
    );
    let (status, empty_yaml) = call(shiki_provider_v1_formats, &[b"decode_yaml", b""]);
    assert_eq!(status, 0);
    assert_eq!(empty_yaml[0], 0);
    let (status, empty_pack) = call(
        shiki_provider_v1_science,
        &[b"SciFormat.pack", &sci_floats_packet(&[], b"<f4")],
    );
    assert_eq!(status, 0);
    assert_eq!(empty_pack.len(), 9);
    assert_eq!(empty_pack[0], 0);
    assert_eq!(read_u64(&empty_pack, 1), 0);
    let (status, empty_unpack) = call(
        shiki_provider_v1_science,
        &[b"SciFormat.unpack", &sci_bytes_packet(&[], b"<f4")],
    );
    assert_eq!(status, 0);
    assert_eq!(empty_unpack.len(), 9);
    assert_eq!(empty_unpack[0], 0);
    assert_eq!(read_u64(&empty_unpack, 1), 0);

    // A non-null dangling pointer with length zero is also a valid empty field.
    let args = [
        Input {
            data: b"escape".as_ptr(),
            len: 6,
        },
        Input {
            data: [].as_ptr(),
            len: 0,
        },
    ];
    let mut out = Buffer {
        data: ptr::null_mut(),
        len: 0,
    };
    let status = unsafe { shiki_provider_v1_pattern(args.as_ptr(), args.len(), &mut out) };
    assert_eq!(status, 0);
    assert!(out.data.is_null() && out.len == 0);
}

#[test]
fn round_trips_and_boundaries() {
    // binary: both operation directions and invalid bytes.
    assert_eq!(
        ok(shiki_provider_v1_binary, &[b"decode", b"base64", b"hello"]),
        b"aGVsbG8="
    );
    assert_eq!(
        ok(
            shiki_provider_v1_binary,
            &[b"encode", b"base64", b"aGVsbG8="]
        ),
        b"hello"
    );
    err(shiki_provider_v1_binary, &[b"encode", b"base64", b"???"]);
    err(shiki_provider_v1_binary, &[b"decode", b"utf-8", &[0xff]]);
    err(
        shiki_provider_v1_binary,
        &[b"encode", b"latin1-strict", "Ā".as_bytes()],
    );
    assert_eq!(
        ok(
            shiki_provider_v1_binary,
            &[b"encode", b"windows-1252", "€".as_bytes()]
        ),
        [0x80]
    );

    // pattern: empty regex and empty subject, matching, invalid syntax, replacements.
    assert_eq!(ok(shiki_provider_v1_pattern, &[b"is_match", b"", b""]), [1]);
    assert_eq!(
        ok(shiki_provider_v1_pattern, &[b"find", b"(a)", b"ba"]),
        b"[1,2]"
    );
    err(shiki_provider_v1_pattern, &[b"is_match", b"[", b"x"]);
    err(shiki_provider_v1_pattern, &[b"escape", b"\xff"]);
    err(
        shiki_provider_v1_pattern,
        &[b"is_match", &[b'a'; 1025], b""],
    );
    assert_eq!(
        ok(
            shiki_provider_v1_pattern,
            &[b"replace_all", b"a", b"banana", b"o"]
        ),
        b"bonono"
    );

    // crypto: empty key is validated, round-trips and tag failures.
    err(shiki_provider_v1_crypto, &[b"hmac_sha256", b"", b""]);
    assert_eq!(
        ok(
            shiki_provider_v1_crypto,
            &[b"hmac_sha256_verify", b"\x01", b"", &[0u8; 32]]
        ),
        [0]
    );
    err(
        shiki_provider_v1_crypto,
        &[b"hmac_sha256_verify", b"\x01", b"", &[0u8; 31]],
    );
    let key = [7u8; 32];
    let nonce = [3u8; 12];
    let sealed = ok(
        shiki_provider_v1_crypto,
        &[b"aes256gcm_seal", &key, &nonce, b"aad", b"message"],
    );
    let opened = ok(
        shiki_provider_v1_crypto,
        &[b"aes256gcm_open", &key, &nonce, b"aad", &sealed],
    );
    assert_eq!(opened, b"message");
    err(
        shiki_provider_v1_crypto,
        &[
            b"aes256gcm_open",
            &key,
            &nonce,
            b"aad",
            &sealed[..sealed.len() - 1],
        ],
    );
    err(
        shiki_provider_v1_crypto,
        &[b"hkdf_sha256", b"\x01", b"", b"", b"0"],
    );
    err(
        shiki_provider_v1_crypto,
        &[b"hkdf_sha256", b"\x01", b"", b"", b"8161"],
    );
    assert_eq!(
        ok(
            shiki_provider_v1_crypto,
            &[b"hkdf_sha256", b"\x01", b"", b"", b"1"]
        )
        .len(),
        1
    );
    assert_eq!(
        ok(shiki_provider_v1_crypto, &[b"ed25519_public", &[7u8; 32]]).len(),
        32
    );
    err(shiki_provider_v1_crypto, &[b"ed25519_public", &[7u8; 31]]);
    let max_message = vec![0u8; 65_536];
    let oversized = vec![0u8; 65_537];
    assert_eq!(
        ok(
            shiki_provider_v1_crypto,
            &[b"hmac_sha256", b"\x01", &max_message]
        )
        .len(),
        32
    );
    err(
        shiki_provider_v1_crypto,
        &[b"hmac_sha256", b"\x01", &oversized],
    );
    let max_key = vec![1u8; 65_536];
    let oversized_key = vec![1u8; 65_537];
    assert_eq!(
        ok(shiki_provider_v1_crypto, &[b"hmac_sha256", &max_key, b""]).len(),
        32
    );
    err(
        shiki_provider_v1_crypto,
        &[b"hmac_sha256", &oversized_key, b""],
    );

    assert_eq!(
        ok(
            shiki_provider_v1_crypto,
            &[b"hkdf_sha256", &max_message, b"", b"", b"8160"]
        )
        .len(),
        8160
    );
    err(
        shiki_provider_v1_crypto,
        &[b"hkdf_sha256", &oversized, b"", b"", b"8160"],
    );
    assert_eq!(
        ok(
            shiki_provider_v1_crypto,
            &[b"hkdf_sha256", b"\x01", &max_message, b"", b"8160"]
        )
        .len(),
        8160
    );
    assert_eq!(
        ok(
            shiki_provider_v1_crypto,
            &[b"hkdf_sha256", b"\x01", b"", &max_message, b"8160"]
        )
        .len(),
        8160
    );
    err(
        shiki_provider_v1_crypto,
        &[b"hkdf_sha256", b"\x01", &oversized, b"", b"1"],
    );
    err(
        shiki_provider_v1_crypto,
        &[b"hkdf_sha256", b"\x01", b"", &oversized, b"1"],
    );

    let max_plain = vec![0u8; 65_520];
    let oversized_plain = vec![0u8; 65_521];
    let max_sealed = ok(
        shiki_provider_v1_crypto,
        &[b"aes256gcm_seal", &key, &nonce, b"", &max_plain],
    );
    assert_eq!(max_sealed.len(), 65_536);
    assert_eq!(
        ok(
            shiki_provider_v1_crypto,
            &[b"aes256gcm_open", &key, &nonce, b"", &max_sealed]
        )
        .len(),
        65_520
    );
    err(
        shiki_provider_v1_crypto,
        &[b"aes256gcm_seal", &key, &nonce, b"", &oversized_plain],
    );
    err(
        shiki_provider_v1_crypto,
        &[b"aes256gcm_open", &key, &nonce, b"", &oversized],
    );
    let sealed_aad = ok(
        shiki_provider_v1_crypto,
        &[b"aes256gcm_seal", &key, &nonce, &max_message, b"a"],
    );
    assert_eq!(
        ok(
            shiki_provider_v1_crypto,
            &[b"aes256gcm_open", &key, &nonce, &max_message, &sealed_aad]
        ),
        b"a"
    );
    err(
        shiki_provider_v1_crypto,
        &[b"aes256gcm_seal", &key, &nonce, &oversized, b"a"],
    );
    err(
        shiki_provider_v1_crypto,
        &[b"aes256gcm_open", &key, &nonce, &oversized, &sealed_aad],
    );

    let seed = [7u8; 32];
    let public = ok(shiki_provider_v1_crypto, &[b"ed25519_public", &seed]);
    let max_sig = ok(
        shiki_provider_v1_crypto,
        &[b"ed25519_sign", &seed, &max_message],
    );
    assert_eq!(max_sig.len(), 64);
    assert_eq!(
        ok(
            shiki_provider_v1_crypto,
            &[b"ed25519_verify", &public, &max_message, &max_sig]
        ),
        [1]
    );
    err(
        shiki_provider_v1_crypto,
        &[b"ed25519_sign", &seed, &oversized],
    );
    err(
        shiki_provider_v1_crypto,
        &[b"ed25519_verify", &public, &oversized, &max_sig],
    );
    err(
        shiki_provider_v1_crypto,
        &[b"ed25519_verify", &public, &max_message, &max_sig[..63]],
    );

    // JOSE (RS256/ES256) arguments share the same 0..=65536 bound.
    let es_scalar = decode_base64url("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAE");
    let es_public = decode_base64url(
        "BGsX0fLhLEJH-Lzm5WOkQPJ3A32BLeszoPShOUXYmMKWT-NC4v4af5uO5-tKfA-eFivOM1drMV7Oy7ZAaDe_UfU",
    );
    let rsa_n = decode_base64url(
        "q5Ifh88aebTiFFUXazC6Rg9FgsUg0RKRq3T_NYC098a05Df1VJ-UJNOHDuPXTtEq07veYq4FcsM3W10w2wayGll_po7SfoSM-4XA7ZnEdERMqNE2xE3_MaIZUtatGMv-EXkw0u1XU_9uCeCkTz9DpXKfpC6uAnJztO3r90MReT2bTC4tvYTCdsXKaQQ8qAB_AKVAA80FPbFXIKBOtYSwisywfzqtRC8KQSzksNgoqN88YL6FANRq_2lUNc8QCesRaXYB98K9Rf9yJqiSLeBLdckXsUDL4NNGAgSF3VA2wrGIz1RPdYeh7ZtqTfo5Vx2tk65PUoQkSx_NtXSEgF-c7w",
    );
    let rsa_der = decode_base64url(
        "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQCrkh-Hzxp5tOIUVRdrMLpGD0WCxSDREpGrdP81gLT3xrTkN_VUn5Qk04cO49dO0SrTu95irgVywzdbXTDbBrIaWX-mjtJ-hIz7hcDtmcR0REyo0TbETf8xohlS1q0Yy_4ReTDS7VdT_24J4KRPP0Olcp-kLq4CcnO07ev3QxF5PZtMLi29hMJ2xcppBDyoAH8ApUADzQU9sVcgoE61hLCKzLB_Oq1ELwpBLOSw2Cio3zxgvoUA1Gr_aVQ1zxAJ6xFpdgH3wr1F_3ImqJIt4Et1yRexQMvg00YCBIXdUDbCsYjPVE91h6Htm2pN-jlXHa2Trk9ShCRLH821dISAX5zvAgMBAAECggEAMhhi03Uhnlq1zkkAIwChyvYHjkS_rbwVw3HQWI9hh51B0QcTv2cuysfmfe8BvVYugo8uwjJcjeM5JRijPLiKRU5PitLV3DIYthIaQGXu6iHNHlej_ZJmilfxu_HJrd1WLETuABBjuLdyqjio0SjAOC0tNrOYhEdlyHTVuqcfEX5zrdEC8N2MJydUqlQR1E0FYcMS5JTPS4mVGkIZuk9GBicBg_DEHcqlCk3o-i5OqySLWquH549P3dworvTWgu69GS8RfoH_zJk2H6S1cTOd8aki60ffX9yWCMkteHXds_4v0IkYRv2pxAqMQYnE1BtPxb7tNY9B2bv-uV4J07z_tQKBgQDs12rZwqA9MAoxbDvwPGNwYSKzwSRLoLRlt8i1jot_RHyc3YvAiQwr3qZwC1tt0Cp-8MkrSaDVTTDsMqIbdyJhsHtH_ADrNptCWOz9n2l7N615Kxbi--NHjGB1U2Fa7059sFqQvK724uIyq9CBRGvKtjy4STFZz-RWpsOnO6L7WwKBgQC5cw-4o8zcYuGDmaIDtFi0fx1z78Vxc-6IYPrPYCbyytuQIyCzE5i4XU7wUGJbSveOzfLys6IfrWrNOxwh8ukCBtokLd2TjH-HackvUwRXHKr1r0Vwrj9jhU-Jh7N4aC554HQSYBGkjPoVqH2VIXFKcg9w3Jf1NHu8H-RO0dHc_QKBgFpTJXr7EOWFBr4miw1p2nqncPag-FinZ2VLnA4x2N2mnuesTnoVSkEI3uzoR-wvcaWL6wzJPb9bewb5oH1dCA29oqanYypRXxEEnQ102GOXrl8Boe7bJajJzpewPvbRQVwJ_-AnNYsOqDmu8Qv7rihXK_0UXO_lqy2o2AFVayj1AoGAKDlb1Jm6yqar8YZ2TMVmZCgaNFZyhgw2VeBrJmXdrNXxT88-vXjnrD2Y7KkS3GhjT9c99gSeiq5rtv42OOrePXFNCYHlSKa11qJMX_Zqv5ZZQpb0wd8ZorV8rgEAHYLDae4UXxP1X7KwX9g-_QTW9OXOkZVXZHkwyXpFZA9ArOUCgYEAygllp-UGdFOGoDTGaFOphR-Uzv1tHD9Wnhpe8srhmtuWSkILAQKk9ECzPtasVr-sdz3SKlul0buD5o4dSM0X9nKdf-jK8ikucJMeW3_D_6BUJP2bX7_Q3O2q3wdfy4SBLcMxVJFL2PGhQqofxaVS9UXV27kJHG6n2kij39Qflls",
    );
    let rsa_e = [1u8, 0, 1];
    let rsa_sig = vec![0u8; rsa_n.len()];
    assert_eq!(es_public.len(), 65);
    assert_eq!(rsa_n.len(), 256);
    assert_eq!(
        ok(
            shiki_provider_v1_crypto,
            &[b"es256_sign", &es_scalar, &max_message]
        )
        .len(),
        64
    );
    err(
        shiki_provider_v1_crypto,
        &[b"es256_sign", &es_scalar, &oversized],
    );
    assert_eq!(
        ok(
            shiki_provider_v1_crypto,
            &[b"es256_verify", &es_public, &max_message, &[1u8; 64]]
        ),
        [0]
    );
    err(
        shiki_provider_v1_crypto,
        &[b"es256_verify", &es_public, &oversized, &[1u8; 64]],
    );
    assert_eq!(
        ok(
            shiki_provider_v1_crypto,
            &[b"rs256_verify", &rsa_n, &rsa_e, &max_message, &rsa_sig]
        ),
        [0]
    );
    err(
        shiki_provider_v1_crypto,
        &[b"rs256_verify", &rsa_n, &rsa_e, &oversized, &rsa_sig],
    );
    assert!(rsa_der.len() <= 4096);
    assert_eq!(
        ok(
            shiki_provider_v1_crypto,
            &[b"rs256_sign", &rsa_der, &max_message]
        )
        .len(),
        256
    );
    err(
        shiki_provider_v1_crypto,
        &[b"rs256_sign", &rsa_der, &oversized],
    );

    // exact: one-MiB argument boundary in both directions.
    let mut max = vec![b'0'; 1 << 20];
    assert_eq!(
        ok(shiki_provider_v1_exact, &[b"parse", b"bigint", &max]),
        b"0"
    );
    max.push(b'0');
    err(shiki_provider_v1_exact, &[b"parse", b"bigint", &max]);
    err(shiki_provider_v1_exact, &[b"div", b"bigint", b"1", b"0"]);
    err(shiki_provider_v1_exact, &[b"parse", b"decimal", b"1."]);
    assert_eq!(
        ok(
            shiki_provider_v1_exact,
            &[b"to_decimal", b"rational", b"1/8", b"2", b"half_even"]
        ),
        b"0.12"
    );

    // formats: four-MiB generic input boundary, schema packet errors.
    let mut json = vec![b'x'; (4 << 20) - 2];
    json.insert(0, b'"');
    json.push(b'"');
    let parsed = ok(shiki_provider_v1_formats, &[b"parse", b"json", &json]);
    assert_eq!(parsed.len(), json.len());
    let mut too_big = json;
    too_big.push(b'x');
    err(shiki_provider_v1_formats, &[b"parse", b"json", &too_big]);
    let (status, packet) = call(shiki_provider_v1_formats, &[b"decode_toml", b"a = nan\n"]);
    assert_eq!(status, 0);
    assert_eq!(packet[0], 1);
    assert_eq!(&packet[1..], b"TOML: non-finite number");
    let (status, packet) = call(shiki_provider_v1_formats, &[b"decode_toml", &[0xff]]);
    assert_eq!(status, 0);
    assert_eq!(packet[0], 1);
    assert_eq!(&packet[1..], b"TOML: invalid UTF-8");

    // compress: gzip round trip and output-limit boundary.
    let gz = ok(shiki_provider_v1_compress, &[b"gzip_compress", b"a"]);
    err(shiki_provider_v1_compress, &[b"gzip_decompress", &gz, b"0"]);
    assert_eq!(
        ok(shiki_provider_v1_compress, &[b"gzip_decompress", &gz, b"1"]),
        b"a"
    );
    err(
        shiki_provider_v1_compress,
        &[b"gzip_decompress", &[1, 2, 3], b"1"],
    );

    // raster: one-pixel png round trip and dimension bounds.
    let png = ok(shiki_provider_v1_raster, &[b"png", b"1", b"1", &[1, 2, 3]]);
    assert_eq!(ok(shiki_provider_v1_raster, &[b"dimensions", &png]), b"1 1");
    assert_eq!(
        ok(shiki_provider_v1_raster, &[b"decode", &png]),
        [1, 2, 3, 255]
    );
    let wide_pixels = vec![0u8; 16_384 * 3];
    let wide = ok(
        shiki_provider_v1_raster,
        &[b"png", b"16384", b"1", &wide_pixels],
    );
    assert_eq!(
        ok(shiki_provider_v1_raster, &[b"dimensions", &wide]),
        b"16384 1"
    );
    err(shiki_provider_v1_raster, &[b"png", b"16385", b"1", &[]]);
    err(shiki_provider_v1_raster, &[b"png", b"1", b"1", &[1, 2]]);
    err(
        shiki_provider_v1_raster,
        &[b"jpeg", b"1", b"1", &[1, 2, 3], b"0"],
    );
    err(shiki_provider_v1_raster, &[b"dimensions", &[]]);

    // science: valid OK packet (tag 0) and unpack round-trip; malformed input
    // or an unknown/empty dtype is an Err packet (tag 1), not a trap.
    let packed_reply = ok(
        shiki_provider_v1_science,
        &[b"SciFormat.pack", &sci_floats_packet(&[1.5, -2.25], b"<f4")],
    );
    assert_eq!(packed_reply[0], 0);
    assert_eq!(read_u64(&packed_reply, 1), 8);
    assert_eq!(packed_reply.len(), 17);
    let packed = &packed_reply[9..17];
    let unpacked_reply = ok(
        shiki_provider_v1_science,
        &[b"SciFormat.unpack", &sci_bytes_packet(packed, b"<f4")],
    );
    assert_eq!(unpacked_reply[0], 0);
    assert_eq!(read_u64(&unpacked_reply, 1), 2);
    assert_eq!(f64::from_bits(read_u64(&unpacked_reply, 9)), 1.5);
    assert_eq!(f64::from_bits(read_u64(&unpacked_reply, 17)), -2.25);
    let (status, error_packet) = call(
        shiki_provider_v1_science,
        &[b"SciFormat.pack", &sci_floats_packet(&[], b"")],
    );
    assert_eq!(status, 0);
    assert_eq!(error_packet[0], 1);
    assert!(error_packet.len() > 1);

    // calendar and science malformed/rejected inputs are status errors, not traps.
    err(shiki_provider_v1_calendar, &[b"parse", b""]);
    err(shiki_provider_v1_calendar, &[b"format", b"253402300800000"]);
    err(shiki_provider_v1_calendar, &[b"zone", b"No/Such_Zone"]);
    err(shiki_provider_v1_science, &[b"SciFormat.pack", b""]);
    err(shiki_provider_v1_science, &[b"Unknown.op", b""]);
}

#[test]
fn descriptor_validation() {
    let mut out = Buffer {
        data: ptr::null_mut(),
        len: 0,
    };
    let input = Input {
        data: b"sha256".as_ptr(),
        len: 6,
    };
    // Null output descriptor and invalid counts.
    assert_eq!(
        unsafe { shiki_provider_v1_crypto(&input, 1, ptr::null_mut()) },
        1
    );
    assert_eq!(
        unsafe { shiki_provider_v1_crypto(ptr::null(), 1, &mut out) },
        1
    );
    assert!(out.data.is_null() && out.len == 0);
    assert_eq!(unsafe { shiki_provider_v1_crypto(&input, 0, &mut out) }, 1);
    let nine = std::array::from_fn::<_, 9, _>(|_| Input {
        data: input.data,
        len: input.len,
    });
    assert_eq!(
        unsafe { shiki_provider_v1_crypto(nine.as_ptr(), 9, &mut out) },
        1
    );
    assert!(out.data.is_null() && out.len == 0);

    // Nonempty len with a null data pointer is rejected before any read.
    let null_nonempty = Input {
        data: ptr::null(),
        len: 1,
    };
    assert_eq!(
        unsafe { shiki_provider_v1_crypto(&null_nonempty, 1, &mut out) },
        1
    );
    let huge = Input {
        data: ptr::null(),
        len: usize::MAX,
    };
    assert_eq!(unsafe { shiki_provider_v1_crypto(&huge, 1, &mut out) }, 1);

    // Invalid UTF-8 operation name, unknown operation, and wrong arity.
    let invalid_utf8 = Input {
        data: [0xff].as_ptr(),
        len: 1,
    };
    assert_eq!(
        unsafe { shiki_provider_v1_crypto(&invalid_utf8, 1, &mut out) },
        1
    );
    let unknown = Input {
        data: b"nope".as_ptr(),
        len: 4,
    };
    assert_eq!(
        unsafe { shiki_provider_v1_crypto(&unknown, 1, &mut out) },
        1
    );
    assert_eq!(
        unsafe { shiki_provider_v1_crypto(&input, 1, &mut out) },
        1 // sha256 needs its message
    );
    assert!(out.data.is_null() && out.len == 0);
}

#[test]
fn freed_and_empty_descriptors_are_safe() {
    let mut empty = Buffer {
        data: ptr::null_mut(),
        len: 0,
    };
    unsafe { shiki_provider_v1_free(&mut empty) };
    unsafe { shiki_provider_v1_free(&mut empty) };
    assert!(empty.data.is_null() && empty.len == 0);
    unsafe { shiki_provider_v1_free(ptr::null_mut()) };
}

/// ADR 0385. The form, the text and one status for every failure.
#[test]
fn unicode_normalization() {
    let unicode = shiki_provider_v1_unicode;
    for (form, expected) in [
        ("NFC", "が\u{FDFA}"),
        ("NFD", "か\u{3099}\u{FDFA}"),
        ("NFKC", "が\u{635}\u{644}\u{649}"),
        ("NFKD", "か\u{3099}\u{635}\u{644}\u{649}"),
    ] {
        let source = "か\u{3099}\u{FDFA}".as_bytes();
        let result = ok(unicode, &[b"normalize", form.as_bytes(), source]);
        assert!(
            str::from_utf8(&result).unwrap().starts_with(expected),
            "{form}"
        );
        let normal = ok(unicode, &[b"is_normalized", form.as_bytes(), &result]);
        assert_eq!(normal, [1], "{form}");
        let normal = ok(unicode, &[b"is_normalized", form.as_bytes(), source]);
        assert_eq!(normal, [u8::from(form == "NFD")], "{form}");
        assert!(ok(unicode, &[b"normalize", form.as_bytes(), b""]).is_empty());
        assert_eq!(ok(unicode, &[b"is_normalized", form.as_bytes(), b""]), [1]);

        let mut full = vec![b'a'; 1 << 20];
        let args: &[&[u8]] = &[b"normalize", form.as_bytes(), &full];
        assert_eq!(ok(unicode, args).len(), 1 << 20);
        full.push(b'a');
        err(unicode, &[b"normalize", form.as_bytes(), &full]);
        // A check has no limit, since its result has one byte.
        assert_eq!(
            ok(unicode, &[b"is_normalized", form.as_bytes(), &full]),
            [1]
        );
    }
    let long = "\u{FDFA}".repeat(31776);
    err(unicode, &[b"normalize", b"NFKD", long.as_bytes()]);
    ok(unicode, &[b"normalize", b"NFD", long.as_bytes()]);

    err(unicode, &[b"normalize", b"nfc", b"a"]);
    err(unicode, &[b"normalize", b"NFC", b"\xff"]);
    err(unicode, &[b"normalize", b"NFC"]);
    err(unicode, &[b"casefold", b"NFC", b"a"]);
}

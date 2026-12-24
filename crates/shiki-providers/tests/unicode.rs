//! ADR 0385: the `unicode` domain, which needs no other feature.
use shiki_providers::{Buffer, Input, shiki_provider_v1_free, shiki_provider_v1_unicode};
use std::{ptr, slice};

/// The reply that `run` leaves, released, or `None` for a failure.
fn reply(run: impl FnOnce(*mut Buffer) -> u32) -> Option<Vec<u8>> {
    let mut out = Buffer {
        data: ptr::null_mut(),
        len: 0,
    };
    let status = run(&mut out);
    if status != 0 {
        assert_eq!(status, 1);
        assert!(out.data.is_null() && out.len == 0);
        return None;
    }
    if out.data.is_null() {
        return Some(vec![]);
    }
    let bytes = unsafe { slice::from_raw_parts(out.data, out.len) }.to_vec();
    unsafe { shiki_provider_v1_free(&mut out) };
    assert!(out.data.is_null());
    Some(bytes)
}

fn call(args: &[&[u8]]) -> Option<Vec<u8>> {
    let inputs: Vec<Input> = args
        .iter()
        .map(|a| Input {
            data: a.as_ptr(),
            len: a.len(),
        })
        .collect();
    reply(|out| unsafe { shiki_provider_v1_unicode(inputs.as_ptr(), inputs.len(), out) })
}

fn ok(args: &[&[u8]]) -> Vec<u8> {
    call(args).expect("the call failed")
}

fn err(args: &[&[u8]]) {
    assert_eq!(call(args), None);
}

/// The entry point of generated native code.
#[cfg(not(target_os = "wasi"))]
#[test]
fn packets_need_no_other_domain() {
    unsafe extern "C" {
        fn shiki_provider_v1_packet_unicode(input: *const u8, len: usize, out: *mut Buffer) -> u32;
    }
    let packet = |fields: &[&[u8]]| {
        let mut data = vec![];
        for field in fields {
            data.extend((field.len() as u32).to_le_bytes());
            data.extend_from_slice(field);
        }
        reply(|out| unsafe { shiki_provider_v1_packet_unicode(data.as_ptr(), data.len(), out) })
    };
    let text = "①".as_bytes();
    assert_eq!(
        packet(&[b"unicode", b"normalize", b"NFKC", text]).unwrap(),
        b"1"
    );
    assert_eq!(packet(&[b"binary", b"normalize", b"NFKC", text]), None);
    assert_eq!(packet(&[b"unicode", b"normalize", b"NFKC"]), None);
    assert_eq!(
        packet(&[b"unicode", b"normalize", b"NFKC", text, b""]),
        None
    );
}

/// ADR 0385. The form, the text and one status for every failure.
#[test]
fn unicode_normalization() {
    for (form, expected) in [
        ("NFC", "が\u{FDFA}"),
        ("NFD", "か\u{3099}\u{FDFA}"),
        ("NFKC", "が\u{635}\u{644}\u{649}"),
        ("NFKD", "か\u{3099}\u{635}\u{644}\u{649}"),
    ] {
        let source = "か\u{3099}\u{FDFA}".as_bytes();
        let result = ok(&[b"normalize", form.as_bytes(), source]);
        assert!(
            str::from_utf8(&result).unwrap().starts_with(expected),
            "{form}"
        );
        let normal = ok(&[b"is_normalized", form.as_bytes(), &result]);
        assert_eq!(normal, [1], "{form}");
        let normal = ok(&[b"is_normalized", form.as_bytes(), source]);
        assert_eq!(normal, [u8::from(form == "NFD")], "{form}");
        assert!(ok(&[b"normalize", form.as_bytes(), b""]).is_empty());
        assert_eq!(ok(&[b"is_normalized", form.as_bytes(), b""]), [1]);

        let mut full = vec![b'a'; 1 << 20];
        let args: &[&[u8]] = &[b"normalize", form.as_bytes(), &full];
        assert_eq!(ok(args).len(), 1 << 20);
        full.push(b'a');
        err(&[b"normalize", form.as_bytes(), &full]);
        // A check has no limit, since its result has one byte.
        assert_eq!(ok(&[b"is_normalized", form.as_bytes(), &full]), [1]);
    }
    let long = "\u{FDFA}".repeat(31776);
    err(&[b"normalize", b"NFKD", long.as_bytes()]);
    ok(&[b"normalize", b"NFD", long.as_bytes()]);

    err(&[b"normalize", b"nfc", b"a"]);
    err(&[b"normalize", b"NFC", b"\xff"]);
    err(&[b"normalize", b"NFC"]);
    err(&[b"casefold", b"NFC", b"a"]);
}

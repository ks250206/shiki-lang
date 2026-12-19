//! Regenerate with SHIKI_BLESS=1 cargo test -p shiki-syntax --test selfhost_unicode.
use unicode_ident::{is_xid_continue, is_xid_start};

#[test]
fn selfhost_identifier_tables_match_unicode_ident() {
    // A change point packs the first scalar and the two property bits.
    let mut changes = vec![];
    let mut previous = None;
    for c in char::MIN..=char::MAX {
        let mask = u32::from(is_xid_start(c)) | (u32::from(is_xid_continue(c)) << 1);
        if previous != Some(mask) {
            changes.push(((u32::from(c) << 2) | mask).to_string());
            previous = Some(mask);
        }
    }
    let data = changes.join(",");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (file, prefix) in [
        ("crates/shiki-rt/xid.in", ""),
        (
            "crates/shiki-cli/src/backend/javascript/basics.mjs",
            "const xidRanges = ",
        ),
        (
            "crates/shiki-cli/src/backend/wasmgc/host.mjs",
            "const xidRanges = ",
        ),
        (
            "crates/shiki-interpreter/src/backend/xid.rs.in",
            "const RANGES:&[u32] = &",
        ),
    ] {
        let path = root.join(file);
        let source = std::fs::read_to_string(&path).unwrap();
        let start = source.find(prefix).unwrap() + prefix.len();
        let end = start + source[start..].find(']').unwrap() + 1;
        let mut expected = source.clone();
        expected.replace_range(start..end, &format!("[{data}]"));
        if std::env::var_os("SHIKI_BLESS").is_some() {
            std::fs::write(&path, &expected).unwrap();
        } else {
            assert!(
                source == expected,
                "{file} is stale; regenerate with SHIKI_BLESS=1"
            );
        }
    }
}

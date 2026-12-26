// Use the producer's Rust Unicode tables for the standalone C runtime.
// Emit only scalars with a nonidentity mapping, in code point order.
use std::fmt::Write;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Track the complete C runtime embedded by src/lib.rs, including the
    // map, numeric, AD and columnar kernels used by the C test harnesses.
    println!("cargo:rerun-if-changed=c");
    let mut layout = String::new();
    for line in include_str!("c/shiki_rt.h").lines() {
        if let Some(def) = line.strip_prefix("#define SHIKI_LAYOUT_") {
            let (name, value) = def.split_once(' ').unwrap();
            let value: i32 = value.parse().unwrap();
            writeln!(layout, "pub const {name}: i32 = {value};").unwrap();
        }
    }
    std::fs::write(
        std::path::Path::new(&std::env::var_os("OUT_DIR").unwrap()).join("layout.rs"),
        layout,
    )
    .unwrap();
    let mut table = String::from("static const CaseMapping case_map[] = {\n");
    for c in char::MIN..=char::MAX {
        let upper = c.to_uppercase().to_string();
        let lower = c.to_lowercase().to_string();
        if upper == lower {
            continue;
        }
        let bytes = |s: &str| s.bytes().map(|b| format!("\\x{b:02x}")).collect::<String>();
        writeln!(
            table,
            "{{{},\"{}\",\"{}\"}},",
            u32::from(c),
            bytes(&upper),
            bytes(&lower)
        )
        .unwrap();
    }
    table.push_str("};\n");
    // Compress consecutive equal property masks to keep runtime.c small.
    table.push_str("static const struct { unsigned start, mask; } properties[] = {\n");
    println!("cargo:rerun-if-changed=xid.in");
    let xid: &[u32] = &include!("xid.in");
    let mut range = 0;
    let mut previous = None;
    for c in char::MIN..=char::MAX {
        while range + 1 < xid.len() && xid[range + 1] >> 2 <= u32::from(c) {
            range += 1;
        }
        let mask = ((xid[range] & 3) << 5)
            | u32::from(c.is_alphabetic())
            | (u32::from(c.is_numeric()) << 1)
            | (u32::from(c.is_alphanumeric()) << 2)
            | (u32::from(c.is_uppercase()) << 3)
            | (u32::from(c.is_lowercase()) << 4);
        if previous != Some(mask) {
            writeln!(table, "{{{},{mask}}},", u32::from(c)).unwrap();
            previous = Some(mask);
        }
    }
    table.push_str("};\n");
    // The final sigma rule reads two properties that std does not export, so
    // ask its own lowercase mapping: a cased character before a sigma makes it
    // final, and an ignorable one keeps the answer of the character before it.
    table.push_str("static const struct { U first, last, kind; } case_kinds[] = {\n");
    let last_is_final = |text: String| text.to_lowercase().ends_with('\u{3c2}');
    let mut run: Option<(u32, u32, u32)> = None;
    for c in char::MIN..=char::MAX {
        let kind = if last_is_final(format!("{c}\u{3a3}")) {
            1
        } else if last_is_final(format!("A{c}\u{3a3}")) {
            2
        } else {
            0
        };
        let code = u32::from(c);
        run = match run {
            Some((first, last, k)) if k == kind && last + 1 == code => Some((first, code, k)),
            old => {
                if let Some((first, last, k)) = old {
                    writeln!(table, "{{{first},{last},{k}}},").unwrap();
                }
                (kind != 0).then_some((code, code, kind))
            }
        };
    }
    if let Some((first, last, k)) = run {
        writeln!(table, "{{{first},{last},{k}}},").unwrap();
    }
    table.push_str("};\n");
    std::fs::write(
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("case.inc"),
        table,
    )
    .unwrap();
}

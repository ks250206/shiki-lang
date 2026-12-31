//! The host module of the compute-only builtins of `wasm-gc` (#643).

#[path = "../javascript/tzdata.rs"]
mod tzdata;

use super::strip_esm_export;

/// `compute.mjs` with the modules it runs in place of its imports. The modules
/// share one scope inside its function, so a program without these builtins
/// evaluates none of them.
pub fn module() -> String {
    bundle(include_str!("compute.mjs"))
}

fn bundle(template: &str) -> String {
    inline(template, |_| true)
}

/// Only expose packet endpoints for imported domains. The full standalone
/// module above remains available to the compiler host and direct ES imports.
pub fn selected(imports: &std::collections::BTreeSet<&str>) -> String {
    let template = include_str!("compute.mjs").replace("\r\n", "\n");
    let (prefix, rest) = template
        .split_once("export const COMPUTE_CAPABILITIES = [")
        .unwrap();
    let (names, body) = rest.split_once("];").unwrap();
    let names: Vec<_> = names
        .split(',')
        .map(|s| s.trim().trim_matches('"'))
        .filter(|name| imports.contains(name))
        .collect();
    let declaration = format!("const COMPUTE_CAPABILITIES = {names:?};\n");
    if names.is_empty() {
        return declaration;
    }
    let has = |name: &str| names.contains(&name);
    let mut source = format!("{prefix}{declaration}{body}");
    // Remove the unused adapters before inlining their dependencies.
    use super::portable::omit;
    if !has("regex") {
        omit(&mut source, "  const regexOps =", "  const bridge =");
        omit(
            &mut source,
            "  function regexCall(",
            "  function cryptoCall(",
        );
    }
    if !has("crypto") {
        let end = if has("regex") {
            "  const regexOps ="
        } else {
            "  const bridge ="
        };
        omit(&mut source, "  const cryptoOps =", end);
        omit(
            &mut source,
            "  function cryptoCall(",
            "  function compressCall(",
        );
    }
    if !has("compress") {
        omit(&mut source, "  function compressCall(", "  function run(");
    }
    let mut factories = String::new();
    if has("regex") {
        factories.push_str("const regex = createRegexHost(bridge);");
    }
    if has("crypto") {
        factories.push_str("const crypto = createCryptoHost(bridge);");
    }
    source = source.replace(
        "const regex = createRegexHost(bridge), crypto = createCryptoHost(bridge);",
        &factories,
    );
    if !has("exact") {
        let start = source.find("  return { run, exactInteger").unwrap();
        let end = start + source[start..].find(';').unwrap();
        source.replace_range(start..end, "  return { run }");
        omit(
            &mut source,
            "// ADR 0440. A non-null",
            "/** The import object",
        );
        omit(&mut source, "    ...(capability === \"exact\"", "\n");
    }
    // Derive the operation list from the template's owner map, so new
    // signatures in an existing domain are picked up automatically.
    let owners = source
        .split_once("const COMPUTE_OWNERS = {")
        .unwrap()
        .1
        .split_once("};")
        .unwrap()
        .0;
    let owners: Vec<_> = owners
        .split(',')
        .filter_map(|entry| {
            let (owner, domain) = entry.trim().split_once(": ")?;
            has(domain.trim_matches('"')).then_some(owner)
        })
        .collect();
    let start = source.find("const COMPUTE_TABLE = `").unwrap() + "const COMPUTE_TABLE = `".len();
    let end = start + source[start..].find('`').unwrap();
    let rows = source[start..end]
        .lines()
        .filter(|row| {
            row.split_once('.')
                .is_some_and(|(owner, _)| owners.contains(&owner))
        })
        .collect::<Vec<_>>()
        .join("\n");
    source.replace_range(start..end, &rows);
    inline(&source, has)
}

/// The packet handler with the operations of `Linear` alone, for Core JS.
/// `sparse` adds the direct sparse solvers. The file formats of `science`
/// would double the size of the program.
pub fn linear(sparse: bool) -> String {
    let mut source = include_str!("compute.mjs").replace("\r\n", "\n");
    let mut omit = |start, end| super::portable::omit(&mut source, start, end);
    omit("  // The names of the crypto host's", "  const ok =");
    omit("  function regexCall(", "  function run(");
    omit("      case \"regex\":", "      case \"science\":");
    if !sparse {
        omit(
            "        if (name.startsWith(\"sparse_\")",
            "        if (owner",
        );
    }
    omit("        if (name.startsWith(\"hdf5_\")", "      default:");
    omit("      default:", "    }\n  }\n  return { run");
    // The import of these names comes first in the file.
    let exact = source.find("  return { run, exactInteger").unwrap() + "  return { run".len();
    let end = exact + source[exact..].find(" };").unwrap();
    source.replace_range(exact..end, "");
    super::portable::omit(
        &mut source,
        "// ADR 0440. A non-null",
        "// The signatures of",
    );
    let start = source.find("const COMPUTE_TABLE = `").unwrap() + "const COMPUTE_TABLE = `".len();
    let end = start + source[start..].find('`').unwrap();
    let rows = source[start..end]
        .lines()
        .filter(|row| row.starts_with("Linear."))
        .collect::<Vec<_>>()
        .join("\n");
    source.replace_range(start..end, &rows);
    inline(&source, |name| {
        name == "linear" || sparse && name == "sparse"
    })
}

fn inline(template: &str, has: impl Fn(&str) -> bool) -> String {
    let mut modules = strip_esm_export(include_str!("values.mjs")).to_owned();
    if has("calendar") {
        modules += &tzdata::module();
    }
    // Hash and JOSE use digest, digest validates bytes, and raster and
    // scientific file formats and the time zones use the compression
    // primitives.
    let digest = has("digest") || has("crypto");
    let science = has("science");
    for (needed, script) in [
        (has("exact"), include_str!("../javascript/exact.mjs")),
        (has("calendar"), include_str!("../javascript/calendar.mjs")),
        (digest, include_str!("../javascript/digest.mjs")),
        (
            digest || has("encoding"),
            include_str!("../javascript/bytes.mjs"),
        ),
        (has("random"), include_str!("../javascript/random.mjs")),
        (
            has("compress") || has("raster") || science || has("calendar"),
            include_str!("../javascript/compress.mjs"),
        ),
        (has("crypto"), include_str!("jose.mjs")),
        (has("compress"), include_str!("zstd.mjs")),
        (has("raster"), include_str!("raster.mjs")),
        (
            science || has("linear"),
            include_str!("../javascript/science.mjs"),
        ),
        (
            science || has("linear"),
            include_str!("../javascript/linalg.mjs"),
        ),
        (
            science || has("sparse"),
            include_str!("../javascript/sparse.mjs"),
        ),
        (science, include_str!("safetensors.mjs")),
        (science, include_str!("science.mjs")),
        (science, include_str!("hdf5.mjs")),
    ] {
        if needed {
            modules += strip_esm_export(script);
        }
    }
    // Match the marker on both LF and CRLF checkouts. Only the regular
    // expression and cryptography hosts, math kernel and JSON reader stay imports.
    let mut source = String::new();
    for line in template.lines() {
        if line == "  //@modules" {
            source.push_str(&modules);
        } else if !line.starts_with("import ")
            || line.contains("Host }")
            || line.contains("fmHypot }")
            || line.contains("JsonTapeReader }")
        {
            source.push_str(line);
            source.push('\n');
        }
    }
    source
}

#[test]
fn compute_helpers_are_inlined_once_with_either_line_ending() {
    let lf = include_str!("compute.mjs").replace("\r\n", "\n");
    let expected = bundle(&lf);
    assert_eq!(expected.matches("function exactInteger(").count(), 1);
    assert!(!expected.contains("//@modules"));
    assert!(bundle(&lf.replace('\n', "\r\n")) == expected);
}

/// `tzdata.mjs`, which only a direct import of `host.mjs` reads: a checked-in
/// copy of the data that `module` embeds (test `time_zone_data`).
pub fn time_zones() -> String {
    format!(
        "// Generated by `SHIKI_BLESS=1 cargo test -p shiki-cli --test wasm_compute time_zone_data`.\n{}\nexport {{ TZ_DATA_BLOB }};\n",
        tzdata::module()
    )
}

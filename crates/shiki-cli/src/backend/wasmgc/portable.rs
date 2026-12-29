//! Guest-specific portable WasmGC host for both frontend routes.
use super::{compute, formats_module, inline_esm_helper, strip_esm_export, strip_relative_imports};

/// Bundle only the implementations reachable from this guest. Permissions
/// remain runtime gates. In particular a grant cannot add a guest import.
pub fn portable_host(bytes: &[u8]) -> Result<String, wasmparser::BinaryReaderError> {
    let mut modules = std::collections::BTreeSet::new();
    let mut math = false;
    for part in wasmparser::Parser::new(0).parse_all(bytes) {
        if let wasmparser::Payload::ImportSection(section) = part? {
            for import in section.into_imports() {
                let import = import?;
                math |= import.module == "shiki:host" && import.name == "math";
                if let Some(name) = import.module.strip_prefix("shiki:") {
                    modules.insert(name);
                }
            }
            break;
        }
    }
    let has = |name: &str| modules.contains(name);
    let mut out = String::new();
    let mut host = strip_relative_imports(include_str!("host.mjs"));
    if math || has("science") {
        out.push_str(strip_esm_export(include_str!("../javascript/fmath.mjs")));
    }
    // Properties and case conversions use the same host.math import.
    if !math {
        omit(
            &mut host,
            "// Packed change points",
            "function monotonicMillis()",
        );
        omit(
            &mut host,
            "  function parseF64(",
            "  // Shared bridge object",
        );
        omit(&mut host, "    math(op, a, b) {", "    take(i) {");
    }
    // Clock reads and timer waits share the monotonic time source.
    if !has("clock") {
        omit(
            &mut host,
            "// ADR 0432. Split",
            "// There is at most one live timer",
        );
        omit(&mut host, "  if (permissions.clock === true)", "\n");
        if !has("async") {
            omit(
                &mut host,
                "function monotonicMillis()",
                "// There is at most one live timer",
            );
        }
    }
    if !has("async") {
        omit(
            &mut host,
            "// There is at most one live timer",
            "// One request fits Web Crypto",
        );
        omit(
            &mut host,
            "  function timerDelay(",
            "  if (permissions.json)",
        );
        // With no suspension import the driver always returns on the first poll.
        let start = host.find("        let next = \"start\";").unwrap();
        let end = host[start..].find("      } finally").unwrap() + start;
        host.replace_range(start..end, "        options.signal?.throwIfAborted();\n        entering = \"start\";\n        return boundExports.main();\n");
    }
    // The public async fetch handler can also serve a second guest with
    // an explicit entropy grant (tests/wasmgc/deploy.mjs).
    if !has("entropy") && !has("async") {
        omit(
            &mut host,
            "// One request fits Web Crypto",
            "export function createHost(",
        );
        omit(&mut host, "  if (permissions.entropy === true)", "\n");
    }
    if has("json") || has("science") {
        out.push_str(&inline_esm_helper(include_str!("json.mjs")));
    }
    if has("regex") {
        out.push_str(strip_esm_export(include_str!("../javascript/regex.mjs")));
        out.push_str(&inline_esm_helper(include_str!("regex.mjs")));
    }
    if has("crypto") {
        out.push_str(&inline_esm_helper(include_str!("crypto.mjs")));
    }
    out.push_str(&inline_esm_helper(&compute::selected(&modules)));
    if has("unicode") {
        out.push_str(strip_esm_export(include_str!(
            "../javascript/normalization.mjs"
        )));
        if !has("formats") {
            let src = include_str!("formats.mjs");
            out.push_str(&inline_esm_helper(
                &src[src.find("export function createPacketHost(").unwrap()..],
            ));
        }
    }
    if has("formats") {
        out.push_str(&formats_module());
    }
    // prepareHost grants synchronous domains by default. Omit their
    // factories too, even if the caller explicitly grants unused domains.
    for name in ["json", "regex", "crypto", "unicode", "formats"] {
        if !has(name) {
            let start = format!("  if (permissions.{name}) imports[");
            let end = if name == "unicode" {
                "\n  if (permissions.formats)"
            } else {
                "\n"
            };
            omit(&mut host, &start, end);
        }
    }
    out.push_str(&host);
    Ok(out)
}

/// These boundaries belong to checked-in host templates, never guest text.
pub(super) fn omit(source: &mut String, from: &str, until: &str) {
    let start = source.find(from).expect("host section start");
    let end = start + source[start..].find(until).expect("host section end");
    source.replace_range(start..end, "");
}

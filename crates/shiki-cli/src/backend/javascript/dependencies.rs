//! Optional JS adapters shared by both Core emitters and the legacy oracle.
//! Inspect actual tokens of emitted bodies, never the Shiki source or words
//! inside a JS literal. Then shake each selected file at declaration level.
use super::super::strip_esm_export;
use super::lex::{Kind, Lexer};
use std::collections::HashSet;

pub(super) fn library(base: &str, program: &str) -> (String, &'static str) {
    let mut calls = HashSet::new();
    let mut previous = "";
    // The operation names for codecs and calendars are literal arguments.
    // Track delimiters so an unrelated user string cannot select a format
    // or pull the time zone database into an otherwise date-only program.
    let mut stack = Vec::new();
    let mut zones = false;
    for (kind, token) in Lexer::new(program) {
        match kind {
            Kind::Code => {
                calls.insert(token);
                match token {
                    "(" | "[" | "{" => stack.push((previous, 0)),
                    ")" | "]" | "}" => {
                        stack.pop();
                    }
                    "," => {
                        if let Some((_, argument)) = stack.last_mut() {
                            *argument += 1;
                        }
                    }
                    _ => {}
                }
                previous = token;
            }
            Kind::Literal => {
                let text = token.trim_matches(['"', '\'']);
                match stack.last().copied() {
                    Some(("calendarOp", 0)) => {
                        zones |= !matches!(text, "Calendar.date" | "Calendar.parse")
                    }
                    Some(("dataCodec", 2)) => {
                        if text.starts_with("Toml.") {
                            calls.insert("Toml");
                        }
                        if text.starts_with("Yaml.") {
                            calls.insert("Yaml");
                        }
                    }
                    Some(("record", 0)) if text.contains("exact::") => {
                        calls.insert("exactOp");
                    }
                    _ => {}
                }
                previous = "";
            }
            _ => {}
        }
    }
    let mut out = base.to_owned();
    if calls.contains("hostTask") || calls.contains("handleHost") {
        calls.insert("runHost");
    }
    if ["runHost", "digestOp", "normalizeText", "floatBytes"]
        .iter()
        .any(|op| calls.contains(op))
    {
        calls.insert("byteMethod");
    }
    if ["guarded", "updateCell", "lockTask"]
        .iter()
        .any(|op| calls.contains(op))
    {
        calls.insert("channelTask");
    }
    if calls.contains("dbTask") {
        calls.insert("dataCodec");
    }
    if calls.contains("dataCodec") && !base.contains("function codecNamedShape(") {
        out.push_str("function codecNamedShape() {}\n");
    }
    // The JSON reader of `wasm-gc` has a name in common with serde.mjs.
    if calls.contains("safetensorsOp") {
        out.push_str("const safetensorsOp = (() => {\n");
        out.push_str(&super::super::inline_esm_helper(include_str!(
            "../wasmgc/json.mjs"
        )));
        out.push_str(strip_esm_export(include_str!("../wasmgc/safetensors.mjs")));
        out.push_str("return safetensorsOp;\n})();\n");
    }
    let compress = strip_esm_export(include_str!("compress.mjs"));
    let science = strip_esm_export(include_str!("../wasmgc/science.mjs"));
    let raster = strip_esm_export(include_str!("../wasmgc/raster.mjs"));
    let linalg = strip_esm_export(include_str!("linalg.mjs"));
    // The runtime files of ADR 0178-0180 come with their first caller.
    let mut added = HashSet::new();
    for (call, file) in [
        ("localInference", include_str!("inference.mjs")),
        ("randomOp", strip_esm_export(include_str!("random.mjs"))),
        ("byteMethod", strip_esm_export(include_str!("bytes.mjs"))),
        ("runHost", include_str!("host.mjs")),
        ("channelTask", include_str!("sync.mjs")),
        ("dbTask", include_str!("db.mjs")),
        ("dataCodec", include_str!("codec.mjs")),
        ("exactOp", strip_esm_export(include_str!("exact.mjs"))),
        ("cryptoOp", include_str!("crypto.mjs")),
        ("Toml", include_str!("formats.mjs")),
        ("Yaml", include_str!("formats.mjs")),
        ("Toml", strip_esm_export(include_str!("documents.mjs"))),
        ("Yaml", strip_esm_export(include_str!("documents.mjs"))),
        ("Yaml", strip_esm_export(include_str!("yamlread.mjs"))),
        ("calendarOp", strip_esm_export(include_str!("calendar.mjs"))),
        ("regexOp", strip_esm_export(include_str!("regex.mjs"))),
        ("serdeParseJson", include_str!("serde.mjs")),
        ("digestOp", strip_esm_export(include_str!("digest.mjs"))),
        ("tensorFactor", linalg),
        ("linearOp", linalg),
        ("sparseOp", linalg),
        ("sparseOp", strip_esm_export(include_str!("sparse.mjs"))),
        ("compressOp", compress),
        ("sharedOp", include_str!("shared.mjs")),
        ("zstdOp", compress),
        (
            "zstdOp",
            strip_esm_export(include_str!("../wasmgc/zstd.mjs")),
        ),
        ("scienceOp", compress),
        ("scienceOp", science),
        ("hdf5Op", compress),
        ("hdf5Op", science),
        (
            "hdf5Op",
            strip_esm_export(include_str!("../wasmgc/hdf5.mjs")),
        ),
        ("parquetOp", compress),
        ("parquetOp", science),
        ("parquetOp", include_str!("parquet.mjs")),
        ("rasterOp", compress),
        ("rasterOp", raster),
        ("pixelOp", compress),
        ("pixelOp", raster),
        ("pixelOp", include_str!("pixels.mjs")),
    ] {
        if calls.contains(call) && added.insert(file) {
            out.push_str(file);
        }
    }
    if zones {
        if added.insert(compress) {
            out.push_str(compress);
        }
        out.push_str(&super::super::tzdata::module());
    }
    // This module installs replacements, including for the codec functions.
    // Keep its top-level assignments together, after the runtime they wrap.
    let tracked = if calls.contains("differentiate") {
        include_str!("autodiff.mjs")
    } else {
        ""
    };
    (out, tracked)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapters_depend_on_calls_and_their_operation_arguments() {
        let source = r#"calendarOp("Calendar.date",[a],s);
dataCodec(ctx, {k:"array",t:"Text"}, "Json.encode", [a], s);
print("Calendar.format","Yaml.encode","std::exact::BigInt","differentiate","cryptoOp");"#;
        let (lib, tracked) = library("", source);
        assert!(tracked.is_empty());
        assert!(lib.contains("function dataCodec("));
        assert!(lib.contains("function calendarOp("));
        for unused in [
            "function exactOp(",
            "function cryptoOp(",
            "function fmtCharge(",
            "const TZ_DATA_BLOB =",
        ] {
            assert!(!lib.contains(unused), "{unused}");
        }
        let (lib, tracked) = library("", &source.replace("Json.encode", "Yaml.encode"));
        assert!(tracked.is_empty());
        assert!(lib.contains("function fmtCharge("));
    }

    #[test]
    fn tracked_and_scientific_adapters_are_optional() {
        for helper in [
            "localInference",
            "randomOp",
            "byteMethod",
            "dbTask",
            "regexOp",
            "serdeParseJson",
            "digestOp",
            "linearOp",
            "compressOp",
            "exactOp",
            "cryptoOp",
            "differentiate",
        ] {
            let (lib, tracked) = library("", &format!("{helper}(x);"));
            let definition = format!("function {helper}(");
            assert!(
                lib.contains(&definition) || tracked.contains(&definition),
                "{helper}"
            );
            let (lib, tracked) = library("", &format!(r#"print("{helper}");"#));
            assert!(lib.is_empty() && tracked.is_empty(), "{helper}");
        }
    }
}

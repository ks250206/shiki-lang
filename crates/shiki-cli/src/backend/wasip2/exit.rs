// ADR 0457. Select before validation. wit-component merges semver-compatible
// interfaces, so presenting both to the encoder loses the minimum version.
pub fn numeric(source: &str) -> String {
    source
        .replace(
            r#""wasi:cli/exit@0.2.0" "exit""#,
            r#""wasi:cli/exit@0.2.12" "exit-with-code""#,
        )
        .replace(
            "local.get 0 i32.const 0 i32.ne call $exit",
            "local.get 0 i32.const 1 local.get 0 i32.const 255 i32.le_u select call $exit",
        )
}

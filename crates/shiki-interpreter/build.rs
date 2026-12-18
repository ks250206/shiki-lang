fn main() {
    println!("cargo:rerun-if-changed=src/native_codegen/values.c");
    if !std::env::var("CARGO_CFG_TARGET_FAMILY")
        .unwrap_or_default()
        .split(',')
        .any(|f| f == "wasm")
    {
        cc::Build::new()
            .file("src/native_codegen/values.c")
            .define("SHIKI_JIT", None)
            .compile("shiki_values");
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let is_wasm = std::env::var("CARGO_CFG_TARGET_FAMILY")
        .unwrap_or_default()
        .split(',')
        .any(|f| f == "wasm");
    if !is_wasm {
        let path = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("values.c");
        std::fs::write(&path, shiki_rt::jit_source()).unwrap();
        cc::Build::new()
            .define(
                "SHIKI_EXPECTED_ABI",
                shiki_rt::SHIKI_RT_ABI_VERSION.to_string().as_str(),
            )
            .file(path)
            .compile("shiki_values");
    }
}

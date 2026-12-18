fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_FAMILY").as_deref() != Ok("wasm") {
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

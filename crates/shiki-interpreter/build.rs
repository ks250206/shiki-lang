fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let is_wasm = std::env::var("CARGO_CFG_TARGET_FAMILY")
        .unwrap_or_default()
        .split(',')
        .any(|f| f == "wasm");
    if !is_wasm {
        let path = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("values.c");
        std::fs::write(&path, shiki_rt::jit_source()).unwrap();
        // ADR 0310: the embedded AOT runtime has the same public symbols,
        // but a different frame/trap context. Give JIT helpers private names.
        let mut build = cc::Build::new();
        for suffix in [
            "version",
            "check_abi",
            "frame",
            "finish",
            "word",
            "value",
            "edge",
            "seq",
            "set_int",
        ] {
            build.define(
                &format!("shiki_rt_{suffix}"),
                format!("shiki_jit_rt_{suffix}").as_str(),
            );
        }
        build
            .define(
                "SHIKI_EXPECTED_ABI",
                shiki_rt::SHIKI_RT_ABI_VERSION.to_string().as_str(),
            )
            .file(path)
            .compile("shiki_values");
    }
}

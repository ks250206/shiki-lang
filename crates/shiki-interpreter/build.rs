fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let is_wasm = std::env::var("CARGO_CFG_TARGET_FAMILY")
        .unwrap_or_default()
        .split(',')
        .any(|f| f == "wasm");
    if !is_wasm {
        // Track both JIT and native runtime sources, including optional workers.
        for file in [
            "shiki_rt.h",
            "memory.c",
            "utf8.c",
            "math.c",
            "numbers.c",
            "io.c",
            "values.c",
            "maps.c",
            "dense.c",
            "collections.c",
            "simd.c",
            "columnar.c",
            "sequence.c",
            "startup.c",
            "parallel.c",
            "jobs.c",
        ] {
            println!("cargo:rerun-if-changed=../shiki-rt/c/{file}");
        }
        let path = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("values.c");
        // Use the runtime's existing packet operations with private JIT
        // callbacks. An embedded native program may link the public names.
        let packet = r#"
extern U shiki_jit_packet(const unsigned char *, size_t, ProviderBuffer *);
static U shiki_provider_v1_packet(const unsigned char *p, size_t n, ProviderBuffer *out) {
    return shiki_jit_packet(p, n, out);
}
"#;
        std::fs::write(&path, format!("{}{packet}", shiki_rt::jit_source())).unwrap();
        // ADR 0310: the embedded AOT runtime has the same public symbols,
        // but a different frame/trap context. Give JIT helpers private names.
        let mut build = cc::Build::new();
        build
            .define("SHIKI_PROVIDERS", "1")
            .define("shiki_provider_v1_free", "shiki_jit_packet_free");
        // `jit/symbols.rs` checks that this list has every helper.
        for suffix in [
            "version",
            "check_abi",
            "effect",
            "retain",
            "release",
            "frame",
            "finish",
            "word",
            "value",
            "project",
            "detach",
            "field",
            "index",
            "text_eq",
            "edge",
            "seq",
            "set_int",
            "simd",
            "heap",
            "parallel",
        ] {
            build.define(
                &format!("shiki_rt_{suffix}"),
                format!("shiki_jit_rt_{suffix}").as_str(),
            );
        }
        // ADR 0328: `a * b + c` lanes round twice on every target.
        build.flag_if_supported("-ffp-contract=off");
        build
            .define(
                "SHIKI_EXPECTED_ABI",
                shiki_rt::SHIKI_RT_ABI_VERSION.to_string().as_str(),
            )
            .file(&path)
            .compile("shiki_values");
        // ADR 0376. Child processes start and end as in native programs.
        let path = path.with_file_name("jobs.c");
        std::fs::write(&path, shiki_rt::io::jobs_source()).unwrap();
        cc::Build::new().file(path).compile("shiki_jobs");
    }
}

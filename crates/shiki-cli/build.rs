fn main() {
    // Assemble the adapter once when building the host CLI. wit-component
    // eliminates the unused exit import along with other unused functions.
    if std::env::var("CARGO_CFG_TARGET_FAMILY").as_deref() != Ok("wasm") {
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        println!("cargo:rerun-if-changed=src/backend/wasip2/adapter.wat");
        let source = include_str!("src/backend/wasip2/adapter.wat");
        let export = r#"(export "proc_exit" (func $exit-status))"#;
        assert!(source.contains(export), "missing WASI command exit export");
        for (name, exit) in [("command", "$exit-status"), ("run", "$exit-code")] {
            let wat = source.replace(export, &format!(r#"(export "proc_exit" (func {exit}))"#));
            let wasm = wat::parse_str(wat).expect("invalid WASI command adapter");
            std::fs::write(out.join(format!("{name}.wasm")), wasm).unwrap();
        }
    }
    println!("cargo:rerun-if-env-changed=SHIKI_PROVIDERS_DIR");
    println!("cargo:rustc-check-cfg=cfg(shiki_providers)");
    if let Some(dir) = std::env::var_os("SHIKI_PROVIDERS_DIR") {
        let dir = std::path::absolute(dir).unwrap();
        let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
        let archive = |name: &str| {
            dir.join("release").join(if msvc {
                format!("{name}.lib")
            } else {
                format!("lib{name}.a")
            })
        };
        for (key, file) in [
            ("RUNNER", dir.join("wasm32-wasip1/release/shiki.wasm")),
            ("NATIVE", archive("shiki_providers")),
            ("HOST", archive("shiki_host_providers")),
            (
                "WASI",
                dir.join("wasm32-wasip1/release/shiki_providers.wasm"),
            ),
        ] {
            println!("cargo:rerun-if-changed={}", file.display());
            println!("cargo:rustc-env=SHIKI_PROVIDER_{key}={}", file.display());
        }
        println!("cargo:rustc-cfg=shiki_providers");
    }
    println!("cargo:rustc-check-cfg=cfg(shiki_embedded_stage2)");
    println!("cargo:rerun-if-env-changed=SHIKI_STAGE2_DIR");
    if let Some(dir) = std::env::var_os("SHIKI_STAGE2_DIR") {
        let dir = std::path::absolute(dir).unwrap();
        for name in ["compiler_host.c", "runtime.c", "program.o"] {
            println!("cargo:rerun-if-changed={}", dir.join(name).display());
        }
        // compiler_host.c includes runtime.c with the bootstrap number hooks.
        let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
        let mut build = cc::Build::new();
        if !msvc {
            build.std("c11");
        }
        build
            .cargo_metadata(false)
            .warnings(false)
            .define("NDEBUG", None)
            .define("SHIKI_EXPECTED_ABI", "3")
            .define("SHIKI_EMBEDDED_STAGE2", None)
            .file(dir.join("compiler_host.c"))
            .compile("stage2");
        let archive = if msvc { "stage2.lib" } else { "libstage2.a" };
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        let mut program = dir.join("program.o");
        if msvc {
            // Preserve the capture's portable filename, but give link.exe a native object path.
            let obj = out.join("stage2_program.obj");
            std::fs::copy(program, &obj).expect("copy Stage 2 object for MSVC");
            program = obj;
        }
        for path in [program, out.join(archive)] {
            println!("cargo:rustc-link-arg-bin=shiki={}", path.display());
        }
        println!("cargo:rustc-cfg=shiki_embedded_stage2");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!(
            "cargo:rustc-cdylib-link-arg=-Wl,-install_name,@loader_path/libshiki_compiler.dylib"
        );
    }
    println!(
        "cargo:rustc-env=SHIKI_TARGET={}",
        std::env::var("TARGET").unwrap()
    );
}

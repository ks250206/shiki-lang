fn main() {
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

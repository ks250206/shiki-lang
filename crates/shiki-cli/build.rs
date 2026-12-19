fn main() {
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

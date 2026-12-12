fn main() {
    println!(
        "cargo:rustc-env=SHIKI_TARGET={}",
        std::env::var("TARGET").unwrap()
    );
}

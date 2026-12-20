//! Compiler bridge paths for selfhost_determinism.py capture.
#[path = "library.rs"]
mod library;
pub use library::library;

pub fn compiler_host() -> std::path::PathBuf {
    // MSVC links the import library, but the runtime and digest use the DLL.
    let mut host = library().to_owned();
    if cfg!(target_env = "msvc") {
        host.set_extension("dll.lib");
    }
    host
}

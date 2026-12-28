//! The WASI emitter of Stage 0 (#878). A source build interprets
//! compiler/main.shiki for each module, which takes about a hundred times as
//! long as the compiled emitter of Stage 2. A test of the front end or of the
//! generated code uses the compiled one. Each file that does so also has a
//! smoke test which interprets the emitter and expects the same bytes.
use std::{ffi::OsString, process::Command};

/// A prebuilt Stage 2 of this source tree. An embedded one needs no path.
pub fn stage2() -> Option<OsString> {
    std::env::var_os("SHIKI_TEST_STAGE2").or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"))
}

/// Emit with Stage 2 when it is available. The front end stays Stage 0. A
/// failure of this emitter is final: the CLI tries no other one.
///
/// Every other run removes the variable, on the interpreter too. An f-string
/// of an imported module goes through the emitter, and a reference must not
/// depend on Stage 2.
pub fn compiled(command: &mut Command) {
    match stage2() {
        Some(stage) => command.env("SHIKI_TEST_EMITTER", stage),
        None => command.env_remove("SHIKI_TEST_EMITTER"),
    };
}

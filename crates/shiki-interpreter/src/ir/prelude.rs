//! The WasmGC prelude (ADR 0288): collections, iterators and the methods
//! of builtin types, written in Shiki over the Core subset and its
//! intrinsics. `shiki run` and `shiki build` link it as the hidden module
//! [`MODULE`] for `--target wasm-gc` only; lowering then resolves builtin
//! types and methods to its declarations by name, and without it they stay
//! unsupported, so every other target and pipeline is unchanged.

/// The module path the CLI links the prelude as.
pub const MODULE: &str = "std.wasmgc_prelude";

/// The prefix of the prelude's linked declaration names.
pub const PATH: &str = "std::wasmgc_prelude";

/// The prelude source.
pub const SOURCE: &str = include_str!("prelude.shiki");

/// The linked name of prelude function `f`.
pub fn function(f: &str) -> String {
    format!("{PATH}::{f}")
}

/// The linked name of the prelude struct standing for builtin type `t`
/// (`Map` is `WgMap`).
pub fn name(t: &str) -> String {
    format!("{PATH}::Wg{t}")
}

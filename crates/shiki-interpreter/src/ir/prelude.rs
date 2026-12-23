//! The Core prelude (ADR 0288). The hidden module supplies collections,
//! iterators and builtin methods. ADR 0327 also links its small array
//! kernel subset independently for the Stage 0 Core backends.

/// The module path the CLI links the prelude as.
pub const MODULE: &str = "std.wasmgc_prelude";

/// The prefix of the prelude's linked declaration names.
pub const PATH: &str = "std::wasmgc_prelude";

/// The prelude source.
pub const SOURCE: &str = concat!(
    include_str!("prelude.shiki"),
    "\n",
    include_str!("parallel.shiki")
);

/// The prelude for Wasm, where one replacement makes at most 1 MiB. The two
/// spellings have the same length, so positions do not move. The compiler
/// does the same in `wasmgc.limited`.
pub fn wasm_source() -> String {
    SOURCE.replacen(
        "fn text_limit() -> Int { 16777216 }",
        "fn text_limit() -> Int { 1048576  }",
        1,
    )
}

/// The host needs only the parallel functions for ordinary Core programs.
pub const PARALLEL: &str = concat!(
    "module std.wasmgc_prelude\n",
    include_str!("parallel.shiki")
);

/// The linked name of prelude function `f`.
pub fn function(f: &str) -> String {
    format!("{PATH}::{f}")
}

/// The linked name of the prelude struct standing for builtin type `t`
/// (`Map` is `WgMap`).
pub fn name(t: &str) -> String {
    format!("{PATH}::Wg{t}")
}

/// Shared functions for the numeric method bridge (ADR 0343).
pub const COMPLEX: &str = include_str!("complex.shiki");

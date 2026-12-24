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

/// The prelude as the frozen seed lowers it. The seed has no effect rows, and
/// it runs programs with effectful callbacks in the evaluator. Blanks keep the
/// byte offsets of trap sites equal to those of `SOURCE`.
pub fn stage0() -> &'static str {
    const ROW: &str = "effects { | e }";
    static TEXT: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(|| SOURCE.replace(ROW, &" ".repeat(ROW.len())));
    &TEXT
}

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

/// `stage0()` with the Wasm text limit for Stage 0 Wasm builds.
pub fn stage0_wasm() -> String {
    stage0().replacen(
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

/// Basic operations for native programs (#657). Linked after [`SOURCE`]
/// and [`COMPLEX`] by the self-hosted frontend only.
pub const BASIC: &str = include_str!("basic.shiki");

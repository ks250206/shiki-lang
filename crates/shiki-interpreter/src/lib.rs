//! Shiki reference implementation. Execution is only exposed on checked programs.
mod check;
mod coverage;
mod eval;
mod operations;
mod types;

pub use check::{Checked, check};
pub use types::Ty;
mod science;
mod value;
pub use eval::Session;

#[cfg(not(target_family = "wasm"))]
mod backend;

//! Shiki reference implementation. Execution is only exposed on checked programs.
mod check;
mod coverage;
mod eval;
mod types;

pub use check::{Checked, check};
pub use types::Ty;
mod value;
pub use eval::Session;

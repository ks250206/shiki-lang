//! Direct WasmGC backend (ADRs 0279, 0283, 0288, and 0290).
mod emit;
mod types;
pub use emit::{EmitOptions, emit, emit_with_options};
pub use types::TypeTable;

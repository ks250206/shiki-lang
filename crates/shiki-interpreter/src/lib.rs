//! Shiki reference implementation. Execution is only exposed on checked programs.
mod affine;
mod array;
mod autodiff;
mod basics;
mod bulk;
mod check;
mod cli;
mod codec;
mod coverage;
mod cursor;
mod eval;
mod fmath;
#[cfg(not(target_family = "wasm"))]
pub mod gc;
#[cfg(not(target_family = "wasm"))]
mod host;
pub mod kernel;
mod schema;
mod testing;
#[cfg(not(target_family = "wasm"))]
pub use testing::Probes;
pub use testing::TestCase;
mod standard;
#[cfg(not(target_family = "wasm"))]
pub use host::{Policy, wit::wit_bindings};
pub use standard::plot::render_plot_json;
#[cfg(target_family = "wasm")]
#[derive(Default)]
pub struct Policy;
mod hooks;
pub use hooks::is_hook;
mod operations;
#[cfg(target_family = "wasm")]
mod portable;
mod queue;
mod soa;
#[cfg(target_family = "wasm")]
pub use portable::poll_playground;
pub mod prelude;
pub use types::{PRELUDE_TYPES, PRELUDE_VALUES};
mod types;
mod uniqueness;
pub use uniqueness::{CopyNote, CopyReason};

pub use check::{Checked, Hole, check, diagnostics, inspect};
pub use types::{Markers, Ty, fixed_operator};
mod graph;
mod linear;
mod science;
mod tensor;
mod value;
pub use eval::{
    CacheStats, Cell, MAX_CELLS, Notebook, NotebookOptions, Session, TestOptions, Widget,
    WidgetInput,
};
#[cfg(not(target_family = "wasm"))]
pub use eval::{CliOutcome, Debugger, FunctionStats};

#[cfg(not(target_family = "wasm"))]
mod backend;
#[cfg(not(target_family = "wasm"))]
pub use backend::source_table;

pub const ABI_VERSION: u32 = 3;

/// Calls that may be active at once before `SHK-R005` (ADR 0117). The
/// evaluator grows its stack on the heap; the browser build keeps the
/// smaller limit its fixed WebAssembly stack allows.
#[cfg(not(target_family = "wasm"))]
pub const CALL_DEPTH_LIMIT: usize = 10_000;
#[cfg(target_family = "wasm")]
pub const CALL_DEPTH_LIMIT: usize = 512;
pub use value::VALUE_DEPTH_LIMIT;

#[cfg(all(feature = "gpu", not(target_family = "wasm")))]
pub mod gpu;

#[cfg(not(target_family = "wasm"))]
pub fn kernel_error(seed: u64) -> Result<f64, String> {
    use science::Data;
    use shiki_syntax::{Dtype, Numeric, Span};
    use value::Value;
    let mut state = seed;
    let mut tensor = || Data {
        nodes: None,
        spec: Numeric::Tensor(Dtype::F32, vec![1027]),
        values: (0..1027)
            .map(|_| {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                f64::from(((state >> 32) as u32 as f32) / (u32::MAX as f32) * 2.0 - 1.0)
            })
            .collect(),
    };
    let (a, b) = (tensor(), tensor());
    let mut max = 0_f64;
    for op in ["+", "-", "*"] {
        let Value::Data(out) = a.binary(op, &b, Span::default()).map_err(|d| d.message)? else {
            unreachable!()
        };
        if out.values.len() != a.values.len() {
            return Err("invalid kernel output length".into());
        }
        for ((&x, &y), &got) in a.values.iter().zip(&b.values).zip(&out.values) {
            let (x, y) = (x as f32, y as f32);
            let reference = match op {
                "+" => x + y,
                "-" => x - y,
                _ => x * y,
            };
            let error = (got - f64::from(reference)).abs();
            if !error.is_finite() {
                return Err("non-finite kernel result".into());
            }
            max = max.max(error);
        }
    }
    Ok(max)
}

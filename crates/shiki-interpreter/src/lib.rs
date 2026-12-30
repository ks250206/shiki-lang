//! Shiki reference implementation. Execution is only exposed on checked programs.
// GPU-backed numeric buffers participate in Send/Sync checks for scoped workers.
#![recursion_limit = "256"]
mod affine;
mod array;
mod autodiff;
mod basics;
pub mod bigint_keys;
mod bulk;
pub mod c_import;
mod check;
mod task_lowering;
pub use c_import::is_c_import;
pub use task_lowering::prepare_host;
/// Operations bound by a task handler, in callback argument order.
pub fn host_operations(name: &str) -> Option<&'static [&'static str]> {
    check::effects::substitutions(name)
}

mod cli;
mod codec;
mod columnar;
pub mod comptime_closures;
mod coverage;
mod cursor;
mod eval;
mod extra_std;
pub use extra_std::{
    EXTRA_STANDARD_MODULES, all_standard_modules, standard_extension, standard_module,
    with_standard_module,
};

/// The Stage 0 adapter wraps a trace in an identity block with a fresh
/// label binding. The tail can have any type, including an affine type.
pub fn debug_block(
    kind: &shiki_syntax::ExprKind,
) -> Option<(&shiki_syntax::Expr, Option<&shiki_syntax::Expr>)> {
    use shiki_syntax::{ExprKind, Literal, Statement};
    let ExprKind::Block(ss, tail) = kind else {
        return None;
    };
    let [Statement::Let { name, value, .. }] = ss.as_slice() else {
        return None;
    };
    let id = name.text.strip_prefix("__shiki_dbg_v")?;
    (id.len() == 16
        && id.bytes().all(|b| b.is_ascii_hexdigit())
        && matches!(value.kind, ExprKind::Lit(Literal::String(_))))
    .then_some((value, tail.as_deref()))
}
mod fmath;
#[cfg(not(target_family = "wasm"))]
pub mod gc;
#[cfg(not(target_family = "wasm"))]
mod host;
pub mod ir;
pub mod wasmgc;
pub use ir::Unsupported;
pub mod kernel;
pub mod native_abi;
#[cfg(not(target_family = "wasm"))]
pub mod native_codegen;
mod schema;
mod testing;
#[cfg(not(target_family = "wasm"))]
pub use testing::Probes;
pub use testing::TestCase;
mod standard;
#[cfg(not(target_family = "wasm"))]
pub use host::{
    Policy, Statements, approve_statement, https_key,
    wit::{wit_bindings, wit_bindings_from},
};
pub use standard::{compress::deflate, plot::render_plot_json};
#[cfg(target_family = "wasm")]
#[derive(Default)]
pub struct Policy;
mod hooks;
pub use hooks::{is_hook, qualified as is_qualified};
pub use schema::Boundary;
mod atomic;
mod byte_storage;
pub mod bytes;
mod channels;
mod method_checks;
mod operations;
mod ownership;
mod parallel;
mod parallel_check;
// The unit tests of the cooperative scheduler also run on the host.
#[cfg(any(target_family = "wasm", test))]
#[cfg_attr(not(target_family = "wasm"), allow(dead_code, clippy::type_complexity))]
mod portable;
mod pubsub;
mod queue;
pub mod simd;
mod soa;
pub mod sync_api;
#[cfg(target_family = "wasm")]
pub use portable::poll_playground;
pub mod prelude;
pub use types::{PRELUDE_TYPES, PRELUDE_VALUES};
mod types;
mod uniqueness;
pub use uniqueness::{CopyNote, CopyReason};

pub use check::{Checked, Hole, handler_shape, worker_body};
pub use method_checks::explain_map_loops;
pub use parallel_check::{check, collect_diagnostics, diagnostics, inspect};
pub use types::{Markers, Ty, display_name};
mod graph;
mod linear;
#[cfg(not(target_family = "wasm"))]
mod locals;
mod science;
mod seed_hints;
mod tensor;
mod value;
mod views;
#[cfg(not(target_family = "wasm"))]
pub mod wgsl;
pub use eval::{
    Assemble, CacheStats, Cell, MAX_CELLS, Notebook, NotebookOptions, Session, SessionLoader,
    TestOptions, Widget, WidgetInput,
};
#[cfg(not(target_family = "wasm"))]
pub use eval::{CliOutcome, Debugger, FunctionStats, LoopProfile, LoopStats};
#[cfg(not(target_family = "wasm"))]
pub use locals::Locals;
#[cfg(not(target_family = "wasm"))]
pub use shiki_wit::wit_schema;

#[cfg(not(target_family = "wasm"))]
mod backend;
#[cfg(not(target_family = "wasm"))]
pub use backend::{BootstrapCrate, Lowered, runtime_library, source_table};

pub const ABI_VERSION: u32 = shiki_rt::SHIKI_RT_ABI_VERSION;

/// Calls that may be active at once before `SHK-R005` (ADR 0117). The
/// evaluator grows its stack on the heap; the browser build keeps the
/// smaller limit its fixed WebAssembly stack allows.
#[cfg(not(target_family = "wasm"))]
pub const CALL_DEPTH_LIMIT: usize = shiki_rt::memory::CALL_DEPTH_LIMIT;
#[cfg(target_family = "wasm")]
pub const CALL_DEPTH_LIMIT: usize = 512;
pub use value::VALUE_DEPTH_LIMIT;
#[cfg(not(target_family = "wasm"))]
const _: () = assert!(VALUE_DEPTH_LIMIT == shiki_rt::memory::VALUE_DEPTH_LIMIT);

/// Stack that the evaluator keeps free below every step (ADR 0159). A
/// step that finds less starts a fresh heap segment of twice this size.
/// It covers the deepest drop of a value (`VALUE_DEPTH_LIMIT` levels),
/// which no code can interrupt to grow the stack, plus the builtin frames
/// between two checks. A chain of structs with an `Option` field takes
/// about 430 bytes a level to drop in a debug build (each struct holds
/// its fields in a map), over 40 MiB at the depth limit.
#[cfg(not(target_family = "wasm"))]
pub(crate) const STACK_RESERVE: usize = 64 << 20;
/// In WebAssembly (the Playground runs the interpreter in a 64 MiB linear
/// memory with an 8 MiB stack) a 64 MiB segment cannot be allocated, and the
/// call and value depth limits are lower there, so the evaluator keeps the
/// headroom it had before ADR 0159.
#[cfg(target_family = "wasm")]
pub(crate) const STACK_RESERVE: usize = 1 << 20;

/// Runs one evaluation step with at least `STACK_RESERVE` bytes of stack.
#[inline]
pub(crate) fn reserve_stack<R>(f: impl FnOnce() -> R) -> R {
    stacker::maybe_grow(STACK_RESERVE, 2 * STACK_RESERVE, f)
}

/// Runs `f`, one level of a recursion over a nested value (comparison,
/// hashing, display), on a fresh heap stack segment when the current one is
/// nearly full (ADR 0159). Values are up to `VALUE_DEPTH_LIMIT` deep and may
/// be visited at the bottom of a deep call recursion, where the evaluator
/// guarantees much less stack than such a walk needs in a debug build.
/// The native runtime keeps its headroom below the call depth check instead.
#[inline]
pub(crate) fn grow_stack<R>(f: impl FnOnce() -> R) -> R {
    stacker::maybe_grow(128 * 1024, 2 * 1024 * 1024, f)
}

#[cfg(all(feature = "gpu", not(target_family = "wasm")))]
pub mod gpu;

#[cfg(not(target_family = "wasm"))]
pub fn kernel_error(seed: u64) -> Result<f64, String> {
    use ir::intrinsic::Intrinsic;
    let mut state = seed;
    let mut tensor = || {
        (0..1027)
            .map(|_| {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                f64::from(((state >> 32) as u32 as f32) / (u32::MAX as f32) * 2.0 - 1.0)
            })
            .collect::<Vec<_>>()
    };
    let (a, b) = (tensor(), tensor());
    let mut max = 0_f64;
    for op in [
        Intrinsic::TensorAdd,
        Intrinsic::TensorSub,
        Intrinsic::TensorMul,
    ] {
        let out = ir::scientific::sample(op, &a, &b)?;
        if out.len() != a.len() {
            return Err("invalid kernel output length".into());
        }
        for ((&x, &y), &got) in a.iter().zip(&b).zip(&out) {
            let (x, y) = (x as f32, y as f32);
            let reference = match op {
                Intrinsic::TensorAdd => x + y,
                Intrinsic::TensorSub => x - y,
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

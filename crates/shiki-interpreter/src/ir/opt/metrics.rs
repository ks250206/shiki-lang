//! Deterministic Core IR metrics and before/after pass reports (ADR 0276, #476).
use super::OptPass;
use crate::ir::{
    FnId, Literal, Program, Unsupported, Verified, compile_with_config,
    core::{self, Behavior, TrapClass},
    dump_core,
};
use shiki_syntax::Fallible;

/// Structural and execution metrics for a Core IR program.
///
/// Structural fields (`block_count`, `instruction_count`, `block_param_count`,
/// `resource_alloc_ops`, `semantic_trap_ops`, `effectful_ops`, `dump_byte_len`)
/// depend only on the program's vectors and canonical text dump, so two
/// structurally equal programs always yield identical structural metrics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IrMetrics {
    pub block_count: usize,
    pub instruction_count: usize,
    pub block_param_count: usize,
    /// Instructions classified as `Behavior::MayTrap(TrapClass::Resource)`
    /// (`Record`, `Variant`, `Array`, `Push`, `Concat`, `Own`, `Environment`,
    /// `Closure`, `MakeDyn`).
    pub resource_alloc_ops: usize,
    /// Physical Core call instructions, excluding logical tail edges.
    pub call_ops: usize,
    /// Instructions classified as `Behavior::MayTrap(TrapClass::Semantic)`
    /// (`CheckedAdd`, `CheckedSub`, `CheckedMul`, `CheckedDiv`, `CheckedRem`,
    /// `CheckedNeg`, `Index`, `View`, `Update`, pure `Call`).
    pub semantic_trap_ops: usize,
    /// Instructions classified as `Behavior::Effectful`
    /// (`Perform`, effectful `Call`).
    pub effectful_ops: usize,
    /// Canonical `dump_core` size in UTF-8 bytes.
    pub dump_byte_len: usize,
    /// Phase 0 VM compilation + execution time in nanoseconds when measured
    /// via [`measure_compile_and_exec`], or `0` for structural-only collection.
    pub compile_and_exec_ns: u64,
}

/// Signed `after - before` difference between two [`IrMetrics`] snapshots.
/// Negative values indicate reductions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MetricsDelta {
    pub block_count: isize,
    pub instruction_count: isize,
    pub block_param_count: isize,
    pub resource_alloc_ops: isize,
    pub call_ops: isize,
    pub semantic_trap_ops: isize,
    pub effectful_ops: isize,
    pub dump_byte_len: isize,
    pub compile_and_exec_ns: i64,
}

/// Per-pass record inside an [`OptReport`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PassReport {
    pub pass: OptPass,
    pub enabled: bool,
    pub changed: bool,
    pub before: IrMetrics,
    pub after: IrMetrics,
    pub delta: MetricsDelta,
    pub pass_elapsed_ns: u64,
}

/// Whole-pipeline optimization report with initial/final snapshots and
/// per-pass deltas.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OptReport {
    pub before: IrMetrics,
    pub after: IrMetrics,
    pub total_delta: MetricsDelta,
    pub passes: Vec<PassReport>,
    pub bounds: super::bounds::BoundsReport,
}

/// Combined structural, execution-timing, and outcome comparison between an
/// unoptimized and optimized verified Core IR program on the Phase 0 VM.
#[derive(Debug)]
pub struct TimedComparison {
    pub report: OptReport,
    pub before_outcome: Fallible<Literal>,
    pub after_outcome: Fallible<Literal>,
}

impl IrMetrics {
    /// Collect deterministic structural metrics for `program`.
    pub fn collect(program: &Program<core::Function>) -> Self {
        let mut block_count = 0usize;
        let mut instruction_count = 0usize;
        let mut block_param_count = 0usize;
        let mut call_ops = 0;
        let mut resource_alloc_ops = 0usize;
        let mut semantic_trap_ops = 0usize;
        let mut effectful_ops = 0usize;

        for function in &program.functions {
            block_count += function.blocks.len();
            for block in &function.blocks {
                block_param_count += block.params.len();
                instruction_count += block.instructions.len();
                for inst in &block.instructions {
                    call_ops += usize::from(matches!(inst.op, core::Op::Call { .. }));
                    match inst.op.behavior() {
                        Behavior::Total => {}
                        Behavior::MayTrap(TrapClass::Resource) => resource_alloc_ops += 1,
                        Behavior::MayTrap(TrapClass::Semantic) => semantic_trap_ops += 1,
                        Behavior::Effectful => effectful_ops += 1,
                    }
                }
            }
        }

        let dump_byte_len = dump_core(program).len();
        Self {
            block_count,
            instruction_count,
            block_param_count,
            call_ops,
            resource_alloc_ops,
            semantic_trap_ops,
            effectful_ops,
            dump_byte_len,
            compile_and_exec_ns: 0,
        }
    }

    /// Compute signed `after - self` deltas across all metric fields.
    pub fn delta_to(&self, after: &Self) -> MetricsDelta {
        MetricsDelta {
            block_count: signed_usize_diff(self.block_count, after.block_count),
            instruction_count: signed_usize_diff(self.instruction_count, after.instruction_count),
            block_param_count: signed_usize_diff(self.block_param_count, after.block_param_count),
            call_ops: signed_usize_diff(self.call_ops, after.call_ops),
            resource_alloc_ops: signed_usize_diff(
                self.resource_alloc_ops,
                after.resource_alloc_ops,
            ),
            semantic_trap_ops: signed_usize_diff(self.semantic_trap_ops, after.semantic_trap_ops),
            effectful_ops: signed_usize_diff(self.effectful_ops, after.effectful_ops),
            dump_byte_len: signed_usize_diff(self.dump_byte_len, after.dump_byte_len),
            compile_and_exec_ns: signed_u64_diff(
                self.compile_and_exec_ns,
                after.compile_and_exec_ns,
            ),
        }
    }
}

impl OptReport {
    /// Return an updated report carrying measured Phase 0 VM
    /// `compile_and_exec_ns` values on `before`, `after`, and `total_delta`.
    pub fn with_compile_and_exec_ns(mut self, before_ns: u64, after_ns: u64) -> Self {
        self.before.compile_and_exec_ns = before_ns;
        self.after.compile_and_exec_ns = after_ns;
        self.total_delta = self.before.delta_to(&self.after);
        self
    }
}

/// Compile `verified` for the Phase 0 VM and execute `entry(args)`
/// `iterations.max(1)` times, returning `(metrics_with_timing, last_outcome)`.
pub fn measure_compile_and_exec(
    verified: &Verified<'_>,
    entry: FnId,
    args: &[Literal],
    iterations: usize,
) -> Result<(IrMetrics, Fallible<Literal>), Unsupported> {
    measure_with_config(
        verified,
        entry,
        args,
        iterations,
        &super::OptConfig::default(),
    )
}

fn measure_with_config(
    verified: &Verified<'_>,
    entry: FnId,
    args: &[Literal],
    iterations: usize,
    config: &super::OptConfig,
) -> Result<(IrMetrics, Fallible<Literal>), Unsupported> {
    let runs = iterations.max(1);
    let mut metrics = IrMetrics::collect(verified.program());
    let (elapsed_ns, outcome) = timed(|| -> Result<Fallible<Literal>, Unsupported> {
        let exe = compile_with_config(verified, config)?;
        let mut last = exe.call(entry, args);
        for _ in 1..runs {
            last = exe.call(entry, args);
        }
        Ok(last)
    });
    let outcome = outcome?;
    metrics.compile_and_exec_ns = elapsed_ns;
    Ok((metrics, outcome))
}

/// Measure Phase 0 VM compilation + execution time before and after
/// optimization, attaching `compile_and_exec_ns` to `report`.
pub fn compare_timed_execution(
    before_verified: &Verified<'_>,
    after_verified: &Verified<'_>,
    report: OptReport,
    entry: FnId,
    args: &[Literal],
    iterations: usize,
) -> Result<TimedComparison, Unsupported> {
    let (before_metrics, before_outcome) = measure_with_config(
        before_verified,
        entry,
        args,
        iterations,
        &super::OptConfig::none(),
    )?;
    let config = report
        .passes
        .iter()
        .fold(super::OptConfig::none(), |cfg, r| {
            cfg.set(r.pass, r.enabled)
        });
    let (after_metrics, after_outcome) =
        measure_with_config(after_verified, entry, args, iterations, &config)?;
    let report = report.with_compile_and_exec_ns(
        before_metrics.compile_and_exec_ns,
        after_metrics.compile_and_exec_ns,
    );
    Ok(TimedComparison {
        report,
        before_outcome,
        after_outcome,
    })
}

pub(super) fn timed<R>(f: impl FnOnce() -> R) -> (u64, R) {
    #[cfg(not(target_family = "wasm"))]
    {
        let start = std::time::Instant::now();
        let out = f();
        let nanos = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        (nanos, out)
    }
    #[cfg(target_family = "wasm")]
    {
        (0, f())
    }
}

fn signed_usize_diff(before: usize, after: usize) -> isize {
    let delta = i128::from(after as u64) - i128::from(before as u64);
    delta.clamp(i128::from(isize::MIN as i64), i128::from(isize::MAX as i64)) as isize
}

fn signed_u64_diff(before: u64, after: u64) -> i64 {
    let delta = i128::from(after) - i128::from(before);
    delta.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

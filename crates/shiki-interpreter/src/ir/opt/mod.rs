//! Core IR optimization pass manager, verifier-certified pipeline, and
//! deterministic SSA/block compaction (ADR 0276, #476).
//!
//! Every pipeline invocation runs [`crate::ir::verify`] before the first pass
//! and again after each individual enabled pass. Passes preserve evaluation
//! order, untaken-branch non-preemption, `MayTrap(Semantic)` failures and
//! spans, and `Effectful` operations (ADR 0258).
mod accumulate;
pub mod bounds;
pub mod const_fold;
pub(crate) mod cse;
pub mod dce;
mod dispatch;
mod enum_mask;
mod escape;
mod field_hoist;
pub mod fusion;
pub(crate) mod inline;
pub mod metrics;
#[cfg(not(target_family = "wasm"))]
pub mod range;
pub mod refusal;
mod row_hoist;
mod rows;
mod scalar_calls;
mod sroa;
mod store_fuse;
mod tco;

pub use const_fold::fold_constants;
pub use dce::{eliminate_dead_values, eliminate_unreachable_blocks, is_deletable_when_unused};
pub use metrics::{
    IrMetrics, MetricsDelta, OptReport, PassReport, TimedComparison, compare_timed_execution,
    measure_compile_and_exec,
};

use crate::ir::{
    Adt, BlockId, Field, Program, Shape, ValueId, Verified, Violation,
    core::{
        self, BasicBlock, Callee, Definition, Edge, Exit, Instruction, Op, SwitchCase, Terminator,
    },
    verify,
};
use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

/// Environment variable accepting a comma-separated list of passes to disable
/// (for example `SHIKI_OPT_DISABLE=const-fold,dce`).
pub const OPT_DISABLE_ENV: &str = "SHIKI_OPT_DISABLE";

/// Individual optimization passes over verified Core IR.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum OptPass {
    Inline,
    TailRec,
    IteratorFusion,
    BoundsCheckElim,
    ConstFold,
    UnreachableBlocks,
    EscapeAnalysis,
    DeadValueElim,
}

impl OptPass {
    /// Canonical execution order of the Phase 2b optimization pipeline.
    pub const ALL: [Self; 8] = [
        Self::Inline,
        Self::TailRec,
        Self::IteratorFusion,
        Self::BoundsCheckElim,
        Self::ConstFold,
        Self::UnreachableBlocks,
        Self::EscapeAnalysis,
        Self::DeadValueElim,
    ];

    /// Canonical CLI/configuration name of this pass.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Inline => "inline",
            Self::TailRec => "tail-rec",
            Self::IteratorFusion => "iterator-fusion",
            Self::BoundsCheckElim => "bounds-check-elim",
            Self::ConstFold => "const-fold",
            Self::UnreachableBlocks => "unreachable-blocks",
            Self::EscapeAnalysis => "escape-analysis",
            Self::DeadValueElim => "dead-value-elim",
        }
    }
}

impl fmt::Display for OptPass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Error returned when parsing an unrecognized pass name in a disable list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownOptPass {
    pub token: String,
}

impl fmt::Display for UnknownOptPass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "unknown Core IR optimization pass {:?} (expected inline, tail-rec, tco, iterator-fusion, tensor-fusion, bounds-check-elim, const-fold, unreachable-blocks, escape-analysis, dead-value-elim, rc-elision, reuse, slot-compression, composite-calls, heap-calls, array-growth, structured-control, range-facts, scalar-operands, data-index, refinement-elision, dce, all, or none)",
            self.token
        )
    }
}

impl std::error::Error for UnknownOptPass {}

impl FromStr for OptPass {
    type Err = UnknownOptPass;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        match trimmed.to_ascii_lowercase().as_str() {
            "inline" => Ok(Self::Inline),
            "tail-rec" | "tco" => Ok(Self::TailRec),
            "iterator-fusion" | "fusion" => Ok(Self::IteratorFusion),
            "bounds-check-elim" | "bce" => Ok(Self::BoundsCheckElim),
            "const-fold" | "const_fold" | "constfold" => Ok(Self::ConstFold),
            "unreachable-blocks" | "unreachable_blocks" | "unreachable" => {
                Ok(Self::UnreachableBlocks)
            }
            "escape-analysis" | "escape_analysis" | "escape" => Ok(Self::EscapeAnalysis),
            "dead-value-elim" | "dead_value_elim" | "dead-value" | "dve" => Ok(Self::DeadValueElim),
            _ => Err(UnknownOptPass {
                token: trimmed.to_owned(),
            }),
        }
    }
}

/// Per-pass enable/disable configuration for the Core IR optimizer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OptConfig {
    /// Native ABI pass, outside the Core pass list.
    pub rc_elision: bool,
    /// Native reuse of dead ADT storage (#617). Requires `rc_elision`.
    pub reuse: bool,
    /// Native Slot allocation, outside the Core pass list (#609).
    pub slot_compression: bool,
    /// Native calling convention, outside the Core pass list (#610).
    pub composite_calls: bool,
    /// ADR 0425. Independently disable heap bundles for Slot ABI comparisons.
    pub heap_calls: bool,
    /// GPU-only lowering, outside the portable pass list.
    pub tensor_fusion: bool,
    inline: bool,
    tail_rec: bool,
    iterator_fusion: bool,
    bounds_check_elim: bool,
    const_fold: bool,
    unreachable_blocks: bool,
    escape_analysis: bool,
    dead_value_elim: bool,
}

impl Default for OptConfig {
    /// Enable every pass in [`OptPass::ALL`].
    fn default() -> Self {
        Self::all()
    }
}

impl OptConfig {
    /// Enable all optimization passes.
    pub const fn all() -> Self {
        Self {
            rc_elision: true,
            reuse: true,
            slot_compression: true,
            composite_calls: true,
            heap_calls: true,
            tensor_fusion: true,
            inline: true,
            tail_rec: true,
            iterator_fusion: true,
            bounds_check_elim: true,
            const_fold: true,
            unreachable_blocks: true,
            escape_analysis: true,
            dead_value_elim: true,
        }
    }

    /// Disable all optimization passes (verification-only identity pipeline).
    pub const fn none() -> Self {
        Self {
            rc_elision: false,
            reuse: false,
            slot_compression: false,
            composite_calls: false,
            heap_calls: false,
            tensor_fusion: false,
            inline: false,
            tail_rec: false,
            iterator_fusion: false,
            bounds_check_elim: false,
            const_fold: false,
            unreachable_blocks: false,
            escape_analysis: false,
            dead_value_elim: false,
        }
    }

    pub const fn is_enabled(&self, pass: OptPass) -> bool {
        match pass {
            OptPass::Inline => self.inline,
            OptPass::TailRec => self.tail_rec,
            OptPass::IteratorFusion => self.iterator_fusion,
            OptPass::BoundsCheckElim => self.bounds_check_elim,
            OptPass::ConstFold => self.const_fold,
            OptPass::UnreachableBlocks => self.unreachable_blocks,
            OptPass::EscapeAnalysis => self.escape_analysis,
            OptPass::DeadValueElim => self.dead_value_elim,
        }
    }

    pub const fn set(mut self, pass: OptPass, enabled: bool) -> Self {
        match pass {
            OptPass::Inline => self.inline = enabled,
            OptPass::TailRec => self.tail_rec = enabled,
            OptPass::IteratorFusion => self.iterator_fusion = enabled,
            OptPass::BoundsCheckElim => self.bounds_check_elim = enabled,
            OptPass::ConstFold => self.const_fold = enabled,
            OptPass::UnreachableBlocks => self.unreachable_blocks = enabled,
            OptPass::EscapeAnalysis => self.escape_analysis = enabled,
            OptPass::DeadValueElim => self.dead_value_elim = enabled,
        }
        self
    }

    pub const fn enable(self, pass: OptPass) -> Self {
        self.set(pass, true)
    }

    pub const fn disable(self, pass: OptPass) -> Self {
        self.set(pass, false)
    }

    /// Enabled passes in pipeline execution order.
    pub fn enabled_passes(&self) -> Vec<OptPass> {
        OptPass::ALL
            .into_iter()
            .filter(|&p| self.is_enabled(p))
            .collect()
    }

    /// Apply a single disable token in-place.
    ///
    /// Supports individual pass names (`inline`, `tail-rec`, `iterator-fusion`,
    /// `bounds-check-elim`, `const-fold`, `unreachable-blocks`, `escape-analysis`,
    /// `dead-value-elim`), native `rc-elision`, `reuse` (`perceus-reuse`),
    /// `slot-compression`, `composite-calls` and `heap-calls`, the Wasm emitter's `array-growth`,
    /// `structured-control`, `range-facts`, `scalar-operands` and `data-index`, the `dce` group (`unreachable-blocks` +
    /// `dead-value-elim`), `all` / `*`, and `none` / empty tokens.
    pub fn disable_token(&mut self, token: &str) -> Result<(), UnknownOptPass> {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        match trimmed.to_ascii_lowercase().as_str() {
            "tensor_fusion" | "tensor-fusion" => {
                self.tensor_fusion = false;
                Ok(())
            }
            "fusion" => {
                self.tensor_fusion = false;
                self.iterator_fusion = false;
                Ok(())
            }
            "rc-elision" => {
                self.rc_elision = false;
                Ok(())
            }
            "reuse" | "perceus-reuse" => {
                self.reuse = false;
                Ok(())
            }
            "slot-compression" | "slot_compression" => {
                self.slot_compression = false;
                Ok(())
            }
            "heap-calls" => {
                self.heap_calls = false;
                Ok(())
            }
            "composite-calls" | "composite_calls" => {
                self.composite_calls = false;
                Ok(())
            }
            // ADR 0372, ADR 0404: passes of the self-hosted compiler only.
            "array-growth" | "structured-control" | "range-facts" | "scalar-operands"
            | "data-index" | "refinement-elision" => Ok(()),
            "none" => Ok(()),
            "all" | "*" => {
                *self = Self::none();
                Ok(())
            }
            "dce" => {
                self.unreachable_blocks = false;
                self.dead_value_elim = false;
                Ok(())
            }
            _ => {
                let pass = OptPass::from_str(trimmed)?;
                *self = self.disable(pass);
                Ok(())
            }
        }
    }

    /// Build an [`OptConfig`] starting from [`OptConfig::default()`] and
    /// disabling every pass named in a comma-separated list such as
    /// `"const-fold,dce"` or `"dead-value-elim"`.
    pub fn from_disable_list(list: &str) -> Result<Self, UnknownOptPass> {
        let mut config = Self::default();
        for item in list.split(',') {
            config.disable_token(item)?;
        }
        Ok(config)
    }

    /// Build an [`OptConfig`] from the `SHIKI_OPT_DISABLE` environment
    /// variable when present, or [`OptConfig::default()`] when unset.
    pub fn from_env() -> Result<Self, UnknownOptPass> {
        match std::env::var(OPT_DISABLE_ENV) {
            Ok(spec) => Self::from_disable_list(&spec),
            Err(std::env::VarError::NotPresent) => Ok(Self::default()),
            Err(std::env::VarError::NotUnicode(_)) => Err(UnknownOptPass {
                token: "<non-utf8 SHIKI_OPT_DISABLE>".into(),
            }),
        }
    }
}

/// Optimize an already-verified Core IR program, re-verifying after every
/// individual enabled pass.
pub fn optimize(
    verified: &Verified<'_>,
    config: &OptConfig,
) -> Result<(Program<core::Function>, OptReport), Vec<Violation>> {
    let mut current = clone_program(verified.program());
    let initial_metrics = IrMetrics::collect(&current);
    let mut cur_metrics = initial_metrics;
    let mut passes = Vec::with_capacity(OptPass::ALL.len());

    for pass in OptPass::ALL {
        let pass_before = cur_metrics;
        if !config.is_enabled(pass) {
            passes.push(PassReport {
                pass,
                enabled: false,
                changed: false,
                before: pass_before,
                after: pass_before,
                delta: MetricsDelta::default(),
                pass_elapsed_ns: 0,
            });
            continue;
        }

        let (pass_elapsed_ns, changed) = metrics::timed(|| run_single_pass(pass, &mut current));

        // Mandatory post-pass verification after EVERY individual enabled pass.
        let _post_pass_verified = verify(&current)?;

        let pass_after = if changed {
            IrMetrics::collect(&current)
        } else {
            pass_before
        };
        let delta = pass_before.delta_to(&pass_after);
        cur_metrics = pass_after;
        passes.push(PassReport {
            pass,
            enabled: true,
            changed,
            before: pass_before,
            after: pass_after,
            delta,
            pass_elapsed_ns,
        });
    }

    let final_metrics = cur_metrics;
    let total_delta = initial_metrics.delta_to(&final_metrics);
    let mut bounds = bounds::BoundsReport::default();
    if config.is_enabled(OptPass::BoundsCheckElim) {
        let folded = passes
            .iter()
            .find(|r| r.pass == OptPass::BoundsCheckElim)
            .map_or(0, |r| {
                r.before.instruction_count - r.after.instruction_count
            });
        bounds.eliminated_bounds_checks = folded
            + current
                .functions
                .iter()
                .map(|f| bounds::proven_in_bounds(f).len())
                .sum::<usize>();
    }
    let report = OptReport {
        bounds,
        before: initial_metrics,
        after: final_metrics,
        total_delta,
        passes,
    };
    Ok((current, report))
}

/// Verify `program`, run every enabled pass in [`OptPass::ALL`] order with
/// mandatory [`crate::ir::verify`] checks before the pipeline and after every
/// individual enabled pass, and return the certified output alongside its
/// [`OptReport`].
pub fn optimize_program(
    program: &Program<core::Function>,
    config: &OptConfig,
) -> Result<(Program<core::Function>, OptReport), Vec<Violation>> {
    // Mandatory pre-pipeline verification.
    let verified = verify(program)?;
    optimize(&verified, config)
}

/// In-place code generation pipeline. Avoid constructing a dump or metrics
/// for each pass, but retain the verifier boundary after every transformation.
/// Backends without logical frame stacks select only proven shallow loops.
pub fn verify_native<'p>(
    program: &'p mut Program<core::Function>,
    config: &OptConfig,
) -> Result<Verified<'p>, Vec<Violation>> {
    verify_native_counted(program, config).map(|(verified, _)| verified)
}

/// [`verify_native`] for a program that the JIT compiles. It first selects
/// operations that only native code generation has (ADR 0486).
pub fn verify_jit<'p>(
    program: &'p mut Program<core::Function>,
    config: &OptConfig,
) -> Result<Verified<'p>, Vec<Violation>> {
    verify(program)?;
    scalar_calls::run(program);
    verify_native(program, config)?;
    if config.rc_elision {
        store_fuse::run(program);
        row_hoist::run(program);
        cse::run(program);
    }
    verify(program)
}

/// The native backend still checks general range facts. Report only
/// index instructions actually removed by the bounds pass.
pub fn verify_native_counted<'p>(
    program: &'p mut Program<core::Function>,
    config: &OptConfig,
) -> Result<(Verified<'p>, usize), Vec<Violation>> {
    let mut folded = 0;
    for pass in config.enabled_passes() {
        verify(program)?;
        folded += native_pass(pass, program);
    }
    // Serves the ownership passes of the native plan, so it shares their switch.
    if config.rc_elision {
        verify(program)?;
        cse::run(program);
        field_hoist::run(program);
    }
    verify(program).map(|verified| (verified, folded))
}

fn native_pass(pass: OptPass, program: &mut Program<core::Function>) -> usize {
    match pass {
        OptPass::Inline => {
            inline::run(program, true);
        }
        OptPass::TailRec => tco::run_bounded(program),
        OptPass::BoundsCheckElim => return bounds::run(program),
        OptPass::ConstFold => {
            for f in &mut program.functions {
                const_fold::fold(f, true);
            }
        }
        OptPass::DeadValueElim => {
            for f in &mut program.functions {
                dce::eliminate(f, true);
            }
        }
        _ => {
            run_single_pass(pass, program);
        }
    }
    0
}

/// [`verify_native`] for a user AOT object (#587). Shallow countdowns have
/// already become ordinary `jump` loops. Every remaining verified self tail
/// call becomes `tail_jump`, which the native code generator lowers to a
/// frame-reusing loop that still counts logical frames (ADR 0281). The VM
/// and bootstrap compiler keep [`verify_native`]. The JIT shares inline
/// frames, but keeps real recursive calls.
/// `SHIKI_OPT_DISABLE=tail-rec` keeps real calls.
pub fn verify_aot<'p>(
    program: &'p mut Program<core::Function>,
    config: &OptConfig,
) -> Result<Verified<'p>, Vec<Violation>> {
    verify_aot_counted(program, config).map(|(verified, _)| verified)
}

/// [`verify_aot`] with the bounds-check count of [`verify_native_counted`]
/// (#598). The tail rewrite removes no index instruction.
pub fn verify_aot_counted<'p>(
    program: &'p mut Program<core::Function>,
    config: &OptConfig,
) -> Result<(Verified<'p>, usize), Vec<Violation>> {
    let (verified, folded) = verify_with_inline_frames(program, config)?;
    let report = verified.report();
    if config.is_enabled(OptPass::TailRec) {
        tco::run_self_tail(program);
    }
    verify(program).map(|verified| (verified.with_report(report), folded))
}

/// Only native emitters that implement logical inline edges may use this.
/// The result carries what the passes refused, so that several modules can be
/// optimized before the first one is emitted.
pub(crate) fn verify_with_inline_frames<'p>(
    program: &'p mut Program<core::Function>,
    config: &OptConfig,
) -> Result<(Verified<'p>, usize), Vec<Violation>> {
    let scope = refusal::scope(None);
    let (verified, folded) = expand_and_verify(program, config)?;
    Ok((verified.with_report(scope.take()), folded))
}

fn expand_and_verify<'p>(
    program: &'p mut Program<core::Function>,
    config: &OptConfig,
) -> Result<(Verified<'p>, usize), Vec<Violation>> {
    let mut remaining = *config;
    verify(program)?;
    if scalar_calls::run(program) {
        verify(program)?;
    }
    // Enum masks and rows also index verified definitions when inlining is off.
    if config.is_enabled(OptPass::Inline) || config.escape_analysis {
        verify(program)?;
    }
    if config.is_enabled(OptPass::Inline) {
        // Fuse eager iterator pairs before expanding their closure calls.
        if config.iterator_fusion && fusion::run(program) {
            verify(program)?;
        }
        if config.escape_analysis {
            dispatch::run(program);
            verify(program)?;
        }
        if inline::expand(program, config) {
            verify(program)?;
            // Run SROA before CSE forwards the continuation parameters.
            // The normal pipeline repeats these passes after BCE and folding.
            for pass in [
                OptPass::ConstFold,
                OptPass::UnreachableBlocks,
                OptPass::EscapeAnalysis,
                OptPass::DeadValueElim,
            ] {
                if config.is_enabled(pass) {
                    native_pass(pass, program);
                    verify(program)?;
                }
            }
            if config.rc_elision {
                cse::run(program);
                verify(program)?;
            }
        }
        remaining.inline = false;
    }
    if !config.escape_analysis {
        return verify_native_counted(program, &remaining);
    }
    let kernels: Vec<_> = program
        .functions
        .iter()
        .map(|f| crate::simd::fixed_kernel(&f.signature.item.name))
        .collect();
    if kernels.contains(&true) {
        for f in &mut program.functions {
            sroa::lanes::run(f, &kernels);
        }
        verify(program)?;
    }
    if enum_mask::run(program) {
        verify(program)?;
    }
    if rows::flatten(program) {
        verify(program)?;
    }
    // Only the ownership passes of the native plan move fields out of a record.
    if config.rc_elision && sroa::states::run(program) {
        verify(program)?;
    }
    // CSE has forwarded the inlined return parameters. A mixed join
    // can now feed the caller's switch without another aggregate copy.
    let (_, folded) = verify_native_counted(program, &remaining)?;
    for f in &mut program.functions {
        sroa::native::run(f, &program.adts);
    }
    if config.rc_elision && store_fuse::run(program) {
        verify(program)?;
    }
    // Only the ownership passes of the native plan make a row exclusive.
    if config.rc_elision && row_hoist::run(program) {
        verify(program)?;
        cse::run(program);
    }
    verify(program).map(|verified| (verified, folded))
}

/// Only the GPU VM and its standalone image consume fused intrinsics.
pub fn verify_gpu<'p>(
    program: &'p mut Program<core::Function>,
    config: &OptConfig,
) -> Result<Verified<'p>, Vec<Violation>> {
    verify_native(program, config)?;
    if config.tensor_fusion {
        fusion::tensors(program);
    }
    verify(program)
}

fn run_single_pass(pass: OptPass, program: &mut Program<core::Function>) -> bool {
    match pass {
        OptPass::Inline => inline::run(program, false),
        OptPass::TailRec => tco::run(program),
        OptPass::IteratorFusion => fusion::run(program),
        OptPass::BoundsCheckElim => bounds::run(program) != 0,
        OptPass::ConstFold => const_fold::fold_constants(program),
        OptPass::UnreachableBlocks => dce::eliminate_unreachable_blocks(program),
        OptPass::EscapeAnalysis => {
            let mut changed = escape::localize(program);
            let matches: Vec<_> = program.functions.iter().map(inline::constructs).collect();
            for (n, f) in program.functions.iter_mut().enumerate() {
                refusal::enter(refusal::Pass::Sroa, n, &f.signature.item.name);
                changed |= sroa::run(f, &matches, &program.adts);
            }
            changed
        }
        OptPass::DeadValueElim => dce::eliminate_dead_values(program),
    }
}

/// Renumber definitions densely (`0..num_defs`) in every function of `program`
/// and synchronize internal builder counters so `ir::verify` invariants hold.
pub fn compact_program(program: &mut Program<core::Function>) {
    for function in &mut program.functions {
        compact_function(function);
    }
}

/// Renumber surviving `ValueId`s in `function` densely into `0..num_defs`
/// whenever definitions are non-dense, and rebuild the `core::Function` so its
/// internal `next_value` counter matches `num_defs`.
pub fn compact_function(function: &mut core::Function) {
    if function.declaration.is_some() && function.blocks.is_empty() {
        return;
    }

    let total_defs: usize = function
        .blocks
        .iter()
        .map(|b| b.params.len() + b.instructions.len())
        .sum();

    let mut seen = vec![false; total_defs];
    let mut already_dense = true;
    for block in &function.blocks {
        for def in block
            .params
            .iter()
            .chain(block.instructions.iter().map(|i| &i.result))
        {
            if def.id.0 >= total_defs || seen[def.id.0] {
                already_dense = false;
                break;
            }
            seen[def.id.0] = true;
        }
        if !already_dense {
            break;
        }
    }

    if !already_dense {
        let mut remap = BTreeMap::new();
        let mut next = 0usize;
        for block in &mut function.blocks {
            for param in &mut block.params {
                let old = param.id;
                let new = ValueId(next);
                next += 1;
                let prev = remap.insert(old, new);
                debug_assert!(prev.is_none(), "duplicate ValueId before compaction");
                param.id = new;
            }
            for inst in &mut block.instructions {
                let old = inst.result.id;
                let new = ValueId(next);
                next += 1;
                let prev = remap.insert(old, new);
                debug_assert!(prev.is_none(), "duplicate ValueId before compaction");
                inst.result.id = new;
            }
        }
        for block in &mut function.blocks {
            for inst in &mut block.instructions {
                visit_op_values_mut(&mut inst.op, |v| {
                    if let Some(&mapped) = remap.get(v) {
                        *v = mapped;
                    }
                });
            }
            if let Some(term) = &mut block.terminator {
                visit_exit_values_mut(&mut term.kind, |v| {
                    if let Some(&mapped) = remap.get(v) {
                        *v = mapped;
                    }
                });
            }
        }
    }

    let meta = FunctionMeta::from_function(function);
    let blocks = std::mem::take(&mut function.blocks);
    *function = rebuild_function(meta, blocks);
}

/// Visit every operand `ValueId` read by `op` in deterministic operand order.
pub(crate) fn visit_op_values(op: &Op, mut f: impl FnMut(ValueId)) {
    match op {
        Op::Literal(_) | Op::Text(_) | Op::NativeCallCheck(_) => {}
        Op::CheckedAdd(a, b)
        | Op::CheckedDiv(a, b)
        | Op::CheckedSub(a, b)
        | Op::CheckedMul(a, b)
        | Op::CheckedRem(a, b)
        | Op::Compare(_, a, b)
        | Op::Index(a, b)
        | Op::Push(a, b)
        | Op::Handle(_, a, b)
        | Op::Concat(a, b) => {
            f(*a);
            f(*b);
        }
        Op::HandleGroup(_, body, clauses) => {
            f(*body);
            for &(_, clause) in clauses {
                f(clause);
            }
        }
        Op::Call {
            target,
            args,
            effects: _,
        } => {
            match target {
                Callee::Direct(_) => {}
                Callee::Closure(callee) => f(*callee),
                Callee::Dyn {
                    receiver,
                    method: _,
                } => f(*receiver),
            }
            for &arg in args {
                f(arg);
            }
        }
        Op::Intrinsic(_, args)
        | Op::Perform(_, args)
        | Op::Variant(_, args)
        | Op::NativeText(args)
        | Op::Array(args)
        | Op::Environment(_, args) => {
            for &arg in args {
                f(arg);
            }
        }
        Op::Record(fields) => {
            for &(_, val) in fields {
                f(val);
            }
        }
        Op::CheckedNeg(v)
        | Op::Not(v)
        | Op::Field(v, _)
        | Op::IsVariant(v, _)
        | Op::Length(v)
        | Op::ByteLength(v)
        | Op::Own(v)
        | Op::Capture(v, _)
        | Op::Closure(_, v)
        | Op::MakeDyn {
            value: v,
            methods: _,
        } => f(*v),
        Op::View { source, start, end } => {
            f(*source);
            f(*start);
            f(*end);
        }
        Op::Update {
            source,
            index,
            value,
        } => {
            f(*source);
            f(*index);
            f(*value);
        }
    }
}

/// Mutably visit every operand `ValueId` read by `op`.
pub(crate) fn visit_op_values_mut(op: &mut Op, mut f: impl FnMut(&mut ValueId)) {
    match op {
        Op::Literal(_) | Op::Text(_) | Op::NativeCallCheck(_) => {}
        Op::CheckedAdd(a, b)
        | Op::CheckedDiv(a, b)
        | Op::CheckedSub(a, b)
        | Op::CheckedMul(a, b)
        | Op::CheckedRem(a, b)
        | Op::Compare(_, a, b)
        | Op::Index(a, b)
        | Op::Push(a, b)
        | Op::Handle(_, a, b)
        | Op::Concat(a, b) => {
            f(a);
            f(b);
        }
        Op::HandleGroup(_, body, clauses) => {
            f(body);
            for (_, clause) in clauses {
                f(clause);
            }
        }
        Op::Call {
            target,
            args,
            effects: _,
        } => {
            match target {
                Callee::Direct(_) => {}
                Callee::Closure(callee) => f(callee),
                Callee::Dyn {
                    receiver,
                    method: _,
                } => f(receiver),
            }
            for arg in args {
                f(arg);
            }
        }
        Op::Intrinsic(_, args)
        | Op::Perform(_, args)
        | Op::Variant(_, args)
        | Op::NativeText(args)
        | Op::Array(args)
        | Op::Environment(_, args) => {
            for arg in args {
                f(arg);
            }
        }
        Op::Record(fields) => {
            for (_, val) in fields {
                f(val);
            }
        }
        Op::CheckedNeg(v)
        | Op::Not(v)
        | Op::Field(v, _)
        | Op::IsVariant(v, _)
        | Op::Length(v)
        | Op::ByteLength(v)
        | Op::Own(v)
        | Op::Capture(v, _)
        | Op::Closure(_, v)
        | Op::MakeDyn {
            value: v,
            methods: _,
        } => f(v),
        Op::View { source, start, end } => {
            f(source);
            f(start);
            f(end);
        }
        Op::Update {
            source,
            index,
            value,
        } => {
            f(source);
            f(index);
            f(value);
        }
    }
}

/// Visit every operand `ValueId` read by `exit` in deterministic order.
pub(crate) fn visit_exit_values(exit: &Exit, mut f: impl FnMut(ValueId)) {
    match exit {
        Exit::Return(v) => f(*v),
        Exit::Jump(edge) | Exit::TailJump(edge) => {
            for &arg in &edge.args {
                f(arg);
            }
        }
        Exit::Branch {
            condition,
            then_,
            else_,
        } => {
            f(*condition);
            for &arg in &then_.args {
                f(arg);
            }
            for &arg in &else_.args {
                f(arg);
            }
        }
        Exit::Switch {
            value,
            cases,
            default,
        } => {
            f(*value);
            for case in cases {
                for &arg in &case.edge.args {
                    f(arg);
                }
            }
            if let Some(edge) = default {
                for &arg in &edge.args {
                    f(arg);
                }
            }
        }
        Exit::Trap { .. } | Exit::Unreachable | Exit::Resume => {}
    }
}

/// Mutably visit every operand `ValueId` read by `exit`.
pub(crate) fn visit_exit_values_mut(exit: &mut Exit, mut f: impl FnMut(&mut ValueId)) {
    match exit {
        Exit::Return(v) => f(v),
        Exit::Jump(edge) | Exit::TailJump(edge) => {
            for arg in &mut edge.args {
                f(arg);
            }
        }
        Exit::Branch {
            condition,
            then_,
            else_,
        } => {
            f(condition);
            for arg in &mut then_.args {
                f(arg);
            }
            for arg in &mut else_.args {
                f(arg);
            }
        }
        Exit::Switch {
            value,
            cases,
            default,
        } => {
            f(value);
            for case in cases {
                for arg in &mut case.edge.args {
                    f(arg);
                }
            }
            if let Some(edge) = default {
                for arg in &mut edge.args {
                    f(arg);
                }
            }
        }
        Exit::Trap { .. } | Exit::Unreachable | Exit::Resume => {}
    }
}

pub(crate) struct FunctionMeta {
    pub signature: crate::ir::Signature,
    direct_lambda: bool,
    tail_calls: bool,
    inline_paths: Vec<Vec<crate::ir::FnId>>,
    pub lifted: Option<core::LiftedKind>,
    pub declaration: Option<(crate::ir::TraitId, usize)>,
    pub instance: Option<core::Instance>,
    pub captures: Vec<crate::ir::IrTy>,
}

impl FunctionMeta {
    pub(crate) fn from_function(function: &core::Function) -> Self {
        Self {
            signature: function.signature.clone(),
            direct_lambda: function.direct_lambda,
            tail_calls: function.tail_calls,
            inline_paths: function.inline_paths.clone(),
            lifted: function.lifted,
            declaration: function.declaration,
            instance: function.instance.clone(),
            captures: function.captures.clone(),
        }
    }
}

pub(crate) fn rebuild_function(meta: FunctionMeta, blocks: Vec<BasicBlock>) -> core::Function {
    let mut out = core::Function::new(meta.signature);
    out.direct_lambda = meta.direct_lambda;
    out.tail_calls = meta.tail_calls;
    out.inline_paths = meta.inline_paths;
    out.lifted = meta.lifted;
    out.declaration = meta.declaration;
    out.instance = meta.instance;
    out.captures = meta.captures;
    for block in &blocks {
        let bid = out.block(
            block.span,
            block.params.iter().map(|d| (d.span, d.ty.clone())),
        );
        out.set_unwind(bid, block.unwind);
        for (dst, src) in out.blocks[bid.0].params.iter_mut().zip(&block.params) {
            dst.id = src.id;
        }
    }
    for (bi, block) in blocks.into_iter().enumerate() {
        let bid = BlockId(bi);
        for inst in block.instructions {
            let _ = out.emit(bid, inst.result.span, inst.result.ty, inst.op);
            if let Some(last) = out.blocks[bi].instructions.last_mut() {
                last.result.id = inst.result.id;
            }
        }
        if let Some(term) = block.terminator {
            out.finish(bid, term.span, term.kind);
        }
    }
    out
}

pub(crate) fn clone_program(program: &Program<core::Function>) -> Program<core::Function> {
    Program {
        source_file_count: program.source_file_count,
        modules: program.modules.clone(),
        traits: program.traits.clone(),
        operations: program.operations.clone(),
        adts: program.adts.iter().map(clone_adt).collect(),
        functions: program.functions.iter().map(clone_function).collect(),
        groups: program.groups.clone(),
    }
}

fn clone_adt(adt: &Adt) -> Adt {
    Adt {
        named_variants: adt.named_variants.clone(),
        module: adt.module,
        item: adt.item.clone(),
        params: adt.params.clone(),
        shape: match &adt.shape {
            Shape::Record(fields) => Shape::Record(fields.iter().map(clone_field).collect()),
            Shape::Enum(variants) => Shape::Enum(
                variants
                    .iter()
                    .map(|(name, fields)| (name.clone(), fields.iter().map(clone_field).collect()))
                    .collect(),
            ),
        },
        affine: adt.affine,
    }
}

fn clone_field(field: &Field) -> Field {
    Field {
        item: field.item.clone(),
        ty: field.ty.clone(),
    }
}

fn clone_function(function: &core::Function) -> core::Function {
    let blocks = function.blocks.iter().map(clone_block).collect();
    rebuild_function(FunctionMeta::from_function(function), blocks)
}

fn clone_block(block: &BasicBlock) -> BasicBlock {
    BasicBlock {
        span: block.span,
        params: block.params.iter().map(clone_def).collect(),
        instructions: block.instructions.iter().map(clone_instruction).collect(),
        terminator: block.terminator.as_ref().map(clone_terminator),
        unwind: block.unwind,
    }
}

fn clone_def(def: &Definition) -> Definition {
    Definition {
        id: def.id,
        ty: def.ty.clone(),
        span: def.span,
    }
}

fn clone_instruction(inst: &Instruction) -> Instruction {
    Instruction {
        result: clone_def(&inst.result),
        op: clone_op(&inst.op),
    }
}

pub(crate) fn clone_edge(edge: &Edge) -> Edge {
    Edge {
        target: edge.target,
        args: edge.args.clone(),
    }
}

fn clone_terminator(term: &Terminator) -> Terminator {
    let kind = match &term.kind {
        Exit::Return(v) => Exit::Return(*v),
        Exit::Jump(edge) => Exit::Jump(clone_edge(edge)),
        Exit::TailJump(edge) => Exit::TailJump(clone_edge(edge)),
        Exit::Branch {
            condition,
            then_,
            else_,
        } => Exit::Branch {
            condition: *condition,
            then_: clone_edge(then_),
            else_: clone_edge(else_),
        },
        Exit::Switch {
            value,
            cases,
            default,
        } => Exit::Switch {
            value: *value,
            cases: cases
                .iter()
                .map(|c| SwitchCase {
                    variant: c.variant,
                    edge: clone_edge(&c.edge),
                })
                .collect(),
            default: default.as_ref().map(clone_edge),
        },
        Exit::Trap { code, message } => Exit::Trap {
            code: code.clone(),
            message: message.clone(),
        },
        Exit::Unreachable => Exit::Unreachable,
        Exit::Resume => Exit::Resume,
    };
    Terminator {
        span: term.span,
        kind,
    }
}

fn clone_op(op: &Op) -> Op {
    match op {
        Op::Literal(lit) => Op::Literal(*lit),
        Op::CheckedAdd(a, b) => Op::CheckedAdd(*a, *b),
        Op::CheckedDiv(a, b) => Op::CheckedDiv(*a, *b),
        Op::CheckedSub(a, b) => Op::CheckedSub(*a, *b),
        Op::CheckedMul(a, b) => Op::CheckedMul(*a, *b),
        Op::CheckedRem(a, b) => Op::CheckedRem(*a, *b),
        Op::CheckedNeg(v) => Op::CheckedNeg(*v),
        Op::Compare(cmp, a, b) => Op::Compare(*cmp, *a, *b),
        Op::Not(v) => Op::Not(*v),
        Op::Call {
            target,
            args,
            effects,
        } => Op::Call {
            target: match target {
                Callee::Direct(f) => Callee::Direct(*f),
                Callee::Closure(v) => Callee::Closure(*v),
                Callee::Dyn { receiver, method } => Callee::Dyn {
                    receiver: *receiver,
                    method: *method,
                },
            },
            args: args.clone(),
            effects: effects.clone(),
        },
        Op::Handle(e, a, b) => Op::Handle(*e, *a, *b),
        Op::HandleGroup(g, body, clauses) => Op::HandleGroup(*g, *body, clauses.clone()),
        Op::Intrinsic(i, args) => Op::Intrinsic(*i, args.clone()),
        Op::Perform(e, args) => Op::Perform(*e, args.clone()),
        Op::Record(fields) => Op::Record(fields.clone()),
        Op::Field(v, f) => Op::Field(*v, *f),
        Op::Variant(var, args) => Op::Variant(*var, args.clone()),
        Op::IsVariant(v, var) => Op::IsVariant(*v, *var),
        Op::NativeCallCheck(f) => Op::NativeCallCheck(*f),
        Op::NativeText(args) => Op::NativeText(args.clone()),
        Op::Array(elems) => Op::Array(elems.clone()),
        Op::Length(v) => Op::Length(*v),
        Op::Index(a, b) => Op::Index(*a, *b),
        Op::View { source, start, end } => Op::View {
            source: *source,
            start: *start,
            end: *end,
        },
        Op::Text(text) => Op::Text(text.clone()),
        Op::ByteLength(v) => Op::ByteLength(*v),
        Op::Update {
            source,
            index,
            value,
        } => Op::Update {
            source: *source,
            index: *index,
            value: *value,
        },
        Op::Push(a, b) => Op::Push(*a, *b),
        Op::Concat(a, b) => Op::Concat(*a, *b),
        Op::Own(v) => Op::Own(*v),
        Op::Environment(f, captures) => Op::Environment(*f, captures.clone()),
        Op::Capture(v, f) => Op::Capture(*v, *f),
        Op::Closure(f, env) => Op::Closure(*f, *env),
        Op::MakeDyn { value, methods } => Op::MakeDyn {
            value: *value,
            methods: methods.clone(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{
        AdtId, Effects, FieldId, FnId, IrTy, Literal, ModuleId, Named, Param, Signature, VariantId,
    };
    use shiki_syntax::Span;

    fn span() -> Span {
        Span {
            file: 0,
            start: 0,
            end: 1,
        }
    }

    fn named(name: &str) -> Named {
        Named {
            name: name.into(),
            span: span(),
        }
    }

    #[test]
    fn config_toggles_and_enabled_pass_order() {
        let cfg = OptConfig::default();
        assert_eq!(cfg.enabled_passes(), OptPass::ALL);
        let no_cf = cfg.disable(OptPass::ConstFold);
        assert_eq!(
            no_cf.enabled_passes(),
            vec![
                OptPass::Inline,
                OptPass::TailRec,
                OptPass::IteratorFusion,
                OptPass::BoundsCheckElim,
                OptPass::UnreachableBlocks,
                OptPass::EscapeAnalysis,
                OptPass::DeadValueElim
            ]
        );
        assert_eq!(OptConfig::none().enabled_passes(), Vec::<OptPass>::new());
        // ADR 0372, ADR 0404: these names change nothing here.
        let mut wasm = OptConfig::default();
        for token in [
            "array-growth",
            "structured-control",
            "range-facts",
            "scalar-operands",
            "data-index",
            "refinement-elision",
        ] {
            wasm.disable_token(token).unwrap();
        }
        assert_eq!(wasm, OptConfig::default());
    }

    #[test]
    fn aggregate_projection_folding_and_loop_dead_param_pruning() {
        let s = span();
        let point_ty = IrTy::Adt(AdtId(0), vec![]);
        let opt_ty = IrTy::Adt(AdtId(1), vec![]);
        let mut f = core::Function::new(Signature {
            module: ModuleId(0),
            item: named("proj_and_loop"),
            params: vec![Param {
                item: named("go"),
                ty: IrTy::Bool,
                local: false,
            }],
            result: IrTy::Int,
            effects: Effects::default(),
        });
        let entry = f.block(s, [(s, IrTy::Bool)]);
        let header = f.block(
            s,
            [
                (s, IrTy::Bool),
                (s, IrTy::Int),
                (s, IrTy::Array(Box::new(IrTy::Int))),
            ],
        );
        let body = f.block(s, []);
        let exit = f.block(s, []);

        let go0 = f.param(entry, 0);
        let c10 = f.emit(entry, s, IrTy::Int, Op::Literal(Literal::Int(10)));
        let yes = f.emit(entry, s, IrTy::Bool, Op::Literal(Literal::Bool(true)));
        let rec = f.emit(
            entry,
            s,
            point_ty,
            Op::Record(vec![(FieldId(0), c10), (FieldId(1), yes)]),
        );
        let fx = f.emit(entry, s, IrTy::Int, Op::Field(rec, FieldId(0)));
        let var = f.emit(entry, s, opt_ty, Op::Variant(VariantId(0), vec![fx]));
        let is_some = f.emit(entry, s, IrTy::Bool, Op::IsVariant(var, VariantId(0)));
        let arr = f.emit(
            entry,
            s,
            IrTy::Array(Box::new(IrTy::Int)),
            Op::Array(vec![fx, c10, fx]),
        );
        let len = f.emit(entry, s, IrTy::Int, Op::Length(arr));
        let sum = f.emit(entry, s, IrTy::Int, Op::CheckedAdd(fx, len));
        let _ = is_some;
        f.finish(
            entry,
            s,
            Exit::Jump(Edge {
                target: header,
                args: vec![go0, sum, arr],
            }),
        );

        let (h_go, h_acc, h_dead_arr) =
            (f.param(header, 0), f.param(header, 1), f.param(header, 2));
        f.finish(
            header,
            s,
            Exit::Branch {
                condition: h_go,
                then_: Edge {
                    target: body,
                    args: vec![],
                },
                else_: Edge {
                    target: exit,
                    args: vec![],
                },
            },
        );
        let no = f.emit(body, s, IrTy::Bool, Op::Literal(Literal::Bool(false)));
        f.finish(
            body,
            s,
            Exit::Jump(Edge {
                target: header,
                args: vec![no, h_acc, h_dead_arr],
            }),
        );
        f.finish(exit, s, Exit::Return(h_acc));

        let prog = Program {
            source_file_count: 1,
            modules: vec![named("main")],
            traits: vec![],
            operations: vec![],
            adts: vec![
                Adt {
                    named_variants: Vec::new(),
                    module: ModuleId(0),
                    item: named("Point"),
                    params: vec![],
                    shape: Shape::Record(vec![
                        Field {
                            item: named("x"),
                            ty: IrTy::Int,
                        },
                        Field {
                            item: named("y"),
                            ty: IrTy::Bool,
                        },
                    ]),
                    affine: false,
                },
                Adt {
                    named_variants: Vec::new(),
                    module: ModuleId(0),
                    item: named("Opt"),
                    params: vec![],
                    shape: Shape::Enum(vec![
                        (
                            named("Some"),
                            vec![Field {
                                item: named("0"),
                                ty: IrTy::Int,
                            }],
                        ),
                        (named("None"), vec![]),
                    ]),
                    affine: false,
                },
            ],
            functions: vec![f],
            groups: vec![],
        };

        let (opt_prog, report) = optimize_program(&prog, &OptConfig::default()).unwrap();
        let verified = verify(&opt_prog).unwrap();
        // Record, Variant, and loop-carried Array all became dead after Field/IsVariant/Length folded!
        assert_eq!(report.before.resource_alloc_ops, 3);
        assert_eq!(report.after.resource_alloc_ops, 0);
        // Header's loop-carried `Array[Int]` parameter was pruned, so the whole function is now pure word IR
        // that compiles and runs on the Phase 0 VM, returning 10 + 3 = 13!
        let exe = crate::ir::compile(&verified).unwrap();
        assert_eq!(
            exe.call(FnId(0), &[Literal::Bool(true)]).unwrap(),
            Literal::Int(13)
        );
    }
}

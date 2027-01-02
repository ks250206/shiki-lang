//! The Cranelift JIT behind `shiki run --target jit` and `shiki test
//! --target jit` (ADR 0274).
//!
//! [`compile`] lowers the checked program with [`Extensions::NATIVE`],
//! verifies it, plans and verifies its native ABI and generates and
//! finalizes machine code for every function before anything runs: a
//! program outside the native subset is rejected as a whole, with the first
//! unsupported construct, and never runs partly. [`Jit::call`] then runs one
//! zero-argument function against an in-process runtime that reports traps
//! with the evaluator's codes, messages, spans and backtraces.
mod entry;
#[cfg(test)]
mod symbols;

use super::{
    EXPLICIT_TRAP, Error, Frame, Generated, IMPORTS, NativeOptConfig, emit, generate_internal,
};
use crate::{
    CALL_DEPTH_LIMIT, Checked,
    ir::{self, Extensions, FnId, IrTy, Literal, Unsupported},
    native_abi::{RtContext, Trap, TrapCode},
};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::default_libcall_names;
use shiki_syntax::{Diagnostic, Fallible, Span};
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// Why [`compile`] produced no code.
#[derive(Debug)]
pub enum Rejection {
    /// Outside the native subset: reported as `SHK-B001` before execution.
    Unsupported(Unsupported),
    /// A Cranelift or module failure on supported input: a compiler bug.
    Backend(String),
}

/// Where the time of [`compile`] went.
#[derive(Clone, Copy, Debug, Default)]
pub struct Timings {
    /// Lowering to Core IR and verifying it.
    pub lower: Duration,
    /// ABI planning, CLIF generation, Cranelift compilation and finalization.
    pub codegen: Duration,
}

/// Finalized machine code for a whole program.
pub struct Jit {
    // Owns the executable memory every entry points into.
    module: Option<JITModule>,
    generated: Generated,
    entries: Vec<*const u8>,
    // Fallible main or tests and their private, Unit-returning adapters.
    adapters: std::collections::BTreeMap<FnId, FnId>,
    params: Vec<usize>,
    results: Vec<IrTy>,
    names: Vec<String>,
    spans: Vec<Span>,
    pub timings: Timings,
}

impl Drop for Jit {
    fn drop(&mut self) {
        if let Some(module) = self.module.take() {
            // SAFETY: `entries` and finalized data pointers stay private to `self`
            // and never outlive a synchronous `Jit::call`.
            unsafe { module.free_memory() };
        }
    }
}

/// A test deadline: [`Jit::call`] reports `SHK-R009` once it passed, the
/// way the evaluator reports a test that timed out.
#[derive(Clone, Copy, Debug)]
pub struct Deadline {
    pub at: Instant,
    pub ms: u32,
}

impl Deadline {
    pub fn after(ms: u32) -> Self {
        Self {
            at: Instant::now() + Duration::from_millis(u64::from(ms)),
            ms,
        }
    }
}

/// Lower, verify and compile `checked` for this process. Nothing runs.
pub fn compile(checked: &Checked<'_>) -> Result<Jit, Rejection> {
    compile_with_config(checked, ambient_config()?)
}

/// Compile the test plan without making an unrelated main a root.
pub fn compile_tests(checked: &Checked<'_>) -> Result<Jit, Rejection> {
    compile_checked(checked, ambient_config()?, true)
}

fn ambient_config() -> Result<NativeOptConfig, Rejection> {
    NativeOptConfig::from_env().map_err(|_| {
        Rejection::Unsupported(Unsupported {
            span: Span::default(),
            feature: "invalid SHIKI_NATIVE_OPT_DISABLE",
        })
    })
}

/// [`compile`] with an explicit [`NativeOptConfig`].
pub fn compile_with_config(
    checked: &Checked<'_>,
    config: NativeOptConfig,
) -> Result<Jit, Rejection> {
    compile_checked(checked, config, false)
}

fn compile_checked(
    checked: &Checked<'_>,
    config: NativeOptConfig,
    tests: bool,
) -> Result<Jit, Rejection> {
    compile_checked_internal(
        checked,
        config,
        tests,
        if config.simd {
            emit::slots::LoopMode::SimdI64x2
        } else {
            emit::slots::LoopMode::SlotBaseline
        },
    )
}

/// Scalar-CLIF loop baseline compiler for isolated `I64X2` vs. scalar CLIF
/// evaluation (ADR 0285).
#[doc(hidden)]
pub fn compile_with_scalar_clif_loop(
    checked: &Checked<'_>,
    option_repr: bool,
) -> Result<Jit, Rejection> {
    compile_checked_internal(
        checked,
        NativeOptConfig {
            option_repr,
            simd: false,
            ..NativeOptConfig::default()
        },
        false,
        emit::slots::LoopMode::ScalarClif,
    )
}

fn compile_checked_internal(
    checked: &Checked<'_>,
    config: NativeOptConfig,
    tests: bool,
    loop_mode: emit::slots::LoopMode,
) -> Result<Jit, Rejection> {
    let started = Instant::now();
    let mut core = if tests {
        ir::lower_tests(checked)
    } else {
        ir::lower_checked_to_core_with(checked, Extensions::NATIVE)
    }
    .map_err(Rejection::Unsupported)?;
    let verified = super::optimize_native(&mut core).map_err(Rejection::Unsupported)?;
    let lower = started.elapsed();
    let spans = tests.then(|| {
        let functions = checked.program.functions.iter();
        functions
            .filter(|f| f.test)
            .map(|f| f.name.span)
            .collect::<HashSet<_>>()
    });
    let mut jit = compile_verified_internal(
        &verified,
        config,
        loop_mode,
        None,
        Providers::Jit,
        spans.as_ref(),
    )?;
    jit.timings.lower = lower;
    Ok(jit)
}

/// Compile already verified Core IR, such as a program built in a test.
pub fn compile_verified(verified: &ir::Verified<'_>) -> Result<Jit, Rejection> {
    compile_verified_with_config(verified, ambient_config()?)
}

/// [`compile_verified`] for a program that another frontend lowered, whose
/// roots are the tests with their names at `tests`.
pub fn compile_verified_tests(
    verified: &ir::Verified<'_>,
    tests: &HashSet<Span>,
) -> Result<Jit, Rejection> {
    compile_with_providers(verified, ambient_config()?, Providers::Jit, Some(tests))
}

enum Providers {
    Jit,
    Interpreter,
}

/// Retry the interpreter's verified Core with its std.regex packet facade.
/// Explicit JIT requests retain their own provider subset.
pub fn compile_interpreter_fallback(verified: &ir::Verified<'_>) -> Result<Jit, Rejection> {
    compile_with_providers(verified, ambient_config()?, Providers::Interpreter, None)
}

/// [`compile_verified`] with an explicit [`NativeOptConfig`].
pub fn compile_verified_with_config(
    verified: &ir::Verified<'_>,
    config: NativeOptConfig,
) -> Result<Jit, Rejection> {
    compile_with_providers(verified, config, Providers::Jit, None)
}

fn compile_with_providers(
    verified: &ir::Verified<'_>,
    config: NativeOptConfig,
    providers: Providers,
    tests: Option<&HashSet<Span>>,
) -> Result<Jit, Rejection> {
    compile_verified_internal(
        verified,
        config,
        if config.simd {
            emit::slots::LoopMode::SimdI64x2
        } else {
            emit::slots::LoopMode::SlotBaseline
        },
        None,
        providers,
        tests,
    )
}

/// [`compile_verified_with_config`] with the Core optimizer switches given
/// explicitly instead of read from `SHIKI_OPT_DISABLE`. `opt` should be the
/// configuration `verified` was optimized with.
pub fn compile_verified_with_opt(
    verified: &ir::Verified<'_>,
    config: NativeOptConfig,
    opt: &ir::opt::OptConfig,
) -> Result<Jit, Rejection> {
    compile_verified_internal(
        verified,
        config,
        if config.simd {
            emit::slots::LoopMode::SimdI64x2
        } else {
            emit::slots::LoopMode::SlotBaseline
        },
        Some(super::Policy::of(opt)),
        Providers::Jit,
        None,
    )
}

/// The exchange lives in std.wire, shared by all domains. Trace only the
/// rejected facade's callers back to the boundary with user code.
fn provider_site(program: &ir::Program<ir::core::Function>, domain: &str) -> Option<Span> {
    use ir::core::{Callee, Op};
    let mut callers = vec![Vec::new(); program.functions.len()];
    let mut pending = Vec::new();
    let mut seen = vec![false; program.functions.len()];
    let std_files: std::collections::BTreeMap<_, _> = program
        .modules
        .iter()
        .filter(|m| m.name.starts_with("std."))
        .map(|m| (m.span.file, m.name.as_str()))
        .collect();
    for (id, f) in program.functions.iter().enumerate() {
        for i in f.blocks.iter().flat_map(|b| &b.instructions) {
            let span = i.result.span;
            match &i.op {
                Op::Text(text)
                    if text == domain
                        && std_files.get(&span.file).is_some_and(|m| {
                            *m != "std.wire" && (domain != "pattern" || *m == "std.regex")
                        }) =>
                {
                    pending.push(id)
                }
                Op::Call {
                    target: Callee::Direct(callee),
                    ..
                } => callers[callee.0].push((id, span)),
                _ => {}
            }
        }
    }
    let mut sites = Vec::new();
    while let Some(id) = pending.pop() {
        if std::mem::replace(&mut seen[id], true) {
            continue;
        }
        for &(caller, span) in &callers[id] {
            if std_files.contains_key(&span.file) {
                pending.push(caller);
            } else {
                sites.push(span);
            }
        }
    }
    sites.into_iter().min_by_key(|s| (s.file, s.start))
}

fn compile_verified_internal(
    verified: &ir::Verified<'_>,
    config: NativeOptConfig,
    loop_mode: emit::slots::LoopMode,
    policy: Option<super::Policy>,
    providers: Providers,
    tests: Option<&HashSet<Span>>,
) -> Result<Jit, Rejection> {
    if let Some(op) = verified
        .program()
        .operations
        .iter()
        .find(|op| op.item.name.starts_with("$c."))
    {
        return Err(Rejection::Unsupported(Unsupported {
            span: op.item.span,
            feature: "extern C requires native AOT",
        }));
    }
    let program = verified.program();
    if let Some(span) = program.provider_call() {
        let domains = program.provider_domains();
        let blocked = domains.iter().copied().find(|d| match *d {
            "binary" | "compress" | "exact" | "raster" | "science" => false,
            "pattern" => !matches!(providers, Providers::Interpreter),
            _ => true,
        });
        if domains.is_empty() || blocked.is_some() {
            return Err(Rejection::Unsupported(Unsupported {
                span: blocked
                    .and_then(|d| provider_site(program, d))
                    .unwrap_or(span),
                feature: "provider call",
            }));
        }
    }
    let lowered = Instant::now();
    let mut builder = JITBuilder::with_flags(
        &[(
            "opt_level",
            super::opt_level(false).map_err(Rejection::Backend)?,
        )],
        default_libcall_names(),
    )
    .map_err(|e| Rejection::Backend(e.to_string()))?;
    let callbacks: [*const u8; 4] = [
        enter as *const u8,
        leave as *const u8,
        trap as *const u8,
        poll as *const u8,
    ];
    for (name, address) in IMPORTS.iter().zip(callbacks) {
        builder.symbol(*name, address);
    }
    // Cranelift calls it on a CPU without the instruction. A static
    // executable has no dynamic symbol table to find the C function in.
    extern "C" fn fma(x: f64, y: f64, z: f64) -> f64 {
        crate::fmath::fma(x, y, z)
    }
    builder.symbol("fma", fma as *const u8);
    unsafe extern "C" {
        #[link_name = "shiki_jit_rt_version"]
        fn shiki_rt_version() -> u32;
        #[link_name = "shiki_jit_rt_retain"]
        fn shiki_rt_retain();
        #[link_name = "shiki_jit_rt_release"]
        fn shiki_rt_release();
        #[link_name = "shiki_jit_rt_finish"]
        fn shiki_rt_finish();
        #[link_name = "shiki_jit_rt_word"]
        fn shiki_rt_word();
        #[link_name = "shiki_jit_rt_effect"]
        fn shiki_rt_effect();
        #[link_name = "shiki_jit_rt_value"]
        fn shiki_rt_value();
        #[link_name = "shiki_jit_rt_project"]
        fn shiki_rt_project();
        #[link_name = "shiki_jit_rt_detach"]
        fn shiki_rt_detach();
        #[link_name = "shiki_jit_rt_field"]
        fn shiki_rt_field();
        #[link_name = "shiki_jit_rt_index"]
        fn shiki_rt_index();
        #[link_name = "shiki_jit_rt_text_eq"]
        fn shiki_rt_text_eq();
        #[link_name = "shiki_jit_rt_edge"]
        fn shiki_rt_edge();
        #[link_name = "shiki_jit_rt_seq"]
        fn shiki_rt_seq();
        #[link_name = "shiki_jit_rt_set_int"]
        fn shiki_rt_set_int();
        #[link_name = "shiki_jit_rt_simd"]
        fn shiki_rt_simd();
        #[link_name = "shiki_jit_rt_heap"]
        fn shiki_rt_heap();
    }
    // SAFETY: the linked C99 runtime exports this argument-free uint32_t query.
    let found = unsafe { shiki_rt_version() };
    if !shiki_rt::check_abi(found) {
        return Err(Rejection::Backend(format!(
            "native ABI mismatch: expected {}, found {found}",
            crate::ABI_VERSION
        )));
    }
    for (name, ptr) in [
        ("shiki_rt_retain", shiki_rt_retain as *const u8),
        ("shiki_rt_release", shiki_rt_release as *const u8),
        ("shiki_rt_frame", shiki_rt_frame as *const u8),
        ("shiki_rt_finish", shiki_rt_finish as *const u8),
        ("shiki_rt_effect", shiki_rt_effect as *const u8),
        ("shiki_rt_word", shiki_rt_word as *const u8),
        ("shiki_rt_value", shiki_rt_value as *const u8),
        ("shiki_rt_field", shiki_rt_field as *const u8),
        ("shiki_rt_index", shiki_rt_index as *const u8),
        ("shiki_rt_project", shiki_rt_project as *const u8),
        ("shiki_rt_detach", shiki_rt_detach as *const u8),
        ("shiki_rt_text_eq", shiki_rt_text_eq as *const u8),
        ("shiki_rt_edge", shiki_rt_edge as *const u8),
        ("shiki_rt_seq", shiki_rt_seq as *const u8),
        ("shiki_rt_set_int", shiki_rt_set_int as *const u8),
        ("shiki_rt_simd", shiki_rt_simd as *const u8),
        ("shiki_rt_heap", shiki_rt_heap as *const u8),
    ] {
        builder.symbol(name, ptr);
    }
    let adapted;
    let checked;
    let wrappers = entry::adapters(verified.program(), tests);
    let mut adapters = std::collections::BTreeMap::new();
    let verified = if wrappers.is_empty() {
        verified
    } else {
        let mut core = ir::opt::clone_program(verified.program());
        for (target, wrapper) in wrappers {
            adapters.insert(target, FnId(core.functions.len()));
            core.functions.push(wrapper);
        }
        adapted = core;
        checked = ir::verify(&adapted)
            .map_err(|errors| Rejection::Backend(ir::internal(&errors).message))?
            .with_report(verified.report());
        &checked
    };
    let mut module = JITModule::new(builder);
    let generated = policy
        .map_or_else(super::ambient, Ok)
        .and_then(|policy| {
            generate_internal(
                &mut module,
                verified,
                config,
                policy,
                false,
                loop_mode,
                false,
            )
        })
        .map_err(|e| match e {
            Error::Unsupported(u) => Rejection::Unsupported(u),
            Error::Plan(why) => Rejection::Unsupported(Unsupported {
                span: Span::default(),
                feature: why,
            }),
            Error::Verification(text) => Rejection::Backend(text),
            Error::Module(e) => Rejection::Backend(e.to_string()),
        })?;
    module
        .finalize_definitions()
        .map_err(|e| Rejection::Backend(e.to_string()))?;
    let entries = generated
        .functions
        .iter()
        .map(|&id| module.get_finalized_function(id))
        .collect();
    let functions = &verified.program().functions;
    Ok(Jit {
        adapters,
        entries,
        params: functions.iter().map(|f| f.signature.params.len()).collect(),
        results: functions
            .iter()
            .map(|f| f.signature.result.clone())
            .collect(),
        names: functions
            .iter()
            .map(|f| f.signature.item.name.clone())
            .collect(),
        spans: functions.iter().map(|f| f.signature.item.span).collect(),
        timings: Timings {
            lower: Duration::ZERO,
            codegen: lowered.elapsed(),
        },
        module: Some(module),
        generated,
    })
}

impl Jit {
    /// The first function declared with this source name.
    pub fn function(&self, name: &str) -> Option<FnId> {
        self.names.iter().position(|n| n == name).map(FnId)
    }

    /// The function whose name is declared at `span`.
    pub fn function_at(&self, span: Span) -> Option<FnId> {
        self.spans.iter().position(|s| *s == span).map(FnId)
    }

    /// Entry for a test, including its result check when fallible.
    pub fn test_entry_at(&self, span: Span) -> Option<FnId> {
        let f = self.function_at(span)?;
        Some(self.adapters.get(&f).copied().unwrap_or(f))
    }

    /// The parameter count of `f`.
    pub fn arity(&self, f: FnId) -> Option<usize> {
        self.params.get(f.0).copied()
    }

    /// Whether `f` returns `Unit`.
    pub fn returns_unit(&self, f: FnId) -> bool {
        self.results.get(f.0) == Some(&IrTy::Unit)
    }

    /// Machine code bytes across all emitted function bodies.
    pub fn code_bytes(&self) -> usize {
        self.generated.code_bytes
    }

    /// Generated CLIF text of every function, for diagnostics and tests.
    pub fn clif(&self) -> &str {
        &self.generated.clif
    }

    /// Number of sequence loops lowered via `I64X2` SIMD vectorization.
    pub fn simd_loops(&self) -> usize {
        self.generated.simd_loops
    }

    /// Bounds and overflow branches omitted from emitted code (Issue #607).
    pub fn elided_checks(&self) -> (usize, usize) {
        (
            self.generated.elided_bounds_checks,
            self.generated.elided_overflow_checks,
        )
    }

    /// Static Slot layout of every function, in Core order (Issue #609).
    pub fn slot_frames(&self) -> &[super::SlotStats] {
        &self.generated.slot_frames
    }

    /// Scalar Slot stores omitted from emitted code (Issue #611).
    pub fn elided_syncs(&self) -> usize {
        self.generated.elided_syncs
    }

    /// Emitted (own, shared) entry tests of `NativeCallCheck` (Issue #896).
    pub fn call_checks(&self) -> (usize, usize) {
        (
            self.generated.call_checks,
            self.generated.shared_call_checks,
        )
    }

    /// Entry checks left out of a loop copy, which its guard made instead
    /// (Issue #1241). The original loop still counts in [`Self::call_checks`].
    pub fn hoisted_checks(&self) -> usize {
        self.generated.hoisted_call_checks
    }

    /// Loops with a copy that only keeps the buffers of read-only arrays (#1264).
    pub fn invariant_copies(&self) -> usize {
        self.generated.invariant_copies
    }

    /// General loops with a copy, maybe of only some blocks (Issue #1255).
    pub fn general_copies(&self) -> usize {
        self.generated.general_copies
    }

    /// Branches emitted as a selection between two scalar arms (Issue #1255).
    pub fn selected_branches(&self) -> usize {
        self.generated.selected_branches
    }

    /// Run main with the CLI's Result/Option exit contract (ADR 0114).
    /// Ordinary calls, including calls to main from user code, return normally.
    pub fn run_entry(&self, main: FnId, deadline: Option<Deadline>) -> Fallible<()> {
        let f = self.adapters.get(&main).copied().unwrap_or(main);
        self.call(f, deadline).map(|_| ())
    }

    /// Run the zero-argument function `f`. A trap carries the evaluator's
    /// code, span, message and backtrace; past `deadline` the call stops at
    /// its next function entry or cycle edge and reports `SHK-R009`.
    pub fn call(&self, f: FnId, deadline: Option<Deadline>) -> Fallible<Literal> {
        let Some(mode) = std::env::var_os("SHIKI_NATIVE_COUNTS") else {
            return self.call_uncounted(f, deadline, None);
        };
        let mut counts = Counts::default();
        let result = self.call_counted(f, deadline, &mut counts);
        eprintln!(
            "alloc_count={} free_count={}\nretain_count={} release_count={}",
            counts.alloc_count, counts.free_count, counts.retain_count, counts.release_count
        );
        if mode == "full" {
            counts.print();
        }
        result
    }

    /// Capture stdout without enabling instrumentation for tests or benchmarks.
    pub fn call_uncounted(
        &self,
        f: FnId,
        deadline: Option<Deadline>,
        output: Option<&mut Vec<u8>>,
    ) -> Fallible<Literal> {
        self.invoke(f, deadline, std::ptr::null_mut(), output)
    }

    pub fn call_counted(
        &self,
        f: FnId,
        deadline: Option<Deadline>,
        counts: &mut Counts,
    ) -> Fallible<Literal> {
        self.call_with_output(f, deadline, counts, None)
    }
    pub fn call_with_output(
        &self,
        f: FnId,
        deadline: Option<Deadline>,
        counts: &mut Counts,
        output: Option<&mut Vec<u8>>,
    ) -> Fallible<Literal> {
        *counts = Counts::default();
        self.invoke(f, deadline, counts, output)
    }

    fn invoke(
        &self,
        f: FnId,
        deadline: Option<Deadline>,
        counts: *mut Counts,
        output: Option<&mut Vec<u8>>,
    ) -> Fallible<Literal> {
        if self.params.get(f.0) != Some(&0) {
            return Err(Diagnostic::new(
                "SHK-T001",
                Span::default(),
                format!("native call to f{} needs zero arguments", f.0),
            ));
        }
        let mut rt = Runtime {
            frames: &self.generated.frames,
            adapter: self.adapters.values().any(|&wrapper| wrapper == f),
            callers: vec![],
            error: None,
            deadline: deadline.map(|d| d.at),
            ticks: 0,
            output,
        };
        // Every field is an integer or a raw pointer; no host callbacks or
        // cancellation word are offered to the subset.
        let mut ctx: RtContext = unsafe { std::mem::zeroed() };
        ctx.frame = u32::MAX;
        ctx.user = std::ptr::from_mut(&mut rt).cast();
        let entry = self.entries[f.0];
        let ctx_ptr = std::ptr::from_mut(&mut ctx);
        // SAFETY: entry is finalized code of this module with the layout
        // native_abi::PointerWidth::call gives a zero-argument function of
        // this result type; rt and ctx outlive the synchronous call.
        let (status, value) = if self.generated.slots {
            let mut out = 0i64;
            // SAFETY: slot functions all use this internal ABI. The two nulls
            // denote an entry with no parent and no incoming argument record.
            let code: unsafe extern "C" fn(
                *mut RtContext,
                *mut (),
                *const (),
                *mut i64,
                *mut Counts,
            ) -> u32 = unsafe { std::mem::transmute(entry) };
            let status = unsafe {
                code(
                    ctx_ptr,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    &mut out,
                    counts,
                )
            };
            (
                status,
                match self.results[f.0] {
                    IrTy::Int => Literal::Int(out),
                    IrTy::Bool => Literal::Bool(out != 0),
                    _ => Literal::Unit,
                },
            )
        } else {
            unsafe {
                match self.results[f.0] {
                    IrTy::Int => {
                        let mut out = 0i64;
                        let code: unsafe extern "C" fn(*mut RtContext, *mut i64) -> u32 =
                            std::mem::transmute(entry);
                        (code(ctx_ptr, &mut out), Literal::Int(out))
                    }
                    IrTy::Bool => {
                        let mut out = 0u8;
                        let code: unsafe extern "C" fn(*mut RtContext, *mut u8) -> u32 =
                            std::mem::transmute(entry);
                        (code(ctx_ptr, &mut out), Literal::Bool(out != 0))
                    }
                    IrTy::Unit => {
                        let code: unsafe extern "C" fn(*mut RtContext) -> u32 =
                            std::mem::transmute(entry);
                        (code(ctx_ptr), Literal::Unit)
                    }
                    _ => {
                        return Err(Diagnostic::new(
                            "SHK-T001",
                            Span::default(),
                            format!("native call to f{} has non-scalar result", f.0),
                        ));
                    }
                }
            }
        };
        let result = match (status, rt.error.take()) {
            (0, None) => Ok(value),
            (_, Some(d)) => Err(d),
            (_, None) => Err(Diagnostic::new(
                "SHK-B002",
                self.spans[f.0],
                "native code failed without reporting a trap",
            )),
        };
        // Like the evaluator: where cancellation was noticed depends on
        // timing, so a call that ran past its deadline reports the function.
        if let Some(d) = deadline
            && result
                .as_ref()
                .map_or_else(|e| e.code == "SHK-R009", |_| true)
            && Instant::now() >= d.at
        {
            return Err(Diagnostic::new(
                "SHK-R009",
                self.spans[f.0],
                format!("test timed out after {} ms", d.ms),
            ));
        }
        result
    }
}

// Keep this private ABI in lockstep with memory.c, including future additions.
macro_rules! native_counts {
    ($($field:ident),+ $(,)?) => {
        #[repr(C)]
        #[derive(Debug, Default, Clone, Copy)]
        pub struct Counts {
            $(pub $field: usize,)+
        }

        impl Counts {
            fn print(&self) {
                eprintln!(concat!("native_counts", $(" ", stringify!($field), "={}"),+), $(self.$field),+);
            }
        }

        #[test]
        fn counts_match_c_runtime() {
            unsafe extern "C" {
                fn shiki_jit_counts_layout(field: *const std::ffi::c_char) -> usize;
            }
            // SAFETY: constant NUL-terminated strings, no retained pointers.
            unsafe {
                assert_eq!(std::mem::size_of::<Counts>(), shiki_jit_counts_layout(c"size".as_ptr()));
                assert_eq!(std::mem::align_of::<Counts>(), shiki_jit_counts_layout(c"align".as_ptr()));
                $(assert_eq!(std::mem::offset_of!(Counts, $field),
                    shiki_jit_counts_layout(concat!(stringify!($field), "\0").as_ptr().cast()),
                    stringify!($field));)+
            }
        }
    };
}

native_counts!(
    alloc_count,
    free_count,
    retain_count,
    release_count,
    malloc_count,
    malloc_bytes,
    calloc_count,
    calloc_bytes,
    realloc_count,
    realloc_bytes,
    payload_bytes,
    zero_init_bytes,
    frame_count,
    chunk_count,
    chunk_reuse_count,
    frame_init_bytes,
    copy_bytes,
    cow_count,
    cow_bytes,
    opcode_count,
    worker_count,
    frameless_count,
    sync_count,
    reload_count,
    vector_checks_elided,
    inline_count,
    reuse_candidate_count,
    reuse_hit_count,
    reuse_shared_count,
    reuse_incompatible_count,
    reuse_abandoned_count,
);

/// Per-call state behind `RtContext::user`.
struct Runtime<'a> {
    frames: &'a [Frame],
    // The private outermost call is invisible to backtraces and depth checks.
    adapter: bool,
    output: Option<&'a mut Vec<u8>>,
    /// Caller locations of the active frames below the current one.
    callers: Vec<u32>,
    error: Option<Diagnostic>,
    deadline: Option<Instant>,
    ticks: u32,
}

/// Function entries between deadline checks. Loop polls have their own budget.
const TICKS_PER_CHECK: u32 = 1024;

impl Runtime<'_> {
    /// Record `d` with the evaluator's backtrace: the trapping function at
    /// the trap, then every caller at its call site, innermost first.
    fn fail(&mut self, id: u32, mut d: Diagnostic) -> u32 {
        let skip = usize::from(self.adapter);
        if self.callers.len() >= skip {
            d.push_frame(&self.frames[id as usize].name, d.span);
        }
        for &caller in self.callers.iter().skip(skip).rev() {
            let f = &self.frames[caller as usize];
            d.push_frame(&f.name, f.span);
        }
        self.error.get_or_insert(d);
        1
    }

    fn expired_on_entry(&mut self) -> bool {
        let Some(at) = self.deadline else {
            return false;
        };
        self.ticks = self.ticks.wrapping_add(1);
        self.ticks.is_multiple_of(TICKS_PER_CHECK) && Instant::now() >= at
    }

    fn cancel(&mut self, id: u32) -> u32 {
        let span = self.frames[id as usize].span;
        self.fail(id, Diagnostic::new("SHK-R009", span, "test timed out"))
    }
}

/// # Safety
/// `ctx.user` points to the [`Runtime`] of the running [`Jit::call`].
unsafe fn runtime<'a>(ctx: &RtContext) -> &'a mut Runtime<'a> {
    unsafe { &mut *ctx.user.cast::<Runtime>() }
}

extern "C" fn enter(ctx: &mut RtContext, id: u32) -> u32 {
    let rt = unsafe { runtime(ctx) };
    let limit = CALL_DEPTH_LIMIT + usize::from(rt.adapter);
    if ctx.depth as usize == limit && rt.frames[id as usize].name == "<closure>" {
        let span = rt.frames[ctx.frame as usize].span;
        return rt.fail(
            ctx.frame,
            Diagnostic::new("SHK-R005", span, "call depth limit exceeded"),
        );
    }
    if ctx.depth > 0 {
        rt.callers.push(ctx.frame);
    }
    let status = if ctx.depth as usize == limit {
        let span = rt.frames[id as usize].span;
        rt.fail(
            id,
            Diagnostic::new("SHK-R005", span, "call depth limit exceeded"),
        )
    } else if rt.expired_on_entry() {
        rt.cancel(id)
    } else {
        0
    };
    if status != 0 {
        // A function that never entered also never leaves.
        if ctx.depth > 0 {
            rt.callers.pop();
        }
        return status;
    }
    ctx.depth += 1;
    ctx.frame = id;
    0
}

extern "C" fn leave(ctx: &mut RtContext, previous: u32) {
    let rt = unsafe { runtime(ctx) };
    ctx.depth -= 1;
    if ctx.depth > 0 {
        rt.callers.pop();
    }
    ctx.frame = previous;
}

extern "C" fn poll(ctx: &mut RtContext) -> u32 {
    let rt = unsafe { runtime(ctx) };
    // Slots already amortizes this callback over 64 backedges. Applying
    // the entry divider again could miss the deadline for an entire loop.
    if rt.deadline.is_some_and(|at| Instant::now() >= at) {
        rt.cancel(ctx.frame)
    } else {
        0
    }
}

#[unsafe(export_name = "shiki_jit_trap")]
extern "C" fn trap(ctx: &mut RtContext, t: &Trap) -> u32 {
    let rt = unsafe { runtime(ctx) };
    let mut code = match t.code {
        n if n == TrapCode::Overflow as u32 => "SHK-R001",
        n if n == TrapCode::DivideByZero as u32 => "SHK-R002",
        n if n == TrapCode::Explicit as u32 => EXPLICIT_TRAP,
        n if n == TrapCode::Bounds as u32 => "SHK-R007",
        n if n == TrapCode::ValueDepth as u32 => "SHK-R005",
        n if n == TrapCode::Host as u32 => "SHK-R006",
        n if n == TrapCode::Unhandled as u32 => "SHK-E001",
        n if n == TrapCode::Contract as u32 => "SHK-R004",
        _ => "SHK-B002",
    };
    let span = Span {
        file: t.span.file as usize,
        start: t.span.start as usize,
        end: t.span.end as usize,
    };
    // Copy the message before a dynamic bounds buffer goes out of scope.
    let message = unsafe { std::slice::from_raw_parts(t.message, t.len) };
    let mut text = String::from_utf8_lossy(message).into_owned();
    if code == EXPLICIT_TRAP
        && text.len() >= 9
        && text.starts_with("SHK-R")
        && text.as_bytes()[5..8].iter().all(u8::is_ascii_digit)
        && text.as_bytes()[8] == b' '
        && let Some(explicit) = [
            "SHK-R001", "SHK-R002", "SHK-R003", "SHK-R004", "SHK-R005", "SHK-R006", "SHK-R007",
            "SHK-R008", "SHK-R009", "SHK-R010", "SHK-R011", "SHK-R012",
        ]
        .into_iter()
        .find(|c| text.starts_with(c))
    {
        code = explicit;
        text.drain(..9);
    }
    rt.fail(t.frame, Diagnostic::new(code, span, text))
}

#[repr(C)]
struct ProviderBuffer {
    data: *mut u8,
    len: usize,
}

#[unsafe(no_mangle)]
extern "C" fn shiki_jit_format_bigint(
    data: *const u8,
    len: usize,
    out: &mut ProviderBuffer,
) -> u32 {
    provider_input(data, len, out, crate::standard::jit_format_bigint)
}

#[unsafe(no_mangle)]
extern "C" fn shiki_jit_packet(data: *const u8, len: usize, out: &mut ProviderBuffer) -> u32 {
    provider_input(data, len, out, crate::standard::jit_packet)
}

fn provider_input(
    data: *const u8,
    len: usize,
    out: &mut ProviderBuffer,
    run: fn(&[u8]) -> Option<Vec<u8>>,
) -> u32 {
    if data.is_null() || len > isize::MAX as usize {
        return 1;
    }
    // SAFETY: the slot runtime borrows the input for this synchronous call
    // and initializes a disjoint, empty output descriptor.
    let input = unsafe { std::slice::from_raw_parts(data, len) };
    provider_reply(out, || run(input))
}

fn provider_reply(
    out: &mut ProviderBuffer,
    run: impl FnOnce() -> Option<Vec<u8>> + std::panic::UnwindSafe,
) -> u32 {
    let bytes = match std::panic::catch_unwind(run) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return 1,
        Err(payload) => {
            // Match the provider ABI even for a payload whose Drop panics.
            std::mem::forget(payload);
            return 2;
        }
    };
    out.len = bytes.len();
    out.data = Box::into_raw(bytes.into_boxed_slice()).cast();
    0
}

#[cfg(all(test, panic = "unwind"))]
#[test]
fn jit_provider_distinguishes_invalid_packets_from_panics() {
    let mut out = ProviderBuffer {
        data: std::ptr::null_mut(),
        len: 0,
    };
    assert_eq!(provider_reply(&mut out, || None), 1);
    assert_eq!(provider_reply(&mut out, || panic!("provider panic")), 2);
    assert!(out.data.is_null());
    assert_eq!(provider_reply(&mut out, || Some(vec![1])), 0);
    assert_eq!(out.len, 1);
    shiki_jit_packet_free(&mut out);
    assert!(out.data.is_null());
}

#[unsafe(no_mangle)]
extern "C" fn shiki_jit_packet_free(out: &mut ProviderBuffer) {
    if !out.data.is_null() {
        let raw = std::ptr::slice_from_raw_parts_mut(out.data, out.len);
        // SAFETY: the runtime frees each reply once, after copying its bytes.
        drop(unsafe { Box::from_raw(raw) });
        out.data = std::ptr::null_mut();
        out.len = 0;
    }
}

#[unsafe(no_mangle)]
extern "C" fn shiki_jit_write(ctx: &mut RtContext, bytes: *const u8, len: usize) -> i32 {
    use std::io::Write;
    // SAFETY: synchronous host call from the value printer, which keeps
    // its bytes and context alive until this callback returns.
    let bytes = unsafe { std::slice::from_raw_parts(bytes, len) };
    let rt = unsafe { runtime(ctx) };
    if let Some(out) = &mut rt.output {
        out.extend_from_slice(bytes);
        0
    } else {
        let mut stdout = std::io::stdout().lock();
        i32::from(
            stdout
                .write_all(bytes)
                .and_then(|()| stdout.flush())
                .is_err(),
        )
    }
}

#[unsafe(no_mangle)]
extern "C" fn shiki_jit_write_err(bytes: *const u8, len: usize) -> i32 {
    use std::io::Write;
    // SAFETY: as for `shiki_jit_write`.
    let bytes = unsafe { std::slice::from_raw_parts(bytes, len) };
    let mut stderr = std::io::stderr().lock();
    i32::from(
        stderr
            .write_all(bytes)
            .and_then(|()| stderr.flush())
            .is_err(),
    )
}

unsafe extern "C" {
    #[link_name = "shiki_jit_rt_frame"]
    fn shiki_rt_frame(
        ctx: *mut RtContext,
        parent: *mut (),
        call: *const (),
        counts: *mut Counts,
        params: *const (),
    ) -> *mut ();
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;
    use crate::native_abi::RtSpan;

    #[repr(C)]
    struct Site {
        imm: i64,
        span: RtSpan,
        dst: u32,
        n: u32,
    }

    #[test]
    fn frame_oom_reports_b002() {
        let span = Span {
            file: 0,
            start: 3,
            end: 7,
        };
        let frames = [Frame {
            function: FnId(0),
            name: "main".into(),
            span,
        }];
        let mut rt = Runtime {
            frames: &frames,
            adapter: false,
            output: None,
            callers: vec![],
            error: None,
            deadline: None,
            ticks: 0,
        };
        let mut ctx: RtContext = unsafe { std::mem::zeroed() };
        ctx.depth = 1;
        ctx.frame = 0;
        ctx.user = std::ptr::from_mut(&mut rt).cast();
        let mut counts = Counts::default();
        let params = Site {
            imm: -1,
            span: RtSpan {
                file: 0,
                start: 3,
                end: 7,
            },
            dst: 0,
            n: 0,
        };
        let ptr = unsafe {
            shiki_rt_frame(
                &mut ctx,
                std::ptr::null_mut(),
                std::ptr::null(),
                &mut counts,
                std::ptr::from_ref(&params).cast(),
            )
        };
        assert!(ptr.is_null());
        let d = rt.error.expect("expected OOM diagnostic");
        assert_eq!(d.code, "SHK-B002");
        assert_eq!(d.message, "allocation failed");
        assert_eq!(d.span, span);
    }
}

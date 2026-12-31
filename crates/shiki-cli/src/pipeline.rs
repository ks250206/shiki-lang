//! Pipeline selection and execution-route accounting (ADR 0262, #459).
//!
//! `shiki run` and `shiki build` take `--pipeline auto|core|legacy` (or
//! `SHIKI_PIPELINE`, the flag winning). Epic #455 moves every backend onto
//! the shared Core IR; until a target's Core path is wired, `auto` falls
//! back to the existing backend and `core` refuses to run at all.
//!
//! `shiki build --target native` never falls back (ADR 0368, #591) and
//! `shiki build --target wasm` (including omitted `--target`) never falls back
//! either (ADR 0373, #653): `auto` refuses with `SHK-B001` what direct
//! compilation cannot lower, as `core` does, and only explicit `legacy`
//! bundles the evaluator (emitting deprecation warning `SHK-B007`).
//!
//! JavaScript run, build, TypeScript packages and benchmarks accept only
//! `auto` and `core`. Both require verified Core before emission (ADR 0464).
//!
//! `shiki run --target interpreter` is wired (ADR 0263, #463): [`interpreter`]
//! lowers, verifies and compiles the program for the Phase 0 VM before it
//! runs anything. `core` and `auto` then run it there and only there; a
//! program outside the Core subset makes `core` refuse and `auto` fall back
//! to the evaluator, which has not yet started.
//!
//! The route that actually ran is recorded from inside the branch that ran
//! it: every legacy evaluator or lowerer calls [`enter_legacy`] before it
//! does anything, so a `--pipeline core` run that reached a legacy backend
//! by mistake is reported as `legacy_fallback`, never as `core`. Records go
//! only to the file named by `SHIKI_PIPELINE_TRACE`, one JSON line per
//! process, so standard output and standard error stay exactly as they were.
//! Besides its final route the line lists the events that led there, in
//! order: see [`route`]. Neither the trace nor `--pipeline core` selects a
//! different frontend.
//!
//! `shiki run --target jit` and `shiki test --target jit` (ADR 0274) are an
//! explicit choice of the Core path compiled by Cranelift: [`jit`] compiles
//! the whole program before anything runs and refuses what it cannot
//! compile under every pipeline, so `auto` never falls back there. With
//! `SHIKI_JIT_TIMINGS` naming a file, [`timings`] appends one JSON line with
//! the time spent in the frontend, in lowering, in code generation and in
//! execution, each measured separately.

// The WASI guest has no compiler host library.
#[cfg(target_family = "wasm")]
#[allow(dead_code)]
#[path = "compiler_host/route.rs"]
pub mod route;
use serde_json::{Value, json};
#[cfg(not(target_family = "wasm"))]
pub use shiki_compiler::compiler_host::route;
use shiki_syntax::{Diagnostic, Span};
use std::sync::OnceLock;

/// The pipeline asked for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Requested {
    Auto,
    Core,
    Legacy,
}

impl Requested {
    pub const VALUES: &'static [&'static str] = &["auto", "core", "legacy"];

    fn parse(text: &str) -> Option<Self> {
        match text {
            "auto" => Some(Self::Auto),
            "core" => Some(Self::Core),
            "legacy" => Some(Self::Legacy),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Core => "core",
            Self::Legacy => "legacy",
        }
    }
}

/// Why the Core IR path did not run: the target or mode has none yet.
/// Non-JS bindings, Component/Browser/WIT and MIR still use the legacy generator.
pub const CORE_NOT_WIRED: &str = "core_pipeline_not_wired";
/// Why the Core IR path did not run a program on a wired target: lowering,
/// verification or code generation rejected it before execution.
pub const CORE_UNSUPPORTED: &str = "core_unsupported";
/// The reason recorded when the test-only hook pushed a `core` run onto a
/// legacy backend (see [`FORCE_LEGACY_ENV`]).
pub const FORCED_REASON: &str = "forced_legacy_fallback";
/// Test-only: under `--pipeline core`, skip the guard and run the legacy
/// backend, the way a dispatch bug would. Only the trace shows it; the
/// conformance harness must then fail the case (ADR 0262).
pub const FORCE_LEGACY_ENV: &str = "SHIKI_TEST_FORCE_LEGACY_FALLBACK";

static REQUESTED: OnceLock<Requested> = OnceLock::new();
/// The reason `auto` falls back on a wired target, set by [`prepare`].
static FALLBACK: OnceLock<&'static str> = OnceLock::new();

/// Choose the pipeline from the flag, else `SHIKI_PIPELINE`, else `auto`.
/// Returns the rejected text when either holds an unknown value.
pub fn select(flag: Option<&str>) -> Result<Requested, (&'static str, String)> {
    let chosen = match flag {
        Some(text) => Requested::parse(text).ok_or(("--pipeline", text.to_owned()))?,
        None => match std::env::var("SHIKI_PIPELINE") {
            Ok(text) if !text.is_empty() => {
                Requested::parse(&text).ok_or(("SHIKI_PIPELINE", text))?
            }
            _ => Requested::Auto,
        },
    };
    let _ = REQUESTED.set(chosen);
    Ok(chosen)
}

pub fn requested() -> Requested {
    *REQUESTED.get().unwrap_or(&Requested::Auto)
}

/// Whether the Core IR path can run `command` on `target`: `run --target
/// interpreter`, `run|build` on native, WASM and JS, and `run|test --target
/// jit` are wired. Each backend still checks the program with [`prepare`] or
/// [`jit`].
fn core_support(command: &str, target: &str) -> Result<(), &'static str> {
    if command == "run" && target == "interpreter"
        || matches!(command, "run" | "build")
            && matches!(target, "native" | "wasm" | "wasip2" | "js")
        || command == "build" && matches!(target, "wit" | "component" | "browser")
        || matches!(command, "run" | "build" | "science") && target == "gpu"
        || target == "jit"
    {
        Ok(())
    } else {
        Err(CORE_NOT_WIRED)
    }
}

fn forced_legacy() -> bool {
    std::env::var(FORCE_LEGACY_ENV).is_ok_and(|v| v == "1")
}

/// Before any side effect of the program: under `core`, refuse a target
/// whose Core path is not wired, recording `unsupported`.
pub fn gate(command: &str, target: &str, bindings: bool) -> Result<(), Diagnostic> {
    if requested() != Requested::Core {
        return Ok(());
    }
    let Err(reason) = (if bindings {
        Err(CORE_NOT_WIRED)
    } else {
        core_support(command, target)
    }) else {
        return Ok(());
    };
    if forced_legacy() {
        // The legacy entry records the route that really runs.
        return Ok(());
    }
    record(command, target, "unsupported", Some(reason));
    Err(Diagnostic::new(
        "SHK-B001",
        Span::default(),
        format!(
            "--pipeline core does not support the {target} target yet ({reason}); \
             use --pipeline auto or --pipeline legacy"
        ),
    ))
}

/// `shiki run --target interpreter`, after type checking and before any side
/// effect: the program compiled for the Phase 0 VM when it is to run there.
/// The route is recorded here, before execution, so a run that traps is
/// still `core`. `None` means the legacy evaluator runs instead (and records
/// its own route); an error means `core` refused the program.
pub fn interpreter(
    command: &str,
    checked: &shiki_interpreter::Checked<'_>,
    policy: bool,
) -> Result<Option<shiki_interpreter::ir::CoreMain>, Diagnostic> {
    let requested = requested();
    if requested == Requested::Legacy || requested == Requested::Core && forced_legacy() {
        return Ok(None);
    }
    if requested == Requested::Auto
        && (shiki_interpreter::ir::has_async_main(checked) || checked.has_parallel_arrays())
    {
        let _ = FALLBACK.set(CORE_UNSUPPORTED);
        return Ok(None);
    }
    let opt_config = shiki_interpreter::ir::opt::OptConfig::from_env()
        .map_err(|e| Diagnostic::new("SHK-B001", Span::default(), e.to_string()))?;
    prepare(command, "interpreter", || {
        // A policy grants effects; Core does not enforce one (it performs only
        // Console), so leave a policy's validation and use to the evaluator.
        if policy {
            Err(shiki_interpreter::Unsupported {
                span: Span::default(),
                feature: "policy",
            })
        } else {
            shiki_interpreter::ir::prepare_main_with_config(checked, &opt_config)
        }
    })
}

/// Choose the route once, before the backend starts executing or writing.
pub fn prepare<T>(
    command: &str,
    target: &str,
    lower: impl FnOnce() -> Result<T, shiki_interpreter::Unsupported>,
) -> Result<Option<T>, Diagnostic> {
    let requested = requested();
    if requested == Requested::Legacy || requested == Requested::Core && forced_legacy() {
        return Ok(None);
    }
    match lower() {
        Ok(prepared) => {
            record(command, target, "core", None);
            Ok(Some(prepared))
        }
        // A compiler bug is final. Another pipeline would only hide it.
        Err(u) if let Some(d) = u.internal() => {
            reject(d.code, &d.message, d.span);
            record(command, target, "unsupported", Some(CORE_UNSUPPORTED));
            Err(d)
        }
        Err(u) if requested == Requested::Auto => {
            reject("SHK-B001", u.feature, u.span);
            let _ = FALLBACK.set(CORE_UNSUPPORTED);
            Ok(None)
        }
        Err(u) => {
            reject("SHK-B001", u.feature, u.span);
            record(command, target, "unsupported", Some(CORE_UNSUPPORTED));
            Err(Diagnostic::new(
                "SHK-B001",
                u.span,
                format!(
                    "--pipeline core does not support this program on the {target} target yet \
                     ({CORE_UNSUPPORTED}: {}); use --pipeline auto or --pipeline legacy",
                    u.feature
                ),
            ))
        }
    }
}

/// The host publishes bindings and times benchmarks. Record the frontend
/// that actually produced the verified Core module for each request.
#[cfg(not(target_family = "wasm"))]
pub fn javascript<T>(
    command: &str,
    stage2: bool,
    generate: impl FnOnce() -> Result<Result<T, Diagnostic>, shiki_interpreter::Unsupported>,
) -> Result<T, Diagnostic> {
    if requested() == Requested::Legacy {
        return Err(reject_legacy(command, "js"));
    }
    let result = generate()
        .map_err(|u| u.diagnostic(|reason| format!("unsupported on the js target: {reason}")))
        .flatten();
    let stage = stage2.then(|| {
        if std::env::var_os("SHIKI_STAGE2_BIN").is_some() {
            "external"
        } else {
            "embedded"
        }
    });
    let (actual, reason) = match &result {
        Ok(_) => ("core", None),
        Err(d) => {
            reject(d.code, &d.message, d.span);
            ("unsupported", Some(CORE_UNSUPPORTED))
        }
    };
    route::finish(stage, command, "js", requested().name(), actual, reason);
    result
}

#[cfg(not(target_family = "wasm"))]
pub fn refuse_js_handoff(command: &str) -> Diagnostic {
    let message =
        "Stage 2 requested host compilation for JavaScript. Use a matching Core JS compiler.";
    if route::rejection().is_none() {
        route::note(
            "stage2_rejected",
            route::By::Stage2,
            json!({"phase": "generate", "code": "SHK-B001", "feature": message}),
        );
    }
    let stage = if std::env::var_os("SHIKI_STAGE2_BIN").is_some() {
        "external"
    } else {
        "embedded"
    };
    route::finish(
        Some(stage),
        command,
        "js",
        requested().name(),
        "unsupported",
        Some(CORE_UNSUPPORTED),
    );
    Diagnostic::new("SHK-B001", Span::default(), message)
}

/// The JIT target's reason for refusing a program: lowering, verification,
/// ABI planning or code generation rejected it before execution.
#[cfg(not(target_family = "wasm"))]
pub const JIT_UNSUPPORTED: &str = CORE_UNSUPPORTED;
/// Why a Core-only target refused `--pipeline legacy`.
pub const LEGACY_UNSUPPORTED: &str = "legacy_pipeline_unsupported";

/// Whether only Core can generate this command's output.
pub fn core_only(command: &str, target: &str) -> bool {
    match target {
        "js" => matches!(command, "run" | "build" | "bench"),
        "gpu" => matches!(command, "science" | "build"),
        "wit" | "component" | "browser" => command == "build",
        _ => false,
    }
}

/// Nothing is generated, so the record has no rejected program.
pub fn reject_legacy(command: &str, target: &str) -> Diagnostic {
    record(command, target, "unsupported", Some(LEGACY_UNSUPPORTED));
    Diagnostic::new(
        "SHK-B001",
        Span::default(),
        format!("--pipeline legacy is not supported for {command} --target {target}"),
    )
}
/// Cranelift failed on a program it accepted: a compiler bug, never a
/// reason to fall back.
#[cfg(not(target_family = "wasm"))]
pub const JIT_BACKEND: &str = "jit_backend_error";

/// `shiki run|test --target jit` (ADR 0274), after type checking and before
/// any side effect: the whole program lowered, verified and compiled to
/// machine code. The caller records [`enter_jit`] once entry-point or test
/// selection checks pass (or [`jit_unsupported`] if they refuse). `None` only
/// under the test hook of `--pipeline core` (see [`FORCE_LEGACY_ENV`]): the
/// caller then runs the evaluator, which records the fallback. `retry` may
/// compile a program outside the subset in another way.
#[cfg(not(target_family = "wasm"))]
pub fn jit(
    command: &str,
    checked: &shiki_interpreter::Checked<'_>,
    specialized: Option<&shiki_interpreter::ir::Verified<'_>>,
    retry: impl FnOnce(
        &shiki_interpreter::ir::Unsupported,
    ) -> Option<shiki_interpreter::native_codegen::jit::Jit>,
) -> Result<Option<shiki_interpreter::native_codegen::jit::Jit>, Diagnostic> {
    use shiki_interpreter::native_codegen::jit::{self, Rejection};
    match requested() {
        Requested::Legacy => {
            record(command, "jit", "unsupported", Some(LEGACY_UNSUPPORTED));
            return Err(Diagnostic::new(
                "SHK-B001",
                Span::default(),
                "--target jit is the Core pipeline compiled by Cranelift; \
                 it cannot use --pipeline legacy",
            ));
        }
        Requested::Core if forced_legacy() => return Ok(None),
        _ => {}
    }
    let compile = if command == "test" {
        jit::compile_tests
    } else {
        jit::compile
    };
    match specialized.map_or_else(|| compile(checked), jit::compile_verified) {
        Ok(compiled) => Ok(Some(compiled)),
        Err(Rejection::Unsupported(u)) => {
            if let Some(compiled) = retry(&u) {
                return Ok(Some(compiled));
            }
            record(command, "jit", "unsupported", Some(JIT_UNSUPPORTED));
            Err(u.diagnostic(jit_unsupported_message))
        }
        Err(Rejection::Backend(why)) => {
            record(command, "jit", "unsupported", Some(JIT_BACKEND));
            Err(Diagnostic::new(
                "SHK-B002",
                Span::default(),
                format!("Cranelift could not compile this program: {why}"),
            ))
        }
    }
}

#[cfg(not(target_family = "wasm"))]
fn jit_unsupported_message(feature: &str) -> String {
    format!(
        "--target jit does not support this program yet ({JIT_UNSUPPORTED}: {feature}); \
         nothing was run; use the default target"
    )
}

/// What [`jit`] reports when another lowering refuses `feature`.
#[cfg(not(target_family = "wasm"))]
pub fn jit_refusal(feature: &str, span: Span) -> Diagnostic {
    Diagnostic::new("SHK-B001", span, jit_unsupported_message(feature))
}

#[cfg(not(target_family = "wasm"))]
static STARTED: OnceLock<std::time::Instant> = OnceLock::new();

/// At the top of `main`: the reference point of `processUs`.
#[cfg(not(target_family = "wasm"))]
pub fn process_started() {
    let _ = STARTED.set(std::time::Instant::now());
}

/// The separated JIT timings of one run (ADR 0274).
#[cfg(not(target_family = "wasm"))]
pub struct Timings {
    /// Loading, parsing and type checking.
    pub frontend: std::time::Duration,
    pub jit: shiki_interpreter::native_codegen::jit::Timings,
    /// The first execution: `main`, or every selected test.
    pub execution: std::time::Duration,
    /// Further executions of the same compiled `main`, without recompiling.
    pub iterations: Vec<std::time::Duration>,
}

/// `SHIKI_JIT_ITERATIONS`: how often `shiki run --target jit` calls the
/// compiled `main` again after the first run, for warm timings. The native
/// subset has no effects, so the repetitions are not observable.
#[cfg(not(target_family = "wasm"))]
pub fn iterations() -> usize {
    std::env::var("SHIKI_JIT_ITERATIONS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

/// Append the timings to `SHIKI_JIT_TIMINGS`, if set. Like the route trace,
/// a file that cannot be written is skipped.
#[cfg(not(target_family = "wasm"))]
pub fn timings(command: &str, t: &Timings) {
    use std::io::Write;
    let Some(path) = std::env::var_os("SHIKI_JIT_TIMINGS").filter(|p| !p.is_empty()) else {
        return;
    };
    let us = |d: std::time::Duration| d.as_secs_f64() * 1e6;
    let mut warm: Vec<f64> = t.iterations.iter().map(|d| us(*d)).collect();
    warm.sort_by(f64::total_cmp);
    let rank = |q: f64| {
        (!warm.is_empty())
            .then(|| warm[((warm.len() as f64 * q).ceil() as usize).clamp(1, warm.len()) - 1])
    };
    let line = json!({
        "schemaVersion": 1,
        "command": command,
        "target": "jit",
        "frontendUs": us(t.frontend),
        "lowerUs": us(t.jit.lower),
        "codegenUs": us(t.jit.codegen),
        "executionUs": us(t.execution),
        "processUs": STARTED.get().map(|s| us(s.elapsed())),
        "iterations": warm.len(),
        "iterationMedianUs": rank(0.5),
        "iterationP95Us": rank(0.95),
    });
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{line}");
    }
}

/// At the entry of every legacy evaluator, code generator or lowerer.
pub fn enter_legacy(command: &str, target: &str) {
    let to = if matches!(target, "interpreter" | "jit" | "gpu") {
        "evaluator"
    } else {
        "legacy_backend"
    };
    fall_back(command, target, to);
}

/// `auto` is the only pipeline that may move a program to a legacy
/// implementation by itself. Say so in the event, and name the destination.
fn fall_back(command: &str, target: &str, to: &str) {
    let permitted = match requested() {
        Requested::Legacy => None,
        Requested::Auto => Some(json!("auto")),
        Requested::Core if forced_legacy() => Some(json!("test_hook")),
        Requested::Core => Some(Value::Null),
    };
    if let Some(permitted) = permitted {
        route::note(
            "fallback",
            route::By::Host,
            json!({"to": to, "permittedBy": permitted}),
        );
    }
    match requested() {
        Requested::Legacy => record(command, target, "legacy", None),
        Requested::Auto => {
            let reason = FALLBACK.get().copied().unwrap_or(CORE_NOT_WIRED);
            record(command, target, "legacy_fallback", Some(reason))
        }
        // Only reachable past the guard: the hook, or a dispatch bug.
        Requested::Core => {
            let reason = if forced_legacy() {
                FORCED_REASON
            } else {
                "core_guard_bypassed"
            };
            record(command, target, "legacy_fallback", Some(reason));
        }
    }
}

/// The host decides the route. The first decision of a process is final.
fn record(command: &str, target: &str, route: &str, reason: Option<&str>) {
    route::finish(None, command, target, requested().name(), route, reason);
}

/// The sources that host spans refer to. Only events read them.
static SOURCES: OnceLock<Vec<(String, String)>> = OnceLock::new();

pub fn trace_sources(sources: &[(String, String)]) {
    if route::enabled() {
        let _ = SOURCES.set(sources.to_vec());
    }
}

fn located(code: &str, feature: &str, span: Span, sources: &[(String, String)]) -> Value {
    let mut fields = json!({"code": code, "feature": feature});
    if span.end > span.start
        && let Some((path, text)) = sources.get(span.file)
    {
        let (line, column) = crate::lines::line_column(text, span.start);
        fields["span"] = json!({"file": path, "startByte": span.start, "endByte": span.end});
        fields["line"] = json!(line);
        fields["column"] = json!(column);
    }
    fields
}

/// The host's own attempt failed. A step that already explained the failure
/// as an event returns it as this diagnostic too: keep the first.
pub fn reject(code: &str, feature: &str, span: Span) {
    reject_in("generate", code, feature, span);
}

fn reject_in(phase: &str, code: &str, feature: &str, span: Span) {
    if !route::host_rejected() {
        note_rejection(phase, code, feature, span);
    }
}

fn note_rejection(phase: &str, code: &str, feature: &str, span: Span) {
    let sources = SOURCES.get().map_or(&[][..], Vec::as_slice);
    let mut fields = located(code, feature, span, sources);
    fields["phase"] = json!(phase);
    route::note("host_rejected", route::By::Host, fields);
}

/// The program was sent to the bundled runner, which cannot run it either.
#[cfg(not(target_family = "wasm"))]
pub fn bundle_refused(d: &Diagnostic) {
    reject_in("bundle", d.code, &d.message, d.span);
}

/// A second direct attempt failed too. The first failure stays the first.
#[cfg(not(target_family = "wasm"))]
pub fn unsupported_twice(command: &str, target: &str, first: &Diagnostic, second: &Diagnostic) {
    reject(first.code, &first.message, first.span);
    if (&first.message, first.span) != (&second.message, second.span) {
        note_rejection("generate", second.code, &second.message, second.span);
    }
    record(command, target, "unsupported", Some(CORE_UNSUPPORTED));
}

/// The file a host build published.
#[cfg(not(target_family = "wasm"))]
pub fn published(artifact: &str, bytes: usize) {
    route::output(route::By::Host, artifact, bytes as u64);
}

/// The host cannot build or run the program on a target without a fallback.
#[cfg(not(target_family = "wasm"))]
pub fn unsupported(command: &str, target: &str, d: &Diagnostic) {
    reject(d.code, &d.message, d.span);
    record(command, target, "unsupported", Some(CORE_UNSUPPORTED));
}

/// An explicit Core request never permits a bundled runner.
#[cfg(not(target_family = "wasm"))]
pub fn native_core() -> bool {
    requested() == Requested::Core && !forced_legacy()
}

#[cfg(not(target_family = "wasm"))]
use shiki_compiler::compiler_host::native::{self, Rejection};

#[cfg(not(target_family = "wasm"))]
struct NativeHandoff {
    rejection: Option<Rejection>,
    object: bool,
}

#[cfg(not(target_family = "wasm"))]
static NATIVE_HANDOFF: OnceLock<NativeHandoff> = OnceLock::new();

/// Defer refusal until the host checker confirms that the program is valid.
/// Only a build handoff counts here, never a Stage 2 preflight check.
#[cfg(not(target_family = "wasm"))]
pub fn native_handoff(flags: &[String]) {
    let rejection = (requested() != Requested::Legacy).then(|| {
        native::take_rejection().unwrap_or_else(|| {
            let file = flags
                .iter()
                .find(|s| s.ends_with(".shiki"))
                .map_or("", String::as_str);
            Rejection::new("Stage 2 requested host compilation", file, "", 0, 0)
        })
    });
    // A request for host normalization still emits a real Core object.
    let rejection = rejection.filter(|r| !r.normalize);
    let object = flags.windows(2).any(|a| a == ["--emit", "obj"]);
    let _ = NATIVE_HANDOFF.set(NativeHandoff { rejection, object });
}

#[cfg(not(target_family = "wasm"))]
pub fn native_stage2_handoff() -> bool {
    NATIVE_HANDOFF.get().is_some()
}

#[cfg(not(target_family = "wasm"))]
pub fn native_object(output: Option<&str>) -> bool {
    NATIVE_HANDOFF.get().is_some_and(|h| h.object)
        || output.is_some_and(|p| native::object_output(std::path::Path::new(p)))
}

/// A misspelled optimizer switch is a user error on either frontend,
/// never a reason to enter the runner.
#[cfg(not(target_family = "wasm"))]
pub fn validate_native_options() -> Result<(), Diagnostic> {
    if !native_runner() {
        shiki_interpreter::ir::opt::OptConfig::from_env()
            .map_err(|e| Diagnostic::new("SHK-B001", Span::default(), e.to_string()))?;
        shiki_interpreter::native_abi::NativeOptConfig::from_env()
            .map_err(|e| Diagnostic::new("SHK-B001", Span::default(), e.to_string()))?;
    }
    Ok(())
}

#[cfg(not(target_family = "wasm"))]
pub fn native_runner() -> bool {
    NATIVE_HANDOFF.get().is_some_and(|h| h.rejection.is_some()) || use_runner()
}

/// Only the final publisher knows whether the host produced an object
/// or bundled the runner. Never count a Stage 2 handoff as a second build.
#[cfg(not(target_family = "wasm"))]
pub fn native_result(rejection: Option<&Rejection>, refused: bool, explain: bool, json: bool) {
    let rejection = NATIVE_HANDOFF
        .get()
        .and_then(|h| h.rejection.as_ref())
        .or(rejection);
    let (route, reason) = if refused {
        ("unsupported", Some(CORE_UNSUPPORTED))
    } else if requested() == Requested::Legacy {
        ("legacy", None)
    } else if forced_legacy() && requested() == Requested::Core {
        ("legacy_fallback", Some(FORCED_REASON))
    } else if rejection.is_some() {
        // No caller gets here (ADR 0368). A dispatch bug must not pass for Core.
        ("legacy_fallback", Some(CORE_UNSUPPORTED))
    } else {
        ("core", None)
    };
    native::report(
        if native_stage2_handoff() {
            "stage2"
        } else {
            "stage0"
        },
        requested().name(),
        route,
        reason,
        rejection,
        explain,
        json,
        true,
    );
}

#[cfg(not(target_family = "wasm"))]
pub fn enter_jit(command: &str) {
    record(command, "jit", "core", None);
}

#[cfg(not(target_family = "wasm"))]
pub fn jit_unsupported(command: &str) {
    record(command, "jit", "unsupported", Some(JIT_UNSUPPORTED));
}

#[cfg(not(target_family = "wasm"))]
pub fn enter_direct(command: &str, target: &str) {
    record(command, target, "core", None);
}

#[cfg(not(target_family = "wasm"))]
pub fn wasip2_unsupported(command: &str, d: &Diagnostic) {
    if use_runner() {
        // Nothing was generated, so no program was rejected.
        record(command, "wasip2", "unsupported", Some(LEGACY_UNSUPPORTED));
    } else {
        unsupported(command, "wasip2", d);
    }
}

#[cfg(not(target_family = "wasm"))]
pub fn use_runner() -> bool {
    requested() == Requested::Legacy || requested() == Requested::Core && forced_legacy()
}

/// Only explicit `--pipeline legacy` / `SHIKI_PIPELINE=legacy` may publish a
/// bundled WASI interpreter on `shiki build --target wasm` (ADR 0373).
/// The conformance test hook `SHIKI_TEST_FORCE_LEGACY_FALLBACK=1` applies to
/// `shiki run` and non-Wasm conformance checks, never to Wasm build publication.
#[cfg(not(target_family = "wasm"))]
pub fn use_wasm_build_runner() -> bool {
    requested() == Requested::Legacy
}

#[cfg(not(target_family = "wasm"))]
pub const LARGE_FUNCTION: &str = "function exceeds direct WASI expression budget";

/// The bundling shortcut for a very large function. It replaces an attempt
/// at direct generation, so it is the reason for the fallback itself. The
/// router and the host both apply it to one program: record it once.
#[cfg(not(target_family = "wasm"))]
pub fn large_function(span: Span, sources: &[(String, String)]) {
    if !route::seen("large_function") {
        route::note(
            "large_function",
            route::By::Host,
            located("SHK-B001", LARGE_FUNCTION, span, sources),
        );
    }
}

/// The deprecated way to get the bundled WASI interpreter (ADR 0373).
/// `requested` is explicit then, by `--pipeline legacy` or `SHIKI_PIPELINE=legacy`.
#[cfg(not(target_family = "wasm"))]
pub const DEPRECATED_WASM: &str = "--pipeline legacy is deprecated for --target wasm and will be \
    removed: it bundles the interpreter and source instead of compiling the program directly; \
    drop the option for direct Wasm compilation, or use `shiki run` during development";

#[cfg(not(target_family = "wasm"))]
pub fn warn_deprecated_wasm_legacy(json: bool) {
    if json {
        let val = json!({
            "schemaVersion": 1,
            "severity": "warning",
            "code": "SHK-B007",
            "message": DEPRECATED_WASM,
            "suggestedFixes": [],
        });
        if !crate::json_capture::push_diagnostic(val.clone()) {
            eprintln!("{val}");
        }
    } else {
        eprintln!("warning[SHK-B007]: {DEPRECATED_WASM}");
    }
}

/// After [`large_function`]. Only `shiki run --target wasm` or explicit
/// `--pipeline legacy` enters the bundled runner; `shiki build` under `auto`
/// and `core` never falls back (ADR 0373).
#[cfg(not(target_family = "wasm"))]
pub fn enter_large(command: &str) {
    debug_assert!(command != "build" || use_wasm_build_runner());
    let _ = FALLBACK.set(CORE_UNSUPPORTED);
    fall_back(command, "wasm", "bundled_runner");
}

/// Stage 2 asked the host to take over the build or run it was given.
#[cfg(not(target_family = "wasm"))]
pub fn handoff() {
    // Even an older compiler returning a bare request leaves a reason.
    if route::rejection().is_none() {
        route::note(
            "stage2_rejected",
            route::By::Stage2,
            json!({"phase": "unknown", "code": "SHK-B001", "feature": "Stage 2 requested host compilation"}),
        );
    }
    route::note(
        "handoff",
        route::By::Stage2,
        json!({"from": "stage2", "to": "host"}),
    );
}

#[cfg(not(target_family = "wasm"))]
pub fn enter_runner(command: &str, target: &str, d: &Diagnostic) -> Result<(), Diagnostic> {
    let runner = if command == "build" && target == "wasm" {
        use_wasm_build_runner()
    } else {
        use_runner()
    };
    // An explicit runner request rejected nothing.
    if !runner {
        reject(d.code, &d.message, d.span);
    }
    if (command == "build" && matches!(target, "wasm" | "native") || requested() == Requested::Core)
        && !runner
    {
        record(command, target, "unsupported", Some(CORE_UNSUPPORTED));
        let message = if requested() == Requested::Core {
            format!(
                "--pipeline core does not support this program on {target}: {}",
                d.message
            )
        } else {
            d.message.clone()
        };
        return Err(Diagnostic::new("SHK-B001", d.span, message));
    }
    let _ = FALLBACK.set(CORE_UNSUPPORTED);
    // A run needs no artifact: the evaluator takes over in this process.
    let to = if command == "build" {
        "bundled_runner"
    } else {
        "evaluator"
    };
    fall_back(command, target, to);
    Ok(())
}

/// WasmGC has no fallback. Record the route before output or execution.
#[cfg(not(target_family = "wasm"))]
pub fn wasmgc(
    command: &str,
    checked: &shiki_interpreter::Checked<'_>,
    bindings: bool,
) -> Result<Vec<u8>, Diagnostic> {
    try_wasmgc(command, checked, bindings).inspect_err(|d| unsupported(command, "wasm-gc", d))
}

#[cfg(not(target_family = "wasm"))]
pub fn try_wasmgc(
    command: &str,
    checked: &shiki_interpreter::Checked<'_>,
    bindings: bool,
) -> Result<Vec<u8>, Diagnostic> {
    use shiki_interpreter::{ir, wasmgc};
    let prepare = || {
        if requested() == Requested::Legacy
            || (requested() == Requested::Core && forced_legacy())
            || bindings
        {
            return Err(ir::Unsupported {
                span: Span::default(),
                feature: if bindings {
                    "bindings"
                } else {
                    "legacy pipeline"
                },
            });
        }
        // Only what `main` reaches must be in the subset (ADR 0288).
        let mut p = if ir::has_async_main(checked) {
            ir::lower_checked_to_core(checked)?
        } else {
            ir::lower_reachable(checked, &["main"])?
        };
        shiki_compiler::compiler_host::test_fault("lowered-main-result", &mut p);
        let v = if command == "bench" || crate::frontend::primary() == "stage2" {
            let config = ir::opt::OptConfig::from_env().map_err(|_| ir::Unsupported {
                span: Span::default(),
                feature: "invalid SHIKI_OPT_DISABLE",
            })?;
            ir::opt::verify_native(&mut p, &config)
        } else {
            ir::verify(&p)
        }
        .map_err(|errors| ir::Unsupported::unverified(&errors))?;
        let js_string_builtins = std::env::var("SHIKI_WASMGC_JS_STRING")
            .map(|v| v != "off")
            .unwrap_or(true);
        wasmgc::emit_with_options(&v, wasmgc::EmitOptions { js_string_builtins })
    };
    match prepare() {
        Ok(bytes) => {
            record(command, "wasm-gc", "core", None);
            Ok(bytes)
        }
        Err(u) => Err(u.diagnostic(|feature| {
            format!("wasm-gc does not support {feature} ({CORE_UNSUPPORTED})")
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shiki_interpreter::{Unsupported, ir};

    #[test]
    fn verifier_failures_have_no_fallback() {
        // The default is `auto`, where a missing feature selects another
        // pipeline.
        let missing = Unsupported {
            span: Span::default(),
            feature: "a feature",
        };
        assert!(matches!(
            prepare("run", "interpreter", || Err::<(), _>(missing)),
            Ok(None)
        ));
        let at = Span {
            file: 0,
            start: 3,
            end: 7,
        };
        let broken = ir::Violation {
            function: Some(ir::FnId(2)),
            declaration: None,
            block: Some(ir::BlockId(1)),
            instruction_index: Some(4),
            value: Some(ir::ValueId(9)),
            span: at,
            kind: ir::ViolationKind::UndefinedValue,
        };
        let d = prepare("run", "interpreter", || {
            Err::<(), _>(Unsupported::unverified(&[broken]))
        })
        .unwrap_err();
        assert_eq!((d.code, d.span), (ir::INTERNAL, at));
        assert!(
            d.message.contains(
                "(Core verifier: UndefinedValue in function 2, block 1, instruction 4, value 9 at file 0 bytes 3..7)"
            ),
            "{}",
            d.message
        );
    }
}

//! Executing verified Core IR on the Phase 0 VM (ADR 0263, #463).
//!
//! [`compile`] takes only [`Verified`] evidence, never a raw program, and
//! rejects anything the VM cannot run as [`Unsupported`] before execution.
//! An [`Executable`] owns its code and holds no runtime state, so every
//! call starts from fresh frames and re-running it repeats nothing.
use super::{FnId, IrTy, Literal, Program, Unsupported, Verified, core, verify};
use crate::Checked;
use shiki_syntax::{Diagnostic, Fallible, Span};

/// Phase 0 VM code for a whole verified Core program.
pub struct Executable {
    vm: crate::eval::CoreVm,
    names: Vec<String>,
    entry_results: Vec<EntryResult>,
}

enum EntryResult {
    Result,
    Option,
    Other,
}

fn entry_result(adts: &[super::Adt], ty: &IrTy) -> EntryResult {
    let IrTy::Adt(id, args) = ty else {
        return EntryResult::Other;
    };
    let adt = &adts[id.0];
    match (adt.item.name.as_str(), args.as_slice()) {
        ("Result", [_, _]) => EntryResult::Result,
        ("Option", [_]) => EntryResult::Option,
        _ => EntryResult::Other,
    }
}

/// Compile verified Core IR to Phase 0 VM instructions. Pure: nothing runs.
pub fn compile(verified: &Verified<'_>) -> Result<Executable, Unsupported> {
    compile_with_config(verified, &super::opt::OptConfig::default())
}

pub fn compile_with_config(
    verified: &Verified<'_>,
    config: &super::opt::OptConfig,
) -> Result<Executable, Unsupported> {
    Ok(Executable {
        vm: crate::eval::CoreVm::compile(
            verified,
            config.is_enabled(super::opt::OptPass::BoundsCheckElim),
        )?,
        entry_results: verified
            .program()
            .functions
            .iter()
            .map(|f| entry_result(&verified.program().adts, &f.signature.result))
            .collect(),
        names: verified
            .program()
            .functions
            .iter()
            .map(|f| f.signature.item.name.clone())
            .collect(),
    })
}

/// `Console` text to the process's stdout and stderr.
fn stdio(stderr: bool, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    if stderr {
        std::io::stderr().lock().write_all(text.as_bytes())
    } else {
        let mut out = std::io::stdout().lock();
        out.write_all(text.as_bytes())?;
        out.flush()
    }
}

impl Executable {
    /// The first function declared with this source name.
    pub fn function(&self, name: &str) -> Option<FnId> {
        self.names.iter().position(|n| n == name).map(FnId)
    }

    /// Call `f` with arguments of its parameter types. A runtime trap
    /// (`SHK-R001`, `SHK-R004`, `SHK-R005`, `SHK-R007`) carries the
    /// evaluator's span and backtrace. `Console` text goes to the process's
    /// stdout and stderr. A String, array, view or ADT result comes back as
    /// Unit; see [`Executable::call_shown`].
    pub fn call(&self, f: FnId, args: &[Literal]) -> Fallible<Literal> {
        self.call_with(f, args, &mut stdio)
    }

    /// As [`Executable::call`], with `Console` text sent to `out` as
    /// `(to_stderr, text)` (#468).
    pub fn call_with(
        &self,
        f: FnId,
        args: &[Literal],
        out: &mut dyn FnMut(bool, &str) -> std::io::Result<()>,
    ) -> Fallible<Literal> {
        Ok(match self.run(f, args, out)? {
            crate::value::Value::Lit(shiki_syntax::Literal::Int(i)) => Literal::Int(i),
            crate::value::Value::Lit(shiki_syntax::Literal::Float(x)) => Literal::F64(x.to_bits()),
            crate::value::Value::Lit(shiki_syntax::Literal::Char(c)) => Literal::Char(c),
            crate::value::Value::Lit(shiki_syntax::Literal::Bool(b)) => Literal::Bool(b),
            _ => Literal::Unit,
        })
    }

    /// Execute a verified synchronous entry, preserving the CLI contract
    /// for a failed Result or Option returned by main (ADR 0114).
    pub fn run_entry(&self, f: FnId, span: Span) -> Fallible<()> {
        use crate::value::Value;
        let Value::Variant(tag, fields, _) = self.run(f, &[], &mut stdio)? else {
            return Ok(());
        };
        match (&self.entry_results[f.0], tag.as_str(), fields.as_ref()) {
            (EntryResult::Result, "Err", [err]) => {
                Err(Diagnostic::new("SHK-R011", span, err.to_string()))
            }
            (EntryResult::Option, "None", []) => {
                Err(Diagnostic::new("SHK-R011", span, "main returned None"))
            }
            _ => Ok(()),
        }
    }

    /// Call `f` and show its value as `println` shows it on the evaluator:
    /// a string as its text, an array or view as `[...]` (ADR 0268).
    pub fn call_shown(&self, f: FnId, args: &[Literal]) -> Fallible<String> {
        Ok(self.run(f, args, &mut stdio)?.to_string())
    }

    pub(super) fn run(
        &self,
        f: FnId,
        args: &[Literal],
        out: &mut dyn FnMut(bool, &str) -> std::io::Result<()>,
    ) -> Fallible<crate::value::Value> {
        let Some(params) = self.vm.params(f) else {
            return Err(Diagnostic::new(
                "SHK-T001",
                Span::default(),
                format!("Core call to unknown function f{}", f.0),
            ));
        };
        let fits = params.len() == args.len()
            && params.iter().zip(args).all(|(t, a)| {
                matches!(
                    (t, a),
                    (IrTy::Unit, Literal::Unit)
                        | (IrTy::Int, Literal::Int(_))
                        | (IrTy::F64, Literal::F64(_))
                        | (IrTy::Bool, Literal::Bool(_))
                        | (IrTy::Char, Literal::Char(_))
                )
            });
        if !fits {
            return Err(Diagnostic::new(
                "SHK-T001",
                Span::default(),
                "Core call arguments do not match the parameters",
            ));
        }
        self.vm.call(f, args, None, out)
    }
}

/// A checked program whose `main` runs on the Core path: lowered, verified
/// and compiled before anything executes.
pub struct CoreMain {
    core: Program<core::Function>,
    executable: Executable,
    main: FnId,
}

/// Lower, verify, optimize (honoring `SHIKI_OPT_DISABLE` via
/// [`super::opt::OptConfig::from_env`]), and compile a checked program for
/// `shiki run`. Every failure is reported before the program has had a single
/// side effect, so a caller can still choose the legacy evaluator instead.
pub fn prepare_main(checked: &Checked<'_>) -> Result<CoreMain, Unsupported> {
    let config = super::opt::OptConfig::from_env().map_err(|_| Unsupported {
        span: Span::default(),
        feature: "invalid SHIKI_OPT_DISABLE",
    })?;
    prepare_main_with_config(checked, &config)
}

/// Lower, verify, optimize with an explicit [`super::opt::OptConfig`], and
/// compile a checked program for `shiki run`.
pub fn prepare_main_with_config(
    checked: &Checked<'_>,
    config: &super::opt::OptConfig,
) -> Result<CoreMain, Unsupported> {
    let lowered = if checked
        .program
        .functions
        .iter()
        .any(|f| f.name.text == super::prelude::function("complex_one"))
    {
        super::lower_checked_to_core_with(checked, super::Extensions { tests: true })?
    } else {
        super::lower_checked_to_core(checked)?
    };
    let core = match verify(&lowered) {
        Ok(verified) => match super::opt::optimize(&verified, config) {
            Ok((optimized, _)) => optimized,
            Err(violations) => {
                return Err(Unsupported {
                    span: violations[0].span,
                    feature: "unverified Core IR",
                });
            }
        },
        Err(violations) => {
            return Err(Unsupported {
                span: violations[0].span,
                feature: "unverified Core IR",
            });
        }
    };
    let executable = match verify(&core) {
        Ok(verified) => compile_with_config(&verified, config)?,
        Err(violations) => {
            return Err(Unsupported {
                span: violations[0].span,
                feature: "unverified Core IR",
            });
        }
    };
    let main = ["main", "@::main"]
        .iter()
        .find_map(|n| executable.function(n))
        .ok_or(Unsupported {
            span: Span::default(),
            feature: "missing main",
        })?;
    let sig = &core.functions[main.0].signature;
    if !sig.params.is_empty() {
        return Err(Unsupported {
            span: sig.item.span,
            feature: "main parameters",
        });
    }
    if !matches!(sig.result, IrTy::Unit | IrTy::Int | IrTy::Bool) {
        return Err(Unsupported {
            span: sig.item.span,
            feature: "main result",
        });
    }
    Ok(CoreMain {
        core,
        executable,
        main,
    })
}

impl CoreMain {
    /// The lowered program, for `dump_core`.
    pub fn program(&self) -> &Program<core::Function> {
        &self.core
    }

    pub fn executable(&self) -> &Executable {
        &self.executable
    }

    /// Run `main`. The value is discarded by `shiki run`, as the evaluator does.
    pub fn run(&self) -> Fallible<Literal> {
        self.executable.call(self.main, &[])
    }

    /// Run `main` with `Console` text sent to `out` (#468).
    pub fn run_with(
        &self,
        out: &mut dyn FnMut(bool, &str) -> std::io::Result<()>,
    ) -> Fallible<Literal> {
        self.executable.call_with(self.main, &[], out)
    }
}

/// Automatic interpreter routing retains the host scheduler and its
/// wall-clock deadlines. Explicit Core and WasmGC use ADR 0289.
pub fn has_async_main(checked: &Checked<'_>) -> bool {
    checked
        .program
        .functions
        .iter()
        .any(|f| f.asynchronous && matches!(f.name.text.as_str(), "main" | "@::main"))
}

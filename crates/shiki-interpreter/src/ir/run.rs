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
}

/// Compile verified Core IR to Phase 0 VM instructions. Pure: nothing runs.
pub fn compile(verified: &Verified<'_>) -> Result<Executable, Unsupported> {
    Ok(Executable {
        vm: crate::eval::CoreVm::compile(verified)?,
        names: verified
            .program()
            .functions
            .iter()
            .map(|f| f.signature.item.name.clone())
            .collect(),
    })
}

impl Executable {
    /// The first function declared with this source name.
    pub fn function(&self, name: &str) -> Option<FnId> {
        self.names.iter().position(|n| n == name).map(FnId)
    }

    /// Call `f` with arguments of its parameter types. A runtime trap
    /// (`SHK-R001`, `SHK-R005`) carries the evaluator's span and backtrace.
    pub fn call(&self, f: FnId, args: &[Literal]) -> Fallible<Literal> {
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
                        | (IrTy::Bool, Literal::Bool(_))
                )
            });
        if !fits {
            return Err(Diagnostic::new(
                "SHK-T001",
                Span::default(),
                "Core call arguments do not match the parameters",
            ));
        }
        self.vm.call(f, args, None)
    }
}

/// A checked program whose `main` runs on the Core path: lowered, verified
/// and compiled before anything executes.
pub struct CoreMain {
    core: Program<core::Function>,
    executable: Executable,
    main: FnId,
}

/// Lower, verify and compile a checked program for `shiki run`. Every
/// failure is reported before the program has had a single side effect, so
/// a caller can still choose the legacy evaluator instead.
pub fn prepare_main(checked: &Checked<'_>) -> Result<CoreMain, Unsupported> {
    let core = super::lower_checked_to_core(checked)?;
    let executable = match verify(&core) {
        Ok(verified) => compile(&verified)?,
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
}

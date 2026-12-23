//! ADR 0339. One C ABI call owns the entire GPU session, including all
//! intermediate buffers, the reverse tape and Core callbacks. Share the
//! interpreter's fixed kernels, validation and VM with the in-process CLI.
#![cfg(not(target_family = "wasm"))]
#![recursion_limit = "256"]

use shiki_interpreter::{gpu, ir};
use shiki_syntax::{Diagnostic, Fallible, Span};
use std::io::Write;

#[unsafe(no_mangle)]
pub extern "C" fn shiki_gpu_v1_abi_version() -> u32 {
    1
}

type Program = ir::Program<ir::core::Function>;
const MAX_IMAGE: usize = 256 * 1024 * 1024;

fn failure(message: impl Into<String>) -> Diagnostic {
    Diagnostic::new("SHK-B002", Span::default(), message)
}

/// Windows native callers can have Cranelift frames without SEH unwind
/// information. Run the entire device session on a Rust stack with room
/// for two 64 MiB evaluator reserves plus the driver and entry frames.
#[cfg(any(windows, test))]
fn on_worker<T: Send>(work: impl FnOnce() -> Fallible<T> + Send) -> Fallible<T> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(144 << 20)
            .spawn_scoped(scope, work)
            .map_err(|e| failure(format!("could not start GPU worker: {e}")))?
            .join()
            .map_err(|_| failure("GPU worker panicked"))?
    })
}

/// Shared by native Core entries, science and benchmark services.
pub fn with_device<T: Send>(work: impl FnOnce(&str) -> Fallible<T> + Send) -> Fallible<T> {
    let run = || gpu::with_device(work).map_err(failure)?;
    #[cfg(any(windows, test))]
    return on_worker(run);
    #[cfg(not(any(windows, test)))]
    run()
}

pub struct Entry {
    executable: ir::Executable,
    main: ir::FnId,
    span: Span,
}

impl Entry {
    pub fn compile(verified: &ir::Verified<'_>, config: &ir::opt::OptConfig) -> Fallible<Self> {
        gpu::check_core(verified)?;
        let executable = ir::compile_with_config(verified, config).map_err(|u| {
            Diagnostic::new(
                "SHK-B001",
                u.span,
                format!("unsupported GPU Core {}", u.feature),
            )
        })?;
        let main = executable
            .function("main")
            .or_else(|| executable.function("@::main"))
            .ok_or_else(|| Diagnostic::new("SHK-B001", Span::default(), "missing main"))?;
        let sig = &verified.program().functions[main.0].signature;
        if !sig.params.is_empty() {
            return Err(Diagnostic::new(
                "SHK-B001",
                sig.item.span,
                "main parameters",
            ));
        }
        Ok(Self {
            executable,
            main,
            span: sig.item.span,
        })
    }

    pub fn run(&self) -> Fallible<()> {
        with_device(|_| self.executable.run_entry(self.main, self.span))
    }
}

/// Serialize only optimized typed Core and the VM option. Neither guest
/// source files nor a compiler, device identity or host addresses are needed.
pub fn image(verified: &ir::Verified<'_>, config: &ir::opt::OptConfig) -> Fallible<Vec<u8>> {
    let bce = config.is_enabled(ir::opt::OptPass::BoundsCheckElim);
    let bytes =
        serde_json::to_vec(&(bce, verified.program())).map_err(|e| failure(e.to_string()))?;
    if bytes.len() > MAX_IMAGE {
        return Err(failure("GPU Core image exceeds 256 MiB"));
    }
    Ok(bytes)
}

fn run(image: &[u8]) -> Fallible<()> {
    let (bce, program): (bool, Program) =
        serde_json::from_slice(image).map_err(|_| failure("invalid GPU Core image"))?;
    let verified = ir::verify(&program).map_err(|errors| ir::internal(&errors))?;
    let config = ir::opt::OptConfig::default().set(ir::opt::OptPass::BoundsCheckElim, bce);
    Entry::compile(&verified, &config)?.run()
}

/// # Safety
/// The caller must provide a readable, immutable region of `len` bytes
/// for the duration of the call. Only compiler-generated images are supported.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_gpu_v1_run(image: *const u8, len: usize, json: u32) -> u32 {
    let result = std::panic::catch_unwind(|| {
        if image.is_null() || !(1..=MAX_IMAGE).contains(&len) {
            return Err(failure("invalid GPU Core image size"));
        }
        // SAFETY: the linked object supplies this read-only data segment.
        run(unsafe { std::slice::from_raw_parts(image, len) })
    });
    let d = match result {
        Ok(Ok(())) => return 0,
        Ok(Err(d)) => d,
        Err(_) => failure("GPU provider failure"),
    };
    let mut err = std::io::stderr().lock();
    if json != 0 {
        let _ = writeln!(
            err,
            "{}",
            serde_json::json!({
                "schemaVersion":1, "severity":"error", "code":d.code, "message":d.message,
                "span":{"file":"","startByte":d.span.start,"endByte":d.span.end}, "suggestedFixes":[]
            })
        );
    } else {
        let _ = writeln!(err, "error[{}]: {}", d.code, d.message);
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_worker_isolates_panics_and_borrows_compiled_entries() {
        fn shareable<T: Send + Sync>() {}
        shareable::<ir::Executable>();
        shareable::<Entry>();
        let caller = std::thread::current().id();
        assert!(on_worker(|| Ok(std::thread::current().id() != caller)).unwrap());
        let error = on_worker::<()>(|| panic!("driver panic")).unwrap_err();
        assert_eq!(error.code, "SHK-B002");
    }

    #[test]
    fn gpu_images_cannot_supply_wgsl_types_or_unbounded_shapes() {
        let source = "fn main() { let x = Tensor[F32, 1]([1.0])\n let y = x.relu() }";
        let ast = shiki_syntax::parse(source).unwrap();
        let checked = shiki_interpreter::check(&ast).unwrap();
        let core = ir::lower_checked_to_core(&checked).unwrap();
        let verified = ir::verify(&core).unwrap();
        let bytes = image(&verified, &ir::opt::OptConfig::default()).unwrap();
        for (ty, axis) in [
            ("f32; @compute fn other() {}", 1),
            ("F32", 0),
            ("F32", 1_048_577),
        ] {
            let (bce, mut program): (bool, Program) = serde_json::from_slice(&bytes).unwrap();
            let mut changed = false;
            for f in &mut program.functions {
                for i in f.blocks.iter_mut().flat_map(|b| &mut b.instructions) {
                    if let ir::IrTy::Tensor(dtype, axes) = &mut i.result.ty {
                        *dtype = ty.into();
                        axes[0] = axis;
                        changed = true;
                    }
                }
            }
            assert!(changed);
            let err = run(&serde_json::to_vec(&(bce, program)).unwrap()).unwrap_err();
            assert_eq!(err.code, ir::INTERNAL);
            assert!(err.message.contains("Core verifier: "), "{}", err.message);
        }
    }

    #[test]
    fn invalid_images_are_rejected_without_device_initialization() {
        assert_eq!(shiki_gpu_v1_abi_version(), 1);
        assert_eq!(unsafe { shiki_gpu_v1_run(std::ptr::null(), 0, 0) }, 1);
        assert_eq!(unsafe { shiki_gpu_v1_run(b"[]".as_ptr(), 2, 1) }, 1);
    }
}

//! Shared scalar Core → CLIF translation (ADR 0273).
use crate::{
    ir::{
        self, IrTy, Unsupported,
        core::{Callee, Exit, Op},
    },
    native_abi::{self as abi, PointerWidth, Repr, Scalar},
};
use cranelift_codegen::ir::{AbiParam, Type, types::*};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Linkage, Module, ModuleError};
use shiki_syntax::Span;
use std::collections::BTreeMap;
mod emit;
pub mod jit;

/// Host ISA for position-independent object files. JITBuilder selects its own flags.
pub fn object_isa() -> Result<cranelift_codegen::isa::OwnedTargetIsa, String> {
    use cranelift_codegen::settings::{self, Configurable};
    let mut flags = settings::builder();
    flags.set("is_pic", "true").map_err(|e| e.to_string())?;
    cranelift_native::builder()?
        .finish(settings::Flags::new(flags))
        .map_err(|e| e.to_string())
}

#[derive(Debug)]
pub enum Error {
    Unsupported(Unsupported),
    Plan(&'static str),
    Verification(String),
    Module(Box<ModuleError>),
}
impl From<ModuleError> for Error {
    fn from(e: ModuleError) -> Self {
        Self::Module(Box::new(e))
    }
}

#[derive(Debug)]
pub struct Frame {
    pub function: ir::FnId,
    pub name: String,
    pub span: Span,
}

#[derive(Debug, Default)]
pub struct Generated {
    /// Core FnId order. Local symbols shiki_fn_<index>.
    pub functions: Vec<FuncId>,
    /// Function entries first, followed by caller locations.
    pub frames: Vec<Frame>,
    pub clif: String,
}

fn reject(span: Span, feature: &'static str) -> Error {
    Error::Unsupported(Unsupported { span, feature })
}

fn narrow(span: Span) -> bool {
    [span.file, span.start, span.end]
        .iter()
        .all(|&n| u32::try_from(n).is_ok())
}

fn check(program: &ir::Verified<'_>) -> Result<abi::Plan, Error> {
    let mut count = program.program().functions.len();
    for f in &program.program().functions {
        let s = &f.signature;
        if f.blocks.is_empty() || s.effects != ir::Effects::default() {
            return Err(reject(
                s.item.span,
                "native function without body or with effects",
            ));
        }
        let scalar = |ty: &IrTy| matches!(ty, IrTy::Unit | IrTy::Int | IrTy::Bool);
        if !scalar(&s.result) {
            return Err(reject(s.item.span, "native result"));
        }
        for b in &f.blocks {
            if b.unwind.is_some() {
                return Err(reject(b.span, "native unwind"));
            }
            for d in b
                .params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
            {
                if !scalar(&d.ty) {
                    return Err(reject(d.span, "native scalar"));
                }
                if !narrow(d.span) {
                    return Err(reject(d.span, "native span width"));
                }
            }
            for i in &b.instructions {
                match &i.op {
                    Op::Literal(_) | Op::CheckedAdd(..) | Op::CheckedDiv(..) => (),
                    Op::Call {
                        target: Callee::Direct(_),
                        effects,
                        ..
                    } if *effects == ir::Effects::default() => count += 1,
                    _ => return Err(reject(i.result.span, "native instruction")),
                }
            }
            let t = b.terminator.as_ref().unwrap();
            // An explicit trap is the failed `assert` of ADR 0274; it reaches
            // the runtime as TrapCode::Explicit, which the host reports as
            // SHK-R003 with the static message.
            if !matches!(
                &t.kind,
                Exit::Return(_) | Exit::Jump(_) | Exit::Branch { .. }
            ) && !matches!(&t.kind, Exit::Trap { code, .. } if code == EXPLICIT_TRAP)
            {
                return Err(reject(t.span, "native exit"));
            }
            if matches!(t.kind, Exit::Trap { .. }) && !narrow(t.span) {
                return Err(reject(t.span, "native span width"));
            }
        }
    }
    if u32::try_from(count).is_err() {
        return Err(reject(Span::default(), "native frame count"));
    }
    let plan = abi::lower(program).map_err(Error::Unsupported)?;
    abi::verify_plan(&plan).map_err(Error::Plan)?;
    Ok(plan)
}

/// The only diagnostic code an explicit Core trap may carry natively.
pub const EXPLICIT_TRAP: &str = "SHK-R003";

/// Runtime entry points the generated code may import, by [`abi::SYMBOLS`]
/// name: the JIT must bind each of these before finalizing.
pub const IMPORTS: &[&str] = &[
    "shiki_rt_enter",
    "shiki_rt_leave",
    "shiki_rt_trap",
    "shiki_rt_poll",
];

fn param(ptr: Type, s: Scalar) -> AbiParam {
    AbiParam::new(match s {
        Scalar::Ptr => ptr,
        Scalar::U32 => I32,
        Scalar::I64 => I64,
        _ => unreachable!(),
    })
}

struct Runtime {
    messages: BTreeMap<String, cranelift_module::DataId>,
    layout: emit::RuntimeLayout,
    enter: FuncId,
    leave: FuncId,
    trap: FuncId,
    /// Imported on the first edge that can close a cycle.
    poll: Option<FuncId>,
}

fn import(m: &mut impl Module, name: &str) -> Result<FuncId, Error> {
    let sym = abi::SYMBOLS.iter().find(|s| s.name == name).unwrap();
    let ptr = m.isa().pointer_type();
    let mut sig = m.make_signature();
    sig.params.extend(sym.args.iter().map(|&s| param(ptr, s)));
    sig.returns.extend(sym.result.map(|s| param(ptr, s)));
    Ok(m.declare_function(name, Linkage::Import, &sig)?)
}

/// Use a fresh module. Unsupported input leaves it untouched. Discard the
/// module on a backend error. The caller owns finalization and runtime binding.
pub fn generate<M: Module>(m: &mut M, program: &ir::Verified<'_>) -> Result<Generated, Error> {
    let plan = check(program)?;
    let ptr = m.isa().pointer_type();
    let width = if ptr == I64 {
        PointerWidth::Bits64
    } else {
        PointerWidth::Bits32
    };
    let mut rt = Runtime {
        messages: BTreeMap::new(),
        layout: emit::RuntimeLayout::new(width),
        enter: import(m, "shiki_rt_enter")?,
        leave: import(m, "shiki_rt_leave")?,
        trap: import(m, "shiki_rt_trap")?,
        poll: None,
    };
    let mut out = Generated::default();
    let funcs = &program.program().functions;
    for (n, f) in funcs.iter().enumerate() {
        let s = &f.signature;
        let args = f.blocks[0]
            .params
            .iter()
            .map(|d| plan.functions[n].values[&d.id])
            .collect::<Vec<_>>();
        let layout = width
            .call(&args, Repr::of(program, &s.result).unwrap(), false)
            .unwrap();
        let mut sig = m.make_signature();
        sig.params
            .extend(layout.args.into_iter().map(|s| param(ptr, s)));
        sig.returns.push(AbiParam::new(I32));
        out.functions
            .push(m.declare_function(&format!("shiki_fn_{n}"), Linkage::Local, &sig)?);
        out.frames.push(Frame {
            function: ir::FnId(n),
            name: crate::types::display_name(&s.item.name),
            span: s.item.span,
        });
    }
    let mut ctx = m.make_context();
    let mut fb = FunctionBuilderContext::new();
    for (n, f) in funcs.iter().enumerate() {
        let id = out.functions[n];
        ctx.func.signature = m.declarations().get_function_decl(id).signature.clone();
        ctx.func.name = cranelift_codegen::ir::UserFuncName::user(0, id.as_u32());
        let b = FunctionBuilder::new(&mut ctx.func, &mut fb);
        emit::translate(m, b, &mut rt, &mut out, n, f)?;
        cranelift_codegen::verify_function(&ctx.func, m.isa().flags())
            .map_err(|e| Error::Verification(e.to_string()))?;
        out.clif.push_str(&ctx.func.display().to_string());
        m.define_function(id, &mut ctx)?;
        m.clear_context(&mut ctx);
    }
    Ok(out)
}

/// A host object with a uniform status(ctx, scratch) entry point. The runtime
/// supplies eight writable bytes for a discarded scalar return value.
pub fn object(
    checked: &crate::Checked<'_>,
    metadata: impl FnOnce(&[Frame], &[Span]) -> Result<Vec<u8>, Error>,
) -> Result<Vec<u8>, Error> {
    use cranelift_codegen::ir::InstBuilder;
    use cranelift_module::{DataDescription, default_libcall_names};
    use cranelift_object::{ObjectBuilder, ObjectModule};
    let core = ir::lower_checked_to_core(checked).map_err(Error::Unsupported)?;
    let verified = ir::verify(&core).map_err(|e| reject(e[0].span, "unverified Core IR"))?;
    let main = ["main", "@::main"]
        .iter()
        .find_map(|name| {
            core.functions
                .iter()
                .position(|f| f.signature.item.name == *name)
        })
        .ok_or_else(|| reject(Span::default(), "missing main"))?;
    let sig = &core.functions[main].signature;
    if !sig.params.is_empty() {
        return Err(reject(sig.item.span, "main parameters"));
    }
    let isa = object_isa().map_err(Error::Verification)?;
    let mut m = ObjectModule::new(ObjectBuilder::new(isa, "shiki", default_libcall_names())?);
    let generated = generate(&mut m, &verified)?;
    let sites = core
        .functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| {
            b.instructions
                .iter()
                .filter(|i| matches!(i.op, Op::CheckedAdd(..) | Op::CheckedDiv(..)))
                .map(|i| i.result.span)
                .chain(
                    b.terminator
                        .iter()
                        .filter(|t| matches!(t.kind, Exit::Trap { .. }))
                        .map(|t| t.span),
                )
        })
        .collect::<Vec<_>>();
    let data = m.declare_data("shiki_program_frames", Linkage::Export, false, false)?;
    let mut desc = DataDescription::new();
    desc.define(metadata(&generated.frames, &sites)?.into_boxed_slice());
    desc.set_align(4);
    m.define_data(data, &desc)?;

    let mut ctx = m.make_context();
    let ptr = AbiParam::new(m.isa().pointer_type());
    ctx.func.signature.params.extend([ptr, ptr]);
    ctx.func.signature.returns.push(AbiParam::new(I32));
    let entry = m.declare_function("shiki_program_main", Linkage::Export, &ctx.func.signature)?;
    let mut fb = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut ctx.func, &mut fb);
    let block = b.create_block();
    b.append_block_params_for_function_params(block);
    b.switch_to_block(block);
    let args = b.block_params(block).to_vec();
    let callee = m.declare_func_in_func(generated.functions[main], b.func);
    let count = if sig.result == IrTy::Unit { 1 } else { 2 };
    let call = b.ins().call(callee, &args[..count]);
    let status = b.inst_results(call)[0];
    b.ins().return_(&[status]);
    b.seal_all_blocks();
    b.finalize(m.target_config());
    m.define_function(entry, &mut ctx)?;
    m.clear_context(&mut ctx);
    ctx.func.signature.returns.push(AbiParam::new(I32));
    let version = m.declare_function("shiki_abi_version", Linkage::Export, &ctx.func.signature)?;
    let mut b = FunctionBuilder::new(&mut ctx.func, &mut fb);
    let block = b.create_block();
    b.switch_to_block(block);
    let value = b.ins().iconst(I32, i64::from(abi::VERSION));
    b.ins().return_(&[value]);
    b.seal_all_blocks();
    b.finalize(m.target_config());
    m.define_function(version, &mut ctx)?;
    m.finish()
        .emit()
        .map_err(|e| Error::Verification(e.to_string()))
}

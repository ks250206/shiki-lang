//! Shared Core → CLIF translation (ADRs 0273 and 0277).
use crate::c_import as c;
use crate::{
    ir::{
        self, IrTy, Unsupported,
        core::{Callee, Exit, Op},
        opt::refusal,
    },
    native_abi::{self as abi, PointerWidth, Repr, Scalar},
};
pub use abi::{
    NATIVE_OPT_DISABLE_ENV, NATIVE_OPT_ENABLE_ENV, NativeOptConfig, NativeOptPass,
    UnknownNativeOptPass,
};
use cranelift_codegen::{
    ir::{AbiParam, Type, types::*},
    isa::{self, OwnedTargetIsa},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Linkage, Module, ModuleError};
use shiki_syntax::Span;
use std::collections::BTreeMap;

// compile_verified/generate still accept exact IR.
fn optimize_native(
    core: &mut ir::Program<ir::core::Function>,
) -> Result<ir::Verified<'_>, Unsupported> {
    // Defer subset checks for AD until generate_internal has replaced the
    // supported scientific intrinsics with ordinary verified calls.
    if !ad::present(core) {
        ir::core::check_subset::<true>(core, false)?;
    }
    let config = ir::opt::OptConfig::from_env().map_err(|_| Unsupported {
        span: Span::default(),
        feature: "invalid SHIKI_OPT_DISABLE",
    })?;
    ir::opt::verify_with_inline_frames(core, &config)
        .map(|(v, _)| v)
        .map_err(|e| Unsupported::unverified(&e))
}

pub use emit::slots::{Exclusion, SlotStats, record_descriptor};

mod ad;
mod columnar;
mod emit;
#[cfg(feature = "gpu")]
mod gpu;
pub mod net;
mod sequence;
pub use sequence::sequence_defines;
mod text;
#[cfg(feature = "gpu")]
pub use gpu::gpu_object;
pub mod jit;

const X64_MSVC: &str = "x86_64-pc-windows-msvc";

/// Payload words in addition to the i32 status. Cranelift's ordinary
/// x86-64 conventions have room for only two integer results in total.
fn direct_result_limit(target: &str) -> usize {
    if target.starts_with("aarch64") { 4 } else { 1 }
}

/// Host object ISA. JITBuilder selects its own flags.
pub fn object_isa() -> Result<OwnedTargetIsa, String> {
    finish_object_isa(cranelift_native::builder()?, false)
}

fn opt_level(fixed: bool) -> Result<&'static str, String> {
    if fixed {
        return Ok("speed");
    }
    match std::env::var("SHIKI_CRANELIFT_OPT_LEVEL").as_deref() {
        Ok("none") => Ok("none"),
        Ok("speed_and_size") => Ok("speed_and_size"),
        Ok("speed") | Err(std::env::VarError::NotPresent) => Ok("speed"),
        _ => Err("expected SHIKI_CRANELIFT_OPT_LEVEL=none|speed|speed_and_size".into()),
    }
}

fn finish_object_isa(builder: isa::Builder, fixed: bool) -> Result<OwnedTargetIsa, String> {
    use cranelift_codegen::settings::{self, Configurable};
    let mut flags = settings::builder();
    flags
        .set("opt_level", opt_level(fixed)?)
        .map_err(|e| e.to_string())?;
    flags.set("is_pic", "true").map_err(|e| e.to_string())?;
    builder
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
    /// Sum of emitted function bodies, excluding alignment and runtime code.
    pub code_bytes: usize,
    /// Number of loops lowered via Cranelift `I64X2` or `F64X2` SIMD vectorization.
    pub simd_loops: usize,
    /// Issue #607: `Index` range comparisons and cold diagnostic edges that
    /// were not emitted because the final Core proved them. These count
    /// emitted code, not the certified IDs of the Core analysis.
    pub elided_bounds_checks: usize,
    /// Issue #607: loop increments emitted without an overflow branch.
    pub elided_overflow_checks: usize,
    /// Issue #611: scalar Slot stores not emitted because a dominating block
    /// already wrote the same value.
    pub elided_syncs: usize,
    /// Issue #896: entry checks of inlined scalar leaves which load and
    /// compare the logical depth.
    pub call_checks: usize,
    /// Issue #896: entry checks which reuse the test of an earlier one in the
    /// same straight-line region. Each keeps its own slow path.
    pub shared_call_checks: usize,
    /// Issue #1241: entry checks left out of a loop copy whose guard has
    /// already tested that the limit has room for them.
    pub hoisted_call_checks: usize,
    /// Issue #1255: general loops with a copy of all or some of their blocks.
    pub general_copies: usize,
    /// Loop copies that only keep the buffers of read-only arrays.
    pub invariant_copies: usize,
    /// Issue #1255: branches of emitted blocks which select the results of two
    /// scalar arms instead.
    pub selected_branches: usize,
    pub(crate) slots: bool,
    /// Issue #609: static Slot layout per emitted function.
    pub slot_frames: Vec<SlotStats>,
}

fn reject(span: Span, feature: &'static str) -> Error {
    Error::Unsupported(Unsupported { span, feature })
}

fn narrow(span: Span) -> bool {
    [span.file, span.start, span.end]
        .iter()
        .all(|&n| u32::try_from(n).is_ok())
}

/// Core optimizer switches (`SHIKI_OPT_DISABLE`) that also govern emission.
#[derive(Clone, Copy, Debug)]
struct Policy {
    rc_elision: bool,
    /// Issue #617: build an ADT in the storage of a dead unique one.
    reuse: bool,
    /// Issue #607: omit checks certified on the final verified Core by
    /// [`ir::opt::bounds::proven_in_bounds`],
    /// [`ir::opt::bounds::proven_increments`] and
    /// [`ir::opt::range::analyze`] (Issue #894). Off with `bce`.
    bce: bool,
    /// Issue #609: share physical Slots between values that never hold one
    /// at the same time. Off with `slot-compression`, which keeps the Core
    /// `ValueId` as the Slot index.
    slot_compression: bool,
    /// Issue #610: pass `Option` values of scalars between frameless
    /// functions. Off with `composite-calls`, which leaves scalars only.
    composite_calls: bool,
    heap_calls: bool,
}

impl Policy {
    fn of(config: &ir::opt::OptConfig) -> Self {
        Self {
            rc_elision: config.rc_elision,
            reuse: config.reuse,
            bce: config.is_enabled(ir::opt::OptPass::BoundsCheckElim),
            slot_compression: config.slot_compression,
            composite_calls: config.composite_calls,
            heap_calls: config.heap_calls,
        }
    }

    /// The compiler and a deterministic capture have a fixed policy. For any
    /// other program the producer verified the Core with `SHIKI_OPT_DISABLE`,
    /// so emission follows the same switches.
    fn bridge(fixed: bool) -> Result<Self, Error> {
        if fixed {
            Ok(Self::of(&ir::opt::OptConfig::default()))
        } else {
            ambient()
        }
    }
}

fn ambient() -> Result<Policy, Error> {
    ir::opt::OptConfig::from_env()
        .map(|c| Policy::of(&c))
        .map_err(|_| reject(Span::default(), "invalid SHIKI_OPT_DISABLE"))
}

/// Closed compiler-only import table. Only the explicit compiler bridge
/// may request these imports. Indices are shared with the slot marshaller.
pub const COMPILER_HOST: &[&str] = &[
    "Cli.args",
    "Cli.stdin",
    "Cli.stderr",
    "Cli.exit",
    "Fs.read_text",
    "Fs.write_text",
    "Fs.exists",
    "Fs.metadata",
    "Fs.rename",
    "Fs.create_temp_dir",
    "Fs.remove_temp",
    "Env.list",
    "Process.spawn",
    "shiki_emit_v1",
    "Cli.read_frame",
    "Fs.list",
    "Clock.monotonic_nanos",
];

/// Whether the name of a standard library function selects a runtime kernel or
/// another special lowering, so that calls of it must stay calls.
pub(crate) fn intrinsic(p: &ir::Program<ir::core::Function>, f: &ir::core::Function) -> bool {
    let name = f.signature.item.name.as_str();
    columnar::kernel(p, f).is_some()
        || sequence::kernel(p, f, true).is_some()
        // `bridges_c` of startup.c reads the frames of std.ffi.
        || name.starts_with("std.ffi::")
        || matches!(
            name,
            "std.bench::black_box"
                | "std.bytes::hex"
                | "std.bytes::from_hex"
                | "std.bytes::from_utf8"
                | "std.octets::array_text"
                | "std.octets::Bytes.to_utf8"
                | "std.octets::decode"
        )
}

/// Records of the program that always use packed `TYPED` or `ROWS` storage
/// (#1148), so field `k` is at `8 * k` without a look at the descriptor.
///
/// The runtime also builds records, and it gives every field a whole Slot: an
/// active derivative tape does so for all of them, and host operations and
/// kernels for their results. So this needs the whole closed program without
/// differentiation. A record type qualifies if the program declares it with
/// one to eight fields of plain scalars, which have one representation each,
/// and if no such result can contain it. A kernel that also takes the type as
/// an argument only moves the records of the program.
fn packed_records(p: &ir::Program<ir::core::Function>) -> std::collections::BTreeSet<ir::AdtId> {
    use std::collections::BTreeSet;
    fn reach(p: &ir::Program<ir::core::Function>, t: &IrTy, seen: &mut BTreeSet<ir::AdtId>) {
        match t {
            IrTy::Array(t) | IrTy::Slice(t) => reach(p, t, seen),
            IrTy::Function(ts, result, _) => {
                ts.iter().chain([&**result]).for_each(|t| reach(p, t, seen));
            }
            IrTy::Adt(id, ts) => {
                ts.iter().for_each(|t| reach(p, t, seen));
                if seen.insert(*id) {
                    match &p.adts[id.0].shape {
                        ir::Shape::Record(fs) => fs.iter().for_each(|f| reach(p, &f.ty, seen)),
                        ir::Shape::Enum(vs) => vs
                            .iter()
                            .flat_map(|v| &v.1)
                            .for_each(|f| reach(p, &f.ty, seen)),
                    }
                }
            }
            _ => {}
        }
    }
    let mut packed: BTreeSet<_> = p
        .adts
        .iter()
        .enumerate()
        .filter(|(_, adt)| {
            let name = adt.item.name.as_str();
            !adt.has_reserved_name()
                && name != shiki_syntax::TUPLE
                && !name.starts_with("std.")
                && !name.starts_with("std::")
                && adt.params.is_empty()
                && !adt.affine
                && matches!(&adt.shape, ir::Shape::Record(fs) if (1..=8).contains(&fs.len())
                    && fs.iter().all(|f| matches!(f.ty,
                        IrTy::Int | IrTy::Bool | IrTy::Char | IrTy::F64 | IrTy::F32)))
        })
        .map(|(n, _)| ir::AdtId(n))
        .collect();
    for i in p
        .functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.instructions)
    {
        if packed.is_empty() {
            break;
        }
        let mut given = BTreeSet::new();
        match &i.op {
            Op::Perform(..) | Op::Intrinsic(..) => {}
            Op::Call {
                target: Callee::Direct(g),
                ..
            } => {
                let g = &p.functions[g.0];
                let name = &g.signature.item.name;
                if !g.blocks.is_empty()
                    && !name.starts_with('<')
                    && !name.starts_with("std::")
                    && !(name.starts_with("std.") && intrinsic(p, g))
                {
                    continue;
                }
                for param in &g.signature.params {
                    reach(p, &param.ty, &mut given);
                }
            }
            _ => continue,
        }
        let mut made = BTreeSet::new();
        reach(p, &i.result.ty, &mut made);
        packed.retain(|id| !made.contains(id) || given.contains(id));
    }
    packed
}

/// Validate the full shape before using this operation to generate a C
/// prototype. The IR verifier already checks each Perform against it.
pub fn c_import<'a>(
    p: &ir::Program<ir::core::Function>,
    op: &'a ir::Operation,
) -> Option<(&'a str, Vec<c::Param>, c::Scalar)> {
    // The declaration of a type with one Int field, or none.
    let holder = |id: &ir::AdtId, name: &str| {
        let adt = p.adts.get(id.0)?;
        matches!(&adt.shape, ir::Shape::Record(fields)
            if c::is_ffi(&adt.item.name, name) && matches!(fields.as_slice(), [f] if f.ty == IrTy::Int))
        .then_some(())
    };
    let element = |t: &IrTy| {
        Some(match t {
            IrTy::Int => c::Scalar::Int,
            IrTy::F64 => c::Scalar::F64,
            IrTy::F32 => c::Scalar::F32,
            IrTy::Bool => c::Scalar::Bool,
            _ => return None,
        })
    };
    let scalar = |t: &IrTy| match t {
        IrTy::Adt(id, args) if args.is_empty() => holder(id, "CInt").map(|()| c::Scalar::CInt),
        _ => element(t),
    };
    let name = op.item.name.strip_prefix("$c.")?.rsplit('.').next()?;
    let (params, IrTy::Adt(id, types)) = op.signature.as_ref()? else {
        return None;
    };
    let [ok, IrTy::String] = types.as_slice() else {
        return None;
    };
    let adt = p.adts.get(id.0)?;
    let ir::Shape::Enum(variants) = &adt.shape else {
        return None;
    };
    if name.is_empty()
        || name == "main"
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        || params.len() > c::MAX_PARAMS
        || adt.item.name != "Result"
        || variants.len() != 2
        || variants.iter().enumerate().any(|(k, (v, fields))| {
            v.name != ["Ok", "Err"][k]
                || fields.len() != 1
                || fields[0].ty != IrTy::Param(ir::TypeParamId(k))
        })
    {
        return None;
    }
    let params = params
        .iter()
        .map(|t| match t {
            IrTy::Array(t) => element(t).map(c::Param::Array),
            IrTy::Adt(id, args) if args.len() == 1 => {
                holder(id, "Out")?;
                element(&args[0]).map(c::Param::Out)
            }
            _ => scalar(t).map(c::Param::Scalar),
        })
        .collect::<Option<Vec<_>>>()?;
    let outputs: Vec<_> = params
        .iter()
        .filter_map(|p| match p {
            c::Param::Out(t) => Some(*t),
            _ => None,
        })
        .collect();
    let result = if outputs.is_empty() {
        scalar(ok)?
    } else {
        // A tuple of the C result and one array for each output.
        let IrTy::Adt(id, fields) = ok else {
            return None;
        };
        let (first, arrays) = fields.split_first()?;
        let same = arrays.iter().map(|t| match t {
            IrTy::Array(t) => element(t),
            _ => None,
        });
        if p.adts.get(id.0)?.item.name != shiki_syntax::TUPLE
            || !same.eq(outputs.into_iter().map(Some))
        {
            return None;
        }
        scalar(first)?
    };
    Some((name, params, result))
}

/// Standalone objects have their own host. Never resolve these names
/// through the compiler's privileged import, even when they overlap.
pub const USER_HOST: &[&str] = &[
    "Clock.monotonic_nanos",
    "Clock.now_millis",
    "Cli.args",
    "Cli.stderr",
    "Cli.exit",
    "Cli.read_line",
    "Cli.is_terminal",
    "Cli.color",
    "Cli.progress",
    "Fs.read_text",
    "Fs.read_bytes",
    "Fs.open_reader",
    "Fs.exists",
    "Fs.lines",
    "Fs.next",
    "Fs.close",
    "Fs.csv",
    "Fs.next_record",
    "Fs.close_records",
    "Fs.list",
    "Fs.metadata",
    "Fs.create_dir",
    "Fs.write_text",
    "Fs.write_bytes",
    "Fs.create_writer",
    "Fs.remove",
    "Fs.rename",
    "Fs.append_text",
    "Fs.append_writer",
    "Fs.read_at",
    "Fs.seek",
    "Fs.position",
    "Fs.write_at",
    "Fs.replace_text",
    "Fs.replace_bytes",
    "Fs.create_temp_dir",
    "Fs.create_temp_file",
    "Fs.remove_temp",
    "Compress.open_reader",
    "Compress.open_writer",
    "Compress.finish",
    "Compress.read_frame",
    "Compress.write_frame",
    "Io.stdin",
    "Io.stdout",
    "Io.stderr",
    "Io.buffer",
    "Io.contents",
    "Io.read",
    "Io.read_until",
    "Io.read_line",
    "Io.write",
    "Io.flush",
    "Io.close",
    "Env.get",
    "Env.list",
    "Random.bytes",
    "Uuid.v4",
    "Sys.platform",
    "Sys.hostname",
    "Sys.pid",
    "Sys.cwd",
    "Sys.home_dir",
    "Sys.temp_dir",
    "Process.run",
    "Process.spawn",
    "Signal.listen",
    "Signal.next",
];

/// Tasks and synchronization (ADR 0352), in the order of `enum TaskOp` in
/// `crates/shiki-rt/c/tasks.c`. Only an object that performs one of them
/// links the host provider archive.
pub const TASK_HOST: &[&str] = &[
    "Task.spawn",
    "Task.each",
    "Task.wait",
    "Task.run",
    "Task.guard",
    "Task.take",
    "Task.results",
    "Task.payload",
    "Task.handle",
    "Task.error",
    "Task.number",
    "Task.sleep",
    "Channel.new",
    "Channel.send",
    "Channel.try_send",
    "Channel.recv",
    "Channel.try_recv",
    "Channel.select_from",
    "Channel.len",
    "Channel.is_closed",
    "Channel.close",
    "Watch.new",
    "Watch.get",
    "Watch.version",
    "Watch.send",
    "Watch.changed",
    "Watch.close",
    "Watch.is_closed",
    "Broadcast.new",
    "Broadcast.subscribe",
    "Broadcast.send",
    "Broadcast.close",
    "Broadcast.recv",
    "Broadcast.try_recv",
    "Mutex.new",
    "Mutex.read",
    "Mutex.write",
    "Semaphore.new",
    "Atomic.new",
    "Atomic.load",
    "Atomic.store",
    "Atomic.fetch_add",
    "Atomic.compare_exchange",
    "Task.suspend",
    "Task.blocked",
    "Task.until",
    "Wit.call",
    "Wit.put",
    "Wit.put_f32",
    "Wit.count",
    "Wit.int",
    "Wit.f64",
    "Wit.f32",
    "Wit.bool",
    "Wit.char",
    "Wit.text",
    "Wit.size",
    "Wit.end",
];

/// Every operation a standalone program may import from its runtime.
pub fn is_user_host(name: &str) -> bool {
    USER_HOST.contains(&name) || TASK_HOST.contains(&name) || net::contains(name)
}

/// Operations whose C runtime uses POSIX interfaces. A Windows program that
/// performs one is an unsupported program, never one with weaker checks.
fn posix_host(name: &str) -> bool {
    name.starts_with("Process.") || name.starts_with("Signal.")
}

/// Whether the runtime must include child processes and signal handlers. The
/// other programs never link fork, exec or sigaction.
pub fn uses_process(core: &ir::Program<ir::core::Function>) -> bool {
    performs(core, |name| {
        name.starts_with("Process.") || name.starts_with("Signal.")
    })
}

/// Whether the program calls WIT components. The other programs never link
/// the client of the component helper (ADR 0365).
pub fn uses_wit(core: &ir::Program<ir::core::Function>) -> bool {
    performs(core, |name| name.starts_with("Wit."))
}

/// Whether the runtime must include wrapped streams and their codecs.
pub fn uses_streams(core: &ir::Program<ir::core::Function>) -> bool {
    performs(core, crate::sync_api::stream_operation)
}

fn performs(core: &ir::Program<ir::core::Function>, mut wanted: impl FnMut(&str) -> bool) -> bool {
    core.functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.instructions)
        .any(|i| match i.op {
            Op::Perform(id, _) => wanted(core.operations[id.0].item.name.as_str()),
            _ => false,
        })
}

// Host imports have no Core signature. Check the result layout before
// letting a runtime helper materialize a slot of this type.
fn host_result(core: &ir::Program<ir::core::Function>, name: &str, n: usize, ty: &IrTy) -> bool {
    if name == "Cli.exit" {
        return n == 1 && *ty == IrTy::Unit;
    }
    let IrTy::Adt(id, args) = ty else {
        return false;
    };
    let [ok, IrTy::String] = args.as_slice() else {
        return false;
    };
    if !abi::is_builtin_result_adt(&core.adts[id.0]) {
        return false;
    }
    let array = |t| IrTy::Array(Box::new(t));
    let adt = |ty: &IrTy, name: &str, fields: &[(&str, IrTy)]| {
        let IrTy::Adt(id, args) = ty else {
            return false;
        };
        let adt = &core.adts[id.0];
        args.is_empty()
            && adt.item.name.strip_prefix("@host::") == Some(name)
            && matches!(&adt.shape, ir::Shape::Record(fs) if fs.len() == fields.len()
                && fs.iter().zip(fields).all(|(f, (n, t))| f.item.name == *n && f.ty == *t))
    };
    let handle = |name| adt(ok, name, &[("handle", IrTy::Int)]);
    let option = |ty: &IrTy, item: &dyn Fn(&IrTy) -> bool| match ty {
        IrTy::Adt(id, args) => {
            abi::is_builtin_option_adt(&core.adts[id.0])
                && matches!(args.as_slice(), [t] if item(t))
        }
        _ => false,
    };
    let text = |ty: &IrTy| *ty == IrTy::String;
    let bytes = |ty: &IrTy| *ty == array(IrTy::Int);
    // The operand count and the result that the runtime builds.
    let (count, valid) = match name {
        "Clock.monotonic_nanos" | "Clock.now_millis" | "Sys.pid" => (0, *ok == IrTy::Int),
        "Cli.args" => (0, *ok == array(IrTy::String)),
        "Fs.list" => (1, *ok == array(IrTy::String)),
        "Cli.is_terminal" | "Fs.exists" => (1, *ok == IrTy::Bool),
        "Uuid.v4" | "Sys.hostname" | "Sys.cwd" | "Sys.temp_dir" | "Signal.next" => (0, text(ok)),
        "Fs.read_text" | "Fs.create_temp_dir" => (1, text(ok)),
        "Cli.color" | "Fs.create_temp_file" | "Process.run" => (2, text(ok)),
        "Cli.read_line" | "Sys.home_dir" => (0, option(ok, &text)),
        "Env.get" | "Fs.next" | "Io.read_line" => (1, option(ok, &text)),
        "Fs.read_bytes" | "Random.bytes" | "Io.contents" => (1, bytes(ok)),
        "Fs.read_at" => (3, bytes(ok)),
        "Fs.seek" => (3, *ok == IrTy::Int),
        "Fs.position" => (1, *ok == IrTy::Int),
        "Fs.write_at" => (3, *ok == IrTy::Unit),
        "Io.read" => (2, option(ok, &bytes)),
        "Io.read_until" => (3, option(ok, &bytes)),
        "Fs.next_record" => (
            1,
            option(
                ok,
                &|row| matches!(row, IrTy::Array(cell) if option(cell, &text)),
            ),
        ),
        "Env.list" => (
            0,
            matches!(ok, IrTy::Array(pair) if matches!(&**pair, IrTy::Adt(id, args)
                if core.adts[id.0].item.name == shiki_syntax::TUPLE
                    && args.as_slice() == [IrTy::String, IrTy::String])),
        ),
        "Signal.listen" => (0, *ok == IrTy::Unit),
        "Cli.stderr" | "Io.close" | "Io.flush" | "Fs.close" | "Fs.close_records"
        | "Fs.create_dir" | "Fs.remove" | "Fs.remove_temp" => (1, *ok == IrTy::Unit),
        "Io.write" | "Fs.write_text" | "Fs.write_bytes" | "Fs.replace_text"
        | "Fs.replace_bytes" | "Fs.append_text" | "Fs.rename" => (2, *ok == IrTy::Unit),
        "Cli.progress" => (3, *ok == IrTy::Unit),
        // The result is the type of the handle inside.
        "Compress.open_reader" => (
            3,
            ["FileReader", "ByteBuffer", "Stdin", "TcpStream"]
                .into_iter()
                .any(handle),
        ),
        "Compress.open_writer" => (
            3,
            ["FileWriter", "ByteBuffer", "Stdout", "Stderr", "TcpStream"]
                .into_iter()
                .any(handle),
        ),
        "Compress.finish" => (1, *ok == IrTy::Unit),
        "Compress.read_frame" | "Compress.write_frame" => (3, bytes(ok)),
        "Fs.open_reader" => (1, handle("FileReader")),
        "Fs.create_writer" | "Fs.append_writer" => (1, handle("FileWriter")),
        "Fs.lines" => (1, handle("FileLines")),
        "Fs.csv" => (3, handle("CsvRecords")),
        "Io.stdin" => (0, handle("Stdin")),
        "Io.stdout" => (0, handle("Stdout")),
        "Io.stderr" => (0, handle("Stderr")),
        "Io.buffer" => (0, handle("ByteBuffer")),
        "Fs.metadata" => (
            1,
            adt(
                ok,
                "FileMetadata",
                &[
                    ("kind", IrTy::String),
                    ("size", IrTy::Int),
                    ("modified_ms", IrTy::Int),
                ],
            ),
        ),
        "Process.spawn" => (
            5,
            adt(
                ok,
                "ProcessOutput",
                &[
                    ("code", IrTy::Int),
                    ("stdout", IrTy::String),
                    ("stderr", IrTy::String),
                ],
            ),
        ),
        "Sys.platform" => (
            0,
            adt(
                ok,
                "Platform",
                &[
                    ("os", IrTy::String),
                    ("arch", IrTy::String),
                    ("family", IrTy::String),
                    ("cpu_count", IrTy::Int),
                ],
            ),
        ),
        _ => return false,
    };
    n == count && valid
}

// ADR 0148. A cell is a private `$Cell` record accessed through opcodes
// 256-258. The C helpers have no polymorphic signature, so validate the
// slots before emitting a mutable access. Only plain data can be stored:
// no closure, environment, trait object or nested cell, transitively through
// every ADT field, so a cell can never own itself and form a cycle.
fn cell_data(core: &ir::Program<ir::core::Function>, t: &IrTy, seen: &mut Vec<ir::AdtId>) -> bool {
    match t {
        IrTy::Int
        | IrTy::String
        | IrTy::Bool
        | IrTy::Char
        | IrTy::Unit
        | IrTy::F64
        | IrTy::F32
        | IrTy::StrView
        | IrTy::Octets
        | IrTy::Tensor(..) => true,
        // Field types refer to the declaration's parameters. Every argument
        // is checked at the instantiation, so a parameter is data here.
        IrTy::Param(_) => true,
        IrTy::Array(item) | IrTy::Slice(item) => cell_data(core, item, seen),
        IrTy::Adt(id, ts) => {
            let adt = &core.adts[id.0];
            if adt.item.name == "$Cell" || !ts.iter().all(|t| cell_data(core, t, seen)) {
                return false;
            }
            if seen.contains(id) {
                return true;
            }
            seen.push(*id);
            match &adt.shape {
                ir::Shape::Record(fs) => fs.iter().all(|f| cell_data(core, &f.ty, seen)),
                ir::Shape::Enum(vs) => vs
                    .iter()
                    .flat_map(|v| &v.1)
                    .all(|f| cell_data(core, &f.ty, seen)),
            }
        }
        IrTy::Never | IrTy::Dyn(..) | IrTy::Function(..) | IrTy::Environment(_) => false,
    }
}

// The payload of a well-formed `$Cell` handle type, if it is plain data.
fn cell_payload<'a>(core: &'a ir::Program<ir::core::Function>, t: &'a IrTy) -> Option<&'a IrTy> {
    let IrTy::Adt(id, ts) = t else { return None };
    let adt = &core.adts[id.0];
    let [item] = ts.as_slice() else { return None };
    (adt.item.name == "$Cell"
        && matches!(&adt.shape, ir::Shape::Record(fields) if fields.len() == 1 && fields[0].ty == IrTy::Param(ir::TypeParamId(0)))
        && cell_data(core, item, &mut Vec::new()))
    .then_some(item)
}

// Whether a value of this type can reach a `$Cell` through its fields.
// Structural operations must never descend into a cell, which may be empty
// between a take and its write-back.
fn holds_cell(core: &ir::Program<ir::core::Function>, t: &IrTy, seen: &mut Vec<ir::AdtId>) -> bool {
    match t {
        IrTy::Array(item) | IrTy::Slice(item) => holds_cell(core, item, seen),
        IrTy::Adt(id, ts) => {
            if core.adts[id.0].item.name == "$Cell" || ts.iter().any(|t| holds_cell(core, t, seen))
            {
                return true;
            }
            if seen.contains(id) {
                return false;
            }
            seen.push(*id);
            match &core.adts[id.0].shape {
                ir::Shape::Record(fs) => fs.iter().any(|f| holds_cell(core, &f.ty, seen)),
                ir::Shape::Enum(vs) => vs
                    .iter()
                    .flat_map(|v| &v.1)
                    .any(|f| holds_cell(core, &f.ty, seen)),
            }
        }
        _ => false,
    }
}

fn operand<'a>(f: &'a ir::core::Function, args: &[ir::ValueId], i: usize) -> Option<&'a IrTy> {
    let id = args.get(i)?;
    f.blocks
        .iter()
        .flat_map(|b| {
            b.params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
        })
        .find(|d| d.id == *id)
        .map(|d| &d.ty)
}

/// The payload types of an opaque `@host::<kind>` handle.
fn handle<'a>(
    core: &ir::Program<ir::core::Function>,
    ty: Option<&'a IrTy>,
    kinds: &[&str],
) -> Option<&'a [IrTy]> {
    let IrTy::Adt(id, args) = ty? else {
        return None;
    };
    let adt = &core.adts[id.0];
    let kind = adt.item.name.strip_prefix("@host::")?;
    (kinds.contains(&kind) && matches!(&adt.shape, ir::Shape::Record(fs) if fs.len() <= 1))
        .then_some(args)
}

/// The result type of a child whose poll function is `ty`: a frame is one
/// closed enum whose first variant holds the finished value.
fn child_result<'a>(
    core: &'a ir::Program<ir::core::Function>,
    ty: Option<&IrTy>,
) -> Option<(IrTy, &'a IrTy)> {
    let IrTy::Function(params, result, _) = ty? else {
        return None;
    };
    let [frame @ IrTy::Adt(id, args), IrTy::Int] = params.as_slice() else {
        return None;
    };
    let ir::Shape::Enum(variants) = &core.adts[id.0].shape else {
        return None;
    };
    let [(done, value), (gone, none), ..] = variants.as_slice() else {
        return None;
    };
    (frame == &**result
        && args.is_empty()
        && done.name == "Done"
        && gone.name == "Gone"
        && value.len() == 1
        && none.is_empty())
    .then(|| (frame.clone(), &value[0].ty))
}

const SYNC: &[&str] = &[
    "Channel",
    "Watch",
    "Broadcast",
    "BroadcastReceiver",
    "Mutex",
    "Semaphore",
    "Atomic",
];

// Every operation returns a status word except those that hand over what
// the previous one received. Values enter and leave the provider only with
// the payload type of the handle they pass through.
fn task_signature(
    core: &ir::Program<ir::core::Function>,
    f: &ir::core::Function,
    name: &str,
    args: &[ir::ValueId],
    ty: &IrTy,
) -> bool {
    let operand = |i: usize| operand(f, args, i);
    let int = |i: usize| operand(i) == Some(&IrTy::Int);
    let n = args.len();
    match name {
        "Task.spawn" => {
            return *ty == IrTy::Unit
                && n == 2
                && child_result(core, operand(0)).is_some_and(|(f, _)| operand(1) == Some(&f));
        }
        "Task.each" => {
            return *ty == IrTy::Unit
                && n == 4
                && int(2)
                && int(3)
                && child_result(core, operand(0)).is_some_and(|(f, _)| operand(1) == Some(&f));
        }
        "Task.take" => {
            return n == 2
                && int(1)
                && child_result(core, operand(0)).is_some_and(|(_, t)| t == ty);
        }
        "Task.results" => {
            return n == 1
                && child_result(core, operand(0))
                    .is_some_and(|(_, t)| *ty == IrTy::Array(Box::new(t.clone())));
        }
        "Task.payload" => {
            let owner = match operand(0) {
                Some(IrTy::Array(item)) => Some(&**item),
                t => t,
            };
            return n == 1 && handle(core, owner, SYNC).is_some_and(|ts| ts == [ty.clone()]);
        }
        "Task.handle" => return n == 0 && handle(core, Some(ty), SYNC).is_some(),
        "Task.error" => return n == 0 && *ty == IrTy::String,
        "Task.suspend" => return n == 0 && *ty == IrTy::Unit,
        "Wit.put" => {
            return *ty == IrTy::Unit
                && n == 1
                && matches!(
                    operand(0),
                    Some(IrTy::Int | IrTy::F64 | IrTy::Bool | IrTy::Char | IrTy::String)
                );
        }
        "Wit.put_f32" => return *ty == IrTy::Unit && n == 1 && operand(0) == Some(&IrTy::F32),
        "Wit.count" | "Wit.end" => return *ty == IrTy::Unit && n == 1 && int(0),
        "Wit.f64" => return n == 0 && *ty == IrTy::F64,
        "Wit.f32" => return n == 0 && *ty == IrTy::F32,
        "Wit.bool" => return n == 0 && *ty == IrTy::Bool,
        "Wit.char" => return n == 0 && *ty == IrTy::Char,
        "Wit.text" => return n == 0 && *ty == IrTy::String,
        _ => {}
    }
    if *ty != IrTy::Int {
        return false;
    }
    let owner = name.split_once('.').map_or("", |(owner, _)| owner);
    let value = handle(core, operand(0), &[owner]);
    // A value that enters operand `i` has the payload type of the handle.
    let enters = |i: usize| matches!((value, operand(i)), (Some([item]), Some(t)) if item == t);
    let opened = value.is_some();
    match name {
        "Task.wait" | "Task.run" => n == 2 && int(0) && int(1),
        "Task.guard" => n == 1 && handle(core, operand(0), &["Mutex", "Semaphore"]).is_some(),
        "Task.number" | "Task.blocked" | "Wit.int" | "Wit.size" => n == 0,
        "Task.until" => n == 1 && operand(0).is_some_and(|t| net::is_server(core, t)),
        "Wit.call" => n == 3 && (0..3).all(|i| operand(i) == Some(&IrTy::String)),
        "Task.sleep" | "Channel.new" | "Broadcast.new" | "Semaphore.new" => n == 1 && int(0),
        "Watch.new" => n == 1,
        "Mutex.new" => n <= 1,
        "Atomic.new" => n == 1 && matches!(operand(0), Some(IrTy::Int | IrTy::Bool | IrTy::F64)),
        "Channel.send" | "Channel.try_send" | "Watch.send" | "Broadcast.send" | "Mutex.write"
        | "Atomic.store" => n == 2 && enters(1),
        "Atomic.fetch_add" => n == 2 && enters(1) && int(1),
        "Atomic.compare_exchange" => n == 3 && enters(1) && enters(2),
        "Watch.changed" => n == 2 && opened && int(1),
        "Channel.select_from" => {
            n == 2
                && int(1)
                && matches!(operand(0), Some(IrTy::Array(c)) if handle(core, Some(c), &[owner]).is_some())
        }
        "Broadcast.recv" | "Broadcast.try_recv" => {
            n == 1 && handle(core, operand(0), &["BroadcastReceiver"]).is_some()
        }
        _ => n == 1 && opened,
    }
}

fn check_with(
    program: &ir::Verified<'_>,
    config: NativeOptConfig,
    policy: Policy,
    bootstrap: bool,
    user_host: bool,
) -> Result<abi::Plan, Error> {
    for op in &program.program().operations {
        if op.item.name.starts_with("$c.")
            && (bootstrap || c_import(program.program(), op).is_none())
        {
            return Err(reject(op.item.span, "invalid C ABI"));
        }
    }
    let mut count = program.program().functions.len();
    let has_cell = program
        .program()
        .adts
        .iter()
        .any(|a| a.item.name == "$Cell");
    for f in &program.program().functions {
        let s = &f.signature;
        if s.effects.tail.is_some()
            || s.effects.operations.iter().any(|op| {
                let name = program.program().operations[op.0].item.name.as_str();
                !(program.program().operations[op.0].handleable()
                    || matches!(name, "$cell.get" | "$cell.set" | "$cell.take")
                    || ir::CONSOLE.contains(&name)
                    || name.starts_with("$c.")
                    || !bootstrap && is_user_host(name)
                    || bootstrap && COMPILER_HOST.contains(&name))
            })
        {
            return Err(reject(s.item.span, "native effect"));
        }
        // A pure function can still receive a cell, so collect the types
        // whenever the program has one at all.
        let mut cells = BTreeMap::new();
        if has_cell {
            for b in &f.blocks {
                cells.extend(
                    b.params
                        .iter()
                        .chain(b.instructions.iter().map(|i| &i.result))
                        .map(|d| (d.id, &d.ty)),
                );
            }
        }
        for b in &f.blocks {
            for d in b
                .params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
            {
                if !narrow(d.span) {
                    return Err(reject(d.span, "native span width"));
                }
            }
            for i in &b.instructions {
                match &i.op {
                    Op::Call { .. }
                    | Op::NativeCallCheck(_)
                    | Op::Handle(..)
                    | Op::HandleGroup(..) => count += 1,
                    Op::Perform(op, _) if program.program().operations[op.0].handleable() => {
                        count += 1
                    }
                    Op::Perform(op, _)
                        if bootstrap
                            && COMPILER_HOST.contains(
                                &program.program().operations[op.0].item.name.as_str(),
                            ) => {}
                    Op::Perform(op, _)
                        if program.program().operations[op.0]
                            .item
                            .name
                            .starts_with("$c.") => {}
                    Op::Perform(op, args)
                        if program.program().operations[op.0]
                            .item
                            .name
                            .starts_with("$cell.") =>
                    {
                        let core = program.program();
                        let item = args
                            .first()
                            .and_then(|v| cells.get(v))
                            .and_then(|t| cell_payload(core, t));
                        let valid = item.is_some_and(|item| {
                            match core.operations[op.0].item.name.as_str() {
                                "$cell.set" => {
                                    args.len() == 2
                                        && cells.get(&args[1]) == Some(&item)
                                        && i.result.ty == IrTy::Unit
                                }
                                "$cell.get" | "$cell.take" => {
                                    args.len() == 1 && i.result.ty == *item
                                }
                                _ => false,
                            }
                        });
                        if !valid {
                            return Err(reject(i.result.span, "native Cell payload"));
                        }
                    }
                    // ADR 0148. The payload is private. Only opcodes 256-258 may
                    // read it, because they check for a cell emptied by a take.
                    Op::Field(v, _) if matches!(cells.get(v), Some(IrTy::Adt(id, _)) if program.program().adts[id.0].item.name == "$Cell") =>
                    {
                        return Err(reject(i.result.span, "native Cell field"));
                    }
                    // Cells have no structural equality or order (SHK-T001).
                    Op::Intrinsic(
                        ir::intrinsic::Intrinsic::ValueEq | ir::intrinsic::Intrinsic::ValueCmp,
                        args,
                    ) if args.iter().any(|v| {
                        cells
                            .get(v)
                            .is_some_and(|t| holds_cell(program.program(), t, &mut Vec::new()))
                    }) =>
                    {
                        return Err(reject(i.result.span, "native Cell comparison"));
                    }
                    // `Cell.new` builds the record directly. Check its payload
                    // too, so no reachable cell ever holds a closure.
                    Op::Record(_)
                        if matches!(&i.result.ty, IrTy::Adt(id, _) if program.program().adts[id.0].item.name == "$Cell")
                            && cell_payload(program.program(), &i.result.ty).is_none() =>
                    {
                        return Err(reject(i.result.span, "native Cell payload"));
                    }
                    Op::Perform(op, args)
                        if !bootstrap
                            && is_user_host(&program.program().operations[op.0].item.name) =>
                    {
                        let name = &program.program().operations[op.0].item.name;
                        let valid = if TASK_HOST.contains(&name.as_str()) {
                            task_signature(program.program(), f, name, args, &i.result.ty)
                        } else if net::contains(name) {
                            net::signature(program.program(), f, name, args, &i.result.ty)
                        } else {
                            host_result(program.program(), name, args.len(), &i.result.ty)
                        };
                        if !user_host || !valid || cfg!(windows) && posix_host(name) {
                            return Err(reject(i.result.span, "native host operation"));
                        }
                    }
                    Op::Perform(op, args)
                        if program.program().operations[op.0].item.name == "$dbg"
                            && matches!(args.len(), 1 | 2)
                            && i.result.ty == IrTy::Unit => {}
                    Op::Perform(_, args) if args.len() != 1 || i.result.ty != IrTy::Unit => {
                        return Err(reject(i.result.span, "native perform"));
                    }
                    _ => {}
                }
            }
            let t = b.terminator.as_ref().unwrap();
            // A tail edge reuses the physical frame but enters one logical
            // frame at its own call-site row (ADR 0281, #587). A forwarding
            // wrapper has no logical frame of its own to repeat.
            if matches!(t.kind, Exit::TailJump(_)) {
                if f.lifted.is_some() {
                    return Err(reject(t.span, "native tail jump"));
                }
                if !narrow(t.span) {
                    return Err(reject(t.span, "native span width"));
                }
                count += 1;
            }
            // A dynamic prelude failure has already reported its diagnostic
            // through trap.text. The synthetic exit cannot run on success.
            let computed = matches!(&t.kind, Exit::Trap{code,message} if code=="SHK-R012" && message=="computed")
                && b.instructions.last().is_some_and(|i| {
                    matches!(i.op, Op::Intrinsic(ir::intrinsic::Intrinsic::TrapText, _))
                });
            if !computed
                && matches!(&t.kind, Exit::Trap{code,..} if code!="SHK-R001" && code!="SHK-R002" && code!=EXPLICIT_TRAP && code!="SHK-R004")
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
    let mut plan =
        abi::lower_profile(program, config.option_repr, bootstrap).map_err(Error::Unsupported)?;
    abi::verify_plan(&plan).map_err(Error::Plan)?;
    if policy.rc_elision {
        abi::elide_rc(&mut plan);
        abi::plan_moves(program, &mut plan);
        if policy.reuse {
            abi::plan_reuse(program, &mut plan);
        }
    }
    abi::verify_repr_plan(program, &plan, config.option_repr).map_err(Error::Plan)?;
    Ok(plan)
}

/// Private slot-helper convention shared by generated code and `shiki-rt`
/// (site move/borrow masks, entry-borrow flags, `shiki_rt_finish` arity).
/// The AOT frame table carries it next to the ABI version (ADR 0287).
pub const SLOT_VERSION: u32 = shiki_rt::layout::SLOT_VERSION as u32;

/// Diagnostic code for a failed assertion.
pub const EXPLICIT_TRAP: &str = "SHK-R003";

/// Common scalar runtime entry points, by [`abi::SYMBOLS`]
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

/// Mirror the object imports and the network executor when selecting
/// SHIKI_PARALLEL. Database-only host calls need no worker.
pub fn parallel_execution(scheduler: bool, tasks: bool, network: bool) -> bool {
    scheduler || tasks || network
}

struct Runtime {
    worker_flag: Option<cranelift_module::DataId>,
    adapters: BTreeMap<usize, (ir::intrinsic::Intrinsic, bool)>,
    /// During tape emission only. Closure tags, vtables and diagnostics
    /// always use the original Core ID, even across the adapter boundary.
    tracked: BTreeMap<usize, FuncId>,
    vtable: BTreeMap<usize, FuncId>,
    // An ordinary entry may also be called directly with moved owners.
    indirect_only: Vec<bool>,
    /// The convention of each frameless function, for both sides (#610).
    direct: Vec<Option<emit::slots::DirectCall>>,
    fields: Vec<emit::slots::Shapes>,
    /// One result area per activation. Off with `composite-calls`.
    share_results: bool,
    /// For the audit only: why the others need a Slot frame.
    exclusions: Vec<Option<Exclusion>>,
    instrument: bool,
    /// A root of this module may publish a depth limit (`shiki_rt_enter`). The
    /// JIT never does, and there every entry is also an observation point.
    limits: bool,
    // COFF creates a .refptr section per PIC data symbol. Share one across
    // all slot sites so large programs fit within the section count limit.
    shapes: BTreeMap<Vec<u8>, i64>,
    /// What the large loop copies of the functions so far have left.
    loop_copies: usize,
    /// See [`packed_records`].
    packed: std::collections::BTreeSet<ir::AdtId>,
    slot_pool: Option<(cranelift_module::DataId, Vec<u8>)>,
    /// Offset of the variant names of `Option` in `slot_pool`.
    option_names: Option<i64>,
    function_table: Option<cranelift_module::DataId>,
    messages: BTreeMap<String, cranelift_module::DataId>,
    layout: emit::RuntimeLayout,
    enter: FuncId,
    leave: FuncId,
    trap: FuncId,
    /// Imported on the first edge that can close a cycle.
    poll: Option<FuncId>,
    /// Imported lazily on the first SIMD-lowered sequence loop.
    seq: Option<FuncId>,
    stubs: emit::stubs::Stubs,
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
    let config = NativeOptConfig::from_env()
        .map_err(|_| reject(Span::default(), "invalid SHIKI_NATIVE_OPT_DISABLE"))?;
    generate_with_config(m, program, config)
}

/// [`generate`] with an explicit [`NativeOptConfig`].
pub fn generate_with_config<M: Module>(
    m: &mut M,
    program: &ir::Verified<'_>,
    config: NativeOptConfig,
) -> Result<Generated, Error> {
    generate_internal(
        m,
        program,
        config,
        ambient()?,
        false,
        if config.simd {
            emit::slots::LoopMode::SimdI64x2
        } else {
            emit::slots::LoopMode::SlotBaseline
        },
        false,
    )
}

fn generate_internal<M: Module>(
    m: &mut M,
    program: &ir::Verified<'_>,
    config: NativeOptConfig,
    policy: Policy,
    bootstrap: bool,
    loop_mode: emit::slots::LoopMode,
    limits: bool,
) -> Result<Generated, Error> {
    let report = refusal::scope(program.report());
    let parallel = parallel_execution(
        m.get_name("shiki_rt_parallel").is_some(),
        m.get_name("shiki_rt_task").is_some(),
        !bootstrap && net::network(program.program()),
    );
    let mut scope = ad::Scope::default();
    let lowered = ad::lower(program.program(), &mut scope)?;
    let verified;
    let program = if let Some(ref core) = lowered {
        if bootstrap {
            return Err(reject(
                Span::default(),
                "AD requires the user numeric runtime",
            ));
        }
        verified = ir::verify(core)
            .map_err(|errors| Error::Unsupported(Unsupported::unverified(&errors)))?;
        ir::core::check_subset::<true>(core, bootstrap).map_err(Error::Unsupported)?;
        &verified
    } else {
        program
    };
    // Fuse before liveness, move planning and Slot coloring. AD needs the
    // original scalar display sites to diagnose unsupported tape operations.
    let fused = if !bootstrap && lowered.is_none() {
        text::lower(program.program())
    } else {
        None
    };
    let fused_verified;
    let program = if let Some(ref core) = fused {
        fused_verified = ir::verify(core)
            .map_err(|errors| Error::Unsupported(Unsupported::unverified(&errors)))?;
        &fused_verified
    } else {
        program
    };
    let user_host = ["shiki_rt_perform", "shiki_rt_task"]
        .iter()
        .any(|name| m.get_name(name).is_some());
    let mut plan = check_with(program, config, policy, bootstrap, user_host)?;
    let conventions = |p: &ir::Program<ir::core::Function>,
                       plans: &[abi::Frame],
                       adapter: &dyn Fn(usize) -> bool| {
        emit::slots::conventions(
            p,
            config.option_repr && policy.heap_calls,
            plans,
            policy.composite_calls,
            matches!(
                loop_mode,
                emit::slots::LoopMode::SlotBaseline | emit::slots::LoopMode::DotF64x2
            ),
            adapter,
        )
    };
    let max_results = direct_result_limit(&m.isa().triple().to_string());
    // Separate the records that leave their boxes from those that cannot. The
    // tape of an AD module follows the original records.
    let split = if !bootstrap
        && lowered.is_none()
        && config.option_repr
        && policy.composite_calls
        && policy.heap_calls
        && policy.rc_elision
    {
        emit::slots::split(
            program.program(),
            &plan.functions,
            |p, plans, unbox| {
                let calls = conventions(p, plans, &|_| false);
                if unbox {
                    let value_ops = config.value_ops;
                    emit::slots::direct_calls(p, calls, max_results, plans, true, true, value_ops)
                } else {
                    (calls, vec![], Default::default())
                }
            },
            |core| {
                let verified = ir::verify(core).ok()?;
                check_with(&verified, config, policy, bootstrap, user_host).ok()
            },
            |plan| &plan.functions,
        )
    } else {
        None
    };
    let split_core;
    let split_verified;
    let program = if let Some((core, planned)) = split {
        split_core = core;
        plan = planned;
        split_verified = ir::verify(&split_core)
            .map_err(|errors| Error::Unsupported(Unsupported::unverified(&errors)))?;
        &split_verified
    } else {
        program
    };
    if bootstrap {
        let mut sig = m.make_signature();
        sig.params
            .extend([AbiParam::new(m.isa().pointer_type()); 3]);
        sig.params.push(AbiParam::new(I32));
        sig.returns.push(AbiParam::new(I32));
        m.declare_function("shiki_host_v1_perform", Linkage::Import, &sig)?;
        sig.params.pop();
        m.declare_function("shiki_host_v1_insert", Linkage::Import, &sig)?;
    }
    let ptr = m.isa().pointer_type();
    let width = if ptr == I64 {
        PointerWidth::Bits64
    } else {
        PointerWidth::Bits32
    };
    let packed = if scope.adapters.is_empty() {
        packed_records(program.program())
    } else {
        Default::default()
    };
    let mut rt = Runtime {
        worker_flag: if parallel {
            Some(m.declare_data("shiki_rt_workers_started", Linkage::Import, true, false)?)
        } else {
            None
        },
        adapters: scope
            .adapters
            .into_iter()
            .map(|(n, op)| {
                let result = &program.program().functions[n].signature.result;
                let repr = Repr::of_with(program, result, config.option_repr);
                (n, (op, repr == Some(Repr::UnboxedResult)))
            })
            .collect(),
        tracked: BTreeMap::new(),
        vtable: BTreeMap::new(),
        indirect_only: plan
            .functions
            .iter()
            .map(|f| !f.boundaries.is_empty())
            .collect(),
        direct: vec![],
        fields: vec![],
        exclusions: vec![],
        share_results: policy.composite_calls,
        limits,
        instrument: !bootstrap && std::env::var("SHIKI_NATIVE_INSTRUMENT").as_deref() == Ok("1"),
        shapes: BTreeMap::new(),
        loop_copies: emit::slots::LOOP_COPIES,
        packed,
        slot_pool: None,
        option_names: None,
        function_table: None,
        messages: BTreeMap::new(),
        layout: emit::RuntimeLayout::new(width),
        enter: import(m, "shiki_rt_enter")?,
        leave: import(m, "shiki_rt_leave")?,
        trap: import(m, "shiki_rt_trap")?,
        poll: None,
        seq: None,
        stubs: Default::default(),
    };
    let mut out = Generated::default();
    let funcs = &program.program().functions;
    // Keep the unboxed fast path of ADR 0273 for scalar-only modules.
    out.slots = funcs.iter().any(|f| {
        if f.declaration.is_some() || f.lifted.is_some() || !f.inline_paths.is_empty() {
            return true;
        }
        f.blocks.iter().any(|b| {
            let scalar = |ty: &IrTy| matches!(ty, IrTy::Bool | IrTy::Unit | IrTy::Int);
            let simple_exit = match &b.terminator.as_ref().unwrap().kind {
                Exit::Jump(_) | Exit::Branch { .. } | Exit::Return(_) => true,
                Exit::Trap { code, .. } => code == EXPLICIT_TRAP,
                _ => false,
            };
            !simple_exit
                || b.unwind.is_some()
                || b.params.iter().any(|p| !scalar(&p.ty))
                || b.instructions.iter().any(|i| {
                    !scalar(&i.result.ty)
                        || !matches!(
                            i.op,
                            Op::Literal(_)
                                | Op::CheckedAdd(..)
                                | Op::CheckedDiv(..)
                                | Op::Call {
                                    target: Callee::Direct(_),
                                    ..
                                }
                        )
                })
        })
    });
    if out.slots {
        emit::slots::imports(m, config.value_ops, program.program())?;
        let (calls, fields, _) = emit::slots::direct_calls(
            program.program(),
            conventions(program.program(), &plan.functions, &|n| {
                rt.adapters.contains_key(&n)
            }),
            max_results,
            &plan.functions,
            policy.composite_calls,
            config.option_repr && policy.heap_calls,
            config.value_ops,
        );
        rt.fields = fields;
        if refusal::enabled() {
            for (n, (call, f)) in calls.iter().zip(funcs).enumerate() {
                if f.declaration.is_none() {
                    refusal::enter(refusal::Pass::DirectCall, n, &f.signature.item.name);
                    match call {
                        Ok(_) => refusal::accept(refusal::Pass::DirectCall),
                        Err(e) => e.report(),
                    }
                }
            }
        }
        for call in calls {
            // A private boundary explains the frame behind it.
            rt.exclusions.push(
                call.as_ref()
                    .map_or_else(|e| Some(e.clone()), |c| c.framed.clone()),
            );
            rt.direct.push(call.ok());
        }
        // A direct method can also be address-taken. Emit its verified
        // body once more with the uniform Slot entry, so even recursive
        // calls inside that entry still target the private direct ABI.
        for i in funcs
            .iter()
            .flat_map(|f| &f.blocks)
            .flat_map(|b| &b.instructions)
        {
            if let Op::Call {
                target: Callee::Direct(id),
                ..
            } = i.op
            {
                rt.indirect_only[id.0] = false;
            }
            if let ir::core::Op::MakeDyn { methods, .. } = &i.op {
                for &ir::FnId(n) in methods {
                    if rt.direct[n].is_some() && !rt.vtable.contains_key(&n) {
                        let mut sig = m.make_signature();
                        sig.params.extend([AbiParam::new(ptr); 5]);
                        sig.returns.push(AbiParam::new(I32));
                        let id =
                            m.declare_function(&format!("shiki_dyn_{n}"), Linkage::Local, &sig)?;
                        rt.vtable.insert(n, id);
                    }
                }
            }
        }
    }

    for (n, f) in funcs.iter().enumerate() {
        let s = &f.signature;
        let mut sig = m.make_signature();
        if out.slots
            && let Some(call) = rt.direct[n].as_ref().filter(|call| !call.uniform())
        {
            // Private calls pass context, optional parent/destination and typed lanes.
            // Zero-argument entries keep the external JIT/object signature.
            sig.params
                .extend(std::iter::repeat_n(AbiParam::new(ptr), call.prefix()));
            sig.params.extend(call.lanes().map(AbiParam::new));
            // Only private direct calls lack a Counts argument.
            if rt.instrument {
                sig.params.push(AbiParam::new(ptr));
            }
        } else if out.slots {
            sig.params.extend([AbiParam::new(ptr); 5]);
        } else {
            let args = f.blocks[0]
                .params
                .iter()
                .map(|d| plan.functions[n].values[&d.id])
                .collect::<Vec<_>>();
            let layout = width
                .call(
                    &args,
                    Repr::of_with(program, &s.result, config.option_repr).unwrap(),
                    false,
                )
                .unwrap();

            sig.params
                .extend(layout.args.into_iter().map(|s| param(ptr, s)));
        }
        sig.returns.push(AbiParam::new(I32));
        if out.slots
            && let Some(call) = &rt.direct[n]
            && call.registers
        {
            sig.returns.extend(call.result.lanes().map(AbiParam::new));
        }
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
    // Emit from the same final verified Core and ownership plans twice
    // where needed. Each pass has its own complete dispatch table and ABI
    // decisions, including the Slot map's view of every direct call.
    for tracking in [false, true] {
        if tracking {
            if rt.adapters.is_empty() {
                break;
            }
            rt.vtable.clear();
            rt.direct.fill(None);
            rt.exclusions
                .fill(Some(Exclusion::Root("differentiation", None)));
            rt.function_table = None;
            let mut sig = m.make_signature();
            sig.params.extend([AbiParam::new(ptr); 5]);
            sig.returns.push(AbiParam::new(I32));
            for &n in &scope.reachable {
                let id = m.declare_function(&format!("shiki_ad_{n}"), Linkage::Local, &sig)?;
                rt.tracked.insert(n, id);
            }
            // The adapter itself has only a Slot entry. Its sole call
            // executes with the tape active.
            for &n in rt.adapters.keys() {
                rt.tracked.insert(n, out.functions[n]);
            }
        }
        let indirect = rt.vtable.clone();
        for (n, entry) in (0..funcs.len())
            .map(|n| (n, None))
            .chain(indirect.into_iter().map(|(n, id)| (n, Some(id))))
        {
            let f = &funcs[n];
            let id = if let Some(id) = entry {
                id
            } else if tracking {
                let Some(&id) = rt.tracked.get(&n) else {
                    continue;
                };
                id
            } else if rt.adapters.contains_key(&n) {
                continue;
            } else {
                out.functions[n]
            };
            ctx.func.signature = m.declarations().get_function_decl(id).signature.clone();
            ctx.func.name = cranelift_codegen::ir::UserFuncName::user(0, id.as_u32());
            let b = FunctionBuilder::new(&mut ctx.func, &mut fb);
            let simd_before = out.simd_loops;
            if out.slots {
                // Recompute the facts on this final verified function (after AD
                // lowering and every pass), never reusing IDs from earlier Core.
                let proofs = if policy.bce {
                    let (mut facts, spans) = ir::opt::range::analyze_with_spans(f);
                    facts.in_bounds.extend(ir::opt::bounds::proven_in_bounds(f));
                    facts
                        .no_overflow
                        .extend(ir::opt::bounds::proven_increments(f));
                    emit::slots::Proofs {
                        enabled: true,
                        in_bounds: facts.in_bounds,
                        no_overflow: facts.no_overflow,
                        spans,
                    }
                } else {
                    emit::slots::Proofs::default()
                };
                emit::slots::translate(
                    m,
                    b,
                    &mut rt,
                    &mut out,
                    n,
                    program.program(),
                    &plan.functions[n],
                    loop_mode,
                    config,
                    proofs,
                    policy.slot_compression,
                    entry.is_some(),
                )?;
            } else {
                emit::translate(m, b, &mut rt, &mut out, n, f)?;
            }
            let invalid = |detail: &str| {
                let at = f.signature.item.span;
                Error::Unsupported(Unsupported::invalid_clif(at, detail))
            };
            cranelift_codegen::verify_function(&ctx.func, m.isa().flags())
                .map_err(|e| invalid(&e.to_string()))?;
            let fn_clif = ctx.func.display().to_string();
            let vectorized = fn_clif.contains("i64x2") || fn_clif.contains("f64x2");
            if !matches!(
                loop_mode,
                emit::slots::LoopMode::SimdI64x2 | emit::slots::LoopMode::DotF64x2
            ) && vectorized
            {
                return Err(invalid(
                    "unexpected vector instruction while simd pass is disabled",
                ));
            }
            if out.simd_loops > simd_before && !vectorized {
                return Err(invalid(
                    "missing vector instruction in SIMD-lowered function",
                ));
            }
            out.clif.push_str(&fn_clif);
            m.define_function(id, &mut ctx)?;
            out.code_bytes += ctx.compiled_code().unwrap().code_buffer().len();
            m.clear_context(&mut ctx);
        }
    }
    emit::stubs::define(m, &mut rt)?;
    if let Some((id, bytes)) = rt.slot_pool {
        let mut data = cranelift_module::DataDescription::new();
        data.define(bytes.into_boxed_slice());
        data.set_align(8);
        m.define_data(id, &data)?;
    }
    // Audit of the static frame layouts (#609) at compile time, on every
    // route including the Stage 2 bridge. `full` adds a line per function.
    if let Some(mode) = std::env::var_os("SHIKI_NATIVE_SLOTS") {
        let declarations = funcs.iter().filter(|f| f.declaration.is_some()).count();
        emit::slots::report(&out.slot_frames, declarations, mode == "full");
    }
    report.finish();
    Ok(out)
}

/// A host object with a uniform status(ctx, scratch) entry point. The runtime
/// supplies eight writable bytes for a discarded scalar return value.
pub fn object(
    checked: &crate::Checked<'_>,
    metadata: impl FnOnce(&[Frame], &[Span]) -> Result<Vec<u8>, Error>,
) -> Result<Vec<u8>, Error> {
    object_with_runtime(checked, metadata).map(|(bytes, _)| bytes)
}

/// Emit the seed frontend's object and the C preprocessor flags for it.
pub fn object_with_runtime(
    checked: &crate::Checked<'_>,
    metadata: impl FnOnce(&[Frame], &[Span]) -> Result<Vec<u8>, Error>,
) -> Result<(Vec<u8>, String), Error> {
    let config = NativeOptConfig::from_env()
        .map_err(|_| reject(Span::default(), "invalid SHIKI_NATIVE_OPT_DISABLE"))?;
    object_and_runtime(checked, config, metadata)
}

/// [`object`] with an explicit [`NativeOptConfig`].
pub fn object_with_config(
    checked: &crate::Checked<'_>,
    config: NativeOptConfig,
    metadata: impl FnOnce(&[Frame], &[Span]) -> Result<Vec<u8>, Error>,
) -> Result<Vec<u8>, Error> {
    object_and_runtime(checked, config, metadata).map(|(bytes, _)| bytes)
}

fn object_and_runtime(
    checked: &crate::Checked<'_>,
    config: NativeOptConfig,
    metadata: impl FnOnce(&[Frame], &[Span]) -> Result<Vec<u8>, Error>,
) -> Result<(Vec<u8>, String), Error> {
    object_internal(
        checked,
        config,
        ambient()?,
        if config.simd {
            emit::slots::LoopMode::SimdI64x2
        } else {
            emit::slots::LoopMode::SlotBaseline
        },
        metadata,
    )
}

/// Scalar-CLIF loop baseline object emitter for isolated `I64X2` vs. scalar
/// CLIF evaluation (ADR 0285).
#[doc(hidden)]
pub fn object_with_scalar_clif_loop(
    checked: &crate::Checked<'_>,
    option_repr: bool,
    metadata: impl FnOnce(&[Frame], &[Span]) -> Result<Vec<u8>, Error>,
) -> Result<Vec<u8>, Error> {
    object_internal(
        checked,
        NativeOptConfig {
            option_repr,
            simd: false,
            ..NativeOptConfig::default()
        },
        ambient()?,
        emit::slots::LoopMode::ScalarClif,
        metadata,
    )
    .map(|(bytes, _)| bytes)
}

fn object_internal(
    checked: &crate::Checked<'_>,
    config: NativeOptConfig,
    policy: Policy,
    loop_mode: emit::slots::LoopMode,
    metadata: impl FnOnce(&[Frame], &[Span]) -> Result<Vec<u8>, Error>,
) -> Result<(Vec<u8>, String), Error> {
    let mut core = ir::lower_checked_to_core_with(checked, ir::Extensions::NATIVE)
        .map_err(Error::Unsupported)?;
    let verified = optimize_native(&mut core).map_err(Error::Unsupported)?;
    let bytes = emit_verified_object(
        &verified,
        ObjectOptions {
            config,
            policy,
            loop_mode,
            bootstrap: false,
        },
        metadata,
        None,
        object_isa().map_err(Error::Verification)?,
    )?;
    Ok((bytes, sequence_defines(&core)))
}

/// Emit an already verified Core module, including both ABI markers.
pub fn verified_object(
    verified: &ir::Verified<'_>,
    metadata: impl FnOnce(&[Frame], &[Span]) -> Result<Vec<u8>, Error>,
) -> Result<Vec<u8>, Error> {
    verified_object_with_clif(verified, metadata, None)
}

/// Capture the exact pre-machine-lowering CLIF of this object, when requested.
pub fn verified_object_with_clif(
    verified: &ir::Verified<'_>,
    metadata: impl FnOnce(&[Frame], &[Span]) -> Result<Vec<u8>, Error>,
    clif: Option<&mut String>,
) -> Result<Vec<u8>, Error> {
    bridge_object(verified, metadata, clif, false, false)
}

/// Explicit host selection by the compiler bridge, after ABI validation.
pub fn bridge_object(
    verified: &ir::Verified<'_>,
    metadata: impl FnOnce(&[Frame], &[Span]) -> Result<Vec<u8>, Error>,
    clif: Option<&mut String>,
    bootstrap: bool,
    capture: bool,
) -> Result<Vec<u8>, Error> {
    bridge_object_with_isa(
        verified,
        metadata,
        clif,
        bootstrap,
        capture,
        finish_object_isa(
            cranelift_native::builder().map_err(|e| Error::Verification(e.into()))?,
            bootstrap || capture,
        )
        .map_err(Error::Verification)?,
    )
}

/// Exercise the MSVC object writer on other x86-64 hosts with the same data layout.
#[doc(hidden)]
#[cfg(target_arch = "x86_64")]
pub fn msvc_bridge_object(
    verified: &ir::Verified<'_>,
    metadata: impl FnOnce(&[Frame], &[Span]) -> Result<Vec<u8>, Error>,
    bootstrap: bool,
) -> Result<Vec<u8>, Error> {
    let builder = isa::lookup_by_name(X64_MSVC).map_err(|e| Error::Verification(e.to_string()))?;
    let isa = finish_object_isa(builder, bootstrap).map_err(Error::Verification)?;
    assert!(isa.flags().is_pic());
    bridge_object_with_isa(verified, metadata, None, bootstrap, false, isa)
}

fn bridge_object_with_isa(
    verified: &ir::Verified<'_>,
    metadata: impl FnOnce(&[Frame], &[Span]) -> Result<Vec<u8>, Error>,
    clif: Option<&mut String>,
    bootstrap: bool,
    capture: bool,
    isa: OwnedTargetIsa,
) -> Result<Vec<u8>, Error> {
    // The representation is fixed: it does not depend on the producer.
    let mut config = NativeOptConfig::default();
    let fixed = bootstrap || capture;
    let policy = Policy::bridge(fixed)?;
    // The emission-only passes of Issue #611 stay switchable for
    // differential tests.
    if !fixed {
        let ambient = NativeOptConfig::from_env()
            .map_err(|_| reject(Span::default(), "invalid SHIKI_NATIVE_OPT_DISABLE"))?;
        config.slot_sync = ambient.slot_sync;
        config.value_ops = ambient.value_ops;
    }
    // The dense dot product does not enable ADR 0285's opt-in checked
    // integer reduction. Compiler bootstrap retains its original policy.
    let mode = if bootstrap {
        emit::slots::LoopMode::SlotBaseline
    } else {
        emit::slots::LoopMode::DotF64x2
    };
    emit_verified_object(
        verified,
        ObjectOptions {
            config,
            policy,
            loop_mode: mode,
            bootstrap,
        },
        metadata,
        clif,
        isa,
    )
}

// The runtime starts a task by calling a closure of its own. Closure slots
// name their function by Core index, so publish the addresses once.
fn export_functions(
    m: &mut impl Module,
    core: &ir::Program<ir::core::Function>,
    functions: &[FuncId],
) -> Result<(), Error> {
    let size = functions
        .len()
        .checked_mul(8)
        .filter(|&size| i32::try_from(size).is_ok())
        .ok_or_else(|| reject(Span::default(), "native function table size"))?;
    let id = m.declare_data("shiki_program_functions", Linkage::Export, false, false)?;
    let mut data = cranelift_module::DataDescription::new();
    data.define(vec![0; size].into_boxed_slice());
    data.set_align(8);
    for (i, &function) in functions.iter().enumerate() {
        let Some(f) = core.functions.get(i).filter(|f| f.lifted.is_some()) else {
            continue;
        };
        let s = &f.signature;
        let params = s.params[1..].iter().map(|p| p.ty.clone()).collect();
        let ty = IrTy::Function(params, Box::new(s.result.clone()), s.effects.clone());
        if child_result(core, Some(&ty)).is_some() {
            let r = m.declare_func_in_data(function, &mut data);
            data.write_function_addr((i * 8) as u32, r);
        }
    }
    m.define_data(id, &data)?;
    Ok(())
}

struct ObjectOptions {
    config: NativeOptConfig,
    policy: Policy,
    loop_mode: emit::slots::LoopMode,
    bootstrap: bool,
}

fn emit_verified_object(
    verified: &ir::Verified<'_>,
    options: ObjectOptions,
    metadata: impl FnOnce(&[Frame], &[Span]) -> Result<Vec<u8>, Error>,
    clif: Option<&mut String>,
    isa: OwnedTargetIsa,
) -> Result<Vec<u8>, Error> {
    let ObjectOptions {
        config,
        policy,
        loop_mode,
        bootstrap,
    } = options;
    use cranelift_codegen::ir::InstBuilder;
    use cranelift_module::{DataDescription, default_libcall_names};
    use cranelift_object::{ObjectBuilder, ObjectModule};
    let core = verified.program();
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
    let mut m = ObjectModule::new(ObjectBuilder::new(isa, "shiki", default_libcall_names())?);
    // Only native objects import the scheduler. In-process JITs execute
    // the same verified kernels with the ordinary direct call convention.
    if !bootstrap
        && core.functions.iter().any(|f| {
            f.parallel_leaf()
                || config.option_repr
                    && columnar::kernel(core, f)
                        .is_some_and(|op| matches!((op - 0x1000) / 8, 11..=17))
        })
    {
        import(&mut m, "shiki_rt_parallel")?;
    }
    for (host, name) in [
        (
            (|name| USER_HOST.contains(&name) || net::contains(name)) as fn(&str) -> bool,
            "shiki_rt_perform",
        ),
        (|name| TASK_HOST.contains(&name), "shiki_rt_task"),
    ] {
        if !bootstrap && performs(core, host) {
            let mut sig = m.make_signature();
            sig.params
                .extend([AbiParam::new(m.isa().pointer_type()); 3]);
            sig.returns.push(AbiParam::new(I32));
            m.declare_function(name, Linkage::Import, &sig)?;
        }
    }
    let generated =
        generate_internal(&mut m, verified, config, policy, bootstrap, loop_mode, true)?;
    if let Some(text) = clif {
        text.push_str(&generated.clif);
    }
    let sites = core
        .functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| {
            b.instructions.iter().map(|i| i.result.span).chain(
                b.terminator
                    .iter()
                    .filter(|t| matches!(t.kind, Exit::Trap { .. }))
                    .map(|t| t.span),
            )
        })
        .collect::<Vec<_>>();
    if m.get_name("shiki_rt_task").is_some() || !bootstrap && net::network(core) {
        export_functions(&mut m, core, &generated.functions)?;
    }
    // Inspectable without executing or disassembling the version function.
    let version = m.declare_data("shiki_program_abi_version", Linkage::Export, false, false)?;
    let mut word = DataDescription::new();
    word.define(Box::new(abi::VERSION.to_ne_bytes()));
    word.set_align(4);
    m.define_data(version, &word)?;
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
    let call = if generated.slots {
        let null = b.ins().iconst(m.isa().pointer_type(), 0);
        // The host runtime owns the counters. Keep the exported ADR 0275
        // entry point at (ctx, scratch) for both internal conventions.
        let counts = b.ins().load(
            m.isa().pointer_type(),
            cranelift_codegen::ir::MemFlagsData::new(),
            args[0],
            std::mem::offset_of!(abi::RtContext, user) as i32,
        );
        b.ins()
            .call(callee, &[args[0], null, null, args[1], counts])
    } else {
        b.ins().call(callee, &args[..count])
    };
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

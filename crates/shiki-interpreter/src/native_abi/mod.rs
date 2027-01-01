//! Target layouts and reference obligations after Core verification (ADR 0272).
mod moves;
mod plan;
mod reuse;
mod simulate;
mod verify;
pub use moves::{Pin, pins, plan_moves};
pub use plan::*;
pub use reuse::{Token, plan_reuse};
pub use simulate::*;
pub use verify::{verify_plan, verify_repr_plan};

use crate::ir::{Adt, IrTy, Shape, TypeParamId, Verified};
use std::fmt;
use std::str::FromStr;

type Core = crate::ir::Program<crate::ir::core::Function>;

pub(crate) fn is_map(p: &Core, ty: &IrTy) -> bool {
    matches!(ty, IrTy::Adt(id, _) if matches!(p.adts[id.0].item.name.as_str(),
        "<prelude>::WgMap" | "std::wasmgc_prelude::WgMap"))
}

/// Environment variable accepting a comma-separated list of Native optimization
/// passes to disable (e.g. `SHIKI_NATIVE_OPT_DISABLE=option-repr,simd`).
pub const NATIVE_OPT_DISABLE_ENV: &str = "SHIKI_NATIVE_OPT_DISABLE";

/// Environment variable accepting a comma-separated list of Native optimization
/// passes to explicitly enable (e.g. `SHIKI_NATIVE_OPT_ENABLE=simd`).
pub const NATIVE_OPT_ENABLE_ENV: &str = "SHIKI_NATIVE_OPT_ENABLE";

/// Individual Native backend optimization passes (ADR 0285, #481).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NativeOptPass {
    OptionRepr,
    Simd,
    /// Carry scalar Slot stores over dominated blocks (Issue #611).
    SlotSync,
    /// Dedicated entry points for frequent `shiki_rt_value` operations
    /// (Issue #611). Disabled, every operation takes the generic dispatch.
    ValueOps,
}

impl NativeOptPass {
    pub const ALL: [Self; 4] = [Self::OptionRepr, Self::Simd, Self::SlotSync, Self::ValueOps];

    pub const fn name(self) -> &'static str {
        match self {
            Self::OptionRepr => "option-repr",
            Self::Simd => "simd",
            Self::SlotSync => "slot-sync",
            Self::ValueOps => "value-ops",
        }
    }
}

impl fmt::Display for NativeOptPass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Error returned when parsing an unrecognized pass name in a Native opt list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownNativeOptPass {
    pub token: String,
}

impl fmt::Display for UnknownNativeOptPass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "unknown Native optimization pass {:?} (expected option-repr, simd, slot-sync, value-ops, all, or none)",
            self.token
        )
    }
}

impl std::error::Error for UnknownNativeOptPass {}

impl FromStr for NativeOptPass {
    type Err = UnknownNativeOptPass;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        match trimmed.to_ascii_lowercase().as_str() {
            "option-repr" | "option_repr" | "optionrepr" => Ok(Self::OptionRepr),
            "simd" | "i64x2" => Ok(Self::Simd),
            "slot-sync" => Ok(Self::SlotSync),
            "value-ops" => Ok(Self::ValueOps),
            _ => Err(UnknownNativeOptPass {
                token: trimmed.to_owned(),
            }),
        }
    }
}

/// Per-pass enable/disable configuration for Native ABI and Cranelift codegen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeOptConfig {
    pub option_repr: bool,
    pub simd: bool,
    pub slot_sync: bool,
    pub value_ops: bool,
}

impl Default for NativeOptConfig {
    fn default() -> Self {
        Self {
            option_repr: true,
            simd: false,
            slot_sync: true,
            value_ops: true,
        }
    }
}

impl NativeOptConfig {
    pub const fn all() -> Self {
        Self {
            option_repr: true,
            simd: true,
            slot_sync: true,
            value_ops: true,
        }
    }

    pub const fn none() -> Self {
        Self {
            option_repr: false,
            simd: false,
            slot_sync: false,
            value_ops: false,
        }
    }

    pub const fn is_enabled(&self, pass: NativeOptPass) -> bool {
        match pass {
            NativeOptPass::OptionRepr => self.option_repr,
            NativeOptPass::Simd => self.simd,
            NativeOptPass::SlotSync => self.slot_sync,
            NativeOptPass::ValueOps => self.value_ops,
        }
    }

    pub const fn set(mut self, pass: NativeOptPass, enabled: bool) -> Self {
        match pass {
            NativeOptPass::OptionRepr => self.option_repr = enabled,
            NativeOptPass::Simd => self.simd = enabled,
            NativeOptPass::SlotSync => self.slot_sync = enabled,
            NativeOptPass::ValueOps => self.value_ops = enabled,
        }
        self
    }

    pub const fn enable(self, pass: NativeOptPass) -> Self {
        self.set(pass, true)
    }

    pub const fn disable(self, pass: NativeOptPass) -> Self {
        self.set(pass, false)
    }

    pub fn enable_token(&mut self, token: &str) -> Result<(), UnknownNativeOptPass> {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        match trimmed.to_ascii_lowercase().as_str() {
            "none" => Ok(()),
            "all" | "*" => {
                *self = Self::all();
                Ok(())
            }
            _ => {
                let pass = NativeOptPass::from_str(trimmed)?;
                *self = self.enable(pass);
                Ok(())
            }
        }
    }

    pub fn disable_token(&mut self, token: &str) -> Result<(), UnknownNativeOptPass> {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        match trimmed.to_ascii_lowercase().as_str() {
            "none" => Ok(()),
            "all" | "*" => {
                *self = Self::none();
                Ok(())
            }
            _ => {
                let pass = NativeOptPass::from_str(trimmed)?;
                *self = self.disable(pass);
                Ok(())
            }
        }
    }

    pub fn from_disable_list(list: &str) -> Result<Self, UnknownNativeOptPass> {
        Self::from_lists(None, Some(list))
    }

    pub fn from_lists(
        enable_list: Option<&str>,
        disable_list: Option<&str>,
    ) -> Result<Self, UnknownNativeOptPass> {
        let mut config = Self::default();
        if let Some(list) = enable_list {
            for item in list.split(',') {
                config.enable_token(item)?;
            }
        }
        if let Some(list) = disable_list {
            for item in list.split(',') {
                config.disable_token(item)?;
            }
        }
        Ok(config)
    }

    pub fn from_env() -> Result<Self, UnknownNativeOptPass> {
        let enable = match std::env::var(NATIVE_OPT_ENABLE_ENV) {
            Ok(spec) => Some(spec),
            Err(std::env::VarError::NotPresent) => None,
            Err(std::env::VarError::NotUnicode(_)) => {
                return Err(UnknownNativeOptPass {
                    token: "<non-utf8 SHIKI_NATIVE_OPT_ENABLE>".into(),
                });
            }
        };
        let disable = match std::env::var(NATIVE_OPT_DISABLE_ENV) {
            Ok(spec) => Some(spec),
            Err(std::env::VarError::NotPresent) => None,
            Err(std::env::VarError::NotUnicode(_)) => {
                return Err(UnknownNativeOptPass {
                    token: "<non-utf8 SHIKI_NATIVE_OPT_DISABLE>".into(),
                });
            }
        };
        Self::from_lists(enable.as_deref(), disable.as_deref())
    }
}

pub fn is_builtin_option_adt(adt: &Adt) -> bool {
    if adt.item.name != "Option" || adt.params.len() != 1 {
        return false;
    }
    let Shape::Enum(variants) = &adt.shape else {
        return false;
    };
    variants.len() == 2
        && variants[0].0.name == "None"
        && variants[0].1.is_empty()
        && variants[1].0.name == "Some"
        && variants[1].1.len() == 1
        && variants[1].1[0].ty == IrTy::Param(TypeParamId(0))
}

pub fn is_builtin_result_adt(adt: &Adt) -> bool {
    if adt.item.name != "Result" || adt.params.len() != 2 {
        return false;
    }
    let Shape::Enum(variants) = &adt.shape else {
        return false;
    };
    variants.len() == 2
        && variants[0].0.name == "Ok"
        && variants[0].1.len() == 1
        && variants[0].1[0].ty == IrTy::Param(TypeParamId(0))
        && variants[1].0.name == "Err"
        && variants[1].1.len() == 1
        && variants[1].1[0].ty == IrTy::Param(TypeParamId(1))
}

/// Whether `program` is the output of `native_codegen::ad`, which appends its
/// adapters to the functions of the source. Its tracked bodies keep the tape
/// index of an F64 beside the word, where an inline payload has no room.
fn differentiated(program: &Core) -> bool {
    let last = program.functions.last();
    last.is_some_and(|f| {
        let name = &f.signature.item.name;
        name.starts_with("@ad.") || name.starts_with("@tensor.map.")
    })
}

/// The payload lane of a scalar which an immediate `Option` or `Result` can
/// hold. The tag of an all-unit enum is no such scalar: its Slot also needs the
/// variant name, for which the inline Slot of ABI v4 has no field.
fn inline_scalar(program: &Core, ty: &IrTy) -> Option<Option<Scalar>> {
    Some(match ty {
        IrTy::Unit => None,
        IrTy::Bool => Some(Scalar::U8),
        IrTy::Int => Some(Scalar::I64),
        IrTy::Char => Some(Scalar::U32),
        IrTy::F64 if !differentiated(program) => Some(Scalar::F64),
        IrTy::F32 if !differentiated(program) => Some(Scalar::F32),
        _ => return None,
    })
}

/// The lane that holds either payload. Different types share an integer lane
/// of the greater width.
fn wider_scalar(a: Option<Scalar>, b: Option<Scalar>) -> Option<Scalar> {
    if a == b {
        return a;
    }
    let bytes = |s| match s {
        None => 0,
        Some(Scalar::U8) => 1,
        Some(Scalar::U32 | Scalar::F32) => 4,
        Some(_) => 8,
    };
    Some(match bytes(a).max(bytes(b)) {
        1 => Scalar::U8,
        4 => Scalar::U32,
        _ => Scalar::I64,
    })
}

/// Whether every value of this type has an owner, so that an `Option` or a
/// `Result` can keep it without a box of its own.
pub fn is_non_null_heap_payload(program: &Verified<'_>, ty: &IrTy) -> bool {
    non_null_heap_payload(program.program(), ty)
}

fn non_null_heap_payload(program: &Core, ty: &IrTy) -> bool {
    match ty {
        IrTy::String | IrTy::Array(_) => true,
        IrTy::Adt(id, _) => {
            let Some(adt) = program.adts.get(id.0) else {
                return false;
            };
            if is_builtin_option_adt(adt) || is_builtin_result_adt(adt) {
                return false;
            }
            match &adt.shape {
                Shape::Record(_) => true,
                Shape::Enum(v) => !v.iter().all(|(_, fields)| fields.is_empty()),
            }
        }
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerWidth {
    Bits32,
    Bits64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scalar {
    U8,
    I8,
    U16,
    I16,
    U32,
    I32,
    U64,
    I64,
    F32,
    F64,
    Ptr,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repr {
    Unit,
    Number(Scalar),
    String,
    Array,
    BoxedAdt,
    EnumTag,
    /// Single-level Option whose non-Unit payload kind doubles as a tag.
    /// The owner can be null even for Some, e.g. a static String.
    NicheOption,
    /// Unboxed immediate `Option[T]` for scalar `T` (`Unit`, `Bool`, `Int`,
    /// `Char`, `F64`, `F32`).
    InlineOption(Option<Scalar>),
    /// Unboxed immediate `Result[T, E]` when both `T` and `E` are immediate
    /// scalars, as for `InlineOption`.
    InlineResult(Option<Scalar>),
    /// Inline-slot `Result[T, E]` mixing immediate scalars and/or non-null
    /// 1-pointer heap objects (e.g. `Result[Int, String]`): 0 outer `Result`
    /// heap allocation, with `PassMode::Own` for inner heap tracking.
    UnboxedResult,
    Environment,
    Closure,
    Dyn,
    Slice,
    StrView,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassMode {
    Immediate,
    Borrow,
    Own,
}

impl Repr {
    pub fn of(program: &Verified<'_>, ty: &IrTy) -> Option<Self> {
        Self::of_with(program, ty, NativeOptConfig::default().option_repr)
    }

    pub fn of_with(program: &Verified<'_>, ty: &IrTy, option_repr: bool) -> Option<Self> {
        Self::of_core(program.program(), ty, option_repr)
    }

    /// The same for a type of verified Core.
    pub(crate) fn of_core(program: &Core, ty: &IrTy, option_repr: bool) -> Option<Self> {
        Some(match ty {
            IrTy::Unit => Self::Unit,
            IrTy::Bool => Self::Number(Scalar::U8),
            IrTy::Int => Self::Number(Scalar::I64),
            IrTy::Octets | IrTy::String => Self::String,
            IrTy::Array(_) => Self::Array,
            IrTy::Slice(_) => Self::Slice,
            IrTy::F32 => Self::Number(Scalar::F32),
            IrTy::F64 => Self::Number(Scalar::F64),
            IrTy::Char => Self::Number(Scalar::U32),
            IrTy::StrView => Self::StrView,
            IrTy::Environment(_) => Self::Environment,
            IrTy::Function(..) => Self::Closure,
            IrTy::Dyn(..) => Self::Dyn,
            IrTy::Adt(id, args) => {
                let adt = program.adts.get(id.0)?;
                if option_repr && is_builtin_option_adt(adt) && args.len() == 1 {
                    if let Some(s) = inline_scalar(program, &args[0]) {
                        return Some(Self::InlineOption(s));
                    }
                    if non_null_heap_payload(program, &args[0]) {
                        return Some(Self::NicheOption);
                    }
                }
                if option_repr && is_builtin_result_adt(adt) && args.len() == 2 {
                    match (
                        inline_scalar(program, &args[0]),
                        inline_scalar(program, &args[1]),
                    ) {
                        (Some(a), Some(b)) => {
                            return Some(Self::InlineResult(wider_scalar(a, b)));
                        }
                        (a, b)
                            if (a.is_some() || non_null_heap_payload(program, &args[0]))
                                && (b.is_some() || non_null_heap_payload(program, &args[1])) =>
                        {
                            return Some(Self::UnboxedResult);
                        }
                        _ => {}
                    }
                }
                match &adt.shape {
                    Shape::Enum(v)
                        if !v.is_empty() && v.iter().all(|(_, fields)| fields.is_empty()) =>
                    {
                        Self::EnumTag
                    }
                    _ => Self::BoxedAdt,
                }
            }
            IrTy::Tensor(dtype, _) if matches!(dtype.as_str(), "F16" | "BF16" | "F32" | "F64") => {
                Self::Array
            }
            IrTy::Tensor(..) | IrTy::Never | IrTy::Param(_) => return None,
        })
    }

    pub const fn is_unboxed_option_or_result(self) -> bool {
        matches!(
            self,
            Self::NicheOption | Self::InlineOption(_) | Self::InlineResult(_) | Self::UnboxedResult
        )
    }

    pub fn mode(self, local: bool) -> PassMode {
        match self {
            Self::Unit
            | Self::Number(_)
            | Self::EnumTag
            | Self::InlineOption(_)
            | Self::InlineResult(_) => PassMode::Immediate,
            _ if local => PassMode::Borrow,
            _ => PassMode::Own,
        }
    }

    pub fn words(self) -> Vec<Scalar> {
        use Scalar::*;
        match self {
            Self::Unit => vec![],
            Self::Number(s) => vec![s],
            Self::EnumTag => vec![U32],
            Self::NicheOption => vec![U32, I64, Ptr, Ptr, Ptr],
            Self::InlineOption(None) | Self::InlineResult(None) => vec![U8],
            Self::InlineOption(Some(s)) | Self::InlineResult(Some(s)) => vec![U8, s],
            Self::UnboxedResult => vec![U32, Ptr, I64],
            Self::Closure | Self::Dyn => vec![Ptr, Ptr],
            // One strong owner (null for static data), interior address, length.
            Self::Slice | Self::StrView => vec![Ptr, Ptr, Ptr],
            _ => vec![Ptr],
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub struct Layout {
    pub size: u64,
    pub align: u64,
    pub offsets: Vec<u64>,
}
#[derive(Debug, PartialEq, Eq)]
pub struct DropField {
    pub offset: u64,
    pub repr: Repr,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Payload {
    pub layout: Layout,
    pub drops: Vec<DropField>,
}

impl PointerWidth {
    pub const fn host() -> Self {
        match usize::BITS {
            32 => Self::Bits32,
            64 => Self::Bits64,
            _ => panic!("unsupported pointer width"),
        }
    }

    pub fn layout(self, fields: &[Scalar]) -> Layout {
        use Scalar::*;
        let mut size = 0u64;
        let mut align = 1;
        let mut offsets = Vec::new();
        for field in fields {
            let n = match field {
                U8 | I8 => 1,
                U16 | I16 => 2,
                U32 | I32 | F32 => 4,
                U64 | I64 | F64 => 8,
                Ptr => match self {
                    Self::Bits32 => 4,
                    Self::Bits64 => 8,
                },
            };
            align = align.max(n);
            size = size.next_multiple_of(n);
            offsets.push(size);
            size += n;
        }
        Layout {
            size: size.next_multiple_of(align),
            align,
            offsets,
        }
    }
    pub fn value(self, r: Repr) -> Layout {
        self.layout(&r.words())
    }
    /// Strong count, tag, depth, length, descriptor, fields.
    pub fn header(self) -> Layout {
        use Scalar::*;
        self.layout(&[Ptr, U32, U32, Ptr, Ptr, Ptr])
    }
    /// Relative to payload base. View drops release the owner word.
    pub fn payload(self, fields: &[Repr]) -> Option<Payload> {
        let mut layout = Layout {
            size: 0,
            align: 1,
            offsets: vec![],
        };
        let mut drops = vec![];
        for &repr in fields {
            let f = self.value(repr);
            layout.align = layout.align.max(f.align);
            let offset = layout.size.next_multiple_of(f.align);
            layout.offsets.push(offset);
            layout.size = offset + f.size;
            match repr.mode(false) {
                PassMode::Borrow => return None,
                PassMode::Own => drops.push(DropField { offset, repr }),
                _ => (),
            }
        }
        layout.size = layout.size.next_multiple_of(layout.align);
        drops.reverse();
        Some(Payload { layout, drops })
    }
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrapCode {
    None = 0,
    Overflow = 1,
    DivideByZero = 2,
    Bounds = 3,
    ValueDepth = 4,
    CallDepth = 5,
    Cancelled = 6,
    Allocation = 7,
    Host = 8,
    Explicit = 9,
    Contract = 10,
    Unhandled = 11,
}
pub use shiki_rt::memory::{Callbacks, HostCall, RtContext, RtSpan, Trap};
pub const VERSION: u32 = crate::ABI_VERSION;
#[derive(Debug, PartialEq, Eq)]
pub struct Symbol {
    pub name: &'static str,
    pub args: &'static [Scalar],
    pub result: Option<Scalar>,
}
use Scalar::{Ptr, U32};
/// Ptr is also the target word type. Slot helpers use the private ADR 0277 frame.
pub const SYMBOLS: &[Symbol] = &[
    Symbol {
        name: "shiki_rt_version",
        args: &[],
        result: Some(U32),
    },
    Symbol {
        name: "shiki_rt_check_abi",
        args: &[U32],
        result: Some(U32),
    },
    Symbol {
        name: "shiki_rt_retain",
        args: &[Ptr, Ptr],
        result: None,
    },
    Symbol {
        name: "shiki_rt_release",
        args: &[Ptr, Ptr],
        result: None,
    },
    Symbol {
        name: "shiki_rt_trap",
        args: &[Ptr, Ptr],
        result: Some(U32),
    },
    Symbol {
        name: "shiki_rt_enter",
        args: &[Ptr, U32],
        result: Some(U32),
    },
    Symbol {
        name: "shiki_rt_poll",
        args: &[Ptr],
        result: Some(U32),
    },
    Symbol {
        name: "shiki_rt_leave",
        args: &[Ptr, U32],
        result: None,
    },
    Symbol {
        name: "shiki_rt_alloc",
        args: &[Ptr, Ptr, Ptr, Ptr],
        result: Some(U32),
    },
    Symbol {
        name: "shiki_rt_ensure_unique",
        args: &[Ptr, Ptr],
        result: Some(U32),
    },
    Symbol {
        name: "shiki_rt_host",
        args: &[Ptr, U32, Ptr, Ptr],
        result: Some(U32),
    },
    Symbol {
        name: "shiki_rt_parallel",
        args: &[Ptr, Ptr, Ptr, Ptr, Ptr],
        result: Some(U32),
    },
    Symbol {
        name: "shiki_rt_effect",
        args: &[Ptr, Ptr, Ptr, Ptr, U32],
        result: Some(U32),
    },
    Symbol {
        name: "shiki_rt_frame",
        args: &[Ptr, Ptr, Ptr, Ptr, Ptr],
        result: Some(Ptr),
    },
    Symbol {
        name: "shiki_rt_finish",
        args: &[Ptr, Ptr, Ptr, Ptr, U32, U32],
        result: None,
    },
    Symbol {
        name: "shiki_rt_word",
        args: &[Ptr, U32, U32],
        result: Some(Scalar::I64),
    },
    Symbol {
        name: "shiki_rt_value",
        args: &[Ptr, Ptr, Ptr, U32],
        result: Some(U32),
    },
    // Issue #611: frequent `shiki_rt_value` operations without a Site.
    Symbol {
        name: "shiki_rt_field",
        args: &[Ptr, Ptr, Ptr, U32],
        result: Some(Ptr),
    },
    Symbol {
        name: "shiki_rt_index",
        args: &[Ptr, Ptr, Ptr, Ptr],
        result: None,
    },
    Symbol {
        name: "shiki_rt_project",
        args: &[Ptr, Ptr, Ptr, Ptr],
        result: None,
    },
    Symbol {
        name: "shiki_rt_detach",
        args: &[Ptr, Ptr, U32],
        result: None,
    },
    Symbol {
        name: "shiki_rt_text_eq",
        args: &[Ptr, Ptr],
        result: Some(Scalar::I64),
    },
    Symbol {
        name: "shiki_rt_edge",
        args: &[Ptr, Ptr],
        result: Some(U32),
    },
    Symbol {
        name: "shiki_rt_seq",
        args: &[Ptr, U32, Ptr, Ptr],
        result: Some(Ptr),
    },
    Symbol {
        name: "shiki_rt_set_int",
        args: &[Ptr, U32, Scalar::I64],
        result: None,
    },
    // ADR 0328: the packed lanes of one portable `#simd_*` kernel.
    Symbol {
        name: "shiki_rt_simd",
        args: &[Ptr, Ptr, Ptr, U32],
        result: Some(U32),
    },
    // `push` and `pop` of a keyed heap in place (#1246).
    Symbol {
        name: "shiki_rt_heap",
        args: &[Ptr, Ptr, Ptr, Ptr, U32],
        result: Some(U32),
    },
];

/// Host mirror only. Cross-target code uses PointerWidth::header.
#[repr(C)]
pub struct Header {
    pub strong: usize,
    pub tag: u32,
    pub depth: u32,
    pub len: usize,
    pub descriptor: *const Descriptor,
    pub fields: *mut u8,
}
#[repr(C)]
pub struct Descriptor {
    pub stride: u16,
    pub storage: u8,
    pub refs: u8,
    pub arity: u8,
    pub static_depth: u8,
    pub alignment: u8,
    pub finalizer: u8,
    pub kinds: [u8; 8],
    pub name: *const u8,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    use shiki_rt::layout::*;
    use std::mem::{offset_of, size_of};
    assert!(size_of::<Header>() == H_SIZE as usize);
    assert!(size_of::<Descriptor>() == DESC_SIZE as usize);
    assert!(offset_of!(Header, tag) == H_TAG as usize);
    assert!(offset_of!(Header, len) == H_LEN as usize);
    assert!(offset_of!(Header, descriptor) == H_DESC as usize);
    assert!(offset_of!(Header, fields) == FIELDS as usize);
    assert!(offset_of!(Descriptor, storage) == STORAGE as usize);
};

/// A C function returning u32 status. The trailing output address, when
/// present, is write-only and becomes initialized only on success.
#[derive(Debug, PartialEq, Eq)]
pub struct CallLayout {
    pub args: Vec<Scalar>,
    pub output: Option<Layout>,
}
impl PointerWidth {
    pub fn call(self, params: &[Repr], result: Repr, closure_body: bool) -> Option<CallLayout> {
        if result.mode(false) == PassMode::Borrow {
            return None;
        }
        let mut args = vec![Ptr];
        if closure_body {
            args.push(Ptr)
        }
        // C arguments are extended by the caller. Out storage stays compact.
        args.extend(params.iter().flat_map(|p| p.words()).map(|s| match s {
            Scalar::U8 | Scalar::U16 => U32,
            Scalar::I8 | Scalar::I16 => Scalar::I32,
            other => other,
        }));
        let output = (result != Repr::Unit).then(|| self.value(result));
        if output.is_some() {
            args.push(Ptr)
        }
        Some(CallLayout { args, output })
    }
}

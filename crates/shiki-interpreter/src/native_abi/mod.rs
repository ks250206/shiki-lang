//! Target layouts and reference obligations after Core verification (ADR 0272).
mod plan;
mod simulate;
mod verify;
pub use plan::*;
pub use simulate::*;
pub use verify::verify_plan;

use crate::ir::{IrTy, Shape, Verified};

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
        Some(match ty {
            IrTy::Unit => Self::Unit,
            IrTy::Bool => Self::Number(Scalar::U8),
            IrTy::Int => Self::Number(Scalar::I64),
            IrTy::String => Self::String,
            IrTy::Array(_) => Self::Array,
            IrTy::Slice(_) => Self::Slice,
            IrTy::StrView => Self::StrView,
            IrTy::Environment(_) => Self::Environment,
            IrTy::Function(..) => Self::Closure,
            IrTy::Dyn(..) => Self::Dyn,
            IrTy::Adt(id, _) => match &program.program().adts.get(id.0)?.shape {
                Shape::Enum(v) if v.iter().all(|(_, fields)| fields.is_empty()) => Self::EnumTag,
                _ => Self::BoxedAdt,
            },
            IrTy::Never | IrTy::Param(_) => return None,
        })
    }
    pub fn mode(self, local: bool) -> PassMode {
        match self {
            Self::Unit | Self::Number(_) | Self::EnumTag => PassMode::Immediate,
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
    /// Strong count, tag, depth, length, capacity, descriptor.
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
}
#[repr(C)]
pub struct RtSpan {
    pub file: u32,
    pub start: u32,
    pub end: u32,
}
#[repr(C)]
pub struct Trap {
    pub code: u32,
    pub span: RtSpan,
    pub message: *const u8,
    pub len: usize,
    pub frame: u32,
}
#[repr(C)]
pub struct RtContext {
    pub depth: u32,
    pub cancel: *const std::sync::atomic::AtomicU32,
    pub frame: u32,
    pub trap: Trap,
    pub callbacks: *const Callbacks,
    pub user: *mut std::ffi::c_void,
}
pub type HostCall = extern "C" fn(*mut RtContext, u32, *const u8, *mut u8) -> u32;
#[repr(C)]
pub struct Callbacks {
    pub version: u32,
    pub host: HostCall,
}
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
        name: "shiki_rt_frame",
        args: &[Ptr, Ptr, Ptr, Ptr, Ptr],
        result: Some(Ptr),
    },
    Symbol {
        name: "shiki_rt_finish",
        args: &[Ptr, Ptr, Ptr, Ptr, U32],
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
    Symbol {
        name: "shiki_rt_edge",
        args: &[Ptr, Ptr],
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
    pub capacity: usize,
    pub descriptor: *const Descriptor,
}
#[repr(C)]
pub struct Descriptor {
    pub stride: usize,
    pub align: usize,
    pub retain_fields: extern "C" fn(*mut RtContext, *const u8),
    pub release_fields: extern "C" fn(*mut RtContext, *mut u8),
}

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

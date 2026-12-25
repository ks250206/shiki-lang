//! C declarations select an exact host-owned signature by local symbol name.
//! Libraries, their dependencies and their ABI declarations must be trusted.
use super::{Bound, LIMIT, Policy, Value};
use crate::{
    array::{Buffer, Kind, Lanes},
    c_import::{Param, Scalar, prototype},
    types::Signature,
};
use cranelift_codegen::ir::{AbiParam, InstBuilder, MemFlagsData, types};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Module, default_libcall_names};
use libloading::Library;
use serde::Deserialize;
use shiki_syntax::{Dtype, Literal, Span, TUPLE};
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// The highest `array_limit` of a grant (ADR 0375): 128 MiB of F64.
const MAX_ARRAY: usize = 1 << 24;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Grant {
    library: PathBuf,
    params: Vec<String>,
    result: String,
    #[serde(default)]
    array_limit: Bound<LIMIT, MAX_ARRAY>,
    /// Machine code for the granted signature, made by the first call.
    #[serde(skip)]
    entry: OnceLock<Result<Trampoline, String>>,
    #[serde(skip)]
    loaded: OnceLock<Result<Library, String>>,
}

impl Grant {
    pub(super) fn resolve(&mut self, base: &Path) -> std::io::Result<()> {
        self.library = std::path::absolute(base.join(&self.library))?;
        Ok(())
    }

    fn load(&self) -> Result<&Library, String> {
        self.loaded
            .get_or_init(|| {
                if !self.library.is_absolute() || !self.library.is_file() {
                    return Err("expected absolute path to a trusted C library".into());
                }
                // SAFETY: the trusted host supplies this exact library and owns
                // the lifetime and thread safety of its initializers/finalizers.
                unsafe { Library::new(&self.library) }
                    .map_err(|_| "could not load approved C library".into())
            })
            .as_ref()
            .map_err(Clone::clone)
    }
}

// Keep typed storage alive and aligned until the foreign call completes.
// The guest never supplies an address or an element count.
enum Storage {
    /// Int, and the bits of F64: the words of a packed array.
    Words(Kind, Vec<u64>),
    Singles(Vec<f32>),
    Bools(Vec<u8>),
}

impl Storage {
    // C must never see, or give back, uninitialized memory.
    fn zeroed(t: Scalar, len: usize) -> Self {
        match t {
            Scalar::F32 => Self::Singles(vec![0.; len]),
            Scalar::Bool => Self::Bools(vec![0; len]),
            Scalar::F64 => Self::Words(Kind::Float, vec![0; len]),
            Scalar::Int | Scalar::CInt => Self::Words(Kind::Int, vec![0; len]),
        }
    }

    fn copy(t: Scalar, items: &Buffer) -> Result<Self, String> {
        // An empty array, and one built from mixed operations, has values.
        match (t, items) {
            (Scalar::Int, Buffer::Packed(p)) if p.kind == Kind::Int => {
                return Ok(Self::Words(Kind::Int, p.data.clone()));
            }
            (Scalar::F64, Buffer::Packed(p)) if p.kind == Kind::Float => {
                return Ok(Self::Words(Kind::Float, p.data.clone()));
            }
            _ => {}
        }
        let mut out = Self::zeroed(t, items.len());
        for i in 0..items.len() {
            let word = scalar(&items.item(i), t)?;
            match &mut out {
                Self::Words(_, v) => v[i] = word,
                Self::Singles(v) => v[i] = f32::from_bits(word as u32),
                Self::Bools(v) => v[i] = word as u8,
            }
        }
        Ok(out)
    }

    fn buffer(&mut self) -> [u64; 2] {
        let (p, n) = match self {
            Self::Words(_, v) => (v.as_mut_ptr().expose_provenance(), v.len()),
            Self::Singles(v) => (v.as_mut_ptr().expose_provenance(), v.len()),
            Self::Bools(v) => (v.as_mut_ptr().expose_provenance(), v.len()),
        };
        [p as u64, n as u64]
    }

    fn value(self) -> Result<Value, String> {
        Ok(Value::Array(
            match self {
                Self::Words(kind, v) => Buffer::packed(kind, v),
                Self::Singles(v) if v.is_empty() => Vec::new().into(),
                Self::Singles(v) => Buffer::dense(Lanes::F32(v)),
                Self::Bools(v) => {
                    if v.iter().any(|b| *b > 1) {
                        return Err(INVALID_BOOL.into());
                    }
                    Buffer::packed(Kind::Bool, v.into_iter().map(u64::from).collect())
                }
            },
            1,
        ))
    }
}

/// `CInt` as the linker of the seed spells it.
const C_INT: &str = "std::ffi::CInt";
const INVALID: &str = "invalid C argument";
const INVALID_BOOL: &str = "invalid C Bool result";

fn field(value: &Value) -> Option<i64> {
    let Value::Record(_, fields, _) = value else {
        return None;
    };
    // The payload of a CInt, or the length of an Out.
    match fields.get("value").or_else(|| fields.get("len"))? {
        Value::Lit(Literal::Int(n)) => Some(*n),
        _ => None,
    }
}

/// The C argument in the low bits of a word.
fn scalar(value: &Value, t: Scalar) -> Result<u64, String> {
    Ok(match (value, t) {
        (Value::Lit(Literal::Int(v)), Scalar::Int) => *v as u64,
        (Value::Lit(Literal::Float(v)), Scalar::F64) => v.to_bits(),
        (Value::Lit(Literal::Narrow(Dtype::F32, v)), Scalar::F32) => {
            u64::from((*v as f32).to_bits())
        }
        (Value::Lit(Literal::Bool(v)), Scalar::Bool) => u64::from(*v),
        (_, Scalar::CInt) => {
            let n = field(value).ok_or(INVALID)?;
            i64::from(i32::try_from(n).map_err(|_| "C int argument out of range")?) as u64
        }
        _ => return Err(INVALID.into()),
    })
}

fn output_length(value: &Value) -> Result<usize, String> {
    let n = field(value).ok_or(INVALID)?;
    usize::try_from(n).map_err(|_| "C output length cannot be negative".into())
}

type Entry = unsafe extern "C" fn(*const (), *const u64, *mut u64);

/// Calls an address with the exact C prototype of a grant (ADR 0375). Eight
/// parameters of eight kinds have too many Rust function types to spell, so
/// Cranelift applies the calling convention of the platform.
struct Trampoline {
    module: Option<JITModule>,
    entry: Entry,
}

// SAFETY: `module` only owns the finished code until the drop. The code
// itself is immutable and has no state.
unsafe impl Send for Trampoline {}
unsafe impl Sync for Trampoline {}

impl Drop for Trampoline {
    fn drop(&mut self) {
        if let Some(module) = self.module.take() {
            // SAFETY: `entry` is private and only called through `&self`.
            unsafe { module.free_memory() };
        }
    }
}

impl Trampoline {
    fn new(params: &[Param], result: Scalar) -> Option<Self> {
        let builder = JITBuilder::new(default_libcall_names()).ok()?;
        let mut module = JITModule::new(builder);
        let pointer = module.isa().pointer_type();
        // Callees may rely on the extension of a narrow argument.
        let abi = |t: Scalar| match t {
            Scalar::Int => AbiParam::new(types::I64),
            Scalar::CInt => AbiParam::new(types::I32).sext(),
            Scalar::Bool => AbiParam::new(types::I8).uext(),
            Scalar::F32 => AbiParam::new(types::F32),
            Scalar::F64 => AbiParam::new(types::F64),
        };
        let mut foreign = module.make_signature();
        for p in params {
            match p {
                Param::Scalar(t) => foreign.params.push(abi(*t)),
                // `const T *` or `T *`, then `size_t`.
                Param::Array(_) | Param::Out(_) => {
                    foreign.params.extend([AbiParam::new(pointer); 2]);
                }
            }
        }
        foreign.returns.push(AbiParam::new(abi(result).value_type));
        let mut ctx = module.make_context();
        ctx.func.signature.params = vec![AbiParam::new(pointer); 3];
        let mut state = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut ctx.func, &mut state);
        let block = b.create_block();
        b.append_block_params_for_function_params(block);
        b.switch_to_block(block);
        b.seal_block(block);
        let [address, input, output] = *b.block_params(block) else {
            return None;
        };
        let flags = MemFlagsData::trusted();
        let args: Vec<_> = (0..)
            .zip(&foreign.params)
            // Every argument starts at the low end of its own word.
            .map(|(i, p)| {
                let word = b.ins().load(types::I64, flags, input, 8 * i);
                match p.value_type {
                    types::I64 => word,
                    types::F64 => b.ins().bitcast(types::F64, MemFlagsData::new(), word),
                    types::F32 => {
                        let bits = b.ins().ireduce(types::I32, word);
                        b.ins().bitcast(types::F32, MemFlagsData::new(), bits)
                    }
                    t => b.ins().ireduce(t, word),
                }
            })
            .collect();
        let callee = b.import_signature(foreign);
        let call = b.ins().call_indirect(callee, address, &args);
        let value = b.inst_results(call)[0];
        let word = match result {
            Scalar::Int => value,
            Scalar::CInt => b.ins().sextend(types::I64, value),
            Scalar::Bool => b.ins().uextend(types::I64, value),
            Scalar::F64 => b.ins().bitcast(types::I64, MemFlagsData::new(), value),
            Scalar::F32 => {
                let bits = b.ins().bitcast(types::I32, MemFlagsData::new(), value);
                b.ins().uextend(types::I64, bits)
            }
        };
        b.ins().store(flags, word, output, 0);
        b.ins().return_(&[]);
        b.finalize(module.isa().frontend_config());
        let id = module
            .declare_anonymous_function(&ctx.func.signature)
            .ok()?;
        module.define_function(id, &mut ctx).ok()?;
        module.finalize_definitions().ok()?;
        let code = module.get_finalized_function(id);
        Some(Self {
            // SAFETY: the function above has this signature in the default
            // calling convention of the host.
            entry: unsafe { std::mem::transmute::<*const u8, Entry>(code) },
            module: Some(module),
        })
    }
}

impl Policy {
    pub(crate) fn call_c(
        &self,
        signature: &Signature<'_>,
        args: &[Value],
    ) -> Result<Value, String> {
        let name = signature.function.name.text.rsplit("::").next().unwrap();
        let (params, result) = prototype(signature).expect("checked extern C signature");
        let grant = self
            .c_functions
            .get(name)
            .ok_or_else(|| format!("permission denied: C.{name}"))?;
        if grant.result != result.label()
            || !params
                .iter()
                .map(|p| p.label())
                .eq(grant.params.iter().cloned())
        {
            return Err("C signature does not match the host grant".into());
        }
        // Check every argument before any allocation: ranges, then lengths.
        let mut longest = 0;
        for (p, v) in params.iter().zip(args) {
            match (p, v) {
                (Param::Scalar(t), _) => {
                    scalar(v, *t)?;
                }
                (Param::Out(_), _) => longest = longest.max(output_length(v)?),
                (Param::Array(_), Value::Array(items, _)) => longest = longest.max(items.len()),
                (Param::Array(_), _) => return Err(INVALID.into()),
            }
        }
        let limit = grant.array_limit.0;
        if longest > limit {
            return Err(format!("C array exceeds {limit} elements"));
        }
        let mut words = Vec::with_capacity(2 * params.len());
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        for (p, v) in params.iter().zip(args) {
            match (p, v) {
                (Param::Scalar(t), _) => words.push(scalar(v, *t)?),
                (Param::Out(t), _) => {
                    let mut out = Storage::zeroed(*t, output_length(v)?);
                    words.extend(out.buffer());
                    outputs.push(out);
                }
                (Param::Array(t), Value::Array(items, _)) => {
                    let mut copy = Storage::copy(*t, items)?;
                    words.extend(copy.buffer());
                    inputs.push(copy);
                }
                (Param::Array(_), _) => return Err(INVALID.into()),
            }
        }
        let library = grant.load()?;
        // SAFETY: the address is only passed to the trampoline of the granted
        // signature, for which the host vouches.
        let address = unsafe { library.get::<Option<unsafe extern "C" fn()>>(name.as_bytes()) }
            .ok()
            .and_then(|symbol| *symbol)
            .ok_or("missing approved C symbol")?;
        let entry = grant
            .entry
            .get_or_init(|| {
                Trampoline::new(&params, result).ok_or_else(|| "cannot prepare a C call".into())
            })
            .as_ref()
            .map_err(Clone::clone)?;
        let mut word = 0;
        // SAFETY: the grant equals the prototype of the trampoline. `words`
        // has one element for each C argument. The buffers stay in `inputs`
        // and `outputs` during the call, and no other reference to them
        // exists. The library outlives the policy.
        unsafe { (entry.entry)(address as *const (), words.as_ptr(), &mut word) };
        drop(inputs);
        let value = Value::Lit(match result {
            Scalar::Int => Literal::Int(word as i64),
            Scalar::F64 => Literal::Float(f64::from_bits(word)),
            Scalar::F32 => Literal::Narrow(Dtype::F32, f64::from(f32::from_bits(word as u32))),
            Scalar::Bool => Literal::Bool(match word {
                0 => false,
                1 => true,
                _ => return Err(INVALID_BOOL.into()),
            }),
            Scalar::CInt => Literal::Int(word as i64),
        });
        let failed = |d: shiki_syntax::Diagnostic| d.message;
        let value = if result == Scalar::CInt {
            let fields = [("value".to_owned(), value)].into();
            Value::record(C_INT, fields, Span::default()).map_err(failed)?
        } else {
            value
        };
        if outputs.is_empty() {
            return Ok(value);
        }
        let mut items = vec![value];
        for out in outputs {
            items.push(out.value()?);
        }
        Value::variant(TUPLE, items, Span::default()).map_err(failed)
    }
}

//! C declarations select an exact host-owned signature by local symbol name.
//! Libraries, their dependencies and their ABI declarations must be trusted.
use super::{LIMIT, Policy, Value};
use crate::{Ty, types::Signature};
use libloading::Library;
use serde::Deserialize;
use shiki_syntax::{Dtype, Literal};
use std::{
    ffi::c_void,
    path::{Path, PathBuf},
    sync::OnceLock,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Grant {
    library: PathBuf,
    params: Vec<String>,
    result: String,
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
enum Argument {
    Int(i64),
    Float(f64),
    Single(f32),
    Bool(u8),
    Ints(Vec<i64>),
    Floats(Vec<f64>),
    Singles(Vec<f32>),
    Bools(Vec<u8>),
}

fn argument(value: &Value, ty: &Ty) -> Result<Argument, String> {
    const INVALID: &str = "invalid C argument";
    let Value::Array(items, _) = value else {
        return Ok(match (value, ty) {
            (Value::Lit(Literal::Int(v)), Ty::Int) => Argument::Int(*v),
            (Value::Lit(Literal::Float(v)), Ty::F64) => Argument::Float(*v),
            (Value::Lit(Literal::Narrow(Dtype::F32, v)), Ty::Narrow(Dtype::F32)) => {
                Argument::Single(*v as f32)
            }
            (Value::Lit(Literal::Bool(v)), Ty::Bool) => Argument::Bool(u8::from(*v)),
            _ => return Err(INVALID.into()),
        });
    };
    let Ty::Array(element) = ty else {
        return Err(INVALID.into());
    };
    if items.len() > LIMIT {
        return Err("C array exceeds 65536 elements".into());
    }
    macro_rules! collect {
        ($case:ident, $list:ident) => {
            Argument::$list(
                items
                    .iter()
                    .map(|item| {
                        let Argument::$case(v) = argument(item, element)? else {
                            return Err(INVALID.to_owned());
                        };
                        Ok(v)
                    })
                    .collect::<Result<_, String>>()?,
            )
        };
    }
    Ok(match element.as_ref() {
        Ty::Int => collect!(Int, Ints),
        Ty::F64 => collect!(Float, Floats),
        Ty::Narrow(Dtype::F32) => collect!(Single, Singles),
        Ty::Bool => collect!(Bool, Bools),
        _ => return Err(INVALID.into()),
    })
}

impl Argument {
    fn buffer(&self) -> (*const c_void, usize) {
        match self {
            Self::Ints(v) => (v.as_ptr().cast(), v.len()),
            Self::Floats(v) => (v.as_ptr().cast(), v.len()),
            Self::Singles(v) => (v.as_ptr().cast(), v.len()),
            Self::Bools(v) => (v.as_ptr().cast(), v.len()),
            _ => unreachable!("scalar handled separately"),
        }
    }
}

// The small, fixed set of C signatures avoids a platform-dependent variadic
// ABI. Any pointer argument expands to a borrowed const pointer and size_t.
unsafe fn invoke<R>(lib: &Library, name: &str, args: &[Argument]) -> Result<R, String> {
    macro_rules! call {
        ($($ty:ty => $v:expr),*) => {{
            // SAFETY: call_c matched all argument and return types with the
            // trusted host declaration before loading this symbol. No Rust
            // references cross the ABI. Arguments and the module outlive it.
            let f = unsafe {lib.get::<unsafe extern "C" fn($($ty),*) -> R>(name.as_bytes())}
                .map_err(|_| "missing approved C symbol")?;
            Ok(unsafe {f($($v),*)})
        }};
    }
    macro_rules! finish {
        ($tail:expr, $($ty:ty => $v:expr,)*) => {
            match $tail {
                [] => call!($($ty => $v),*),
                [Argument::Int(n)] => call!($($ty => $v,)* i64 => *n),
                [Argument::Float(n)] => call!($($ty => $v,)* f64 => *n),
                [Argument::Single(n)] => call!($($ty => $v,)* f32 => *n),
                [Argument::Bool(n)] => call!($($ty => $v,)* u8 => *n),
                [buf] => {
                    let (ptr,len) = buf.buffer();
                    call!($($ty => $v,)* *const c_void => ptr, usize => len)
                }
                _ => Err("unsupported C arity".into()),
            }
        };
    }
    match args {
        [] => call!(),
        [Argument::Int(n), tail @ ..] => finish!(tail,i64 => *n,),
        [Argument::Float(n), tail @ ..] => finish!(tail,f64 => *n,),
        [Argument::Single(n), tail @ ..] => finish!(tail,f32 => *n,),
        [Argument::Bool(n), tail @ ..] => finish!(tail,u8 => *n,),
        [buf, tail @ ..] => {
            let (p, n) = buf.buffer();
            finish!(tail,*const c_void => p,usize => n,)
        }
    }
}

impl Policy {
    pub(crate) fn call_c(
        &self,
        signature: &Signature<'_>,
        args: &[Value],
    ) -> Result<Value, String> {
        let name = signature.function.name.text.rsplit("::").next().unwrap();
        let Ty::Result(result, _) = &signature.result else {
            unreachable!("checked extern C result")
        };
        let grant = self
            .c_functions
            .get(name)
            .ok_or_else(|| format!("permission denied: C.{name}"))?;
        if grant.result != result.to_string()
            || grant.params.len() != args.len()
            || grant
                .params
                .iter()
                .zip(&signature.params)
                .any(|(p, t)| *p != t.to_string())
        {
            return Err("C signature does not match the host grant".into());
        }
        let values = args
            .iter()
            .zip(&signature.params)
            .map(|(v, t)| argument(v, t))
            .collect::<Result<Vec<_>, _>>()?;
        let library = grant.load()?;
        // SAFETY: the host vouches for the named symbol with this exact
        // signature, including its return type, supported inputs and borrowing.
        let value = unsafe {
            match result.as_ref() {
                Ty::Int => Literal::Int(invoke(library, name, &values)?),
                Ty::F64 => Literal::Float(invoke(library, name, &values)?),
                Ty::Narrow(Dtype::F32) => Literal::Narrow(
                    Dtype::F32,
                    f64::from(invoke::<f32>(library, name, &values)?),
                ),
                Ty::Bool => Literal::Bool(match invoke::<u8>(library, name, &values)? {
                    0 => false,
                    1 => true,
                    _ => return Err("invalid C Bool result".into()),
                }),
                _ => unreachable!("checked extern C result"),
            }
        };
        Ok(Value::Lit(value))
    }
}

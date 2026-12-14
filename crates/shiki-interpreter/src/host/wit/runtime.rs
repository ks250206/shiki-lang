//! Canonical wasm32 ABI for the bounded data profile in interface.rs.
//! Lower and lift through the same field offsets, even for flat calls.
use super::interface::{Function, Kind, Layout};
use super::{Control, LIMIT, Result, Shape, Value};
use shiki_syntax::{Literal, Span};
use std::collections::BTreeMap;
use wasmi::{
    Config, Engine, Instance, Linker, Module, Store, StoreLimits, StoreLimitsBuilder, Val,
    core::ValType,
};

struct Guest<'a> {
    store: Store<StoreLimits>,
    instance: Instance,
    control: &'a Control,
    remaining: usize,
}

fn spend(remaining: &mut usize, n: usize) -> Result<()> {
    *remaining = remaining.checked_sub(n).ok_or("WIT data exceeds 64 KiB")?;
    Ok(())
}

fn u32_at(data: &[u8]) -> u32 {
    u32::from_le_bytes(data[..4].try_into().unwrap())
}

impl Guest<'_> {
    fn check(&self) -> Result<()> {
        if self.control.cancelled() {
            return Err("WIT task cancelled".into());
        }
        Ok(())
    }

    fn alloc(&mut self, data: &[u8], align: usize) -> Result<i32> {
        self.check()?;
        if data.is_empty() {
            return Ok(align as i32);
        }
        let alloc = self
            .instance
            .get_typed_func::<(i32, i32, i32, i32), i32>(&self.store, "cabi_realloc")?;
        let ptr = alloc.call(&mut self.store, (0, 0, align as i32, data.len() as i32))?;
        let offset = ptr as u32 as usize;
        if !offset.is_multiple_of(align) {
            return Err("misaligned WIT allocation".into());
        }
        let memory = self
            .instance
            .get_memory(&self.store, "memory")
            .ok_or("missing WIT memory")?;
        memory.write(&mut self.store, offset, data)?;
        Ok(ptr)
    }

    fn read(&self, ptr: u32, len: usize, align: usize) -> Result<&[u8]> {
        if len == 0 {
            return Ok(&[]);
        }
        let offset = ptr as usize;
        if !offset.is_multiple_of(align) {
            return Err("misaligned WIT pointer".into());
        }
        let memory = self
            .instance
            .get_memory(&self.store, "memory")
            .ok_or("missing WIT memory")?;
        memory
            .data(&self.store)
            .get(offset..)
            .and_then(|s| s.get(..len))
            .ok_or_else(|| "WIT data out of bounds".into())
    }
}

#[derive(Clone, Copy)]
struct Slot {
    offset: usize,
    ty: ValType,
    boolean: bool,
}

impl Slot {
    fn flatten(self, bytes: &[u8]) -> Val {
        let src = &bytes[self.offset..];
        match self.ty {
            ValType::I32 if self.boolean => Val::I32(src[0].into()),
            ValType::I32 => Val::I32(u32_at(src) as i32),
            ValType::I64 => Val::I64(i64::from_le_bytes(src[..8].try_into().unwrap())),
            ValType::F64 => Val::F64(f64::from_le_bytes(src[..8].try_into().unwrap()).into()),
            _ => unreachable!("checked slot"),
        }
    }

    fn unpack(self, val: &Val, data: &mut [u8]) -> Result<()> {
        let dst = &mut data[self.offset..];
        match val {
            Val::I32(v) if self.boolean => {
                dst[0] = u8::try_from(*v).map_err(|_| "invalid WIT bool")?
            }
            Val::I32(v) => dst[..4].copy_from_slice(&v.to_le_bytes()),
            Val::I64(v) => dst[..8].copy_from_slice(&v.to_le_bytes()),
            Val::F64(v) => dst[..8].copy_from_slice(&f64::from(*v).to_le_bytes()),
            _ => unreachable!("checked slot"),
        }
        Ok(())
    }
}

impl Layout {
    fn slots(&self, offset: usize, out: &mut Vec<Slot>) {
        let push = |out: &mut Vec<Slot>, offset, ty| {
            out.push(Slot {
                offset,
                ty,
                boolean: matches!(self.kind, Kind::Bool | Kind::Maybe(_)),
            })
        };
        match &self.kind {
            Kind::Int => push(out, offset, ValType::I64),
            Kind::Float => push(out, offset, ValType::F64),
            Kind::Bool | Kind::Char => push(out, offset, ValType::I32),
            Kind::Text | Kind::List(_) => {
                push(out, offset, ValType::I32);
                push(out, offset + 4, ValType::I32);
            }
            Kind::Maybe(ty) => {
                push(out, offset, ValType::I32);
                ty.slots(offset + ty.align, out);
            }
            Kind::Record(_, fields) => {
                for field in fields {
                    field.ty.slots(offset + field.offset, out);
                }
            }
        }
    }

    // Shape matching is complete before calling the allocator. All variable
    // lengths consume the same per-call budget, including nested lists.
    fn lower(&self, value: &Value, guest: &mut Guest<'_>, dst: &mut [u8]) -> Result<()> {
        match (&self.kind, value) {
            (Kind::Bool, Value::Lit(Literal::Bool(v))) => dst[0] = u8::from(*v),
            (Kind::Char, Value::Lit(Literal::Char(v))) => {
                dst[..4].copy_from_slice(&(*v as u32).to_le_bytes())
            }
            (Kind::Int, Value::Lit(Literal::Int(v))) => dst[..8].copy_from_slice(&v.to_le_bytes()),
            (Kind::Float, Value::Lit(Literal::Float(v))) if v.is_finite() => {
                dst[..8].copy_from_slice(&v.to_le_bytes())
            }
            (Kind::Text, Value::Lit(Literal::String(s))) => {
                spend(&mut guest.remaining, s.len())?;
                let ptr = guest.alloc(s.as_bytes(), 1)?;
                dst[..4].copy_from_slice(&ptr.to_le_bytes());
                dst[4..8].copy_from_slice(&(s.len() as u32).to_le_bytes());
            }
            (Kind::List(t), Value::Array(values, _)) => {
                let len = t
                    .size
                    .checked_mul(values.len())
                    .ok_or("WIT list too large")?;
                spend(&mut guest.remaining, len)?;
                let mut bytes = vec![0; len];
                for (element, chunk) in values.iter().zip(bytes.chunks_exact_mut(t.size)) {
                    t.lower(element, guest, chunk)?;
                }
                let ptr = guest.alloc(&bytes, t.align)?;
                dst[..4].copy_from_slice(&ptr.to_le_bytes());
                dst[4..8].copy_from_slice(&(values.len() as u32).to_le_bytes());
            }
            (Kind::Maybe(t), Value::Variant(tag, items, _)) => {
                if tag == "Some" {
                    dst[0] = 1;
                    t.lower(&items[0], guest, &mut dst[t.align..])?;
                }
            }
            (Kind::Record(_, fields), Value::Record(_, values, _)) => {
                for f in fields {
                    f.ty.lower(&values[&f.name], guest, &mut dst[f.offset..])?;
                }
            }
            _ => return Err("invalid WIT input".into()),
        }
        Ok(())
    }

    fn lift(
        &self,
        shape: &Shape,
        guest: &Guest<'_>,
        remaining: &mut usize,
        src: &[u8],
    ) -> Result<Value> {
        let span = Span::default();
        let value = match (&self.kind, shape) {
            (Kind::Bool, _) => Value::Lit(Literal::Bool(match src[0] {
                0 => false,
                1 => true,
                _ => return Err("invalid WIT bool".into()),
            })),
            (Kind::Char, _) => Value::Lit(Literal::Char(
                char::from_u32(u32_at(src)).ok_or("invalid WIT char")?,
            )),
            (Kind::Int, _) => Value::Lit(Literal::Int(i64::from_le_bytes(
                src[..8].try_into().unwrap(),
            ))),
            (Kind::Float, _) => {
                let value = f64::from_le_bytes(src[..8].try_into().unwrap());
                if !value.is_finite() {
                    return Err("non-finite WIT float".into());
                }
                Value::Lit(Literal::Float(value))
            }
            (Kind::Text, _) => {
                let len = u32_at(&src[4..]) as usize;
                spend(remaining, len)?;
                let text = std::str::from_utf8(guest.read(u32_at(src), len, 1)?)?;
                Value::Lit(Literal::String(text.to_owned().into()))
            }
            (Kind::List(t), Shape::Array(element)) => {
                let count = u32_at(&src[4..]) as usize;
                let len = t.size.checked_mul(count).ok_or("WIT list too large")?;
                spend(remaining, len)?;
                let list = guest.read(u32_at(src), len, t.align)?;
                let values = list
                    .chunks_exact(t.size)
                    .map(|item| t.lift(element, guest, remaining, item))
                    .collect::<Result<Vec<_>>>()?;
                Value::array(values, span).map_err(|e| e.message)?
            }
            (Kind::Maybe(t), Shape::Maybe(payload)) => match src[0] {
                0 => Value::variant("None", vec![], span),
                1 => Value::variant(
                    "Some",
                    vec![t.lift(payload, guest, remaining, &src[t.align..])?],
                    span,
                ),
                _ => return Err("invalid WIT option".into()),
            }
            .map_err(|e| e.message)?,
            (Kind::Record(_, fields), Shape::Record(name, members, _)) => {
                let mut values = BTreeMap::new();
                for f in fields {
                    let v =
                        f.ty.lift(&members[&f.name], guest, remaining, &src[f.offset..])?;
                    values.insert(f.name.clone(), v);
                }
                Value::record(name, values, span).map_err(|e| e.message)?
            }
            _ => unreachable!("checked WIT shape"),
        };
        Ok(value)
    }
}

pub(super) fn run(
    control: &Control,
    bytes: &[u8],
    f: &Function,
    args: &[Value],
    output: Option<&Shape>,
) -> Result<Value> {
    let (bytes, post_return) = super::component::guest(bytes, f)?;
    let mut config = Config::default();
    config.consume_fuel(true);
    let engine = Engine::new(&config);
    let module = Module::new(&engine, bytes)?;
    let limits = StoreLimitsBuilder::new()
        .memory_size(32 << 20)
        .table_elements(4096)
        .memories(1)
        .tables(1)
        .instances(1)
        .build();
    let mut store = Store::new(&engine, limits);
    store.limiter(|l| l);
    store.set_fuel(10_000_000)?;
    let instance = Linker::new(&engine)
        .instantiate(&mut store, &module)?
        .ensure_no_start(&mut store)?;
    let function = instance
        .get_func(&store, &f.name)
        .ok_or("missing WIT function export")?;
    let mut inputs = Vec::new();
    for p in &f.params {
        p.ty.slots(p.offset, &mut inputs);
    }
    let mut outputs = Vec::new();
    if let Some(ty) = &f.output {
        ty.slots(0, &mut outputs);
    }
    let sig = function.ty(&store);
    let expected = |slots: &[Slot], limit: usize| -> Vec<ValType> {
        if slots.len() > limit {
            vec![ValType::I32]
        } else {
            slots.iter().map(|s| s.ty).collect()
        }
    };
    if sig.params() != expected(&inputs, 16) || sig.results() != expected(&outputs, 1) {
        return Err("WIT guest signature mismatch".into());
    }
    let mut guest = Guest {
        store,
        instance,
        control,
        remaining: LIMIT,
    };
    guest.check()?;
    let mut area = vec![0; f.area.0];
    for (arg, p) in args.iter().zip(&f.params) {
        p.ty.lower(arg, &mut guest, &mut area[p.offset..])?;
    }
    let values = if inputs.len() > 16 {
        vec![Val::I32(guest.alloc(&area, f.area.1)?)]
    } else {
        inputs.iter().map(|s| s.flatten(&area)).collect()
    };
    let mut results = sig
        .results()
        .iter()
        .copied()
        .map(Val::default)
        .collect::<Vec<_>>();
    function.call(&mut guest.store, &values, &mut results)?;
    guest.check()?;
    let result = if let (Some(ty), Some(shape)) = (&f.output, output) {
        let mut remaining = LIMIT;
        let mut direct = [0; 8];
        let data = if outputs.len() > 1 {
            let ptr = results[0].i32().unwrap() as u32;
            guest.read(ptr, ty.size, ty.align)?
        } else {
            outputs[0].unpack(&results[0], &mut direct)?;
            &direct
        };
        ty.lift(shape, &guest, &mut remaining, data)?
    } else {
        Value::Lit(Literal::Unit)
    };
    if post_return
        && let Some(post) = instance.get_func(&guest.store, &format!("cabi_post_{}", f.name))
    {
        post.call(&mut guest.store, &results, &mut [])?;
    }
    Ok(result)
}

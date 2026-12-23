//! Canonical wasm32 ABI for the bounded data profile in interface.rs.
//! Lower and lift through the same field offsets, even for flat calls.
use super::interface::{Function, Interface, Kind, Layout};
use super::{Control, LIMIT, Result, Shape, Value};
use crate::value::{EnumLayout, EnumSet};
use shiki_syntax::{Dtype, Fixed, Literal, Span, TUPLE, Width};
use std::{collections::BTreeMap, sync::Arc};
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

/// Little-endian memory of exactly the declared width.
fn load_fixed(width: Width, src: &[u8]) -> Fixed {
    macro_rules! load {
        ($($tag:ident: $repr:ident),+) => {
            match width {
                $(Width::$tag => Fixed::$tag($repr::from_le_bytes(
                    src[..size_of::<$repr>()].try_into().unwrap(),
                )),)+
                Width::I128 | Width::U128 => unreachable!("checked WIT width"),
            }
        };
    }
    load!(U8: u8, U16: u16, U32: u32, U64: u64, I8: i8, I16: i16, I32: i32)
}

fn store_fixed(value: Fixed, dst: &mut [u8]) {
    macro_rules! store {
        ($($tag:ident),+) => {
            match value {
                $(Fixed::$tag(v) => {
                    let bytes = v.to_le_bytes();
                    dst[..bytes.len()].copy_from_slice(&bytes);
                })+
                Fixed::I128(_) | Fixed::U128(_) => unreachable!("checked WIT width"),
            }
        };
    }
    store!(U8, U16, U32, U64, I8, I16, I32);
}

/// The flat value of an argument: unsigned types are zero-extended and
/// signed types are sign-extended.
fn flat_fixed(value: Fixed) -> Val {
    match value {
        Fixed::U8(v) => Val::I32(v.into()),
        Fixed::U16(v) => Val::I32(v.into()),
        Fixed::U32(v) => Val::I32(v.cast_signed()),
        Fixed::U64(v) => Val::I64(v.cast_signed()),
        Fixed::I8(v) => Val::I32(v.into()),
        Fixed::I16(v) => Val::I32(v.into()),
        Fixed::I32(v) => Val::I32(v),
        Fixed::I128(_) | Fixed::U128(_) => unreachable!("checked WIT width"),
    }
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

fn join_val_type(a: ValType, b: ValType) -> ValType {
    if a == b {
        a
    } else if matches!(
        (a, b),
        (ValType::I32, ValType::F32) | (ValType::F32, ValType::I32)
    ) {
        ValType::I32
    } else {
        ValType::I64
    }
}

fn join_case_flat_types<'a>(cases: impl Iterator<Item = Option<&'a Layout>>) -> Vec<ValType> {
    let mut joined: Vec<ValType> = Vec::new();
    for layout in cases.flatten() {
        let mut flat = Vec::new();
        layout.flat_types(&mut flat);
        for (i, ty) in flat.into_iter().enumerate() {
            if let Some(existing) = joined.get_mut(i) {
                *existing = join_val_type(*existing, ty);
            } else {
                joined.push(ty);
            }
        }
    }
    joined
}

fn coerce_val(val: Val, target: ValType) -> Val {
    match (val, target) {
        (Val::I32(v), ValType::I32) => Val::I32(v),
        (Val::I64(v), ValType::I64) => Val::I64(v),
        (Val::F32(v), ValType::F32) => Val::F32(v),
        (Val::F64(v), ValType::F64) => Val::F64(v),
        (Val::F32(v), ValType::I32) => Val::I32(f32::from(v).to_bits() as i32),
        (Val::I32(v), ValType::I64) => Val::I64(i64::from(v as u32)),
        (Val::F32(v), ValType::I64) => Val::I64(i64::from(f32::from(v).to_bits())),
        (Val::F64(v), ValType::I64) => Val::I64(f64::from(v).to_bits() as i64),
        _ => unreachable!("invalid Canonical ABI slot coercion"),
    }
}

fn read_disc(bytes: &[u8], disc_size: usize) -> usize {
    match disc_size {
        1 => usize::from(bytes[0]),
        2 => usize::from(u16::from_le_bytes(bytes[..2].try_into().unwrap())),
        4 => u32_at(bytes) as usize,
        _ => unreachable!("checked disc_size"),
    }
}

fn write_disc(dst: &mut [u8], disc_size: usize, disc: usize) {
    match disc_size {
        1 => dst[0] = disc as u8,
        2 => dst[..2].copy_from_slice(&(disc as u16).to_le_bytes()),
        4 => dst[..4].copy_from_slice(&(disc as u32).to_le_bytes()),
        _ => unreachable!("checked disc_size"),
    }
}

impl Layout {
    fn flat_types(&self, out: &mut Vec<ValType>) {
        match &self.kind {
            Kind::Int | Kind::Fixed(Width::U64) => out.push(ValType::I64),
            Kind::Float => out.push(ValType::F64),
            Kind::F32 => out.push(ValType::F32),
            Kind::Bool | Kind::Char | Kind::Fixed(_) | Kind::Flags(..) => out.push(ValType::I32),
            Kind::Text | Kind::List(_) => {
                out.push(ValType::I32);
                out.push(ValType::I32);
            }
            Kind::Maybe(ty) => {
                out.push(ValType::I32);
                ty.flat_types(out);
            }
            Kind::Tuple(items) => {
                for (_, ty) in items {
                    ty.flat_types(out);
                }
            }
            Kind::Result { ok, err, .. } => {
                out.push(ValType::I32);
                out.extend(join_case_flat_types(
                    [ok.as_deref(), err.as_deref()].into_iter(),
                ));
            }
            Kind::Record(_, fields) => {
                for field in fields {
                    field.ty.flat_types(out);
                }
            }
            Kind::Variant { cases, .. } => {
                out.push(ValType::I32);
                out.extend(join_case_flat_types(cases.iter().map(|c| c.ty.as_ref())));
            }
        }
    }

    fn flatten(&self, bytes: &[u8], out: &mut Vec<Val>) {
        match &self.kind {
            Kind::Bool => out.push(Val::I32(bytes[0].into())),
            Kind::Char => out.push(Val::I32(u32_at(bytes) as i32)),
            Kind::Int => out.push(Val::I64(i64::from_le_bytes(bytes[..8].try_into().unwrap()))),
            Kind::Fixed(w) => out.push(flat_fixed(load_fixed(*w, bytes))),
            Kind::Flags(..) => out.push(Val::I32(read_disc(bytes, self.size) as i32)),
            Kind::Float => out.push(Val::F64(
                f64::from_le_bytes(bytes[..8].try_into().unwrap()).into(),
            )),
            Kind::F32 => out.push(Val::F32(
                f32::from_le_bytes(bytes[..4].try_into().unwrap()).into(),
            )),
            Kind::Text | Kind::List(_) => {
                out.push(Val::I32(u32_at(bytes) as i32));
                out.push(Val::I32(u32_at(&bytes[4..]) as i32));
            }
            Kind::Maybe(ty) => {
                let disc = bytes[0];
                out.push(Val::I32(disc.into()));
                if disc == 1 {
                    ty.flatten(&bytes[ty.align..], out);
                } else {
                    let mut flat = Vec::new();
                    ty.flat_types(&mut flat);
                    for vty in flat {
                        out.push(Val::default(vty));
                    }
                }
            }
            Kind::Tuple(items) => {
                for (offset, ty) in items {
                    ty.flatten(&bytes[*offset..], out);
                }
            }
            Kind::Result {
                ok,
                err,
                payload_offset,
            } => {
                let disc = bytes[0];
                out.push(Val::I32(disc.into()));
                let joined = join_case_flat_types([ok.as_deref(), err.as_deref()].into_iter());
                let mut active = Vec::new();
                if disc == 0 {
                    if let Some(t) = ok {
                        t.flatten(&bytes[*payload_offset..], &mut active);
                    }
                } else if let Some(t) = err {
                    t.flatten(&bytes[*payload_offset..], &mut active);
                }
                for (i, target) in joined.into_iter().enumerate() {
                    match active.get(i).cloned() {
                        Some(v) => out.push(coerce_val(v, target)),
                        None => out.push(Val::default(target)),
                    }
                }
            }
            Kind::Record(_, fields) => {
                for field in fields {
                    field.ty.flatten(&bytes[field.offset..], out);
                }
            }
            Kind::Variant {
                disc_size,
                payload_offset,
                cases,
                ..
            } => {
                let disc = read_disc(bytes, *disc_size);
                out.push(Val::I32(disc as i32));
                let joined = join_case_flat_types(cases.iter().map(|c| c.ty.as_ref()));
                let mut active = Vec::new();
                if let Some(Some(t)) = cases.get(disc).map(|c| c.ty.as_ref()) {
                    t.flatten(&bytes[*payload_offset..], &mut active);
                }
                for (i, target) in joined.into_iter().enumerate() {
                    match active.get(i).cloned() {
                        Some(v) => out.push(coerce_val(v, target)),
                        None => out.push(Val::default(target)),
                    }
                }
            }
        }
    }

    fn unpack_single(&self, val: &Val, dst: &mut [u8]) -> Result<()> {
        match (&self.kind, val) {
            (Kind::Bool, Val::I32(v)) => {
                dst[0] = u8::try_from(*v).map_err(|_| "invalid WIT bool")?;
            }
            (Kind::Char, Val::I32(v)) => dst[..4].copy_from_slice(&v.to_le_bytes()),
            (Kind::Int, Val::I64(v)) => dst[..8].copy_from_slice(&v.to_le_bytes()),
            // The guest can leave any bits above the declared width. The
            // Canonical ABI drops them, and `lift` restores the sign. It also
            // ignores the bits of `flags` that have no label.
            (Kind::Fixed(_) | Kind::Flags(..), Val::I32(v)) => {
                dst[..self.size].copy_from_slice(&v.to_le_bytes()[..self.size]);
            }
            (Kind::Fixed(Width::U64), Val::I64(v)) => dst[..8].copy_from_slice(&v.to_le_bytes()),
            (Kind::Float, Val::F64(v)) => dst[..8].copy_from_slice(&f64::from(*v).to_le_bytes()),
            (Kind::F32, Val::F32(v)) => dst[..4].copy_from_slice(&f32::from(*v).to_le_bytes()),
            (
                Kind::Result {
                    ok: None,
                    err: None,
                    ..
                },
                Val::I32(v),
            ) => {
                dst[0] = u8::try_from(*v).map_err(|_| "invalid WIT result")?;
            }
            (
                Kind::Variant {
                    disc_size, cases, ..
                },
                Val::I32(v),
            ) => {
                let disc = usize::try_from(*v).map_err(|_| "invalid WIT variant")?;
                if disc >= cases.len() {
                    return Err("invalid WIT variant".into());
                }
                write_disc(dst, *disc_size, disc);
            }
            (Kind::Record(_, fields), val) if fields.len() == 1 => {
                fields[0]
                    .ty
                    .unpack_single(val, &mut dst[fields[0].offset..])?;
            }
            _ => unreachable!("checked single-slot WIT output"),
        }
        Ok(())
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
            (Kind::Fixed(w), Value::Lit(Literal::Fixed(v))) if v.width() == *w => {
                store_fixed(**v, dst);
            }
            (Kind::Float, Value::Lit(Literal::Float(v))) if v.is_finite() => {
                dst[..8].copy_from_slice(&v.to_le_bytes())
            }
            (Kind::F32, Value::Lit(Literal::Narrow(Dtype::F32, v))) if v.is_finite() => {
                let f = *v as f32;
                if !f.is_finite() {
                    return Err("non-finite WIT float".into());
                }
                dst[..4].copy_from_slice(&f.to_le_bytes());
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
            (Kind::Tuple(elems), Value::Variant(tag, items, _))
                if tag == TUPLE && items.len() == elems.len() =>
            {
                for ((offset, ty), item) in elems.iter().zip(items.iter()) {
                    ty.lower(item, guest, &mut dst[*offset..])?;
                }
            }
            (
                Kind::Result {
                    ok,
                    err,
                    payload_offset,
                },
                Value::Variant(tag, items, _),
            ) if items.len() == 1 && matches!(tag.as_str(), "Ok" | "Err") => {
                if tag == "Ok" {
                    dst[0] = 0;
                    if let Some(t) = ok {
                        t.lower(&items[0], guest, &mut dst[*payload_offset..])?;
                    }
                } else {
                    dst[0] = 1;
                    if let Some(t) = err {
                        t.lower(&items[0], guest, &mut dst[*payload_offset..])?;
                    }
                }
            }
            (Kind::Record(_, fields), Value::Record(_, values, _)) => {
                for f in fields {
                    f.ty.lower(&values[&f.name], guest, &mut dst[f.offset..])?;
                }
            }
            (
                Kind::Variant {
                    disc_size,
                    payload_offset,
                    cases,
                    ..
                },
                Value::Variant(tag, items, _),
            ) => {
                let short_tag = crate::codec::short(tag);
                let (disc, case) = cases
                    .iter()
                    .enumerate()
                    .find(|(_, c)| c.name == short_tag)
                    .ok_or("invalid WIT variant input")?;
                write_disc(dst, *disc_size, disc);
                if let Some(t) = &case.ty {
                    if items.len() != 1 {
                        return Err("invalid WIT variant payload".into());
                    }
                    t.lower(&items[0], guest, &mut dst[*payload_offset..])?;
                }
            }
            (Kind::Flags(_, cases), Value::EnumSet(set)) => {
                let mut bits = 0;
                for index in set.iter_indices() {
                    if index >= cases.len() {
                        return Err("invalid WIT flags input".into());
                    }
                    bits |= 1 << index;
                }
                write_disc(dst, self.size, bits);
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
            (Kind::Fixed(w), _) => Value::Lit(Literal::Fixed(Box::new(load_fixed(*w, src)))),
            (Kind::Float, _) => {
                let value = f64::from_le_bytes(src[..8].try_into().unwrap());
                if !value.is_finite() {
                    return Err("non-finite WIT float".into());
                }
                Value::Lit(Literal::Float(value))
            }
            (Kind::F32, _) => {
                let value = f32::from_le_bytes(src[..4].try_into().unwrap());
                if !value.is_finite() {
                    return Err("non-finite WIT float".into());
                }
                Value::Lit(Literal::Narrow(Dtype::F32, f64::from(value)))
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
            (Kind::Tuple(elems), Shape::Tuple(shapes)) => {
                let values = elems
                    .iter()
                    .zip(shapes)
                    .map(|((offset, ty), s)| ty.lift(s, guest, remaining, &src[*offset..]))
                    .collect::<Result<Vec<_>>>()?;
                Value::variant(TUPLE, values, span).map_err(|e| e.message)?
            }
            (
                Kind::Result {
                    ok,
                    err,
                    payload_offset,
                },
                Shape::Result(s_ok, s_err),
            ) => match src[0] {
                0 => {
                    let v = match ok {
                        Some(t) => t.lift(s_ok, guest, remaining, &src[*payload_offset..])?,
                        None => Value::Lit(Literal::Unit),
                    };
                    Value::variant("Ok", vec![v], span)
                }
                1 => {
                    let v = match err {
                        Some(t) => t.lift(s_err, guest, remaining, &src[*payload_offset..])?,
                        None => Value::Lit(Literal::Unit),
                    };
                    Value::variant("Err", vec![v], span)
                }
                _ => return Err("invalid WIT result".into()),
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
            (
                Kind::Variant {
                    disc_size,
                    payload_offset,
                    cases,
                    ..
                },
                Shape::Variants(_, tags, ewire),
            ) => {
                let disc = read_disc(src, *disc_size);
                let case = cases.get(disc).ok_or("invalid WIT variant")?;
                let vtag = &ewire.order[disc];
                let values = match &case.ty {
                    Some(t) => {
                        vec![t.lift(&tags[vtag][0], guest, remaining, &src[*payload_offset..])?]
                    }
                    None => vec![],
                };
                Value::variant(vtag, values, span).map_err(|e| e.message)?
            }
            (Kind::Flags(_, cases), Shape::EnumSet(name, tags)) => {
                let bits = read_disc(src, self.size);
                let layout = EnumLayout::new(name.as_str(), tags.clone());
                let mut set = EnumSet::empty(layout);
                // A bit without a label has no meaning and is not an error.
                for index in (0..cases.len()).filter(|i| bits >> i & 1 == 1) {
                    set.set_bit(index);
                }
                Value::EnumSet(Arc::new(set))
            }
            _ => unreachable!("checked WIT shape"),
        };
        Ok(value)
    }
}

pub(super) fn run(
    control: &Control,
    bytes: &[u8],
    interface: &Interface,
    f: &Function,
    args: &[Value],
    output: Option<&Shape>,
) -> Result<Value> {
    let (bytes, post_return) = super::component::guest(bytes, interface, f)?;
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
        p.ty.flat_types(&mut inputs);
    }
    let mut outputs = Vec::new();
    if let Some(ty) = &f.output {
        ty.flat_types(&mut outputs);
    }
    let sig = function.ty(&store);
    let expected = |slots: &[ValType], limit: usize| -> Vec<ValType> {
        if slots.len() > limit {
            vec![ValType::I32]
        } else {
            slots.to_vec()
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
        let mut flat = Vec::with_capacity(inputs.len());
        for p in &f.params {
            p.ty.flatten(&area[p.offset..], &mut flat);
        }
        flat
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
            ty.unpack_single(&results[0], &mut direct)?;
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

//! Canonical wasm32 ABI for the bounded data profile in interface.rs.
//! Lower and lift through the same field offsets, even for flat calls.
use super::data::{
    TooMuch, arg, arg_bytes, arg_fields, arg_flags, arg_size, exceeded, finite, labelled, mismatch,
    put_fields, put_text,
};
use super::interface::{Function, Interface, Kind, Layout};
use super::{
    Call, Cancel, Error, Result, Type, helper,
    wire::{self, Side},
};
use shiki_syntax::Width;
use std::time::Instant;
use wasmi::{
    Config, Engine, Func, Instance, Linker, Module, ResumableCall, Store, Val,
    core::{LimiterError, ResourceLimiter, TrapCode, ValType},
};

/// Only sessions have resources, and Wasmi has no sessions.
const NO_SESSION: &str = "a call without a session has no resource";

/// What one call may use.
pub(super) struct Bounds<'a> {
    pub control: &'a dyn Cancel,
    pub deadline: Instant,
    pub limits: wire::Limits,
    pub fuel: u64,
}

impl Bounds<'_> {
    fn check(&self) -> Result<()> {
        helper::stopped(self.control, self.deadline)
    }
}

/// The guest runs this long before anybody looks at the deadline and the
/// cancellation. A policy without `fuel` never reaches the end of it.
const SLICE: u64 = wire::FUEL;

const TABLE_ELEMENTS: usize = 4096;

struct Usage {
    memory: usize,
    /// The growth that this has refused.
    refused: Option<usize>,
}

impl ResourceLimiter for Usage {
    fn memory_growing(
        &mut self,
        _: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> std::result::Result<bool, LimiterError> {
        // The guest chose `maximum` itself.
        if desired > self.memory {
            self.refused = Some(desired);
            return Ok(false);
        }
        Ok(maximum.is_none_or(|max| desired <= max))
    }

    fn table_growing(
        &mut self,
        _: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> std::result::Result<bool, LimiterError> {
        Ok(desired <= TABLE_ELEMENTS && maximum.is_none_or(|max| desired <= max))
    }

    fn instances(&self) -> usize {
        1
    }
    fn tables(&self) -> usize {
        1
    }
    fn memories(&self) -> usize {
        1
    }
}

/// Names the limit that a failure of the guest comes from.
fn blame(e: impl Into<Error>, store: &Store<Usage>, fuel: u64) -> Error {
    let e = e.into();
    let trap = e
        .downcast_ref::<wasmi::Error>()
        .and_then(|e| e.as_trap_code());
    match store.data().refused {
        _ if trap == Some(TrapCode::OutOfFuel) => wire::out_of_fuel(fuel).into(),
        Some(bytes) => {
            let refused = wire::refused_growth(bytes);
            wire::out_of_memory(store.data().memory, &refused, &e.to_string()).into()
        }
        None => e,
    }
}

struct Guest<'a> {
    store: Store<Usage>,
    instance: Instance,
    bounds: &'a Bounds<'a>,
    /// Fuel that the store does not have yet.
    fuel: u64,
    remaining: usize,
}

fn spend(remaining: &mut usize, n: usize) -> Result<()> {
    *remaining = remaining.checked_sub(n).ok_or(TooMuch)?;
    Ok(())
}

fn u32_at(data: &[u8]) -> u32 {
    u32::from_le_bytes(data[..4].try_into().unwrap())
}

/// The flat value of an integer in memory: unsigned types are zero-extended
/// and signed types are sign-extended.
fn flat_fixed(width: Width, src: &[u8]) -> Val {
    macro_rules! load {
        ($repr:ty) => {
            <$repr>::from_le_bytes(src[..size_of::<$repr>()].try_into().unwrap())
        };
    }
    match width {
        Width::U8 => Val::I32(load!(u8).into()),
        Width::U16 => Val::I32(load!(u16).into()),
        Width::U32 | Width::I32 => Val::I32(load!(i32)),
        Width::U64 => Val::I64(load!(i64)),
        Width::I8 => Val::I32(load!(i8).into()),
        Width::I16 => Val::I32(load!(i16).into()),
        Width::I128 | Width::U128 => unreachable!("checked WIT width"),
    }
}

impl Guest<'_> {
    fn check(&self) -> Result<()> {
        self.bounds.check()
    }

    fn blame(&self, e: impl Into<Error>) -> Error {
        blame(e, &self.store, self.bounds.fuel)
    }

    /// Runs one export. All of a call share the fuel.
    fn run(&mut self, function: Func, inputs: &[Val], outputs: &mut [Val]) -> Result<()> {
        let mut call = function.call_resumable(&mut self.store, inputs, outputs);
        loop {
            match call.map_err(|e| self.blame(e))? {
                ResumableCall::Finished => return Ok(()),
                ResumableCall::HostTrap(_) => unreachable!("a guest has no imports"),
                ResumableCall::OutOfFuel(paused) => {
                    let kept = self.store.get_fuel()?;
                    let needed = paused.required_fuel();
                    if kept.saturating_add(self.fuel) < needed || self.fuel == 0 {
                        return Err(wire::out_of_fuel(self.bounds.fuel).into());
                    }
                    self.check()?;
                    // One instruction can need more than a slice.
                    let more = self.fuel.min(SLICE.max(needed));
                    self.fuel -= more;
                    self.store.set_fuel(kept + more)?;
                    call = paused.resume(&mut self.store, outputs);
                }
            }
        }
    }

    fn alloc(&mut self, data: &[u8], align: usize) -> Result<i32> {
        self.check()?;
        if data.is_empty() {
            return Ok(align as i32);
        }
        let alloc = *self
            .instance
            .get_typed_func::<(i32, i32, i32, i32), i32>(&self.store, "cabi_realloc")?
            .func();
        let inputs = [0, 0, align as i32, data.len() as i32].map(Val::I32);
        let mut output = [Val::I32(0)];
        self.run(alloc, &inputs, &mut output)?;
        let ptr = output[0].i32().expect("checked type");
        let offset = ptr as u32 as usize;
        if !offset.is_multiple_of(align) {
            return Err(self.blame("misaligned WIT allocation"));
        }
        let memory = self
            .instance
            .get_memory(&self.store, "memory")
            .ok_or("missing WIT memory")?;
        memory
            .write(&mut self.store, offset, data)
            .map_err(|e| self.blame(wasmi::Error::from(e)))?;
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
            Kind::Resource { .. } => unreachable!("{NO_SESSION}"),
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
            Kind::Resource { .. } => unreachable!("{NO_SESSION}"),
            Kind::Bool => out.push(Val::I32(bytes[0].into())),
            Kind::Char => out.push(Val::I32(u32_at(bytes) as i32)),
            Kind::Int => out.push(Val::I64(i64::from_le_bytes(bytes[..8].try_into().unwrap()))),
            Kind::Fixed(w) => out.push(flat_fixed(*w, bytes)),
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
            // Canonical ABI drops them. `lift` also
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

    // Type matching is complete before calling the allocator. All variable
    // lengths consume the same per-call budget, including nested lists.
    fn lower(
        &self,
        ty: &Type,
        input: &mut &[u8],
        guest: &mut Guest<'_>,
        dst: &mut [u8],
    ) -> Result<()> {
        match (&self.kind, ty) {
            (Kind::Bool, _) => dst[..1].copy_from_slice(&arg::<1>(input)?),
            (Kind::Char, _) => dst[..4].copy_from_slice(&arg::<4>(input)?),
            (Kind::Int, _) => dst[..8].copy_from_slice(&arg::<8>(input)?),
            (Kind::Fixed(_), _) => dst[..self.size].copy_from_slice(arg_bytes(input, self.size)?),
            (Kind::Float, _) => {
                let v = finite(f64::from_le_bytes(arg(input)?))?;
                dst[..8].copy_from_slice(&v.to_le_bytes());
            }
            (Kind::F32, _) => {
                let v = f32::from_le_bytes(arg(input)?);
                finite(v.into())?;
                dst[..4].copy_from_slice(&v.to_le_bytes());
            }
            (Kind::Text, _) => {
                let len = arg_size(input)?;
                spend(&mut guest.remaining, len)?;
                let ptr = guest.alloc(arg_bytes(input, len)?, 1)?;
                dst[..4].copy_from_slice(&ptr.to_le_bytes());
                dst[4..8].copy_from_slice(&(len as u32).to_le_bytes());
            }
            (Kind::List(t), Type::List(item)) => {
                let count = arg_size(input)?;
                let len = t.size.checked_mul(count).ok_or("WIT list too large")?;
                spend(&mut guest.remaining, len)?;
                let mut bytes = vec![0; len];
                for chunk in bytes.chunks_exact_mut(t.size) {
                    t.lower(item, input, guest, chunk)?;
                }
                let ptr = guest.alloc(&bytes, t.align)?;
                dst[..4].copy_from_slice(&ptr.to_le_bytes());
                dst[4..8].copy_from_slice(&(count as u32).to_le_bytes());
            }
            (Kind::Maybe(t), Type::Maybe(item)) => {
                let [some] = arg(input)?;
                dst[0] = some;
                if some == 1 {
                    t.lower(item, input, guest, &mut dst[t.align..])?;
                }
            }
            (Kind::Tuple(items), Type::Tuple(types)) => {
                for ((offset, t), ty) in items.iter().zip(types) {
                    t.lower(ty, input, guest, &mut dst[*offset..])?;
                }
            }
            (
                Kind::Result {
                    ok,
                    err,
                    payload_offset,
                },
                Type::Result(ok_ty, err_ty),
            ) => {
                let [code] = arg(input)?;
                dst[0] = code;
                let (arm, ty) = if code == 0 {
                    (ok, ok_ty)
                } else {
                    (err, err_ty)
                };
                if let Some(t) = arm {
                    t.lower(ty, input, guest, &mut dst[*payload_offset..])?;
                }
            }
            (Kind::Record(_, fields), Type::Record(_, types)) => {
                for (f, (ty, mut part)) in fields.iter().zip(arg_fields(fields, types, input)) {
                    f.ty.lower(ty, &mut part, guest, &mut dst[f.offset..])?;
                }
            }
            (
                Kind::Variant {
                    disc_size,
                    payload_offset,
                    cases,
                    ..
                },
                Type::Variant(_, tags),
            ) => {
                let disc = arg_size(input)?;
                let case = cases.get(disc).ok_or("invalid WIT variant input")?;
                write_disc(dst, *disc_size, disc);
                if let (Some(t), (_, Some(ty))) = (&case.ty, &tags[disc]) {
                    t.lower(ty, input, guest, &mut dst[*payload_offset..])?;
                }
            }
            (Kind::Flags(_, cases), _) => {
                write_disc(dst, self.size, arg_flags(input, cases.len())? as usize);
            }
            _ => return Err(mismatch()),
        }
        Ok(())
    }

    fn lift(
        &self,
        ty: &Type,
        guest: &Guest<'_>,
        remaining: &mut usize,
        src: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<()> {
        match (&self.kind, ty) {
            (Kind::Bool, _) => match src[0] {
                0 | 1 => out.push(src[0]),
                _ => return Err("invalid WIT bool".into()),
            },
            (Kind::Char, _) => {
                char::from_u32(u32_at(src)).ok_or("invalid WIT char")?;
                out.extend(&src[..4]);
            }
            (Kind::Int, _) => out.extend(&src[..8]),
            (Kind::Fixed(_), _) => out.extend(&src[..self.size]),
            (Kind::Float, _) => {
                finite(f64::from_le_bytes(src[..8].try_into().unwrap()))?;
                out.extend(&src[..8]);
            }
            (Kind::F32, _) => {
                finite(f32::from_le_bytes(src[..4].try_into().unwrap()).into())?;
                out.extend(&src[..4]);
            }
            (Kind::Text, _) => {
                let len = u32_at(&src[4..]) as usize;
                spend(remaining, len)?;
                put_text(std::str::from_utf8(guest.read(u32_at(src), len, 1)?)?, out);
            }
            (Kind::List(t), Type::List(item)) => {
                let count = u32_at(&src[4..]) as usize;
                let len = t.size.checked_mul(count).ok_or("WIT list too large")?;
                spend(remaining, len)?;
                let list = guest.read(u32_at(src), len, t.align)?;
                out.extend((count as u32).to_le_bytes());
                for element in list.chunks_exact(t.size) {
                    t.lift(item, guest, remaining, element, out)?;
                }
            }
            (Kind::Maybe(t), Type::Maybe(item)) => match src[0] {
                0 => out.push(0),
                1 => {
                    out.push(1);
                    t.lift(item, guest, remaining, &src[t.align..], out)?;
                }
                _ => return Err("invalid WIT option".into()),
            },
            (Kind::Tuple(items), Type::Tuple(types)) => {
                for ((offset, t), ty) in items.iter().zip(types) {
                    t.lift(ty, guest, remaining, &src[*offset..], out)?;
                }
            }
            (
                Kind::Result {
                    ok,
                    err,
                    payload_offset,
                },
                Type::Result(ok_ty, err_ty),
            ) => {
                let (arm, ty) = match src[0] {
                    0 => (ok, ok_ty),
                    1 => (err, err_ty),
                    _ => return Err("invalid WIT result".into()),
                };
                out.push(src[0]);
                if let Some(t) = arm {
                    t.lift(ty, guest, remaining, &src[*payload_offset..], out)?;
                }
            }
            (Kind::Record(_, fields), Type::Record(_, types)) => {
                put_fields(fields, types, out, |f, ty, out| {
                    f.ty.lift(ty, guest, remaining, &src[f.offset..], out)
                })?;
            }
            (
                Kind::Variant {
                    disc_size,
                    payload_offset,
                    cases,
                    ..
                },
                Type::Variant(_, tags),
            ) => {
                let disc = read_disc(src, *disc_size);
                let case = cases.get(disc).ok_or("invalid WIT variant")?;
                out.extend((disc as u32).to_le_bytes());
                if let (Some(t), (_, Some(ty))) = (&case.ty, &tags[disc]) {
                    t.lift(ty, guest, remaining, &src[*payload_offset..], out)?;
                }
            }
            (Kind::Flags(_, cases), _) => {
                let bits = labelled(read_disc(src, self.size) as u32, cases.len());
                out.extend(bits.to_le_bytes());
            }
            _ => return Err(mismatch()),
        }
        Ok(())
    }
}

pub(super) fn run(
    bounds: &Bounds<'_>,
    bytes: &[u8],
    interface: &Interface,
    f: &Function,
    call: &Call<'_>,
) -> Result<Vec<u8>> {
    bounds.check()?;
    let (bytes, post_return) = super::component::guest(bytes, interface, f)?;
    let mut config = Config::default();
    config.consume_fuel(true);
    let engine = Engine::new(&config);
    let module = Module::new(&engine, bytes)?;
    let limits = bounds.limits;
    let usage = Usage {
        memory: limits.memory,
        refused: None,
    };
    let mut store = Store::new(&engine, usage);
    store.limiter(|usage| usage);
    let slice = bounds.fuel.min(SLICE);
    store.set_fuel(slice)?;
    let instance = Linker::new(&engine)
        .instantiate(&mut store, &module)
        .map_err(|e| blame(e, &store, bounds.fuel))?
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
        bounds,
        fuel: bounds.fuel - slice,
        remaining: limits.transfer,
    };
    // Compiling the module took time as well.
    guest.check()?;
    let mut area = vec![0; f.area.0];
    let mut input = call.args;
    for (p, ty) in f.params.iter().zip(call.params) {
        p.ty.lower(ty, &mut input, &mut guest, &mut area[p.offset..])
            .map_err(exceeded(Side::Input, limits.transfer))?;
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
    guest.run(function, &values, &mut results)?;
    guest.check()?;
    let mut result = Vec::new();
    if let (Some(layout), Some(ty)) = (&f.output, call.result) {
        let mut lift = || {
            let mut remaining = limits.transfer;
            let mut direct = [0; 8];
            let data = if outputs.len() > 1 {
                let ptr = results[0].i32().unwrap() as u32;
                guest.read(ptr, layout.size, layout.align)?
            } else {
                layout.unpack_single(&results[0], &mut direct)?;
                &direct
            };
            layout.lift(ty, &guest, &mut remaining, data, &mut result)
        };
        // A guest that did not get its memory can return a wrong pointer.
        lift().map_err(|e| match e.is::<TooMuch>() {
            true => exceeded(Side::Output, limits.transfer)(e),
            false => guest.blame(e),
        })?;
    }
    if post_return
        && let Some(post) = instance.get_func(&guest.store, &format!("cabi_post_{}", f.name))
    {
        guest.run(post, &results, &mut [])?;
    }
    // A guest can end within its first slice, but after the deadline.
    guest.check()?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fmt::Write, sync::OnceLock, time::Duration};

    /// Calls `f`, which has no parameters and returns `ty`.
    fn call(module: &str, (wit, ty): (&str, Type), time: Duration) -> Result<Vec<u8>> {
        let source = format!("package a:b; world w {{ export f: func() -> {wit}; }}");
        let interface = Interface::parse(&source)?;
        let control = OnceLock::<Instant>::new();
        let bounds = Bounds {
            control: &control,
            deadline: Instant::now() + time,
            limits: wire::Limits {
                memory: 65_536,
                ..wire::Limits::DEFAULT
            },
            fuel: wire::FUEL,
        };
        let call = Call {
            world: "a:b/w",
            function: "f",
            params: &[],
            result: Some(&ty),
            args: &[],
        };
        let f = interface.function("f").unwrap();
        run(&bounds, module.as_bytes(), &interface, f, &call)
    }

    const LONG: Duration = Duration::from_secs(60);
    const INT: (&str, Type) = ("s64", Type::Int);

    #[test]
    fn an_expired_call_does_not_compile() {
        let e = call("no module", INT, LONG).unwrap_err();
        assert_ne!(e.to_string(), wire::TIMEOUT);
        let e = call("no module", INT, Duration::ZERO).unwrap_err();
        assert_eq!(e.to_string(), wire::TIMEOUT);
    }

    /// The guest would use up its fuel, so only a look at the clock before it
    /// starts can return the timeout.
    #[test]
    fn a_deadline_during_compilation_ends_the_call() {
        let mut module = String::from(
            r#"(module (func (export "f") (result i64) (loop $l (br $l)) (unreachable))"#,
        );
        for _ in 0..2000 {
            module += "(func (param i64) (result i64) (local.get 0)";
            for n in 0..50 {
                write!(module, "(i64.const {n}) (i64.mul)").unwrap();
            }
            module += ")";
        }
        module += ")";
        let e = call(&module, INT, LONG).unwrap_err();
        assert_eq!(e.to_string(), wire::out_of_fuel(wire::FUEL));
        let e = call(&module, INT, Duration::from_millis(1)).unwrap_err();
        assert_eq!(e.to_string(), wire::TIMEOUT);
    }

    /// The guest succeeds with one slice of fuel and never pauses.
    #[test]
    fn a_late_result_of_the_first_slice_is_a_timeout() {
        let module = r#"(module (func (export "f") (result i64) (local $i i64)
            (loop $l
                (local.set $i (i64.add (local.get $i) (i64.const 1)))
                (br_if $l (i64.lt_u (local.get $i) (i64.const 1000000))))
            (local.get $i)))"#;
        let n = call(module, INT, LONG).unwrap();
        assert_eq!(n, 1_000_000i64.to_le_bytes());
        let e = call(module, INT, Duration::from_millis(2)).unwrap_err();
        assert_eq!(e.to_string(), wire::TIMEOUT);
    }

    /// The guest ignores that its memory did not grow, and returns a pointer
    /// or a length that only the larger memory would have.
    #[test]
    fn refused_growth_explains_a_result_out_of_bounds() {
        let text = || ("string", Type::Text);
        let module = |grow: &str, at: u32, data: &str| {
            format!(
                r#"(module (memory (export "memory") 1) {data}
                (func (export "f") (result i32) {grow} (i32.const {at})))"#
            )
        };
        let grow = "(drop (memory.grow (i32.const 1)))";
        let out = "WIT data out of bounds";
        let refused = wire::refused_growth(131_072);
        let blamed = wire::out_of_memory(65_536, &refused, out);
        // 8 bytes of text at 65,532.
        let long = r#"(data (i32.const 0) "\fc\ff\00\00\08\00\00\00")"#;
        for (at, data) in [(65_536, ""), (0, long)] {
            let e = call(&module(grow, at, data), text(), LONG).unwrap_err();
            assert_eq!(e.to_string(), blamed);
            // Without the growth it is an ordinary error of the guest.
            let e = call(&module("", at, data), text(), LONG).unwrap_err();
            assert_eq!(e.to_string(), out);
        }
        // The other limit keeps its own error, and a good result is no error.
        let huge = r#"(data (i32.const 0) "\00\00\00\00\00\00\02\00")"#;
        let e = call(&module(grow, 0, huge), text(), LONG).unwrap_err();
        assert_eq!(e.to_string(), wire::too_much_data(Side::Output, 65_536));
        assert_eq!(call(&module(grow, 0, ""), text(), LONG).unwrap(), [0; 4]);
    }
}

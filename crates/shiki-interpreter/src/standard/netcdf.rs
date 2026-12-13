//! NetCDF classic (CDF-1) and 64-bit offset (CDF-2) reader and writer
//! (ADR 0100). Big-endian header with dimensions, global and variable
//! attributes and variables of the six classic types; record variables along
//! one unlimited dimension use the interleaved record layout, including the
//! single-record-variable special case. CDF-5 and NetCDF-4 (HDF5) files are
//! rejected with a message.
use super::sciformat::{
    Cursor, DECODED_LIMIT, ELEMENT_LIMIT, bool_value, charge, fields, floats, int_value, ints,
    items, list, to_usize, tuple,
};
use super::{BYTE_LIMIT, Data, string, text};
use crate::value::Value as V;

const MAX_ITEMS: usize = 8192;
const MAX_RANK: usize = 32;

fn type_name(t: u32) -> Data<&'static str> {
    Ok(match t {
        1 => "byte",
        2 => "char",
        3 => "short",
        4 => "int",
        5 => "float",
        6 => "double",
        _ => return Err("unsupported NetCDF data type".into()),
    })
}

fn type_code(name: &str) -> Data<u32> {
    Ok(match name {
        "byte" => 1,
        "char" => 2,
        "short" => 3,
        "int" => 4,
        "float" => 5,
        "double" => 6,
        _ => return Err(format!("unsupported NetCDF data type {name}")),
    })
}

fn type_size(t: u32) -> usize {
    match t {
        1 | 2 => 1,
        3 => 2,
        4 | 5 => 4,
        _ => 8,
    }
}

fn pad4(n: usize) -> usize {
    n.div_ceil(4) * 4
}

fn read_count(c: &mut Cursor) -> Data<usize> {
    let n = c.uint(4)? as usize;
    if n > MAX_ITEMS {
        return Err("NetCDF list too long".into());
    }
    Ok(n)
}

fn read_name(c: &mut Cursor) -> Data<String> {
    let n = c.uint(4)? as usize;
    if n == 0 || n > 256 {
        return Err("invalid NetCDF name".into());
    }
    let s = c.take(n)?;
    let name = std::str::from_utf8(s)
        .map_err(|_| "NetCDF name is not UTF-8")?
        .to_owned();
    c.take(pad4(n) - n)?;
    Ok(name)
}

fn read_values(c: &mut Cursor, t: u32, n: usize) -> Data<(Vec<f64>, String)> {
    let size = type_size(t);
    let total = n
        .checked_mul(size)
        .filter(|&b| b <= BYTE_LIMIT)
        .ok_or("NetCDF values too large")?;
    let raw = c.take(total)?;
    decode_values(raw, t)
}

fn decode_values(raw: &[u8], t: u32) -> Data<(Vec<f64>, String)> {
    if t == 2 {
        let s = std::str::from_utf8(raw).map_err(|_| "NetCDF text is not UTF-8")?;
        return Ok((Vec::new(), s.trim_end_matches('\0').to_owned()));
    }
    let size = type_size(t);
    let values = raw
        .chunks_exact(size)
        .map(|b| match t {
            1 => f64::from(b[0] as i8),
            3 => f64::from(i16::from_be_bytes([b[0], b[1]])),
            4 => f64::from(i32::from_be_bytes(b.try_into().unwrap())),
            5 => f64::from(f32::from_be_bytes(b.try_into().unwrap())),
            _ => f64::from_be_bytes(b.try_into().unwrap()),
        })
        .collect();
    Ok((values, String::new()))
}

fn read_attrs(c: &mut Cursor) -> Data<Vec<V>> {
    let tag = c.uint(4)?;
    let n = read_count(c)?;
    if tag == 0 && n == 0 {
        return Ok(Vec::new());
    }
    if tag != 0x0C {
        return Err("invalid NetCDF attribute list".into());
    }
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let name = read_name(c)?;
        let t = c.uint(4)? as u32;
        let ty = type_name(t)?;
        let count = c.uint(4)? as usize;
        let (values, label) = read_values(c, t, count)?;
        let used = count * type_size(t);
        c.take(pad4(used) - used)?;
        out.push(tuple(vec![
            string(name),
            string(ty.into()),
            V::packed_floats(values),
            string(label),
        ])?);
    }
    Ok(out)
}

pub(crate) fn decode(data: &[u8]) -> Data<V> {
    let version = match data.get(..4) {
        Some(b"CDF\x01") => 1,
        Some(b"CDF\x02") => 2,
        Some(b"CDF\x05") => return Err("NetCDF CDF-5 files are unsupported".into()),
        Some([0x89, b'H', b'D', b'F']) => {
            return Err("NetCDF-4 (HDF5) files are unsupported".into());
        }
        _ => return Err("not a NetCDF classic file".into()),
    };
    let mut c = Cursor::new(data, true);
    c.pos = 4;
    let numrecs = c.uint(4)?;
    let streaming = numrecs == 0xFFFF_FFFF;
    let mut numrecs = if streaming { 0 } else { numrecs as usize };
    // Dimensions.
    let tag = c.uint(4)?;
    let n = read_count(&mut c)?;
    if !(tag == 0 && n == 0) && tag != 0x0A {
        return Err("invalid NetCDF dimension list".into());
    }
    let mut dims = Vec::with_capacity(n);
    let mut unlimited = None;
    for i in 0..n {
        let name = read_name(&mut c)?;
        let len = c.uint(4)? as usize;
        if len == 0 {
            if unlimited.is_some() {
                return Err("NetCDF has more than one unlimited dimension".into());
            }
            unlimited = Some(i);
        }
        dims.push((name, len));
    }
    let globals = read_attrs(&mut c)?;
    let tag = c.uint(4)?;
    let n = read_count(&mut c)?;
    if !(tag == 0 && n == 0) && tag != 0x0B {
        return Err("invalid NetCDF variable list".into());
    }
    struct Var {
        name: String,
        dims: Vec<usize>,
        attrs: Vec<V>,
        t: u32,
        begin: usize,
        record: bool,
        slab: usize,
    }
    let mut vars = Vec::with_capacity(n);
    for _ in 0..n {
        let name = read_name(&mut c)?;
        let rank = c.uint(4)? as usize;
        if rank > MAX_RANK {
            return Err("NetCDF variable rank too large".into());
        }
        let mut ids = Vec::with_capacity(rank);
        for _ in 0..rank {
            let id = c.uint(4)? as usize;
            if id >= dims.len() {
                return Err("NetCDF variable refers to an unknown dimension".into());
            }
            ids.push(id);
        }
        if ids.iter().skip(1).any(|&d| Some(d) == unlimited) {
            return Err("NetCDF unlimited dimension must be the first".into());
        }
        let attrs = read_attrs(&mut c)?;
        let t = c.uint(4)? as u32;
        type_name(t)?;
        let _vsize = c.uint(4)?;
        let begin = to_usize(c.uint(if version == 1 { 4 } else { 8 })?, "NetCDF offset")?;
        let record = ids.first().is_some_and(|&d| Some(d) == unlimited);
        let mut slab = type_size(t);
        for &d in ids.iter().skip(usize::from(record)) {
            slab = slab
                .checked_mul(dims[d].1)
                .filter(|&s| s <= BYTE_LIMIT * 16)
                .ok_or("NetCDF variable too large")?;
        }
        vars.push(Var {
            name,
            dims: ids,
            attrs,
            t,
            begin,
            record,
            slab,
        });
    }
    let records: Vec<&Var> = vars.iter().filter(|v| v.record).collect();
    let recsize = if records.len() == 1 {
        records[0].slab
    } else {
        records
            .iter()
            .try_fold(0usize, |sum, v| {
                v.slab
                    .checked_next_multiple_of(4)
                    .and_then(|p| sum.checked_add(p))
            })
            .ok_or("NetCDF record size overflow")?
    };
    if streaming {
        let first = records.iter().map(|v| v.begin).min().unwrap_or(data.len());
        numrecs = data
            .len()
            .saturating_sub(first)
            .checked_div(recsize)
            .unwrap_or(0);
    }
    // Shared by every variable, including char data: one header can describe
    // many variables over the same bytes.
    let mut budget = ELEMENT_LIMIT;
    let mut decoded = DECODED_LIMIT;
    let mut out_vars = Vec::with_capacity(vars.len());
    for v in &vars {
        let n_records = if v.record { numrecs } else { 1 };
        let mut raw = Vec::new();
        for r in 0..n_records {
            let at = v
                .begin
                .checked_add(r.checked_mul(recsize).ok_or("NetCDF offset overflow")?)
                .ok_or("NetCDF offset overflow")?;
            let s = data
                .get(at..at.checked_add(v.slab).ok_or("NetCDF offset overflow")?)
                .ok_or_else(|| format!("NetCDF variable {} data out of bounds", v.name))?;
            charge(&mut decoded, v.slab, "NetCDF data")?;
            raw.extend_from_slice(s);
        }
        let count = raw.len() / type_size(v.t);
        budget = budget
            .checked_sub(count)
            .ok_or("NetCDF exceeds element limit")?;
        let (values, label) = decode_values(&raw, v.t)?;
        let mut shape: Vec<i64> = v.dims.iter().map(|&d| dims[d].1 as i64).collect();
        if v.record {
            shape[0] = numrecs as i64;
        }
        out_vars.push(tuple(vec![
            string(v.name.clone()),
            V::packed_ints(v.dims.iter().map(|&d| d as i64).collect()),
            V::packed_ints(shape),
            list(v.attrs.clone())?,
            string(type_name(v.t)?.into()),
            V::packed_floats(values),
            string(label),
        ])?);
    }
    let mut out_dims = Vec::with_capacity(dims.len());
    for (i, (name, len)) in dims.into_iter().enumerate() {
        let record = Some(i) == unlimited;
        out_dims.push(tuple(vec![
            string(name),
            int_value(if record { numrecs as i64 } else { len as i64 }),
            bool_value(record),
        ])?);
    }
    tuple(vec![
        int_value(version),
        list(out_dims)?,
        list(globals)?,
        list(out_vars)?,
    ])
}

// ----------------------------------------------------------------- writer

fn check_name(name: &str) -> Data<()> {
    if name.is_empty() || name.len() > 256 || name.contains('/') || name.contains('\0') {
        return Err(format!("invalid NetCDF name: {name:?}"));
    }
    Ok(())
}

fn put_u32(out: &mut Vec<u8>, v: usize) -> Data<()> {
    let v = u32::try_from(v).map_err(|_| "NetCDF size exceeds 32 bits")?;
    out.extend_from_slice(&v.to_be_bytes());
    Ok(())
}

fn put_name(out: &mut Vec<u8>, name: &str) -> Data<()> {
    check_name(name)?;
    put_u32(out, name.len())?;
    out.extend_from_slice(name.as_bytes());
    out.resize(pad4(out.len()), 0);
    Ok(())
}

fn encode_values(t: u32, numbers: &[f64], label: &str) -> Data<Vec<u8>> {
    if t == 2 {
        return Ok(label.as_bytes().to_vec());
    }
    let mut out = Vec::with_capacity(numbers.len() * type_size(t));
    for &x in numbers {
        let int = |lo: f64, hi: f64| -> Data<i64> {
            if x.fract() != 0.0 || x < lo || x > hi {
                return Err(format!("value {x} out of range for the NetCDF type"));
            }
            Ok(x as i64)
        };
        match t {
            1 => out.push(int(-128.0, 127.0)? as i8 as u8),
            3 => out.extend_from_slice(&(int(-32768.0, 32767.0)? as i16).to_be_bytes()),
            4 => out.extend_from_slice(&(int(-2147483648.0, 2147483647.0)? as i32).to_be_bytes()),
            5 => out.extend_from_slice(&(x as f32).to_be_bytes()),
            _ => out.extend_from_slice(&x.to_be_bytes()),
        }
    }
    Ok(out)
}

fn put_attrs(out: &mut Vec<u8>, attrs: &V) -> Data<()> {
    let attrs = items(attrs);
    if attrs.is_empty() {
        out.extend_from_slice(&[0; 8]);
        return Ok(());
    }
    if attrs.len() > MAX_ITEMS {
        return Err("too many NetCDF attributes".into());
    }
    put_u32(out, 0x0C)?;
    put_u32(out, attrs.len())?;
    for a in &attrs {
        let f = fields(a);
        put_name(out, text(&f[0]))?;
        let t = type_code(text(&f[1]))?;
        let raw = encode_values(t, &floats(&f[2])?, text(&f[3]))?;
        put_u32(out, t as usize)?;
        put_u32(out, raw.len() / type_size(t))?;
        out.extend_from_slice(&raw);
        out.resize(pad4(out.len()), 0);
    }
    Ok(())
}

/// `dims`: Array[(name, length, unlimited)]; `globals`: attributes;
/// `vars`: Array[(name, dim ids, attributes, type, numbers, text)].
pub(crate) fn encode(version: i64, dims: &V, globals: &V, vars: &V) -> Data<V> {
    if version != 1 && version != 2 {
        return Err("NetCDF version must be 1 (classic) or 2 (64-bit offset)".into());
    }
    let dims: Vec<(String, usize, bool)> = items(dims)
        .iter()
        .map(|d| {
            let f = fields(d);
            let len =
                usize::try_from(f[1].integer()).map_err(|_| "invalid NetCDF dimension length")?;
            Ok((text(&f[0]).to_owned(), len, f[2].truth()))
        })
        .collect::<Data<_>>()?;
    if dims.len() > MAX_ITEMS {
        return Err("too many NetCDF dimensions".into());
    }
    let unique: std::collections::BTreeSet<&str> = dims.iter().map(|d| d.0.as_str()).collect();
    if unique.len() != dims.len() {
        return Err("duplicate NetCDF dimension name".into());
    }
    let unlimited = dims.iter().position(|d| d.2);
    if dims.iter().filter(|d| d.2).count() > 1 {
        return Err("NetCDF allows one unlimited dimension".into());
    }
    if dims.iter().any(|d| !d.2 && d.1 == 0) {
        return Err("fixed NetCDF dimensions must be positive".into());
    }
    struct Var {
        name: String,
        ids: Vec<usize>,
        attrs: V,
        t: u32,
        raw: Vec<u8>,
        record: bool,
        slab: usize,
    }
    let mut out_vars = Vec::new();
    let mut numrecs: Option<usize> = None;
    for v in items(vars) {
        let f = fields(&v);
        let name = text(&f[0]).to_owned();
        check_name(&name)?;
        let ids: Vec<usize> = ints(&f[1])?
            .into_iter()
            .map(|i| usize::try_from(i).ok().filter(|&i| i < dims.len()))
            .collect::<Option<_>>()
            .ok_or("NetCDF variable refers to an unknown dimension")?;
        if ids.len() > MAX_RANK || ids.iter().skip(1).any(|&d| Some(d) == unlimited) {
            return Err("NetCDF unlimited dimension must be the first".into());
        }
        let t = type_code(text(&f[3]))?;
        let raw = encode_values(t, &floats(&f[4])?, text(&f[5]))?;
        let record = ids.first().is_some_and(|&d| Some(d) == unlimited);
        let mut slab = type_size(t);
        for &d in ids.iter().skip(usize::from(record)) {
            slab = slab
                .checked_mul(dims[d].1)
                .filter(|&s| s <= BYTE_LIMIT)
                .ok_or("NetCDF variable too large")?;
        }
        if record {
            if slab == 0 || !raw.len().is_multiple_of(slab) {
                return Err(format!(
                    "NetCDF record variable {name} has a partial record"
                ));
            }
            let n = raw.len() / slab;
            if *numrecs.get_or_insert(n) != n {
                return Err("NetCDF record variables disagree on the record count".into());
            }
        } else if raw.len() != slab {
            return Err(format!(
                "NetCDF variable {name} does not match its dimensions"
            ));
        }
        out_vars.push(Var {
            name,
            ids,
            attrs: f[2].clone(),
            t,
            raw,
            record,
            slab,
        });
    }
    let numrecs = numrecs.unwrap_or(0);
    let names: std::collections::BTreeSet<&str> =
        out_vars.iter().map(|v| v.name.as_str()).collect();
    if names.len() != out_vars.len() {
        return Err("duplicate NetCDF variable name".into());
    }
    // Header with placeholder offsets, then fixed data, then records.
    let mut head = b"CDF".to_vec();
    head.push(version as u8);
    put_u32(&mut head, numrecs)?;
    if dims.is_empty() {
        head.extend_from_slice(&[0; 8]);
    } else {
        put_u32(&mut head, 0x0A)?;
        put_u32(&mut head, dims.len())?;
        for (name, len, record) in &dims {
            put_name(&mut head, name)?;
            put_u32(&mut head, if *record { 0 } else { *len })?;
        }
    }
    put_attrs(&mut head, globals)?;
    let mut begins = Vec::new();
    if out_vars.is_empty() {
        head.extend_from_slice(&[0; 8]);
    } else {
        put_u32(&mut head, 0x0B)?;
        put_u32(&mut head, out_vars.len())?;
        for v in &out_vars {
            put_name(&mut head, &v.name)?;
            put_u32(&mut head, v.ids.len())?;
            for &d in &v.ids {
                put_u32(&mut head, d)?;
            }
            put_attrs(&mut head, &v.attrs)?;
            put_u32(&mut head, v.t as usize)?;
            put_u32(&mut head, pad4(v.slab).min(u32::MAX as usize))?;
            begins.push(head.len());
            head.extend_from_slice(if version == 1 { &[0; 4] } else { &[0; 8] });
        }
    }
    let mut file = head;
    let records: Vec<usize> = (0..out_vars.len())
        .filter(|&i| out_vars[i].record)
        .collect();
    let mut offsets = vec![0usize; out_vars.len()];
    for (i, v) in out_vars.iter().enumerate().filter(|(_, v)| !v.record) {
        offsets[i] = file.len();
        file.extend_from_slice(&v.raw);
        file.resize(pad4(file.len()), 0);
    }
    let single = records.len() == 1;
    let mut at = file.len();
    for &i in &records {
        offsets[i] = at;
        at += if single {
            out_vars[i].slab
        } else {
            pad4(out_vars[i].slab)
        };
    }
    for r in 0..numrecs {
        for &i in &records {
            let v = &out_vars[i];
            file.extend_from_slice(&v.raw[r * v.slab..(r + 1) * v.slab]);
            if !single {
                file.resize(pad4(file.len()), 0);
            }
        }
        if file.len() > BYTE_LIMIT {
            return Err("NetCDF file exceeds byte limit".into());
        }
    }
    for (slot, &off) in begins.iter().zip(&offsets) {
        if version == 1 {
            let off = u32::try_from(off).map_err(|_| "NetCDF classic offset exceeds 32 bits")?;
            file[*slot..*slot + 4].copy_from_slice(&off.to_be_bytes());
        } else {
            file[*slot..*slot + 8].copy_from_slice(&(off as u64).to_be_bytes());
        }
    }
    if file.len() > BYTE_LIMIT {
        return Err("NetCDF file exceeds byte limit".into());
    }
    super::array(file)
}

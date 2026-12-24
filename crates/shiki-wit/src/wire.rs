//! The protocol between `Wit.call` and `shiki-component-helper` (ADR 0365).
//! The helper is a separate workspace and includes this file by its path, so
//! it can only use `std`.
//!
//! A frame is a length and length-prefixed fields, all little endian. The
//! parent numbers components and calls. Call numbers increase.
//!
//! | Request | Fields | Reply |
//! | --- | --- | --- |
//! | `hello` | | protocol, engine, process memory limit |
//! | `load` | component, granted exports (lines), bytes | |
//! | `call` | component, call, fuel, microseconds left, export, arguments | result |
//! | `open` | component, call, fuel, microseconds left, resource limit | |
//! | `enter` | call, fuel, microseconds left, export, arguments | result |
//! | `close` | call, fuel, microseconds left | |
//! | `cancel` | call | none |
//!
//! A reply starts with `ok`, or is `err`, a kind and a message.
//!
//! A helper has at most one session. `open` creates its store and its
//! instance, `enter` calls a function in it, or drops a resource if the name
//! has the form `interface#[resource-drop]name`, and `close` ends it. An error
//! of the kind `refused` leaves the session as it was. Every other error of
//! the three ends the session without its destructors.
//!
//! Values have no type tags. The parent has compared the types with the WIT,
//! and the helper reads them from the component. Numbers have their WIT width,
//! `bool` is one byte and `char` four. Text and lists start with a `u32`
//! count, `option` and `result` with one byte, `variant` and `enum` with the
//! `u32` index of the case. `flags` are a `u32` with bit `i` for label `i`. A
//! resource is a `u32` for its type and a `u64` with the generation above the
//! slot number. Fields and parameters follow each other.
use std::io::{self, Read, Write};

/// Changes with every incompatible change of this file.
pub const PROTOCOL: &str = "shiki-component-helper/2";
/// The version that Cargo.toml of the helper locks. The parent accepts no
/// other engine.
pub const ENGINE: &str = "wasmtime/52.0.1";
/// The most memory that a helper may use. It reports what it enforces, and
/// the parent refuses a helper that reports nothing or more than this.
pub const MEMORY: usize = 512 << 20;

pub const FUEL: u64 = 10_000_000;
pub const MODULE_BYTES: usize = 1 << 20;
/// Canonical bytes without padding, for all arguments and for the result.
pub const DATA_BYTES: usize = 64 << 10;

/// The kind of an error before the guest runs.
pub const REFUSED: &str = "refused";
/// The function part of a name that drops a resource.
pub const DROP: &str = "[resource-drop]";

/// Both sides can notice these first, and the caller must not see which did.
pub const TIMEOUT: &str = "WIT call timed out";
pub const CANCELLED: &str = "WIT task cancelled";
pub const TOO_MUCH_DATA: &str = "WIT data exceeds 64 KiB";

/// A module, or four bytes for each of 64 Ki one-byte discriminants.
const MAX_FRAME: usize = MODULE_BYTES + (1 << 20);

pub fn frame(fields: &[&[u8]]) -> Vec<u8> {
    let size: usize = fields.iter().map(|f| 4 + f.len()).sum();
    let mut frame = Vec::with_capacity(4 + size);
    frame.extend((size as u32).to_le_bytes());
    for f in fields {
        frame.extend((f.len() as u32).to_le_bytes());
        frame.extend(*f);
    }
    frame
}

pub fn write(out: &mut impl Write, frame: &[u8]) -> io::Result<()> {
    out.write_all(frame)?;
    out.flush()
}

/// `None` at the end of input. The length is checked before allocation.
pub fn read(input: &mut impl Read) -> io::Result<Option<Vec<Vec<u8>>>> {
    let mut head = [0; 4];
    match input.read_exact(&mut head) {
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        other => other?,
    }
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "bad frame");
    let size = u32::from_le_bytes(head) as usize;
    if size > MAX_FRAME {
        return Err(bad());
    }
    let mut frame = vec![0; size];
    input.read_exact(&mut frame)?;
    let mut rest = &frame[..];
    let mut fields = Vec::new();
    while !rest.is_empty() {
        let (n, tail) = rest.split_first_chunk::<4>().ok_or_else(bad)?;
        let (field, tail) = tail
            .split_at_checked(u32::from_le_bytes(*n) as usize)
            .ok_or_else(bad)?;
        fields.push(field.to_vec());
        rest = tail;
    }
    Ok(Some(fields))
}

/// Takes `N` bytes from the front of a value.
pub fn take<const N: usize>(input: &mut &[u8]) -> Option<[u8; N]> {
    let (head, tail) = input.split_first_chunk::<N>()?;
    *input = tail;
    Some(*head)
}

/// The text or the count of a list. Every element has at least one byte.
pub fn count(input: &mut &[u8]) -> Option<usize> {
    let n = u32::from_le_bytes(take(input)?) as usize;
    (n <= input.len()).then_some(n)
}

pub fn text<'a>(input: &mut &'a [u8]) -> Option<&'a str> {
    let n = count(input)?;
    let (head, tail) = input.split_at(n);
    *input = tail;
    std::str::from_utf8(head).ok()
}

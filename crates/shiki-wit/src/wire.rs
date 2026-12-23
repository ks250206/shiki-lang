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
//! | `load` | component, granted exports (lines), memory limit, transfer limit, module limit, bytes | |
//! | `call` | component, call, fuel, microseconds left, export, arguments | result |
//! | `open` | component, call, fuel, microseconds left, resource limit | |
//! | `enter` | call, fuel, microseconds left, export, arguments | result |
//! | `close` | call, fuel, microseconds left | |
//! | `cancel` | call | none |
//!
//! The limits of `load` are those of one policy entry, see [`Limits`]. They hold
//! for everything that the component does. The helper refuses each limit and
//! each fuel outside of `1..=` its maximum below.
//!
//! A reply starts with `ok`, or is `err`, a kind and a message.
//!
//! A helper has at most one session. `open` creates its store and its
//! instance, `enter` calls a function in it, or drops a resource if the name
//! has the form `interface#[resource-drop]name`, and `close` ends it. An error
//! of the kind `refused` leaves the session as it was. Every other error of
//! the three ends the session without its destructors, unless the call number,
//! the fuel or the time was already wrong.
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
pub const PROTOCOL: &str = "shiki-component-helper/3";
/// The version that Cargo.toml of the helper locks. The parent accepts no
/// other engine.
pub const ENGINE: &str = "wasmtime/52.0.1";
/// The most memory that a helper may use. It reports what it enforces, and
/// the parent refuses a helper that reports nothing or more than this.
pub const MEMORY: usize = 512 << 20;

pub const FUEL: u64 = 10_000_000;
/// The most fuel of one call, or of the end of a session.
pub const MAX_FUEL: u64 = 100_000_000_000;
/// The most resources of one session.
pub const MAX_RESOURCES: usize = 65_535;

/// What one policy entry allows, apart from fuel and time. All are bytes. ADR
/// 0378 has the measurements behind the highest values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Each linear memory, and the GC heap.
    pub memory: usize,
    /// All arguments of a call, and its result.
    pub transfer: usize,
    /// The file.
    pub module: usize,
}

impl Limits {
    /// Of an entry with `"engine": "wasmtime"` that sets none.
    pub const DEFAULT: Self = Self {
        memory: 32 << 20,
        transfer: 64 << 10,
        module: 1 << 20,
    };
    pub const MAX: Self = Self {
        memory: 256 << 20,
        transfer: 8 << 20,
        module: 16 << 20,
    };

    /// The fields of `load`, in their order.
    pub fn fields(self) -> [[u8; 8]; 3] {
        [self.memory, self.transfer, self.module].map(|n| (n as u64).to_le_bytes())
    }
}

/// The kind of an error before the guest runs.
pub const REFUSED: &str = "refused";
/// The function part of a name that drops a resource.
pub const DROP: &str = "[resource-drop]";

/// Both sides can notice these first, and the caller must not see which did.
pub const TIMEOUT: &str = "WIT call timed out";
pub const CANCELLED: &str = "WIT task cancelled";

/// The two directions of `transfer_limit`, which count apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Input,
    Output,
}

// Each limit has an error of its own, whichever engine and program meets it.

pub fn too_much_data(side: Side, limit: usize) -> String {
    let side = match side {
        Side::Input => "input",
        Side::Output => "output",
    };
    format!("WIT {side} exceeds its transfer limit of {limit} bytes")
}

pub fn module_too_large(limit: usize) -> String {
    format!("WIT module exceeds its module limit of {limit} bytes")
}

pub fn out_of_fuel(limit: u64) -> String {
    format!("WIT guest used up its fuel of {limit}")
}

/// `refused` says what the guest asked for.
pub fn out_of_memory(limit: usize, refused: &str, error: &str) -> String {
    format!("WIT guest exceeded its memory limit of {limit} bytes ({refused}): {error}")
}

pub fn refused_growth(bytes: usize) -> String {
    format!("refused growth to {bytes} bytes")
}

/// A module, or four bytes for each one-byte discriminant, and the rest.
const MAX_FRAME: usize = {
    let (module, data) = (Limits::MAX.module, 4 * Limits::MAX.transfer);
    (if module > data { module } else { data }) + (1 << 20)
};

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

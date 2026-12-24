//! Length-prefixed frames of length-prefixed fields. Little endian.
use std::io::{self, Read, Write};

/// A load request holds a module and an allowlist. Nothing legal is larger.
pub const MAX_FRAME: usize = (4 << 20) + (1 << 20);

pub fn write(out: &mut impl Write, fields: &[&[u8]]) -> io::Result<()> {
    let size: usize = fields.iter().map(|f| 4 + f.len()).sum();
    let mut frame = Vec::with_capacity(4 + size);
    frame.extend((size as u32).to_le_bytes());
    for f in fields {
        frame.extend((f.len() as u32).to_le_bytes());
        frame.extend(*f);
    }
    out.write_all(&frame)?;
    out.flush()
}

/// `None` at a clean end of input. The length is checked before allocation.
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

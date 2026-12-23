//! HDF5 reader (ADR 0379) for superblock versions 0 to 3: groups, links,
//! attributes and numeric or text datasets with every chunk index and the
//! deflate, shuffle and fletcher32 filters. Structures follow the names of
//! the HDF5 File Format Specification.
//!
//! Every address, count and size comes from the file. Reads are bounds
//! checked, arithmetic is checked, and each call shares budgets, so that
//! cyclic or repeated structures end in an error. An object that is valid
//! but not supported is listed with the reason; reading it is an error.
use super::sciformat::{
    Codec, Cursor, DECODED_LIMIT, Dtype, ELEMENT_LIMIT, Sample, inflate_to, int_value, list,
    strings_value, tuple,
};
use super::{BYTE_LIMIT, Data, string};
use crate::value::Value as V;
use std::collections::{BTreeMap, BTreeSet};

const MAX_RANK: usize = 32;
const MAX_DEPTH: usize = 64;
/// Objects and links of one listing, and links of one group.
const MAX_OBJECTS: usize = 16_384;
const MAX_MESSAGES: usize = 65_536;
/// Metadata bytes visited in one call. Repeated visits count again.
const METADATA_LIMIT: usize = 4 * BYTE_LIMIT;
/// Stored and unfiltered bytes of all chunks of one call.
const CHUNK_LIMIT: usize = 4 * DECODED_LIMIT;

pub(crate) fn inspect(data: &[u8]) -> Data<V> {
    named(|| {
        let mut file = File::open(data)?;
        let mut nodes = Vec::new();
        file.walk(file.root, "/", &mut Vec::new(), &mut nodes)?;
        tuple(vec![int_value(file.version.into()), list(nodes)?])
    })
}

pub(crate) fn decode(data: &[u8], path: &str) -> Data<V> {
    named(|| File::open(data)?.dataset_at(path))
}

fn named(run: impl FnOnce() -> Data<V>) -> Data<V> {
    run().map_err(|e| {
        if e.contains("HDF5") {
            e
        } else {
            format!("HDF5: {e}")
        }
    })
}

fn invalid(what: &str) -> String {
    format!("invalid {what}")
}

fn charge(budget: &mut usize, n: usize, what: &str) -> Data<()> {
    *budget = budget
        .checked_sub(n)
        .ok_or_else(|| format!("{what} limit exceeded"))?;
    Ok(())
}

/// A size, count or address of the file. A value above the address space
/// becomes the largest `usize`. It then fails the same bounds and budget
/// checks as on a 64-bit target.
fn clamp(n: u64) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

/// A checked sum of products in 64 bits, whatever the target.
fn sum<T: Copy + TryInto<u64>>(terms: &[(T, T)]) -> Data<u64> {
    let add = |sum: u64, &(a, b): &(T, T)| {
        let (a, b): (u64, u64) = (a.try_into().ok()?, b.try_into().ok()?);
        sum.checked_add(a.checked_mul(b)?)
    };
    let total = terms.iter().try_fold(0, add);
    total.ok_or_else(|| "size overflow".into())
}

/// `sum` for the sizes and addresses of on-disk structures.
fn total<T: Copy + TryInto<u64>>(terms: &[(T, T)]) -> Data<usize> {
    sum(terms).map(clamp)
}

fn product(factors: &[u64]) -> Data<u64> {
    if factors.contains(&0) {
        return Ok(0);
    }
    factors
        .iter()
        .try_fold(1u64, |n, &x| n.checked_mul(x))
        .ok_or_else(|| "dimensions are too large".into())
}

/// Bytes that hold every count up to `limit` (`H5VM_limit_enc_size`).
fn width(limit: u64) -> usize {
    limit.max(1).ilog2() as usize / 8 + 1
}

fn integers(items: &[u64]) -> Data<V> {
    items
        .iter()
        .map(|&n| i64::try_from(n).map_err(|_| "dimensions are too large".to_string()))
        .collect::<Data<_>>()
        .map(V::packed_ints)
}

fn utf8(data: &[u8]) -> Data<String> {
    let text = std::str::from_utf8(data).map_err(|_| "name is not UTF-8")?;
    Ok(text.to_owned())
}

fn until_nul(data: &[u8]) -> &[u8] {
    &data[..data.iter().position(|&b| b == 0).unwrap_or(data.len())]
}

/// Bob Jenkins' lookup3 `hashlittle`, the metadata checksum of HDF5.
fn lookup3(data: &[u8]) -> u32 {
    let start = 0xdead_beef_u32.wrapping_add(data.len() as u32);
    let mut s = [start; 3];
    let mut rest = data;
    let add = |s: &mut [u32; 3], block: &[u8]| {
        for (i, &b) in block.iter().enumerate() {
            s[i / 4] = s[i / 4].wrapping_add(u32::from(b) << (8 * (i % 4)));
        }
    };
    while rest.len() > 12 {
        add(&mut s, &rest[..12]);
        for (i, r) in [4, 6, 8, 16, 19, 4].into_iter().enumerate() {
            let (a, b, c) = (i % 3, (i + 1) % 3, (i + 2) % 3);
            s[a] = s[a].wrapping_sub(s[c]) ^ s[c].rotate_left(r);
            s[c] = s[c].wrapping_add(s[b]);
        }
        rest = &rest[12..];
    }
    if rest.is_empty() {
        return s[2];
    }
    add(&mut s, rest);
    for (i, r) in [14, 11, 25, 16, 4, 14, 24].into_iter().enumerate() {
        let (c, b) = ((i + 2) % 3, (i + 1) % 3);
        s[c] = (s[c] ^ s[b]).wrapping_sub(s[b].rotate_left(r));
    }
    s[2]
}

/// The checksum of the fletcher32 filter over big-endian 16-bit words.
fn fletcher32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (0u32, 0u32);
    for word in data.chunks(2) {
        let word = u32::from(word[0]) << 8 | word.get(1).map_or(0, |&x| u32::from(x));
        a = (a + word) % 65_535;
        b = (b + a) % 65_535;
    }
    // The library folds 65535 to itself and zero only to zero.
    let fold = |x: u32| {
        if x == 0 && data.iter().any(|&b| b != 0) {
            65_535
        } else {
            x
        }
    };
    fold(b) << 16 | fold(a)
}

#[derive(Clone, Copy)]
struct Message<'a> {
    kind: u16,
    flags: u8,
    body: &'a [u8],
}

/// Dimensions stay in 64 bits, so that every target lists the same shapes.
struct Space {
    dims: Vec<u64>,
    /// `None` is an unlimited dimension.
    limits: Vec<Option<u64>>,
}

enum Class {
    Number(Dtype),
    /// Fixed length, with the padding code.
    Text(u8),
    VarText,
    /// Listed with the reason, never read.
    Other(String),
}

struct Type {
    size: usize,
    class: Class,
}

impl Type {
    fn name(&self) -> &'static str {
        let Class::Number(t) = &self.class else {
            return if matches!(self.class, Class::Other(_)) {
                "other"
            } else {
                "text"
            };
        };
        match (t.kind, t.size) {
            (Sample::Int, 1) => "int8",
            (Sample::Int, 2) => "int16",
            (Sample::Int, 4) => "int32",
            (Sample::Int, _) => "int64",
            (Sample::Float, 2) => "float16",
            (Sample::Float, 4) => "float32",
            (Sample::Float, _) => "float64",
            (_, 1) => "uint8",
            (_, 2) => "uint16",
            (_, 4) => "uint32",
            _ => "uint64",
        }
    }
}

enum Layout<'a> {
    Compact(&'a [u8]),
    Contiguous(Option<usize>, Option<usize>),
    Chunked(Chunks),
    Other(String),
}

struct Chunks {
    dims: Vec<u64>,
    element: u64,
    index: Index,
    addr: Option<usize>,
    /// Partial edge chunks are stored without filters.
    raw_edges: bool,
}

#[derive(Clone, Copy)]
enum Index {
    Tree1,
    Single(Option<(usize, u32)>),
    Implicit,
    Fixed,
    Extensible,
    Tree2,
}

struct Filter {
    id: u16,
    client: Vec<usize>,
}

impl Filter {
    fn name(&self) -> String {
        match self.id {
            1 => "deflate",
            2 => "shuffle",
            3 => "fletcher32",
            4 => "szip",
            5 => "nbit",
            6 => "scaleoffset",
            32000 => "lzf",
            32001 => "blosc",
            32004 => "lz4",
            32008 => "bitshuffle",
            32015 => "zstd",
            32026 => "blosc2",
            id => return format!("filter {id}"),
        }
        .into()
    }
}

struct Dataset<'a> {
    space: Space,
    ty: Type,
    layout: Layout<'a>,
    filters: Vec<Filter>,
    fill: Option<&'a [u8]>,
    /// Why the values cannot be read.
    unsupported: Option<String>,
}

/// One stored chunk. Without `filtered` its bytes are the plain elements.
struct Stored {
    addr: usize,
    filtered: Option<(usize, u32)>,
}

enum Target {
    Hard(usize),
    Soft(String),
    External(String),
    Other,
}

struct Heap {
    id_length: usize,
    offset_bytes: usize,
    length_bytes: usize,
    checksummed: bool,
    width: usize,
    start: usize,
    max_direct: usize,
    root: Option<usize>,
    rows: usize,
    huge: Option<usize>,
}

struct Extensible {
    block: Option<usize>,
    filtered: bool,
    entry: usize,
    offset_bytes: usize,
    in_index: usize,
    min_elements: usize,
    /// Data and super block addresses in the index block.
    data_blocks: usize,
    super_blocks: usize,
    /// Super blocks whose data blocks the index block addresses itself.
    direct: usize,
    page: u64,
}

type Values = (Vec<f64>, Vec<i64>, Vec<String>);

struct File<'a> {
    /// From the base address to the end of file address.
    data: &'a [u8],
    version: u8,
    offsets: usize,
    lengths: usize,
    root: usize,
    metadata: usize,
    chunks: usize,
    elements: usize,
    decoded: usize,
    /// Blocks with a checked signature and checksum.
    checked: BTreeSet<(usize, usize)>,
    collections: BTreeMap<usize, BTreeMap<u16, &'a [u8]>>,
}

impl<'a> File<'a> {
    fn open(data: &'a [u8]) -> Data<Self> {
        if data.len() > BYTE_LIMIT {
            return Err("byte limit exceeded".into());
        }
        // A user block of 512 × 2^n bytes may precede the superblock.
        let start = std::iter::once(0)
            .chain((9..usize::BITS - 1).map(|i| 1 << i))
            .take_while(|&at| at < data.len())
            .find(|&at| data[at..].starts_with(b"\x89HDF\r\n\x1a\n"))
            .ok_or("HDF5 signature not found")?;
        let mut file = Self {
            data: &data[start..],
            version: 0,
            offsets: 0,
            lengths: 0,
            root: 0,
            metadata: METADATA_LIMIT,
            chunks: CHUNK_LIMIT,
            elements: ELEMENT_LIMIT,
            decoded: DECODED_LIMIT,
            checked: BTreeSet::new(),
            collections: BTreeMap::new(),
        };
        let mut c = file.cursor(8);
        file.version = c.u8()?;
        if file.version > 3 {
            return Err(format!(
                "superblock version {} is unsupported",
                file.version
            ));
        }
        if file.version < 2 {
            c.take(4)?;
        }
        file.offsets = c.u8()?.into();
        file.lengths = c.u8()?.into();
        if ![2, 4, 8].contains(&file.offsets) || ![2, 4, 8].contains(&file.lengths) {
            return Err("offset or length size is unsupported".into());
        }
        let (base, end, root);
        if file.version < 2 {
            c.take(if file.version == 0 { 9 } else { 13 })?;
            base = file.address(&mut c)?;
            file.address(&mut c)?;
            end = file.address(&mut c)?;
            file.address(&mut c)?;
            c.take(file.offsets)?;
            root = file.address(&mut c)?;
        } else {
            c.take(1)?;
            base = file.address(&mut c)?;
            file.address(&mut c)?;
            end = file.address(&mut c)?;
            root = file.address(&mut c)?;
            file.sealed(0, 16 + 4 * file.offsets, b"\x89HDF")?;
        }
        let end = end
            .and_then(|end| end.checked_sub(base?))
            .ok_or("invalid superblock")?;
        if end > file.data.len() {
            return Err("file is truncated".into());
        }
        file.data = &file.data[..end];
        file.root = root.ok_or("file has no root group")?;
        Ok(file)
    }

    // ------------------------------------------------------- primitives

    fn cursor(&self, pos: usize) -> Cursor<'a> {
        let mut c = Cursor::new(self.data, false);
        c.pos = pos;
        c
    }

    /// `None` is the undefined address.
    fn address(&self, c: &mut Cursor) -> Data<Option<usize>> {
        let raw = c.uint(self.offsets)?;
        if raw == u64::MAX >> (64 - 8 * self.offsets) {
            return Ok(None);
        }
        Ok(Some(clamp(raw)))
    }

    fn present(&self, c: &mut Cursor) -> Data<usize> {
        Ok(self.address(c)?.ok_or("missing address")?)
    }

    fn length(&self, c: &mut Cursor) -> Data<usize> {
        Ok(clamp(c.uint(self.lengths)?))
    }

    fn at(&self, addr: usize, len: usize) -> Data<&'a [u8]> {
        addr.checked_add(len)
            .and_then(|end| self.data.get(addr..end))
            .ok_or_else(|| "address is outside the file".into())
    }

    /// Metadata bytes, counted against the budget of the call.
    fn block(&mut self, addr: usize, len: usize) -> Data<&'a [u8]> {
        charge(&mut self.metadata, len.max(1), "metadata")?;
        self.at(addr, len)
    }

    /// A block with a signature and a final checksum, returned without the
    /// checksum and positioned after the signature.
    fn sealed(&mut self, addr: usize, len: usize, signature: &[u8]) -> Data<Cursor<'a>> {
        let data = self.block(addr, len)?;
        let (body, sum) = data
            .split_last_chunk::<4>()
            .filter(|(body, _)| body.starts_with(signature))
            .ok_or_else(|| invalid(&String::from_utf8_lossy(signature).replace('\u{fffd}', "")))?;
        if lookup3(body) != u32::from_le_bytes(*sum) {
            return Err(format!("checksum mismatch at address {addr}"));
        }
        let mut c = Cursor::new(body, false);
        c.pos = signature.len();
        Ok(c)
    }

    /// `sealed` for a block that many lookups share.
    fn once(&mut self, addr: usize, len: usize, signature: &[u8]) -> Data<Cursor<'a>> {
        if self.checked.contains(&(addr, len)) {
            let mut c = Cursor::new(&self.at(addr, len)?[..len - 4], false);
            c.pos = signature.len();
            return Ok(c);
        }
        let c = self.sealed(addr, len, signature)?;
        self.checked.insert((addr, len));
        Ok(c)
    }

    // --------------------------------------------------- object headers

    fn messages(&mut self, addr: usize) -> Data<Vec<Message<'a>>> {
        let first = self.block(addr, 6)?;
        let second = first.starts_with(b"OHDR");
        let mut ordered = false;
        let mut blocks = Vec::new();
        if second {
            if first[4] != 2 {
                return Err("object header version is unsupported".into());
            }
            let flags = first[5];
            ordered = flags & 4 != 0;
            let mut c = self.cursor(addr + 6);
            c.take(if flags & 0x20 != 0 { 16 } else { 0 })?;
            c.take(if flags & 0x10 != 0 { 4 } else { 0 })?;
            let size = clamp(c.uint(1 << (flags & 3))?);
            let prefix = c.pos - addr;
            let body = self.sealed(addr, total(&[(prefix, 1), (size, 1), (4, 1)])?, b"OHDR")?;
            blocks.push(&body.data[prefix..]);
        } else {
            if first[0] != 1 {
                return Err("invalid object header".into());
            }
            let mut c = self.cursor(addr);
            c.take(8)?;
            let size = c.uint(4)? as usize;
            blocks.push(self.block(total(&[(addr, 1), (16, 1)])?, size)?);
        }
        let prefix = match (second, ordered) {
            (false, _) => 8,
            (true, false) => 4,
            (true, true) => 6,
        };
        let mut out = Vec::new();
        let mut next = 0;
        while let Some(&block) = blocks.get(next) {
            next += 1;
            let mut c = Cursor::new(block, false);
            while block.len() - c.pos >= prefix {
                let kind = c.uint(if second { 1 } else { 2 })? as u16;
                let size = c.uint(2)? as usize;
                let flags = c.u8()?;
                c.take(prefix - if second { 4 } else { 5 })?;
                let body = c.take(size)?;
                if out.len() + blocks.len() > MAX_MESSAGES {
                    return Err("object header has too many messages".into());
                }
                if kind == 0x10 {
                    let mut c = Cursor::new(body, false);
                    let at = self.present(&mut c)?;
                    let len = self.length(&mut c)?;
                    blocks.push(if second {
                        &self.sealed(at, len, b"OCHK")?.data[4..]
                    } else {
                        self.block(at, len)?
                    });
                    continue;
                }
                // Bit 1 is a shared message, which only a datatype supports.
                if flags & 2 != 0 && kind != 0 && kind != 3 {
                    return Err("shared object header messages are unsupported".into());
                }
                if kind > 0x18 && flags & 0x80 != 0 {
                    return Err(format!("object header message {kind} is unsupported"));
                }
                out.push(Message { kind, flags, body });
            }
        }
        Ok(out)
    }

    fn space(&self, body: &[u8]) -> Data<Space> {
        let mut c = Cursor::new(body, false);
        let version = c.u8()?;
        let rank = usize::from(c.u8()?);
        let flags = c.u8()?;
        let class = c.u8()?;
        match version {
            1 => {
                c.take(4)?;
            }
            2 if class < 3 => (),
            _ => return Err("invalid dataspace".into()),
        }
        if rank > MAX_RANK {
            return Err("dataspace rank is too large".into());
        }
        if version == 2 && class == 2 {
            // A null dataspace has no elements.
            return Ok(Space {
                dims: vec![0],
                limits: vec![Some(0)],
            });
        }
        let sizes = |c: &mut Cursor| -> Data<Vec<Option<u64>>> {
            let unlimited = u64::MAX >> (64 - 8 * self.lengths);
            (0..rank)
                .map(|_| Ok(Some(c.uint(self.lengths)?).filter(|&n| n != unlimited)))
                .collect()
        };
        let dims: Option<Vec<_>> = sizes(&mut c)?.into_iter().collect();
        let dims = dims.ok_or("dimension is too large")?;
        let limits = if flags & 1 != 0 {
            sizes(&mut c)?
        } else {
            dims.iter().copied().map(Some).collect()
        };
        if dims
            .iter()
            .zip(&limits)
            .any(|(d, l)| l.is_some_and(|l| *d > l))
        {
            return Err("dimension exceeds its maximum".into());
        }
        Ok(Space { dims, limits })
    }

    fn datatype(&mut self, body: &'a [u8], shared: bool) -> Data<Type> {
        if !shared {
            return parse_type(&mut Cursor::new(body, false), 0);
        }
        let mut c = Cursor::new(body, false);
        let version = c.u8()?;
        let kind = c.u8()?;
        if !(version == 2 || version == 3 && kind == 2) {
            return Err("shared object header messages are unsupported".into());
        }
        let at = self.present(&mut c)?;
        let found = self.messages(at)?.into_iter().find(|m| m.kind == 3);
        match found {
            Some(m) if m.flags & 2 == 0 => parse_type(&mut Cursor::new(m.body, false), 0),
            _ => Err("invalid committed datatype".into()),
        }
    }

    fn layout(&self, body: &'a [u8]) -> Data<Layout<'a>> {
        let mut c = Cursor::new(body, false);
        let version = c.u8()?;
        if version < 3 {
            let rank = usize::from(c.u8()?);
            let class = c.u8()?;
            c.take(5)?;
            if version == 0 || rank == 0 || rank > MAX_RANK + 1 || class > 2 {
                return Err("invalid data layout".into());
            }
            let addr = if class == 0 {
                None
            } else {
                self.address(&mut c)?
            };
            let dims = (0..rank).map(|_| c.uint(4)).collect::<Data<_>>()?;
            return Ok(match class {
                0 => {
                    let size = c.uint(4)? as usize;
                    Layout::Compact(c.take(size)?)
                }
                1 => Layout::Contiguous(addr, None),
                _ => Layout::Chunked(Chunks::new(dims, Index::Tree1, addr, false)?),
            });
        }
        if version > 5 {
            return Ok(Layout::Other(format!(
                "data layout version {version} is unsupported"
            )));
        }
        Ok(match c.u8()? {
            0 => {
                let size = c.uint(2)? as usize;
                Layout::Compact(c.take(size)?)
            }
            1 => Layout::Contiguous(self.address(&mut c)?, Some(self.length(&mut c)?)),
            2 if version == 3 => {
                let rank = usize::from(c.u8()?);
                let addr = self.address(&mut c)?;
                let dims = (0..rank).map(|_| c.uint(4));
                Layout::Chunked(Chunks::new(
                    dims.collect::<Data<_>>()?,
                    Index::Tree1,
                    addr,
                    false,
                )?)
            }
            2 => {
                let flags = c.u8()?;
                let rank = usize::from(c.u8()?);
                let bytes = usize::from(c.u8()?);
                if !(1..=8).contains(&bytes) {
                    return Err("invalid data layout".into());
                }
                let dims = (0..rank).map(|_| c.uint(bytes)).collect::<Data<_>>()?;
                let index = match c.u8()? {
                    1 if flags & 2 != 0 => {
                        let size = self.length(&mut c)?;
                        Index::Single(Some((size, c.uint(4)? as u32)))
                    }
                    1 => Index::Single(None),
                    2 => Index::Implicit,
                    3 => {
                        c.take(1)?;
                        Index::Fixed
                    }
                    4 => {
                        c.take(5)?;
                        Index::Extensible
                    }
                    5 => {
                        c.take(6)?;
                        Index::Tree2
                    }
                    n => return Ok(Layout::Other(format!("chunk index {n} is unsupported"))),
                };
                let addr = self.address(&mut c)?;
                Layout::Chunked(Chunks::new(dims, index, addr, flags & 1 != 0)?)
            }
            3 => Layout::Other("virtual datasets are unsupported".into()),
            _ => return Err("invalid data layout".into()),
        })
    }

    fn dataset(&mut self, messages: &[Message<'a>]) -> Data<Dataset<'a>> {
        let find = |kind| messages.iter().find(|m| m.kind == kind).copied();
        let (Some(space), Some(ty), Some(layout)) = (find(1), find(3), find(8)) else {
            return Err("dataset has no dataspace, datatype or layout".into());
        };
        let space = self.space(space.body)?;
        let ty = self.datatype(ty.body, ty.flags & 2 != 0)?;
        let layout = self.layout(layout.body)?;
        let filters = find(0x0B).map_or(Ok(Vec::new()), |m| parse_filters(m.body))?;
        let fill = match (find(5), find(4)) {
            (Some(m), _) => parse_fill(m.body)?,
            (None, Some(m)) => {
                let mut c = Cursor::new(m.body, false);
                let size = c.uint(4)? as usize;
                Some(c.take(size)?).filter(|v| !v.is_empty())
            }
            _ => None,
        };
        let unsupported = if let Class::Other(why) = &ty.class {
            Some(why.clone())
        } else if let Layout::Other(why) = &layout {
            Some(why.clone())
        } else if find(7).is_some() {
            Some("external data files are unsupported".into())
        } else {
            let filter = filters.iter().find(|f| !(1..=3).contains(&f.id));
            filter.map(|f| format!("{} compression is unsupported", f.name()))
        };
        Ok(Dataset {
            space,
            ty,
            layout,
            filters,
            fill,
            unsupported,
        })
    }

    // ----------------------------------------------------------- groups

    /// Leaf entries (key, child) of a version 1 B-tree.
    fn tree1(&mut self, root: usize, kind: u8, key: usize) -> Data<Vec<(&'a [u8], usize)>> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let mut open = vec![(root, None)];
        while let Some((addr, expected)) = open.pop() {
            if !seen.insert(addr) {
                return Err("B-tree node is used twice".into());
            }
            let head = self.block(addr, 8 + 2 * self.offsets)?;
            if !head.starts_with(b"TREE") || head[4] != kind {
                return Err("invalid B-tree node".into());
            }
            // Levels fall by one, so a cycle cannot continue.
            let level = head[5];
            if expected.is_some_and(|l| l != level) {
                return Err("invalid B-tree level".into());
            }
            let used = usize::from(u16::from_le_bytes([head[6], head[7]]));
            let body = self.block(
                addr + head.len(),
                total(&[(used, key + self.offsets), (key, 1)])?,
            )?;
            let mut c = Cursor::new(body, false);
            let mut entries = Vec::with_capacity(used);
            for _ in 0..used {
                let key = c.take(key)?;
                entries.push((key, self.present(&mut c)?));
            }
            if level == 0 {
                if out.len() + entries.len() > ELEMENT_LIMIT {
                    return Err("B-tree has too many entries".into());
                }
                out.extend(entries);
            } else {
                open.extend(entries.iter().rev().map(|e| (e.1, Some(level - 1))));
            }
        }
        Ok(out)
    }

    /// All records of a version 2 B-tree, in order, with their type.
    fn tree2(&mut self, addr: usize, kinds: &[u8]) -> Data<(u8, Vec<&'a [u8]>)> {
        let mut c = self.sealed(addr, 22 + self.offsets + self.lengths, b"BTHD")?;
        let version = c.u8()?;
        let kind = c.u8()?;
        let node = c.uint(4)? as usize;
        let size = c.uint(2)? as usize;
        let depth = c.uint(2)? as usize;
        c.take(2)?;
        let root = self.address(&mut c)?;
        let count = c.uint(2)? as usize;
        let all = self.length(&mut c)?;
        if version != 0 || !kinds.contains(&kind) || size < 7 || depth > MAX_DEPTH {
            return Err("invalid B-tree header".into());
        }
        if all > ELEMENT_LIMIT {
            return Err("B-tree has too many entries".into());
        }
        let mut out = Vec::new();
        let miscounted = || Err("B-tree has the wrong number of records".into());
        let Some(root) = root else {
            return if all == 0 {
                Ok((kind, out))
            } else {
                miscounted()
            };
        };
        // Capacity of the nodes of each level, which fixes the pointer sizes.
        let space = node.checked_sub(10).ok_or("invalid B-tree header")?;
        let leaf = (space / size) as u64;
        let mut below = vec![0];
        let mut capacity = leaf;
        for _ in 0..depth {
            let pointer = self.offsets + width(leaf) + below[below.len() - 1];
            let records = (space.saturating_sub(pointer) / (size + pointer)) as u64;
            capacity = sum(&[(capacity, records + 1), (records, 1)])?;
            below.push(width(capacity));
        }
        // The stack holds nodes and the records between them.
        enum Step<'a> {
            Node(usize, usize, usize),
            Record(&'a [u8]),
        }
        let mut seen = BTreeSet::new();
        let mut open = vec![Step::Node(root, count, depth)];
        while let Some(step) = open.pop() {
            let (at, count, level) = match step {
                Step::Record(r) => {
                    out.push(r);
                    continue;
                }
                Step::Node(at, count, level) => (at, count, level),
            };
            if !seen.insert(at) {
                return Err("B-tree node is used twice".into());
            }
            let (pointer, signature) = if level == 0 {
                (0, b"BTLF")
            } else {
                (self.offsets + width(leaf) + below[level - 1], b"BTIN")
            };
            // An inner node has one pointer more than records.
            let len = total(&[(10, 1), (count, size + pointer), (pointer, 1)])?;
            let mut c = self.sealed(at, len, signature)?;
            if c.u8()? != 0 || c.u8()? != kind {
                return Err("invalid B-tree node".into());
            }
            let records: Vec<_> = (0..count).map(|_| c.take(size)).collect::<Data<_>>()?;
            if out.len() + open.len() + count > ELEMENT_LIMIT {
                return Err("B-tree has too many entries".into());
            }
            if level == 0 {
                out.extend(records);
                continue;
            }
            let mut steps = Vec::with_capacity(2 * count + 1);
            for i in 0..=count {
                let child = self.present(&mut c)?;
                let n = clamp(c.uint(width(leaf))?);
                c.take(below[level - 1])?;
                steps.push(Step::Node(child, n, level - 1));
                if let Some(r) = records.get(i) {
                    steps.push(Step::Record(r));
                }
            }
            open.extend(steps.into_iter().rev());
        }
        if out.len() != all {
            return miscounted();
        }
        Ok((kind, out))
    }

    fn heap(&mut self, addr: usize) -> Data<Heap> {
        if self.block(addr, 9)?[7..] != [0, 0] {
            return Err("filtered fractal heaps are unsupported".into());
        }
        let len = 26 + 3 * self.offsets + 12 * self.lengths;
        let mut c = self.sealed(addr, len, b"FRHP")?;
        if c.u8()? != 0 {
            return Err("invalid fractal heap".into());
        }
        let id_length = c.uint(2)? as usize;
        c.take(2)?;
        let checksummed = c.u8()? & 2 != 0;
        let max_object = c.uint(4)? as usize;
        c.take(self.lengths)?;
        let huge = self.address(&mut c)?;
        c.take(9 * self.lengths + self.offsets)?;
        let columns = c.uint(2)? as usize;
        let start = self.length(&mut c)?;
        let max_direct = self.length(&mut c)?;
        let bits = c.uint(2)? as usize;
        c.take(2)?;
        let root = self.address(&mut c)?;
        let rows = c.uint(2)? as usize;
        if !columns.is_power_of_two()
            || !start.is_power_of_two()
            || !max_direct.is_power_of_two()
            || max_direct < start
            || !(1..=64).contains(&bits)
            || rows > 64
        {
            return Err("invalid fractal heap".into());
        }
        Ok(Heap {
            id_length,
            offset_bytes: bits.div_ceil(8),
            length_bytes: width(max_direct as u64).min(width(max_object as u64)),
            checksummed,
            width: columns,
            start,
            max_direct,
            root,
            rows,
            huge,
        })
    }

    fn heap_object(&mut self, h: &Heap, id: &'a [u8]) -> Data<&'a [u8]> {
        let id = id.get(..h.id_length).filter(|id| id.len() > 1);
        let id = id.ok_or("invalid heap object")?;
        let mut c = Cursor::new(id, false);
        match c.u8()? >> 4 {
            0 => {
                let offset = clamp(c.uint(h.offset_bytes)?);
                let len = clamp(c.uint(h.length_bytes)?);
                self.managed(h, offset, len)
            }
            1 if h.id_length > self.offsets + self.lengths => {
                let at = self.present(&mut c)?;
                let len = self.length(&mut c)?;
                self.block(at, len)
            }
            1 => {
                let key = c.uint((h.id_length - 1).min(self.lengths))?;
                let tree = h.huge.ok_or("invalid heap object")?;
                for record in self.tree2(tree, &[1])?.1 {
                    let mut c = Cursor::new(record, false);
                    let at = self.present(&mut c)?;
                    let len = self.length(&mut c)?;
                    if c.uint(self.lengths)? == key {
                        return self.block(at, len);
                    }
                }
                Err("invalid heap object".into())
            }
            2 => {
                // Short IDs hold the length in the first byte.
                let extended = h.id_length > 17;
                let mut len = usize::from(id[0] & 15);
                if extended {
                    len = len << 8 | usize::from(c.u8()?);
                }
                c.take(len + 1)
            }
            _ => Err("invalid heap object".into()),
        }
    }

    /// Find the direct block of a managed object in the doubling table.
    fn managed(&mut self, h: &Heap, offset: usize, len: usize) -> Data<&'a [u8]> {
        let mut at = h.root.ok_or("invalid heap object")?;
        let mut rows = h.rows;
        let mut offset = offset;
        // The root is a direct block of the starting size without rows.
        let mut size = h.start;
        let first_row = h.start.checked_mul(h.width).ok_or("invalid fractal heap")?;
        let direct_rows = (h.max_direct / h.start).ilog2() as usize + 2;
        let prefix = 5 + self.offsets + h.offset_bytes;
        while rows > 0 {
            let direct = rows.min(direct_rows) * h.width;
            let indirect = rows.saturating_sub(direct_rows) * h.width;
            let len = total(&[(prefix, 1), (direct + indirect, self.offsets), (4, 1)])?;
            let mut c = self.once(at, len, b"FHIB")?;
            let (row, inner) = if offset < first_row {
                size = h.start;
                (0, offset)
            } else {
                let high = offset.ilog2();
                let row = (high - first_row.ilog2()) as usize + 1;
                size = (1usize << high) / h.width;
                (row, offset - (1 << high))
            };
            if row >= rows {
                return Err("invalid heap object".into());
            }
            c.pos = prefix + (row * h.width + inner / size) * self.offsets;
            at = self.present(&mut c)?;
            offset = inner % size;
            rows = if row < direct_rows {
                0
            } else {
                // Each level is smaller than the one above it.
                (size / first_row)
                    .checked_ilog2()
                    .map_or(0, |n| n as usize + 1)
            };
            if row >= direct_rows && rows == 0 {
                return Err("invalid fractal heap".into());
            }
        }
        self.direct_block(h, at, size, prefix)?;
        let end = offset.checked_add(len).filter(|&e| e <= size);
        if offset < prefix || end.is_none() {
            return Err("invalid heap object".into());
        }
        self.block(at + offset, len)
    }

    fn direct_block(&mut self, h: &Heap, at: usize, size: usize, prefix: usize) -> Data<()> {
        if self.checked.contains(&(at, size)) {
            return Ok(());
        }
        let block = self.block(at, size)?;
        if !block.starts_with(b"FHDB") {
            return Err("invalid FHDB".into());
        }
        if h.checksummed {
            // The checksum covers the block with its own field cleared.
            let mut copy = block.to_vec();
            let field = copy.get_mut(prefix..prefix + 4).ok_or("invalid FHDB")?;
            let sum = u32::from_le_bytes([field[0], field[1], field[2], field[3]]);
            field.fill(0);
            if lookup3(&copy) != sum {
                return Err(format!("checksum mismatch at address {at}"));
            }
        }
        self.checked.insert((at, size));
        Ok(())
    }

    /// The links of a group, sorted by name.
    fn links(&mut self, messages: &[Message<'a>]) -> Data<Vec<(String, Target)>> {
        let mut out = Vec::new();
        for m in messages {
            let mut c = Cursor::new(m.body, false);
            match m.kind {
                0x06 => out.push(self.link(m.body)?),
                0x02 => {
                    if c.u8()? != 0 {
                        return Err("invalid link information".into());
                    }
                    let flags = c.u8()?;
                    c.take(if flags & 1 != 0 { 8 } else { 0 })?;
                    let heap = self.address(&mut c)?;
                    let index = self.address(&mut c)?;
                    let (Some(heap), Some(index)) = (heap, index) else {
                        continue;
                    };
                    let heap = self.heap(heap)?;
                    let records = self.tree2(index, &[5])?.1;
                    limit_links(records.len())?;
                    for r in records {
                        // A record is a hash and the heap ID.
                        let body = self.heap_object(&heap, &r[4..])?;
                        out.push(self.link(body)?);
                    }
                }
                0x11 => {
                    let tree = self.present(&mut c)?;
                    let heap = self.present(&mut c)?;
                    self.symbols(tree, heap, &mut out)?;
                }
                _ => (),
            }
            limit_links(out.len())?;
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        if let Some(two) = out.windows(2).find(|two| two[0].0 == two[1].0) {
            return Err(format!("group has two links named {}", two[0].0));
        }
        Ok(out)
    }

    fn symbols(&mut self, tree: usize, heap: usize, out: &mut Vec<(String, Target)>) -> Data<()> {
        let head = self.block(heap, 8 + 2 * self.lengths + self.offsets)?;
        if !head.starts_with(b"HEAP\0") {
            return Err("invalid local heap".into());
        }
        let mut c = Cursor::new(head, false);
        c.take(8)?;
        let size = self.length(&mut c)?;
        c.take(self.lengths)?;
        let at = self.present(&mut c)?;
        let names = self.block(at, size)?;
        let text = |at: usize| -> Data<String> {
            utf8(until_nul(names.get(at..).ok_or("invalid local heap")?))
        };
        for (_, node) in self.tree1(tree, 0, self.lengths)? {
            let head = self.block(node, 8)?;
            if !head.starts_with(b"SNOD") {
                return Err("invalid symbol table node".into());
            }
            let count = usize::from(u16::from_le_bytes([head[6], head[7]]));
            let body = self.block(node + 8, count * (2 * self.offsets + 24))?;
            let mut c = Cursor::new(body, false);
            limit_links(out.len() + count)?;
            for _ in 0..count {
                let name = text(clamp(c.uint(self.offsets)?))?;
                charge(&mut self.decoded, name.len(), "name")?;
                let at = self.address(&mut c)?;
                let cache = c.uint(4)?;
                c.take(4)?;
                let link = c.uint(4)? as usize;
                c.take(12)?;
                out.push((
                    name,
                    match at {
                        _ if cache == 2 => {
                            let target = text(link)?;
                            charge(&mut self.decoded, target.len(), "name")?;
                            Target::Soft(target)
                        }
                        Some(at) => Target::Hard(at),
                        None => return Err("invalid symbol table entry".into()),
                    },
                ));
            }
        }
        Ok(())
    }

    fn link(&self, body: &[u8]) -> Data<(String, Target)> {
        let mut c = Cursor::new(body, false);
        if c.u8()? != 1 {
            return Err("invalid link".into());
        }
        let flags = c.u8()?;
        let kind = if flags & 8 != 0 { c.u8()? } else { 0 };
        c.take(if flags & 4 != 0 { 8 } else { 0 })?;
        c.take(if flags & 16 != 0 { 1 } else { 0 })?;
        let len = clamp(c.uint(1 << (flags & 3))?);
        let name = utf8(c.take(len)?)?;
        let target = match kind {
            0 => Target::Hard(self.present(&mut c)?),
            1 => {
                let len = c.uint(2)? as usize;
                Target::Soft(utf8(c.take(len)?)?)
            }
            64 => {
                let len = c.uint(2)? as usize;
                let data = c.take(len)?;
                let mut parts = data.get(1..).unwrap_or(&[]).split(|&b| b == 0);
                let file = utf8(parts.next().unwrap_or(&[]))?;
                Target::External(file + ":" + &utf8(parts.next().unwrap_or(&[]))?)
            }
            _ => Target::Other,
        };
        Ok((name, target))
    }

    // ------------------------------------------------------- attributes

    fn attributes(&mut self, messages: &[Message<'a>]) -> Data<V> {
        let mut bodies = Vec::new();
        for m in messages {
            if m.kind == 0x0C {
                bodies.push(m.body);
            }
            if m.kind != 0x15 {
                continue;
            }
            let mut c = Cursor::new(m.body, false);
            if c.u8()? != 0 {
                return Err("invalid attribute information".into());
            }
            let flags = c.u8()?;
            c.take(if flags & 1 != 0 { 2 } else { 0 })?;
            let heap = self.address(&mut c)?;
            let index = self.address(&mut c)?;
            let (Some(heap), Some(index)) = (heap, index) else {
                continue;
            };
            let heap = self.heap(heap)?;
            for r in self.tree2(index, &[8])?.1 {
                // A record is the heap ID, message flags, order and hash.
                if *r.get(8).ok_or("invalid attribute index")? & 2 != 0 {
                    return Err("shared object header messages are unsupported".into());
                }
                bodies.push(self.heap_object(&heap, r)?);
            }
        }
        let mut out = Vec::with_capacity(bodies.len());
        for body in bodies {
            out.push(self.attribute(body)?);
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        list(out.into_iter().map(|a| a.1).collect())
    }

    /// The name, and (name, type, shape, values, integers, texts, reason).
    fn attribute(&mut self, body: &'a [u8]) -> Data<(String, V)> {
        let mut c = Cursor::new(body, false);
        let version = c.u8()?;
        let flags = c.u8()?;
        if !(1..=3).contains(&version) {
            return Err("invalid attribute".into());
        }
        let flags = if version == 1 { 0 } else { flags };
        if flags & 2 != 0 {
            return Err("shared object header messages are unsupported".into());
        }
        let sizes = [c.uint(2)?, c.uint(2)?, c.uint(2)?].map(|n| n as usize);
        c.take(if version == 3 { 1 } else { 0 })?;
        let mut part = |n: usize| -> Data<&'a [u8]> {
            let s = c.take(n)?;
            c.take(if version == 1 {
                n.next_multiple_of(8) - n
            } else {
                0
            })?;
            Ok(s)
        };
        let name = utf8(until_nul(part(sizes[0])?))?;
        let ty = part(sizes[1])?;
        let space = part(sizes[2])?;
        let ty = self.datatype(ty, flags & 1 != 0)?;
        let space = self.space(space)?;
        let mut why = String::new();
        let mut values = Values::default();
        if let Class::Other(reason) = &ty.class {
            why.clone_from(reason);
        } else {
            let count = clamp(product(&space.dims)?);
            charge(&mut self.elements, count, "element")?;
            let size = total(&[(count, ty.size)])?;
            charge(&mut self.decoded, size, "decoded size")?;
            match self.values(&ty, c.take(size)?)? {
                Ok(v) => values = v,
                Err(reason) => why = reason,
            }
        }
        let value = tuple(vec![
            string(name.clone()),
            string(ty.name().into()),
            integers(&space.dims)?,
            V::packed_floats(values.0),
            V::packed_ints(values.1),
            strings_value(values.2)?,
            string(why),
        ])?;
        Ok((name, value))
    }

    // ----------------------------------------------------------- values

    /// Elements in file order. The inner error is a stored value that Shiki
    /// cannot represent.
    fn values(&mut self, ty: &Type, raw: &[u8]) -> Data<Result<Values, String>> {
        let mut texts: Vec<&[u8]> = Vec::new();
        match &ty.class {
            Class::Number(t) => {
                let floats = t.unpack_floats(raw)?;
                if t.kind == Sample::Float {
                    return Ok(Ok((floats, Vec::new(), Vec::new())));
                }
                return Ok(t.unpack_ints(raw).map(|ints| (floats, ints, Vec::new())));
            }
            Class::Text(padding) => {
                for s in raw.chunks_exact(ty.size) {
                    texts.push(match padding {
                        0 => until_nul(s),
                        pad => {
                            let pad = if *pad == 1 { 0 } else { b' ' };
                            let end = s.iter().rposition(|&b| b != pad).map_or(0, |i| i + 1);
                            &s[..end]
                        }
                    });
                }
            }
            Class::VarText => {
                for s in raw.chunks_exact(ty.size) {
                    let mut c = Cursor::new(s, false);
                    let len = c.uint(4)? as usize;
                    let at = self.address(&mut c)?;
                    let index = c.uint(4)?;
                    if len == 0 {
                        texts.push(&[]);
                        continue;
                    }
                    let at = at.filter(|&at| at != 0);
                    let at = at.ok_or("invalid global heap address")?;
                    let index = u16::try_from(index).map_err(|_| "invalid global heap object")?;
                    charge(&mut self.decoded, len, "decoded size")?;
                    let object = self.collection(at)?.get(&index).copied();
                    let text = object.and_then(|o| o.get(..len));
                    texts.push(until_nul(text.ok_or("invalid global heap object")?));
                }
            }
            Class::Other(why) => return Ok(Err(why.clone())),
        }
        let texts: Result<Vec<_>, _> = texts.into_iter().map(std::str::from_utf8).collect();
        Ok(texts
            .map(|t| {
                let texts = t.into_iter().map(str::to_owned).collect();
                (Vec::new(), Vec::new(), texts)
            })
            .map_err(|_| "text is not UTF-8".into()))
    }

    fn collection(&mut self, at: usize) -> Data<&BTreeMap<u16, &'a [u8]>> {
        if !self.collections.contains_key(&at) {
            let head = self.block(at, 8 + self.lengths)?;
            if !head.starts_with(b"GCOL\x01") {
                return Err("invalid global heap".into());
            }
            let mut c = Cursor::new(head, false);
            c.take(8)?;
            let size = self.length(&mut c)?;
            let body = self.block(at, size)?;
            let mut c = Cursor::new(body, false);
            c.take(8 + self.lengths)?;
            let mut objects = BTreeMap::new();
            while body.len() - c.pos >= 8 + self.lengths {
                let index = c.uint(2)? as u16;
                c.take(6)?;
                let len = self.length(&mut c)?;
                // Index zero is the free space at the end.
                if index == 0 {
                    break;
                }
                objects.insert(index, c.take(len)?);
                let pad = len.next_multiple_of(8) - len;
                c.take(pad.min(body.len() - c.pos))?;
            }
            self.collections.insert(at, objects);
        }
        Ok(&self.collections[&at])
    }

    fn read(&mut self, d: &Dataset<'a>) -> Data<Vec<u8>> {
        let count = clamp(product(&d.space.dims)?);
        charge(&mut self.elements, count, "element")?;
        let size = total(&[(count, d.ty.size)])?;
        charge(&mut self.decoded, size, "decoded size")?;
        if count == 0 {
            return Ok(Vec::new());
        }
        match &d.layout {
            Layout::Compact(data) => Ok(data.get(..size).ok_or("dataset is truncated")?.to_vec()),
            Layout::Contiguous(Some(at), stored) => {
                if stored.is_some_and(|n| n < size) {
                    return Err("dataset is truncated".into());
                }
                Ok(self.at(*at, size)?.to_vec())
            }
            Layout::Contiguous(None, _) => d.filled(size),
            Layout::Chunked(chunks) => {
                let mut out = d.filled(size)?;
                self.chunked(d, chunks, &mut out)?;
                Ok(out)
            }
            Layout::Other(why) => Err(why.clone()),
        }
    }

    // ----------------------------------------------------------- chunks

    fn chunked(&mut self, d: &Dataset<'a>, k: &Chunks, out: &mut [u8]) -> Data<()> {
        let rank = d.space.dims.len();
        if k.dims.len() != rank || k.element != d.ty.size as u64 {
            return Err("invalid chunk dimensions".into());
        }
        let bytes = total(&[(product(&k.dims)?, k.element)])?;
        if bytes > DECODED_LIMIT {
            return Err("decoded size limit exceeded".into());
        }
        let Some(root) = k.addr else {
            return Ok(());
        };
        // Both products are within the limits, so each factor fits.
        let fit = |dims: &[u64]| dims.iter().map(|&n| clamp(n)).collect();
        let mut plan = Plan {
            d,
            dims: fit(&d.space.dims),
            chunk: fit(&k.dims),
            raw_edges: k.raw_edges,
            bytes,
            out,
        };
        // Both trees hold their chunks in order, and each chunk once.
        let mut last = Vec::new();
        let mut ordered = |at: &[u64]| {
            if at <= &last[..] {
                return Err("chunks are out of order".to_string());
            }
            last = at.to_vec();
            Ok(())
        };
        match k.index {
            Index::Tree1 => {
                for (key, addr) in self.tree1(root, 1, 16 + 8 * rank)? {
                    let mut c = Cursor::new(key, false);
                    let size = c.uint(4)? as usize;
                    let mask = c.uint(4)? as u32;
                    let mut at = Vec::with_capacity(rank);
                    for &n in &k.dims {
                        let offset = c.uint(8)?;
                        if offset % n != 0 {
                            return Err("invalid chunk offset".into());
                        }
                        at.push(offset / n);
                    }
                    ordered(&at)?;
                    let filtered = Some((size, mask));
                    self.place(&mut plan, &at, &Stored { addr, filtered })?;
                }
            }
            Index::Tree2 => {
                let (kind, records) = self.tree2(root, &[10, 11])?;
                for r in records {
                    let entry = r.len().checked_sub(8 * rank);
                    let entry = entry.ok_or("invalid chunk record")?;
                    let stored = self.entry(&r[..entry], kind == 11)?;
                    let mut c = Cursor::new(&r[entry..], false);
                    let at = (0..rank).map(|_| c.uint(8)).collect::<Data<Vec<_>>>()?;
                    ordered(&at)?;
                    if let Some(stored) = stored {
                        self.place(&mut plan, &at, &stored)?;
                    }
                }
            }
            Index::Single(filtered) => {
                let stored = Stored {
                    addr: root,
                    filtered,
                };
                self.place(&mut plan, &vec![0; rank], &stored)?;
            }
            Index::Implicit => {
                let grid = d.space.grid(k, None)?;
                self.each_chunk(&mut plan, &grid, |_, i| {
                    let addr = total(&[(root as u64, 1), (i, bytes as u64)])?;
                    let filtered = None;
                    Ok(Some(Stored { addr, filtered }))
                })?;
            }
            Index::Fixed => {
                let grid = d.space.grid(k, None)?;
                let mut c = self.sealed(root, 12 + self.offsets + self.lengths, b"FAHD")?;
                let version = c.u8()?;
                let filtered = c.u8()? == 1;
                let entry = usize::from(c.u8()?);
                let bits = c.u8()?;
                let count = c.uint(self.lengths)?;
                let block = self.address(&mut c)?;
                if version != 0 || bits > 30 {
                    return Err("invalid fixed array".into());
                }
                let Some(block) = block else {
                    return Ok(());
                };
                self.each_chunk(&mut plan, &grid, |file, i| {
                    let found = file.fixed(block, entry, 1 << bits, count, i)?;
                    found.map_or(Ok(None), |e| file.entry(e, filtered))
                })?;
            }
            Index::Extensible => {
                let mut unlimited = d.space.limits.iter().enumerate();
                let axis = unlimited.find(|(_, l)| l.is_none()).map(|(i, _)| i);
                let axis = axis.ok_or("invalid extensible array")?;
                let grid = d.space.grid(k, Some(axis))?;
                let array = self.extensible(root)?;
                self.each_chunk(&mut plan, &grid, |file, i| {
                    let found = file.element(&array, i)?;
                    found.map_or(Ok(None), |e| file.entry(e, array.filtered))
                })?;
            }
        }
        Ok(())
    }

    /// Place every chunk of the current extent, found by its linear index.
    fn each_chunk(
        &mut self,
        plan: &mut Plan<'_, 'a>,
        strides: &[u64],
        find: impl Fn(&mut Self, u64) -> Data<Option<Stored>>,
    ) -> Data<()> {
        let sides = plan.dims.iter().zip(&plan.chunk);
        let counts: Vec<_> = sides.map(|(d, c)| d.div_ceil(*c)).collect();
        let mut at = vec![0; counts.len()];
        loop {
            let place: Vec<_> = at.iter().map(|&i| i as u64).collect();
            let terms: Vec<_> = place.iter().copied().zip(strides.iter().copied()).collect();
            if let Some(stored) = find(self, sum(&terms)?)? {
                self.place(plan, &place, &stored)?;
            }
            if !advance(&mut at, &counts) {
                return Ok(());
            }
        }
    }

    /// An address, and for filtered chunks the stored size and filter mask.
    fn entry(&self, e: &[u8], filtered: bool) -> Data<Option<Stored>> {
        let mut c = Cursor::new(e, false);
        let addr = self.address(&mut c)?;
        let filtered = if filtered {
            let bytes = e.len().checked_sub(self.offsets + 4);
            let bytes = bytes.filter(|n| (1..=8).contains(n));
            let size = clamp(c.uint(bytes.ok_or("invalid chunk record")?)?);
            Some((size, c.uint(4)? as u32))
        } else {
            None
        };
        Ok(addr.map(|addr| Stored { addr, filtered }))
    }

    /// Element `i` of a fixed array with `count` elements. Sizes are 64-bit
    /// sums, since a page alone may exceed a 32-bit address space.
    fn fixed(
        &mut self,
        block: usize,
        entry: usize,
        page: u64,
        count: u64,
        i: u64,
    ) -> Data<Option<&'a [u8]>> {
        if i >= count {
            return Err("invalid fixed array".into());
        }
        let prefix = 6 + self.offsets;
        let size = entry as u64;
        if count <= page {
            let len = total(&[(prefix as u64, 1), (count, size), (4, 1)])?;
            let mut c = self.once(block, len, b"FADB")?;
            c.pos = prefix + clamp(i) * entry;
            return c.take(entry).map(Some);
        }
        let bitmap = count.div_ceil(page).div_ceil(8);
        let head = total(&[(prefix as u64, 1), (bitmap, 1), (4, 1)])?;
        let c = self.once(block, head, b"FADB")?;
        let n = i / page;
        if c.data[prefix + clamp(n / 8)] & (0x80 >> (n % 8)) == 0 {
            return Ok(None);
        }
        let full = sum(&[(page, size), (4, 1)])?;
        let at = total(&[(block as u64, 1), (head as u64, 1), (n, full)])?;
        let len = total(&[(page.min(count - n * page), size), (4, 1)])?;
        let mut c = self.once(at, len, b"")?;
        c.pos = clamp(i % page) * entry;
        c.take(entry).map(Some)
    }

    fn extensible(&mut self, addr: usize) -> Data<Extensible> {
        let mut c = self.sealed(addr, 16 + 6 * self.lengths + self.offsets, b"EAHD")?;
        let version = c.u8()?;
        let filtered = c.u8()? == 1;
        let entry = usize::from(c.u8()?);
        let bits = usize::from(c.u8()?);
        let in_index = usize::from(c.u8()?);
        let min_elements = usize::from(c.u8()?);
        let min_pointers = usize::from(c.u8()?);
        let page_bits = c.u8()?;
        c.take(6 * self.lengths)?;
        let block = self.address(&mut c)?;
        let bad = || "invalid extensible array".to_string();
        if version != 0
            || !(1..=64).contains(&bits)
            || !min_elements.is_power_of_two()
            || !min_pointers.is_power_of_two()
            || page_bits > 30
        {
            return Err(bad());
        }
        let direct = 2 * min_pointers.ilog2() as usize;
        let supers = (1 + bits).checked_sub(min_elements.ilog2() as usize);
        Ok(Extensible {
            block,
            filtered,
            entry,
            offset_bytes: bits.div_ceil(8),
            in_index,
            min_elements,
            data_blocks: 2 * (min_pointers - 1),
            super_blocks: supers.and_then(|n| n.checked_sub(direct)).ok_or_else(bad)?,
            direct,
            page: 1 << page_bits,
        })
    }

    /// Element `i` of an extensible array. A header may declare blocks of
    /// more than 2^32 elements, so counts and sizes are 64-bit. A product of
    /// two of them is checked, and a position follows a check of its block.
    fn element(&mut self, a: &Extensible, i: u64) -> Data<Option<&'a [u8]>> {
        let Some(index) = a.block else {
            return Ok(None);
        };
        let bad = || "invalid extensible array".to_string();
        let (entry, offsets) = (a.entry as u64, self.offsets as u64);
        // Each count of the index block comes from one byte.
        let prefix = 6 + self.offsets;
        let blocks = prefix + a.in_index * a.entry;
        let len = blocks + (a.data_blocks + a.super_blocks) * self.offsets + 4;
        let mut c = self.once(index, len, b"EAIB")?;
        let Some(i) = i.checked_sub(a.in_index as u64) else {
            c.pos = prefix + clamp(i) * a.entry;
            return c.take(a.entry).map(Some);
        };
        // Super block s has 2^(s/2) data blocks and min × 2^s elements.
        let min = a.min_elements as u64;
        let s = (i / min).checked_add(1).ok_or_else(bad)?.ilog2() as usize;
        if s >= a.direct + a.super_blocks {
            return Err(bad());
        }
        let i = i - min * ((1 << s) - 1);
        let elements = min << s.div_ceil(2);
        let block = i / elements;
        let i = i % elements;
        let pages = elements / a.page;
        let prefix = prefix + a.offset_bytes;
        if s < a.direct {
            let before: usize = (0..s).map(|s| 1 << (s / 2)).sum();
            c.pos = blocks + (before + clamp(block)) * self.offsets;
        } else {
            c.pos = blocks + (a.data_blocks + s - a.direct) * self.offsets;
            let Some(at) = self.address(&mut c)? else {
                return Ok(None);
            };
            let count = 1u64 << (s / 2);
            let bitmaps = if pages > 1 {
                sum(&[(count, pages.div_ceil(8))])?
            } else {
                0
            };
            let sizes = [(prefix as u64, 1), (bitmaps, 1), (count, offsets), (4, 1)];
            c = self.once(at, total(&sizes)?, b"EASB")?;
            if pages > 1 {
                let page = sum(&[(block, pages), (i / a.page, 1)])?;
                if c.data[prefix + clamp(page / 8)] & (0x80 >> (page % 8)) == 0 {
                    return Ok(None);
                }
            }
            c.pos = prefix + clamp(bitmaps) + clamp(block) * self.offsets;
        }
        let Some(data) = self.address(&mut c)? else {
            return Ok(None);
        };
        if pages <= 1 {
            let len = total(&[(prefix as u64, 1), (elements, entry), (4, 1)])?;
            let mut c = self.once(data, len, b"EADB")?;
            c.pos = prefix + clamp(i) * a.entry;
            return c.take(a.entry).map(Some);
        }
        self.once(data, prefix + 4, b"EADB")?;
        let len = sum(&[(a.page, entry), (4, 1)])?;
        let at = [(data as u64, 1), (prefix as u64 + 4, 1), (i / a.page, len)];
        let mut c = self.once(total(&at)?, clamp(len), b"")?;
        c.pos = clamp(i % a.page) * a.entry;
        c.take(a.entry).map(Some)
    }

    /// Undo the filters of one chunk and copy the part inside the extent.
    fn place(&mut self, p: &mut Plan<'_, 'a>, at: &[u64], stored: &Stored) -> Data<()> {
        let dims = &p.dims;
        let mut start = Vec::with_capacity(at.len());
        let mut extent = Vec::with_capacity(at.len());
        for ((&i, &n), &d) in at.iter().zip(&p.chunk).zip(dims) {
            // Chunks outside the extent remain after a dataset shrinks.
            let Some(first) = clamp(i).checked_mul(n).filter(|&s| s < d) else {
                return Ok(());
            };
            start.push(first);
            extent.push(n.min(d - first));
        }
        let (size, mask) = stored.filtered.unwrap_or((p.bytes, u32::MAX));
        charge(&mut self.chunks, size, "chunk size")?;
        charge(&mut self.chunks, p.bytes, "chunk size")?;
        let mut data = std::borrow::Cow::Borrowed(self.at(stored.addr, size)?);
        let edge = p.raw_edges && extent != p.chunk;
        for (i, f) in p.d.filters.iter().enumerate().rev() {
            if edge || mask >> i & 1 != 0 {
                continue;
            }
            match f.id {
                // Checksums of earlier filters follow the elements, so the
                // data may exceed the limit here, but not at the end.
                1 => {
                    let sums = p.d.filters[..i].iter().filter(|f| f.id == 3).count();
                    data = inflate_to(&data, Codec::Zlib, p.bytes + 4 * sums)?.into();
                }
                2 => {
                    let size = f.client.first().copied().unwrap_or(p.d.ty.size);
                    data = unshuffle(&data, size).into();
                }
                3 => {
                    let split = data.split_last_chunk::<4>();
                    let (body, sum) = split.ok_or("invalid chunk checksum")?;
                    if fletcher32(body) != u32::from_le_bytes(*sum) {
                        return Err(format!(
                            "chunk checksum mismatch at address {}",
                            stored.addr
                        ));
                    }
                    data = body.to_vec().into();
                }
                _ => return Err(format!("{} compression is unsupported", f.name())),
            }
        }
        if data.len() != p.bytes {
            return Err("chunk has the wrong size".into());
        }
        // Copy runs along the last dimension.
        let rank = dims.len();
        let element = p.d.ty.size;
        let run = extent[rank - 1] * element;
        let mut row = vec![0; rank - 1];
        loop {
            let (mut from, mut to) = (0, 0);
            for i in 0..rank {
                let inner = row.get(i).copied().unwrap_or(0);
                from = from * p.chunk[i] + inner;
                to = to * dims[i] + start[i] + inner;
            }
            let (from, to) = (from * element, to * element);
            p.out[to..to + run].copy_from_slice(&data[from..from + run]);
            if !advance(&mut row, &extent[..rank - 1]) {
                return Ok(());
            }
        }
    }

    // ---------------------------------------------------------- objects

    fn walk(
        &mut self,
        addr: usize,
        path: &str,
        parents: &mut Vec<usize>,
        out: &mut Vec<V>,
    ) -> Data<()> {
        if parents.contains(&addr) {
            return Err(format!("group {path} links back to one of its parents"));
        }
        // The parents of an object are as many as the parts of its path.
        if parents.len() > MAX_DEPTH {
            return Err("groups are nested too deeply".into());
        }
        let messages = self.messages(addr)?;
        let node = self
            .node(path, &messages)
            .map_err(|e| format!("HDF5 {path}: {e}"))?;
        self.emit(path, node, out)?;
        if !is_group(&messages) {
            return Ok(());
        }
        parents.push(addr);
        for (name, target) in self.links(&messages)? {
            let path = format!("{}/{name}", path.trim_end_matches('/'));
            let (kind, detail) = match target {
                Target::Hard(at) => {
                    self.walk(at, &path, parents, out)?;
                    continue;
                }
                Target::Soft(to) => ("soft", to),
                Target::External(to) => ("external", to),
                Target::Other => ("user", String::new()),
            };
            let node = plain_node(&path, kind, detail, list(Vec::new())?)?;
            self.emit(&path, node, out)?;
        }
        parents.pop();
        Ok(())
    }

    fn emit(&mut self, path: &str, node: V, out: &mut Vec<V>) -> Data<()> {
        if out.len() >= MAX_OBJECTS {
            return Err("file has too many objects".into());
        }
        charge(&mut self.decoded, path.len(), "name")?;
        out.push(node);
        Ok(())
    }

    fn node(&mut self, path: &str, messages: &[Message<'a>]) -> Data<V> {
        let attributes = self.attributes(messages)?;
        if messages.iter().any(|m| m.kind == 8) {
            let d = self.dataset(messages)?;
            return d.node(path, attributes);
        }
        let kind = if is_group(messages) {
            "group"
        } else {
            "datatype"
        };
        plain_node(path, kind, String::new(), attributes)
    }

    fn dataset_at(&mut self, path: &str) -> Data<V> {
        let parts: Vec<_> = path.split('/').filter(|p| !p.is_empty()).collect();
        if parts.len() > MAX_DEPTH {
            return Err("groups are nested too deeply".into());
        }
        let mut messages = self.messages(self.root)?;
        for part in parts {
            let links = self.links(&messages)?;
            let found = links.into_iter().find(|l| l.0 == part);
            messages = match found {
                Some((_, Target::Hard(at))) => self.messages(at)?,
                Some((_, Target::Soft(to))) => {
                    return Err(format!("HDF5 link {part} to {to} is not followed"));
                }
                Some(_) => return Err(format!("HDF5 external link {part} is unsupported")),
                None => return Err(format!("unknown HDF5 dataset: {path}")),
            };
        }
        if !messages.iter().any(|m| m.kind == 8) {
            return Err(format!("HDF5 object {path} is not a dataset"));
        }
        self.dataset_value(path, &messages)
            .map_err(|e| format!("HDF5 dataset {path}: {e}"))
    }

    fn dataset_value(&mut self, path: &str, messages: &[Message<'a>]) -> Data<V> {
        let attributes = self.attributes(messages)?;
        let d = self.dataset(messages)?;
        if let Some(why) = d.unsupported {
            return Err(why);
        }
        // The attributes have their own allowance.
        self.elements = ELEMENT_LIMIT;
        self.decoded = DECODED_LIMIT;
        let raw = self.read(&d)?;
        let (floats, ints, texts) = self.values(&d.ty, &raw)??;
        tuple(vec![
            d.node(path, attributes)?,
            V::packed_floats(floats),
            V::packed_ints(ints),
            strings_value(texts)?,
        ])
    }
}

struct Plan<'p, 'a> {
    d: &'p Dataset<'a>,
    /// The extent of the dataset and of one chunk.
    dims: Vec<usize>,
    chunk: Vec<usize>,
    raw_edges: bool,
    /// Unfiltered bytes of one chunk.
    bytes: usize,
    out: &'p mut [u8],
}

impl Chunks {
    /// The last stored dimension is the element size.
    fn new(mut dims: Vec<u64>, index: Index, addr: Option<usize>, raw_edges: bool) -> Data<Self> {
        let element = dims.pop().filter(|_| !dims.is_empty());
        let element = element.ok_or("invalid data layout")?;
        if dims.len() > MAX_RANK || element == 0 || dims.contains(&0) {
            return Err("invalid chunk dimensions".into());
        }
        Ok(Self {
            dims,
            element,
            index,
            addr,
            raw_edges,
        })
    }
}

impl Space {
    /// Strides of the linear chunk index over the maximum extent. The
    /// unlimited dimension of an extensible array varies slowest.
    fn grid(&self, k: &Chunks, unlimited: Option<usize>) -> Data<Vec<u64>> {
        if k.dims.len() != self.dims.len() {
            return Err("invalid chunk dimensions".into());
        }
        let mut stride = 1u64;
        let mut out = vec![0; k.dims.len()];
        let order = (0..k.dims.len()).rev().filter(|&i| Some(i) != unlimited);
        for i in order {
            out[i] = stride;
            let limit = self.limits[i].ok_or("invalid chunk index")?;
            stride = stride
                .checked_mul(limit.div_ceil(k.dims[i]).max(1))
                .ok_or("dimensions are too large")?;
        }
        if let Some(i) = unlimited {
            out[i] = stride;
        }
        Ok(out)
    }
}

impl Dataset<'_> {
    fn filled(&self, size: usize) -> Data<Vec<u8>> {
        let Some(fill) = self.fill else {
            return Ok(vec![0; size]);
        };
        if fill.len() != self.ty.size {
            return Err("invalid fill value".into());
        }
        Ok(fill.repeat(size / fill.len()))
    }

    /// (path, node, type, shape, limits, layout, chunk, filters, attributes,
    /// reason or link target)
    fn node(&self, path: &str, attributes: V) -> Data<V> {
        let limits = self.space.limits.iter().map(|l| match l {
            Some(n) => i64::try_from(*n).map_err(|_| "dimensions are too large".to_string()),
            None => Ok(-1),
        });
        let (layout, chunk) = match &self.layout {
            Layout::Compact(_) => ("compact", &[][..]),
            Layout::Contiguous(..) => ("contiguous", &[][..]),
            Layout::Chunked(k) => ("chunked", &k.dims[..]),
            Layout::Other(_) => ("other", &[][..]),
        };
        tuple(vec![
            string(path.into()),
            string("dataset".into()),
            string(self.ty.name().into()),
            integers(&self.space.dims)?,
            V::packed_ints(limits.collect::<Data<_>>()?),
            string(layout.into()),
            integers(chunk)?,
            strings_value(self.filters.iter().map(Filter::name).collect())?,
            attributes,
            string(self.unsupported.clone().unwrap_or_default()),
        ])
    }
}

fn plain_node(path: &str, kind: &str, detail: String, attributes: V) -> Data<V> {
    tuple(vec![
        string(path.into()),
        string(kind.into()),
        string(String::new()),
        integers(&[])?,
        integers(&[])?,
        string(String::new()),
        integers(&[])?,
        strings_value(Vec::new())?,
        attributes,
        string(detail),
    ])
}

fn is_group(messages: &[Message]) -> bool {
    messages
        .iter()
        .any(|m| matches!(m.kind, 2 | 6 | 0x0A | 0x11))
}

fn limit_links(count: usize) -> Data<()> {
    if count > MAX_OBJECTS {
        return Err("group has too many links".into());
    }
    Ok(())
}

/// Step a row-major position. False after the last one.
fn advance(at: &mut [usize], counts: &[usize]) -> bool {
    for i in (0..at.len()).rev() {
        at[i] += 1;
        if at[i] < counts[i] {
            return true;
        }
        at[i] = 0;
    }
    false
}

fn unshuffle(data: &[u8], size: usize) -> Vec<u8> {
    let count = data.len() / size.max(1);
    let mut out = data.to_vec();
    if size > 1 {
        for (i, &b) in data[..count * size].iter().enumerate() {
            out[i % count * size + i / count] = b;
        }
    }
    out
}

fn parse_type(c: &mut Cursor, depth: usize) -> Data<Type> {
    let head = c.u8()?;
    let bits = c.uint(3)? as usize;
    let size = c.uint(4)? as usize;
    if !(1..=5).contains(&(head >> 4)) || size == 0 || depth > 1 {
        return Err("invalid datatype".into());
    }
    let other = |what: &str| Class::Other(format!("{what} are unsupported"));
    let class = match head & 15 {
        0 => {
            let shape = (c.uint(2)?, c.uint(2)?);
            let kind = if bits & 8 != 0 {
                Sample::Int
            } else {
                Sample::Uint
            };
            if shape == (0, 8 * size as u64) && [1, 2, 4, 8].contains(&size) {
                let big = bits & 1 != 0;
                Class::Number(Dtype { kind, size, big })
            } else {
                other("integers with a partial or unusual width")
            }
        }
        1 => {
            // Offset, precision, exponent and mantissa position, bias.
            let shape = [2, 2, 1, 1, 1, 1, 4]
                .into_iter()
                .map(|n| c.uint(n))
                .collect::<Data<Vec<_>>>()?;
            let ieee = match size {
                2 => shape == [0, 16, 10, 5, 0, 10, 15],
                4 => shape == [0, 32, 23, 8, 0, 23, 127],
                8 => shape == [0, 64, 52, 11, 0, 52, 1023],
                _ => false,
            };
            // Implied leading bit, no padding, and the sign in the top bit.
            if ieee && bits & 0xfe == 0x20 && bits >> 8 == 8 * size - 1 {
                Class::Number(Dtype {
                    kind: Sample::Float,
                    size,
                    big: bits & 1 != 0,
                })
            } else {
                other("floating-point types other than IEEE 754 binary16, 32 and 64")
            }
        }
        3 if bits & 15 < 3 => Class::Text((bits & 15) as u8),
        8 => {
            let base = parse_type(c, depth + 1)?;
            if base.size != size {
                return Err("invalid datatype".into());
            }
            return Ok(match base.class {
                Class::Number(t) if t.kind != Sample::Float => base,
                _ => Type {
                    size,
                    class: other("enumerations of this type"),
                },
            });
        }
        9 if bits & 15 == 1 => Class::VarText,
        2 => other("time datatypes"),
        4 => other("bit fields"),
        5 => other("opaque datatypes"),
        6 => other("compound datatypes"),
        7 => other("references"),
        9 => other("variable-length sequences"),
        10 => other("array datatypes"),
        11 => other("complex datatypes"),
        _ => return Err("invalid datatype".into()),
    };
    Ok(Type { size, class })
}

fn parse_filters(body: &[u8]) -> Data<Vec<Filter>> {
    let mut c = Cursor::new(body, false);
    let version = c.u8()?;
    let count = c.u8()?;
    if !(1..=2).contains(&version) || count > 32 {
        return Err("invalid filter pipeline".into());
    }
    c.take(if version == 1 { 6 } else { 0 })?;
    (0..count)
        .map(|_| {
            let id = c.uint(2)? as u16;
            let name = if version == 1 || id >= 256 {
                c.uint(2)?
            } else {
                0
            };
            c.take(2)?;
            let values = c.uint(2)? as usize;
            let name = name as usize;
            c.take(if version == 1 {
                name.next_multiple_of(8)
            } else {
                name
            })?;
            let client = (0..values)
                .map(|_| Ok(c.uint(4)? as usize))
                .collect::<Data<_>>()?;
            c.take(if version == 1 { values % 2 * 4 } else { 0 })?;
            Ok(Filter { id, client })
        })
        .collect()
}

fn parse_fill(body: &[u8]) -> Data<Option<&[u8]>> {
    let mut c = Cursor::new(body, false);
    let defined = match c.u8()? {
        1 => {
            c.take(3)?;
            true
        }
        2 => {
            c.take(2)?;
            c.u8()? != 0
        }
        3 => c.u8()? & 0x20 != 0,
        _ => return Err("invalid fill value".into()),
    };
    if !defined {
        return Ok(None);
    }
    // The default fill value has no size, or -1 in old files.
    match c.uint(4)? as u32 {
        0 | 0x8000_0000.. => Ok(None),
        size => c.take(size as usize).map(Some),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        let root = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../shiki-interpreter/tests/fixtures/hdf5/"
        );
        std::fs::read(format!("{root}{name}")).unwrap()
    }

    /// Write a new checksum behind `len` bytes at `at`.
    fn seal(data: &mut [u8], at: usize, len: usize) {
        let sum = lookup3(&data[at..at + len]).to_le_bytes();
        data[at + len..at + len + 4].copy_from_slice(&sum);
    }

    fn error<T>(r: Data<T>) -> String {
        r.err().expect("an error")
    }

    /// A superblock with 8-byte offsets and lengths, then `blocks`, each with
    /// a checksum, at 1,024-byte steps.
    fn file(blocks: &[Vec<u8>]) -> Vec<u8> {
        let mut data = vec![0; 1024 * (blocks.len() + 1)];
        data[..8].copy_from_slice(b"\x89HDF\r\n\x1a\n");
        data[13..15].fill(8);
        let end = data.len() as u64;
        data[40..48].copy_from_slice(&end.to_le_bytes());
        for (i, b) in blocks.iter().enumerate() {
            let at = 1024 * (i + 1);
            data[at..at + b.len()].copy_from_slice(b);
            seal(&mut data, at, b.len());
        }
        data
    }

    #[test]
    fn dimensions_do_not_depend_on_the_address_space() {
        let data = file(&[]);
        let file = File::open(&data).unwrap();
        let mut body = vec![2, 2, 1, 1];
        for n in [1u64 << 40, 1 << 40, u64::MAX, 1 << 41] {
            body.extend(n.to_le_bytes());
        }
        let space = file.space(&body).unwrap();
        assert_eq!(space.dims, [1 << 40, 1 << 40]);
        assert_eq!(space.limits, [None, Some(1 << 41)]);
        assert_eq!(error(product(&space.dims)), "dimensions are too large");
        inspect(&fixture("unsupported.h5")).unwrap();
    }

    #[test]
    fn version_2_trees_count_each_node_once() {
        let good = fixture("deep_v110.h5");
        let word = |at: usize| u64::from_le_bytes(good[at..at + 8].try_into().unwrap());
        // The header of the chunk index of /tree, whose root is an inner node.
        let find = |from: usize, tag: &[u8]| {
            let mut at = (from..good.len()).filter(|&i| good[i..].starts_with(tag));
            at.next().unwrap()
        };
        let head = find(0, b"BTHD\0\x0a");
        let root = word(head + 16) as usize;
        assert_eq!(&good[root..root + 6], b"BTIN\0\x0a");
        assert_eq!(word(head + 26), 1200);
        let records = usize::from(u16::from_le_bytes([good[head + 24], good[head + 25]]));
        let read = |data: &[u8]| {
            File::open(data)
                .unwrap()
                .tree2(head, &[10])
                .map(|t| t.1.len())
        };
        assert_eq!(read(&good), Ok(1200));

        // The second child is the first again. A pointer has 8 + 1 bytes.
        let mut bad = good.clone();
        let first = root + 6 + records * 24;
        bad.copy_within(first..first + 9, first + 9);
        seal(&mut bad, root, 6 + records * 24 + (records + 1) * 9);
        assert_eq!(error(read(&bad)), "B-tree node is used twice");

        for count in [0u64, 1199, 1201] {
            let mut bad = good.clone();
            bad[head + 26..head + 34].copy_from_slice(&count.to_le_bytes());
            seal(&mut bad, head, 34);
            assert_eq!(error(read(&bad)), "B-tree has the wrong number of records");
        }
    }

    /// 2^29 elements of 8 bytes and a checksum are 4 bytes modulo 2^32.
    #[test]
    fn fixed_array_pages_do_not_wrap() {
        let block = [&b"FADB"[..], &[0; 10], &[0x80]].concat();
        let data = file(&[block]);
        let mut file = File::open(&data).unwrap();
        let mut read = |page, count, i| file.fixed(1024, 8, page, count, i);
        assert_eq!(read(1 << 29, 1 << 30, 1 << 29), Ok(None));
        assert_eq!(error(read(1 << 29, 1 << 30, 5)), "metadata limit exceeded");
        // The same product without pages, and with a count above 2^32.
        assert_eq!(error(read(1 << 30, 1 << 29, 5)), "metadata limit exceeded");
        assert_eq!(error(read(1 << 29, u64::MAX, 5)), "metadata limit exceeded");
        assert_eq!(error(read(1 << 29, 9, 9)), "invalid fixed array");
    }

    #[test]
    fn extensible_array_sizes_do_not_wrap() {
        let header = |bits: u8, min_elements: u8, page_bits: u8| {
            let mut b = [
                &b"EAHD"[..],
                &[0, 0, 8, bits, 0, min_elements, 2, page_bits],
            ]
            .concat();
            b.extend([0; 48]);
            b.extend(2048u64.to_le_bytes());
            b
        };
        // Every address in the index block is that of the super block.
        let read = |bits, min_elements: u8, page_bits, i| {
            let index = |blocks| {
                let mut b = [&b"EAIB"[..], &[0; 10]].concat();
                (0..blocks).for_each(|_| b.extend(3072u64.to_le_bytes()));
                b
            };
            let supers = 1 + usize::from(bits) - min_elements.ilog2() as usize - 2;
            let blocks = [header(bits, min_elements, page_bits), index(2 + supers)];
            let data = file(&[&blocks[..], &[b"EASB".to_vec()]].concat());
            let mut file = File::open(&data).unwrap();
            let array = file.extensible(1024).unwrap();
            file.element(&array, i).map(|_| ())
        };
        // Super block 63 has 2^31 blocks of 2^32 elements in one-element
        // pages, and its bitmaps alone have 2^60 bytes.
        for (bits, min_elements, page_bits, i, why) in [
            (64, 1, 0, u64::MAX - 1, "metadata limit exceeded"),
            (64, 1, 30, u64::MAX - 1, "metadata limit exceeded"),
            (64, 128, 0, u64::MAX - 1, "metadata limit exceeded"),
            (64, 128, 30, 1 << 40, "address is outside the file"),
            (64, 1, 0, u64::MAX, "invalid extensible array"),
            (32, 1, 10, 1 << 33, "invalid extensible array"),
        ] {
            assert_eq!(error(read(bits, min_elements, page_bits, i)), why, "{i}");
        }
        for (bits, page_bits) in [(65, 10), (0, 10), (32, 31)] {
            let data = file(&[header(bits, 16, page_bits)]);
            let mut file = File::open(&data).unwrap();
            assert_eq!(error(file.extensible(1024)), "invalid extensible array");
        }
    }
}

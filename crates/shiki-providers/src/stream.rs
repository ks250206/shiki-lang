//! Streams that wrap another stream (ADR 0382): incremental gzip, zstd, zlib
//! and deflate, and the framing that `std.archive` needs for tar and zip.
//!
//! The interpreter includes this file and the native runtime reaches it
//! through the provider ABI, so both have the same results, limits and
//! messages. Its tests are in `stream_tests.rs`. Nothing here does I/O of its own: [`Inner`] performs the
//! operations on the wrapped handle, one bounded piece at a time.
use flate2::{
    Compression, Crc, Decompress, FlushDecompress, Status,
    bufread::MultiGzDecoder,
    write::{DeflateEncoder, GzEncoder, ZlibEncoder},
};
use std::io::{BufRead, ErrorKind, Read, Write};

/// The largest piece asked from or given to the wrapped stream. A TcpStream
/// takes no larger write.
pub const CHUNK: usize = 64 * 1024;
/// Encoded bytes collected before they are passed on.
const SPILL: usize = 16 * 1024;
/// Encoded bytes that may arrive without any decoded byte, such as empty gzip
/// members or blocks. A zstd decoder may also hold back its window.
const IDLE: u64 = 1024 * 1024;
/// The largest zstd block, and the piece this encoder compresses at once.
pub const BLOCK: usize = 128 * 1024;

pub const CLOSED: &str = "stream closed";
pub const BUSY: &str = "stream busy";
pub const UNAVAILABLE: &str = "operation unavailable on a wrapped stream";
pub const INVALID: &str = "invalid compressed data";
pub const EXCEEDED: &str = "decompressed data exceeds limit";
pub const TRAILING: &str = "trailing compressed data";
pub const CONTENTLESS: &str = "too much compressed data without content";
pub const UNFINISHED: &str = "compressed stream closed before finish";
const STALE: &str = "archive entry is no longer current";
const TRUNCATED: &str = "truncated tar entry payload";

pub type Result<T> = std::result::Result<T, String>;

/// Operations on the wrapped handle. `None` is the end of the stream.
pub trait Inner {
    fn read(&mut self, n: usize) -> Result<Option<Vec<u8>>>;
    /// `Fs.read_at`, for the entries of a zip file.
    fn read_at(&mut self, offset: i64, n: usize) -> Result<Vec<u8>>;
    /// Read from or write to the current entry of an archive stream.
    fn read_window(&mut self, generation: i64, n: usize) -> Result<Option<Vec<u8>>>;
    fn write_window(&mut self, generation: i64, data: &[u8]) -> Result<()>;
    /// At most [`CHUNK`] bytes.
    fn write(&mut self, data: &[u8]) -> Result<()>;
    fn flush(&mut self) -> Result<()>;
}

/// One operation. `a` and `b` are its numbers, `data` its bytes or text and
/// `ints` its array of numbers. `chunk` bounds a byte read, `line` a line.
#[derive(Default)]
pub struct Request<'a> {
    pub name: &'a str,
    pub a: i64,
    pub b: i64,
    pub data: &'a [u8],
    pub ints: &'a [i64],
    pub chunk: usize,
    pub line: usize,
}

#[derive(Debug, PartialEq)]
pub enum Reply {
    Unit,
    /// The end of the stream.
    None,
    Bytes(Vec<u8>),
    Text(String),
    Ints(Vec<i64>),
}

pub enum Stream {
    Reader(Reader),
    Writer(Writer),
}

impl Stream {
    pub fn open(name: &str, kind: &str, params: &[i64]) -> Result<Self> {
        let unknown = || Err("unknown stream format".to_owned());
        if name == "Compress.open_writer" {
            let sink = match (kind, params) {
                ("entry", &[generation]) => Sink::Entry(generation),
                ("archive", []) => Sink::Archive(ArchiveWriter::default()),
                (_, []) => match Encoder::new(kind) {
                    Some(encoder) => Sink::Codec(encoder),
                    None => return unknown(),
                },
                _ => return unknown(),
            };
            return Ok(Self::Writer(Writer { sink, open: true }));
        }
        let source = match (kind, params) {
            ("entry", &[generation]) => Source::Entry(generation),
            ("archive", []) => Source::Archive(ArchiveReader::default()),
            ("range", &[offset, size]) => Source::Range(Range { offset, size }),
            ("zip", &[offset, packed, method, crc, size]) => Source::Zip(Box::new(ZipEntry {
                range: Range {
                    offset,
                    size: packed,
                },
                decoder: (method == 8).then(|| Decoder::inflate(false, size as u64)),
                crc: Crc::new(),
                expected: crc as u32,
                size: size as u64,
                total: 0,
            })),
            (_, &[limit]) => {
                if limit < 0 {
                    return Err("invalid decompression limit".into());
                }
                if limit == 0 {
                    return Err("decompression limit out of range".into());
                }
                match Decoder::new(kind, limit as u64) {
                    Some(decoder) => Source::Codec(Box::new(decoder)),
                    None => return unknown(),
                }
            }
            _ => return unknown(),
        };
        Ok(Self::Reader(Reader {
            source,
            data: Vec::new(),
            start: 0,
            piece: CHUNK,
            state: State::Open,
        }))
    }

    pub fn call(&mut self, request: &Request, io: &mut dyn Inner) -> Result<Reply> {
        match self {
            Self::Reader(reader) => reader.call(request, io),
            Self::Writer(writer) => writer.call(request, io),
        }
    }
}

// ---- reading ---------------------------------------------------------------

enum State {
    Open,
    End,
    Closed,
}

pub struct Reader {
    source: Source,
    // Decoded bytes that no operation has taken yet, from `start` on.
    data: Vec<u8>,
    start: usize,
    // The largest `Fs.read_at`, which the policy bounds and does not shorten.
    piece: usize,
    state: State,
}

enum Take {
    Some(usize),
    Until(u8, usize),
    Line,
}

enum Source {
    Codec(Box<Decoder>),
    Zip(Box<ZipEntry>),
    Range(Range),
    Entry(i64),
    Archive(ArchiveReader),
}

impl Reader {
    fn call(&mut self, r: &Request, io: &mut dyn Inner) -> Result<Reply> {
        if r.name == "Io.close" {
            self.end(State::Closed);
            return Ok(Reply::Unit);
        }
        if matches!(self.state, State::Closed) {
            return Err(CLOSED.into());
        }
        self.piece = r.chunk.clamp(1, CHUNK);
        if let Source::Archive(archive) = &mut self.source {
            return match archive.call(r, io) {
                Ok(reply) => Ok(reply),
                Err((message, keep)) => {
                    if !keep {
                        self.end(State::Closed);
                    }
                    Err(message)
                }
            };
        }
        // Only a read has an end of the stream as its result. An argument
        // outside its range leaves the stream open.
        let take = match r.name {
            "Io.read" => {
                let size = usize::try_from(r.a)
                    .ok()
                    .filter(|n| *n >= 1)
                    .ok_or("expected a positive read size")?;
                Take::Some(size.min(r.chunk))
            }
            "Io.read_until" => {
                let delimiter =
                    u8::try_from(r.a).map_err(|_| "expected a delimiter byte of 0..255")?;
                let limit = usize::try_from(r.b)
                    .ok()
                    .filter(|n| (1..=r.chunk).contains(n))
                    .ok_or_else(|| format!("expected a read size of 1..{}", r.chunk))?;
                Take::Until(delimiter, limit)
            }
            "Io.read_line" => Take::Line,
            _ => return Err(UNAVAILABLE.into()),
        };
        if matches!(self.state, State::End) {
            return Ok(Reply::None);
        }
        let result = match take {
            Take::Some(size) => self.read(size, io),
            Take::Until(delimiter, limit) => self.read_until(delimiter, limit, io),
            Take::Line => self.read_line(r.line, io),
        };
        match &result {
            Ok(Reply::None) => self.end(State::End),
            Ok(_) => {}
            Err(_) => self.end(State::Closed),
        }
        result
    }

    fn end(&mut self, state: State) {
        self.state = state;
        self.data = Vec::new();
        self.start = 0;
        // Release the codec with its window.
        self.source = Source::Entry(0);
    }

    /// Unread bytes. An empty slice means the end of the stream.
    fn fill(&mut self, io: &mut dyn Inner) -> Result<&[u8]> {
        if self.start == self.data.len() {
            self.data.clear();
            self.start = 0;
            let piece = self.piece;
            match &mut self.source {
                Source::Codec(decoder) => decoder.step(&mut || io.read(CHUNK), &mut self.data)?,
                Source::Zip(entry) => entry.step(io, piece, &mut self.data)?,
                Source::Range(range) => {
                    if let Some(data) = range.next(io, piece, "unexpected end of file")? {
                        self.data = data;
                    }
                }
                Source::Entry(generation) => {
                    if let Some(data) = io.read_window(*generation, CHUNK)? {
                        self.data = data;
                    }
                }
                Source::Archive(_) => return Err(UNAVAILABLE.into()),
            }
        }
        Ok(&self.data[self.start..])
    }

    fn read(&mut self, size: usize, io: &mut dyn Inner) -> Result<Reply> {
        let data = self.fill(io)?;
        if data.is_empty() {
            return Ok(Reply::None);
        }
        let out = data[..data.len().min(size)].to_vec();
        self.start += out.len();
        Ok(Reply::Bytes(out))
    }

    /// Take the bytes through `delimiter`, but at most `cap`. The flag tells
    /// whether the delimiter was found.
    fn scan(&mut self, delimiter: u8, cap: usize, io: &mut dyn Inner) -> Result<(Vec<u8>, bool)> {
        let mut out = Vec::new();
        while out.len() < cap {
            let data = self.fill(io)?;
            if data.is_empty() {
                break;
            }
            let data = &data[..data.len().min(cap - out.len())];
            let hit = data.iter().position(|b| *b == delimiter);
            let n = hit.map_or(data.len(), |i| i + 1);
            out.extend_from_slice(&data[..n]);
            self.start += n;
            if hit.is_some() {
                return Ok((out, true));
            }
        }
        Ok((out, false))
    }

    fn read_until(&mut self, delimiter: u8, limit: usize, io: &mut dyn Inner) -> Result<Reply> {
        let (data, found) = self.scan(delimiter, limit, io)?;
        if !found && data.len() == limit {
            return Err(format!("delimiter not found within {limit} bytes"));
        }
        Ok(if data.is_empty() {
            Reply::None
        } else {
            Reply::Bytes(data)
        })
    }

    fn read_line(&mut self, limit: usize, io: &mut dyn Inner) -> Result<Reply> {
        // Two more bytes may belong to a CRLF.
        let cap = limit.saturating_add(2);
        let (mut data, found) = self.scan(b'\n', cap, io)?;
        if data.is_empty() {
            return Ok(Reply::None);
        }
        let full = !found && data.len() == cap;
        if data.last() == Some(&b'\n') {
            data.pop();
            if data.last() == Some(&b'\r') {
                data.pop();
            }
        }
        if full || data.len() > limit {
            return Err(format!("line exceeds {limit} bytes"));
        }
        String::from_utf8(data)
            .map(Reply::Text)
            .map_err(|_| "invalid UTF-8 line".into())
    }
}

/// Encoded bytes that arrived and were not decoded yet.
#[derive(Default)]
struct Feed {
    data: Vec<u8>,
    start: usize,
    eof: bool,
    /// Bytes that arrived since the last decoded one, and how many more than
    /// [`IDLE`] may do so.
    idle: u64,
    held: u64,
}

type Pull<'a> = dyn FnMut() -> Result<Option<Vec<u8>>> + 'a;

impl Feed {
    fn rest(&self) -> &[u8] {
        &self.data[self.start..]
    }
    /// Append one more piece or record the end of the input.
    fn pull(&mut self, input: &mut Pull) -> Result<()> {
        let piece = input()?;
        self.idle += piece.as_ref().map_or(0, Vec::len) as u64;
        if self.idle > IDLE + self.held {
            return Err(CONTENTLESS.into());
        }
        match piece {
            None => self.eof = true,
            Some(data) if self.start == self.data.len() => {
                self.data = data;
                self.start = 0;
            }
            Some(data) => {
                self.data.drain(..self.start);
                self.start = 0;
                self.data.extend_from_slice(&data);
            }
        }
        Ok(())
    }
}

impl Read for Feed {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = self.fill_buf()?.read(out)?;
        self.start += n;
        Ok(n)
    }
}

// The gzip decoder keeps its place when the input is only not there yet.
impl BufRead for Feed {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        if self.rest().is_empty() && !self.eof {
            return Err(ErrorKind::WouldBlock.into());
        }
        Ok(self.rest())
    }
    fn consume(&mut self, n: usize) {
        self.start += n;
    }
}

struct Decoder {
    codec: Decode,
    /// Bytes that may still be delivered. `None` after one more was seen.
    left: Option<u64>,
}

enum Decode {
    Gzip(Box<MultiGzDecoder<Feed>>),
    /// The flag records that the end marker was read.
    Inflate(Decompress, Feed, bool),
    Zstd(Box<Zstd>),
}

#[derive(Default)]
struct Zstd {
    decoder: ruzstd::decoding::FrameDecoder,
    feed: Feed,
    started: bool,
    /// The size that the header of the frame declares, if any.
    content: Option<u64>,
    total: u64,
}

impl Decoder {
    fn new(kind: &str, limit: u64) -> Option<Self> {
        let codec = match kind {
            "gzip" => Decode::Gzip(Box::new(MultiGzDecoder::new(Feed::default()))),
            "zlib" => return Some(Self::inflate(true, limit)),
            "deflate" => return Some(Self::inflate(false, limit)),
            "zstd" => Decode::Zstd(Box::default()),
            _ => return None,
        };
        Some(Self {
            codec,
            left: Some(limit),
        })
    }

    fn inflate(zlib: bool, limit: u64) -> Self {
        Self {
            codec: Decode::Inflate(Decompress::new(zlib), Feed::default(), false),
            left: Some(limit),
        }
    }

    /// Append at least one byte to `out`, or nothing at the end. The bytes
    /// within the limit are delivered before the error of the next one.
    fn step(&mut self, input: &mut Pull, out: &mut Vec<u8>) -> Result<()> {
        let left = self.left.ok_or(EXCEEDED)?;
        // One byte more than allowed tells an exact fit from an excess.
        let room = usize::try_from(left).map_or(CHUNK, |n| n.saturating_add(1).min(CHUNK));
        out.resize(room, 0);
        self.codec.feed().idle = 0;
        let result = self.codec.decode(input, out);
        out.truncate(*result.as_ref().unwrap_or(&0));
        result?;
        self.left = left.checked_sub(out.len() as u64);
        if self.left.is_none() {
            out.truncate(left as usize);
            if out.is_empty() {
                return Err(EXCEEDED.into());
            }
        }
        Ok(())
    }
}

impl Decode {
    fn feed(&mut self) -> &mut Feed {
        match self {
            Self::Gzip(decoder) => decoder.get_mut(),
            Self::Inflate(_, feed, _) => feed,
            Self::Zstd(zstd) => &mut zstd.feed,
        }
    }

    /// The next decoded bytes. Zero means the verified end.
    fn decode(&mut self, input: &mut Pull, out: &mut [u8]) -> Result<usize> {
        match self {
            // Concatenated members are one stream. Anything else after a
            // member is an error, as in `gzip_decompress` (#353).
            Self::Gzip(decoder) => loop {
                match decoder.read(out) {
                    Ok(n) => return Ok(n),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        decoder.get_mut().pull(input)?;
                    }
                    Err(_) => return Err(INVALID.into()),
                }
            },
            // Bytes after the end marker are ignored, as in `zlib_decompress`,
            // but input that stops before the marker is an error.
            Self::Inflate(_, _, true) => Ok(0),
            Self::Inflate(decoder, feed, done) => loop {
                let (read, written) = (decoder.total_in(), decoder.total_out());
                let status = decoder
                    .decompress(feed.rest(), out, FlushDecompress::None)
                    .map_err(|_| INVALID)?;
                feed.start += (decoder.total_in() - read) as usize;
                let n = (decoder.total_out() - written) as usize;
                *done = status == Status::StreamEnd;
                if n > 0 || *done {
                    return Ok(n);
                }
                if decoder.total_in() == read {
                    if !feed.rest().is_empty() || feed.eof {
                        return Err(INVALID.into());
                    }
                    feed.pull(input)?;
                }
            },
            Self::Zstd(zstd) => zstd.decode(input, out),
        }
    }
}

impl Zstd {
    fn decode(&mut self, input: &mut Pull, out: &mut [u8]) -> Result<usize> {
        let (decoder, feed) = (&mut self.decoder, &mut self.feed);
        if !self.started {
            need(feed, input, 5)?;
            if feed.rest().len() >= 5 {
                need(feed, input, frame_header(feed.rest()[4]))?;
            }
            let (content, window) = frame_sizes(feed.rest()).ok_or(INVALID)?;
            decoder.init(&mut *feed).map_err(|_| INVALID)?;
            self.content = content;
            // A block of one byte takes four, and all of the window is held.
            feed.held = window.saturating_mul(4).min(1 << 40);
            self.started = true;
        }
        loop {
            if decoder.can_collect() > 0 {
                let n = decoder.read(out).map_err(|_| INVALID)?;
                self.total += n as u64;
                if self.content.is_some_and(|size| self.total > size) {
                    return Err(INVALID.into());
                }
                return Ok(n);
            }
            if decoder.is_finished() {
                let expected = decoder.get_checksum_from_data();
                if expected.is_some() && expected != decoder.get_calculated_checksum()
                    || self.content.is_some_and(|size| self.total != size)
                {
                    return Err(INVALID.into());
                }
                need(feed, input, 1)?;
                if !feed.rest().is_empty() {
                    return Err(TRAILING.into());
                }
                return Ok(0);
            }
            // The frame decoder cannot resume inside a block, so all of it
            // has to be here: up to 128 KiB.
            need(feed, input, 3)?;
            let &[a, b, c, ..] = feed.rest() else {
                return Err(INVALID.into());
            };
            let header = u32::from_le_bytes([a, b, c, 0]);
            let body = if header >> 1 & 3 == 1 { 1 } else { header >> 3 };
            if body as usize > BLOCK {
                return Err(INVALID.into());
            }
            // A checksum of 4 bytes may follow the last block.
            let checksum = if header & 1 == 1 { 4 } else { 0 };
            need(feed, input, 3 + body as usize + checksum)?;
            decoder
                .decode_blocks(
                    &mut *feed,
                    ruzstd::decoding::BlockDecodingStrategy::UptoBlocks(1),
                )
                .map_err(|_| INVALID)?;
        }
    }
}

/// Wait for `n` bytes. Fewer remain only at the end of the input.
fn need(feed: &mut Feed, input: &mut Pull, n: usize) -> Result<()> {
    while feed.rest().len() < n && !feed.eof {
        feed.pull(input)?;
    }
    Ok(())
}

/// The size of a zstd frame header with this descriptor and the magic number.
fn frame_header(descriptor: u8) -> usize {
    let single = descriptor & 32 != 0;
    let dictionary = [0, 1, 2, 4][usize::from(descriptor & 3)];
    let content = [usize::from(single), 2, 4, 8][usize::from(descriptor >> 6)];
    5 + usize::from(!single) + dictionary + content
}

/// The content size, if the header declares one, and the window of a frame.
fn frame_sizes(header: &[u8]) -> Option<(Option<u64>, u64)> {
    let descriptor = *header.get(4)?;
    let header = header.get(..frame_header(descriptor))?;
    let single = descriptor & 32 != 0;
    let bytes = [usize::from(single), 2, 4, 8][usize::from(descriptor >> 6)];
    let content = (bytes > 0).then(|| {
        let field = header[header.len() - bytes..].iter().rev();
        let size = field.fold(0, |n: u64, byte| n << 8 | u64::from(*byte));
        size + if bytes == 2 { 256 } else { 0 }
    });
    let window = match content {
        Some(size) if single => size,
        _ => {
            let base = 1 << (10 + (header[5] >> 3));
            base + base / 8 * u64::from(header[5] & 7)
        }
    };
    Some((content, window))
}

/// A part of a file. It has a position of its own, so several ranges of one
/// FileReader can be read in turns.
struct Range {
    offset: i64,
    size: i64,
}

impl Range {
    fn next(
        &mut self,
        io: &mut dyn Inner,
        piece: usize,
        truncated: &str,
    ) -> Result<Option<Vec<u8>>> {
        if self.size <= 0 {
            return Ok(None);
        }
        let data = io.read_at(self.offset, self.size.min(piece as i64) as usize)?;
        if data.is_empty() {
            return Err(truncated.into());
        }
        self.offset += data.len() as i64;
        self.size -= data.len() as i64;
        Ok(Some(data))
    }
}

/// The contents of one zip entry, checked against the central directory.
struct ZipEntry {
    range: Range,
    decoder: Option<Decoder>,
    crc: Crc,
    expected: u32,
    size: u64,
    total: u64,
}

impl ZipEntry {
    fn step(&mut self, io: &mut dyn Inner, piece: usize, out: &mut Vec<u8>) -> Result<()> {
        let range = &mut self.range;
        let mut input = || range.next(io, piece, "truncated zip entry payload");
        match &mut self.decoder {
            Some(decoder) => decoder.step(&mut input, out)?,
            None => *out = input()?.unwrap_or_default(),
        }
        self.crc.update(out);
        self.total += out.len() as u64;
        if out.is_empty() {
            if self.total != self.size {
                return Err("zip entry uncompressed size mismatch".into());
            }
            if self.crc.sum() != self.expected {
                return Err("zip entry CRC-32 mismatch".into());
            }
            // The compressed data has to fill its part of the file.
            let rest = self.decoder.as_mut().map(|d| d.codec.feed().rest().len());
            if self.range.size > 0 || rest.is_some_and(|n| n > 0) {
                return Err(TRAILING.into());
            }
        }
        Ok(())
    }
}

/// The state that `std.archive` keeps with an archive stream.
#[derive(Default)]
struct Notes {
    ints: Vec<i64>,
    busy: bool,
}

impl Notes {
    /// `begin` lends the numbers to one caller and `end` puts them back.
    fn call(&mut self, r: &Request) -> Option<Result<Reply>> {
        Some(match r.data {
            b"begin" if self.busy => Err(BUSY.into()),
            b"begin" => {
                self.busy = true;
                Ok(Reply::Ints(self.ints.clone()))
            }
            b"end" => {
                self.busy = false;
                self.ints = r.ints.to_vec();
                Ok(Reply::Ints(vec![]))
            }
            _ => return None,
        })
    }
}

/// A sequential archive: raw blocks and one entry at a time.
#[derive(Default)]
struct ArchiveReader {
    notes: Notes,
    generation: i64,
    // Unread bytes of the current entry and of the padding after it.
    entry: u64,
    padding: u64,
}

impl ArchiveReader {
    /// An error with `true` leaves the stream open.
    fn call(
        &mut self,
        r: &Request,
        io: &mut dyn Inner,
    ) -> std::result::Result<Reply, (String, bool)> {
        let keep = |message: &str| Err((message.to_owned(), true));
        if r.name == "Compress.window" {
            if r.a != self.generation {
                return keep(STALE);
            }
            if self.entry == 0 {
                return Ok(Reply::None);
            }
            let n = (r.b as u64).min(self.entry) as usize;
            let data = io.read(n).map_err(|e| (e, false))?;
            let data = data.ok_or((TRUNCATED.to_owned(), false))?;
            self.entry -= data.len() as u64;
            return Ok(Reply::Bytes(data));
        }
        if r.name != "Compress.read_frame" {
            return keep(UNAVAILABLE);
        }
        if let Some(reply) = self.notes.call(r) {
            return reply.map_err(|e| (e, true));
        }
        match (r.data, r.ints) {
            (b"take", &[n]) => self.take(n as u64, io).map_err(|e| (e, false)),
            (b"open", &[size, padding]) => {
                self.generation += 1;
                self.entry = size as u64;
                self.padding = padding as u64;
                Ok(Reply::Ints(vec![self.generation]))
            }
            (b"drain", []) => {
                while io.read(CHUNK).map_err(|e| (e, false))?.is_some() {}
                Ok(Reply::Ints(vec![]))
            }
            _ => keep(UNAVAILABLE),
        }
    }

    /// Skip what is left of the current entry and read up to `n` bytes.
    fn take(&mut self, n: u64, io: &mut dyn Inner) -> Result<Reply> {
        self.generation += 1;
        while self.entry + self.padding > 0 {
            let left = self.entry + self.padding;
            let data = io.read(left.min(CHUNK as u64) as usize)?.ok_or(TRUNCATED)?;
            let entry = self.entry.min(data.len() as u64);
            self.entry -= entry;
            self.padding -= data.len() as u64 - entry;
        }
        let mut out = Vec::new();
        while (out.len() as u64) < n {
            let left = n - out.len() as u64;
            match io.read(left.min(CHUNK as u64) as usize)? {
                Some(data) => out.extend_from_slice(&data),
                None => break,
            }
        }
        Ok(Reply::Bytes(out))
    }
}

// ---- writing ---------------------------------------------------------------

pub struct Writer {
    sink: Sink,
    open: bool,
}

enum Sink {
    Codec(Encoder),
    Entry(i64),
    Archive(ArchiveWriter),
}

impl Writer {
    fn call(&mut self, r: &Request, io: &mut dyn Inner) -> Result<Reply> {
        if r.name == "Io.close" {
            // Nothing is written: without its trailer the stream stays
            // incomplete, and a reader rejects it.
            let unfinished = self.open && matches!(self.sink, Sink::Codec(_));
            self.close();
            return if unfinished {
                Err(UNFINISHED.into())
            } else {
                Ok(Reply::Unit)
            };
        }
        if !self.open {
            return Err(CLOSED.into());
        }
        let result = match &mut self.sink {
            Sink::Codec(encoder) => match r.name {
                "Io.write" => encoder.write(r.data, io),
                "Io.flush" => encoder.flush(io),
                "Compress.finish" => {
                    let result = encoder.finish(io);
                    self.close();
                    return result.map(|()| Reply::Unit);
                }
                _ => return Err(UNAVAILABLE.into()),
            },
            // The archive stream reports what is wrong with the entry.
            Sink::Entry(generation) => {
                return match r.name {
                    "Io.write" => io.write_window(*generation, r.data),
                    // An empty write tells whether the entry is current.
                    "Io.flush" => io.write_window(*generation, &[]).and_then(|()| io.flush()),
                    _ => Err(UNAVAILABLE.into()),
                }
                .map(|()| Reply::Unit);
            }
            Sink::Archive(archive) => match archive.call(r, io) {
                Ok(reply) => return Ok(reply),
                Err((message, true)) => return Err(message),
                Err((message, false)) => Err(message),
            },
        };
        if result.is_err() {
            self.close();
        }
        result.map(|()| Reply::Unit)
    }

    fn close(&mut self) {
        self.open = false;
        self.sink = Sink::Entry(0);
    }
}

fn emit(data: &mut Vec<u8>, io: &mut dyn Inner) -> Result<()> {
    for piece in data.chunks(CHUNK) {
        io.write(piece)?;
    }
    data.clear();
    Ok(())
}

// Dropping one of these encoders finishes it into its own buffer, which is
// dropped with it. Only `finish` passes a trailer on.
enum Encoder {
    Gzip(GzEncoder<Vec<u8>>),
    Zlib(ZlibEncoder<Vec<u8>>),
    Deflate(DeflateEncoder<Vec<u8>>),
    Zstd(Box<ZstdEncoder>),
}

impl Encoder {
    fn new(kind: &str) -> Option<Self> {
        let level = Compression::default();
        Some(match kind {
            "gzip" => Self::Gzip(GzEncoder::new(Vec::new(), level)),
            "zlib" => Self::Zlib(ZlibEncoder::new(Vec::new(), level)),
            "deflate" => Self::Deflate(DeflateEncoder::new(Vec::new(), level)),
            "zstd" => Self::Zstd(Box::default()),
            _ => return None,
        })
    }

    fn encoder(&mut self) -> &mut dyn Write {
        match self {
            Self::Gzip(e) => e,
            Self::Zlib(e) => e,
            Self::Deflate(e) => e,
            Self::Zstd(e) => &mut **e,
        }
    }

    fn output(&mut self) -> &mut Vec<u8> {
        match self {
            Self::Gzip(e) => e.get_mut(),
            Self::Zlib(e) => e.get_mut(),
            Self::Deflate(e) => e.get_mut(),
            Self::Zstd(e) => &mut e.out,
        }
    }

    fn write(&mut self, data: &[u8], io: &mut dyn Inner) -> Result<()> {
        for piece in data.chunks(CHUNK) {
            self.encoder()
                .write_all(piece)
                .map_err(|_| "compression failed")?;
            if self.output().len() >= SPILL {
                emit(self.output(), io)?;
            }
        }
        Ok(())
    }

    /// Make everything written so far readable at the other end.
    fn flush(&mut self, io: &mut dyn Inner) -> Result<()> {
        self.encoder().flush().map_err(|_| "compression failed")?;
        emit(self.output(), io)?;
        io.flush()
    }

    fn finish(&mut self, io: &mut dyn Inner) -> Result<()> {
        match self {
            Self::Gzip(e) => e.try_finish(),
            Self::Zlib(e) => e.try_finish(),
            Self::Deflate(e) => e.try_finish(),
            Self::Zstd(e) => e.finish(),
        }
        .map_err(|_| "compression failed")?;
        emit(self.output(), io)?;
        io.flush()
    }
}

/// One frame with a content checksum. `ruzstd` only encodes whole frames, so
/// every block of data becomes a frame whose blocks are moved into this one.
/// They stay valid: such a frame refers to no data, table or repeated offset
/// of an earlier one, and its window is not larger.
#[derive(Default)]
struct ZstdEncoder {
    out: Vec<u8>,
    block: Vec<u8>,
    hash: Xxh64,
    started: bool,
}

/// Magic number, a descriptor with only the checksum flag, 128 KiB window.
pub const ZSTD_HEADER: [u8; 6] = [0x28, 0xb5, 0x2f, 0xfd, 4, 7 << 3];

impl ZstdEncoder {
    fn block(&mut self) -> std::io::Result<()> {
        if !self.started {
            self.started = true;
            self.out.extend_from_slice(&ZSTD_HEADER);
        }
        if self.block.is_empty() {
            return Ok(());
        }
        let frame = ruzstd::encoding::compress_to_vec(
            &self.block[..],
            ruzstd::encoding::CompressionLevel::Fastest,
        );
        self.block.clear();
        let mut rest = frame
            .strip_prefix(&ZSTD_HEADER)
            .ok_or(ErrorKind::InvalidData)?;
        loop {
            let (&[a, b, c], body) = rest.split_first_chunk().ok_or(ErrorKind::InvalidData)?;
            let header = u32::from_le_bytes([a, b, c, 0]);
            let size = if header >> 1 & 3 == 1 { 1 } else { header >> 3 } as usize;
            let body = body.get(..size).ok_or(ErrorKind::InvalidData)?;
            if header >> 3 > 0 {
                self.out.extend_from_slice(&[a & !1, b, c]);
                self.out.extend_from_slice(body);
            }
            if header & 1 == 1 {
                return Ok(());
            }
            rest = &rest[3 + size..];
        }
    }

    fn finish(&mut self) -> std::io::Result<()> {
        self.block()?;
        // An empty last block, then the low half of the hash.
        self.out.extend_from_slice(&[1, 0, 0]);
        let sum = self.hash.sum() as u32;
        self.out.extend_from_slice(&sum.to_le_bytes());
        Ok(())
    }
}

impl Write for ZstdEncoder {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let n = data.len().min(BLOCK - self.block.len());
        self.block.extend_from_slice(&data[..n]);
        self.hash.update(&data[..n]);
        if self.block.len() == BLOCK {
            self.block()?;
        }
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.block()
    }
}

/// XXH64 with seed 0, the checksum of a zstd frame (RFC 8878, section 3.1.1).
pub struct Xxh64 {
    lanes: [u64; 4],
    tail: Vec<u8>,
    total: u64,
}

const P1: u64 = 0x9e37_79b1_85eb_ca87;
const P2: u64 = 0xc2b2_ae3d_27d4_eb4f;
const P3: u64 = 0x1656_67b1_9e37_79f9;
const P4: u64 = 0x85eb_ca77_c2b2_ae63;
const P5: u64 = 0x27d4_eb2f_1656_67c5;

impl Default for Xxh64 {
    fn default() -> Self {
        Self {
            lanes: [P1.wrapping_add(P2), P2, 0, P1.wrapping_neg()],
            tail: Vec::new(),
            total: 0,
        }
    }
}

impl Xxh64 {
    fn round(lane: u64, word: u64) -> u64 {
        lane.wrapping_add(word.wrapping_mul(P2))
            .rotate_left(31)
            .wrapping_mul(P1)
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total += data.len() as u64;
        if !self.tail.is_empty() {
            let n = data.len().min(32 - self.tail.len());
            self.tail.extend_from_slice(&data[..n]);
            data = &data[n..];
            if self.tail.len() < 32 {
                return;
            }
            let tail = std::mem::take(&mut self.tail);
            self.stripe(&tail);
        }
        let (stripes, rest) = data.as_chunks::<32>();
        for stripe in stripes {
            self.stripe(stripe);
        }
        self.tail.extend_from_slice(rest);
    }

    fn stripe(&mut self, stripe: &[u8]) {
        for (lane, word) in self.lanes.iter_mut().zip(stripe.as_chunks().0) {
            *lane = Self::round(*lane, u64::from_le_bytes(*word));
        }
    }

    pub fn sum(&self) -> u64 {
        let [a, b, c, d] = self.lanes;
        let mut h = if self.total < 32 {
            P5
        } else {
            let mut h = a
                .rotate_left(1)
                .wrapping_add(b.rotate_left(7))
                .wrapping_add(c.rotate_left(12))
                .wrapping_add(d.rotate_left(18));
            for lane in self.lanes {
                h = (h ^ Self::round(0, lane)).wrapping_mul(P1).wrapping_add(P4);
            }
            h
        }
        .wrapping_add(self.total);
        let (words, mut rest) = self.tail.as_chunks();
        for word in words {
            h = (h ^ Self::round(0, u64::from_le_bytes(*word)))
                .rotate_left(27)
                .wrapping_mul(P1)
                .wrapping_add(P4);
        }
        if let Some((word, tail)) = rest.split_first_chunk() {
            h = (h ^ u64::from(u32::from_le_bytes(*word)).wrapping_mul(P1))
                .rotate_left(23)
                .wrapping_mul(P2)
                .wrapping_add(P3);
            rest = tail;
        }
        for byte in rest {
            h = (h ^ u64::from(*byte).wrapping_mul(P5))
                .rotate_left(11)
                .wrapping_mul(P1);
        }
        h = (h ^ h >> 33).wrapping_mul(P2);
        h = (h ^ h >> 29).wrapping_mul(P3);
        h ^ h >> 32
    }
}

/// A sequential archive under construction.
#[derive(Default)]
struct ArchiveWriter {
    notes: Notes,
    generation: i64,
    entry: Option<OpenEntry>,
    /// Bytes for the end of the archive: the zip central directory.
    directory: Vec<u8>,
    written: u64,
}

enum OpenEntry {
    /// The bytes still missing from the declared size.
    Exact(u64),
    Deflate(DeflateEncoder<Vec<u8>>, Crc, u64),
}

impl ArchiveWriter {
    fn put(&mut self, data: &mut Vec<u8>, io: &mut dyn Inner) -> Result<()> {
        self.written += data.len() as u64;
        emit(data, io)
    }

    /// Pass on everything written to the current entry.
    fn flush(&mut self, io: &mut dyn Inner) -> Result<()> {
        if let Some(OpenEntry::Deflate(encoder, ..)) = &mut self.entry {
            encoder.flush().map_err(|_| "compression failed")?;
            let mut data = std::mem::take(encoder.get_mut());
            self.put(&mut data, io)?;
        }
        io.flush()
    }

    /// An error with `true` leaves the stream open.
    fn call(
        &mut self,
        r: &Request,
        io: &mut dyn Inner,
    ) -> std::result::Result<Reply, (String, bool)> {
        let keep = |message: &str| Err((message.to_owned(), true));
        let fatal = |message: String| (message, false);
        match r.name {
            "Compress.window" => {
                if r.a != self.generation || self.entry.is_none() {
                    return keep(STALE);
                }
                self.write(r.data, io)?;
                return Ok(Reply::Unit);
            }
            "Io.flush" => return self.flush(io).map(|()| Reply::Unit).map_err(fatal),
            "Compress.write_frame" => {}
            _ => return keep(UNAVAILABLE),
        }
        if let Some(reply) = self.notes.call(r) {
            return reply.map_err(|e| (e, true));
        }
        let bytes = || r.ints.iter().map(|n| *n as u8).collect::<Vec<_>>();
        let reply = match (r.data, r.ints) {
            (b"put", _) => {
                self.put(&mut bytes(), io).map_err(fatal)?;
                vec![]
            }
            (b"note", _) => {
                self.directory.extend(bytes());
                vec![]
            }
            (b"directory", []) => {
                let mut directory = std::mem::take(&mut self.directory);
                let size = directory.len() as i64;
                self.put(&mut directory, io).map_err(fatal)?;
                vec![size]
            }
            (b"written", []) => vec![self.written as i64],
            (b"flush", []) => {
                io.flush().map_err(fatal)?;
                vec![]
            }
            (b"exact", &[size]) => self.open(OpenEntry::Exact(size as u64)),
            (b"deflate", []) => self.open(OpenEntry::Deflate(
                DeflateEncoder::new(Vec::new(), Compression::default()),
                Crc::new(),
                self.written,
            )),
            (b"close", []) => {
                self.generation += 1;
                match self.entry.take() {
                    None => vec![],
                    Some(OpenEntry::Exact(0)) => vec![],
                    Some(OpenEntry::Exact(_)) => {
                        return Err(fatal("tar entry is shorter than its declared size".into()));
                    }
                    Some(OpenEntry::Deflate(mut encoder, crc, start)) => {
                        encoder
                            .try_finish()
                            .map_err(|_| fatal("compression failed".into()))?;
                        self.put(encoder.get_mut(), io).map_err(fatal)?;
                        let amount = encoder.total_in() as i64;
                        vec![crc.sum().into(), (self.written - start) as i64, amount]
                    }
                }
            }
            _ => return keep(UNAVAILABLE),
        };
        Ok(Reply::Ints(reply))
    }

    fn open(&mut self, entry: OpenEntry) -> Vec<i64> {
        self.generation += 1;
        self.entry = Some(entry);
        vec![self.generation]
    }

    fn write(
        &mut self,
        data: &[u8],
        io: &mut dyn Inner,
    ) -> std::result::Result<(), (String, bool)> {
        match &mut self.entry {
            Some(OpenEntry::Exact(left)) => {
                if data.len() as u64 > *left {
                    return Err(("tar entry exceeds its declared size".into(), true));
                }
                *left -= data.len() as u64;
                for piece in data.chunks(CHUNK) {
                    io.write(piece).map_err(|e| (e, false))?;
                }
                self.written += data.len() as u64;
            }
            Some(OpenEntry::Deflate(encoder, crc, _)) => {
                for piece in data.chunks(CHUNK) {
                    crc.update(piece);
                    encoder
                        .write_all(piece)
                        .map_err(|_| ("compression failed".to_owned(), false))?;
                    if encoder.get_ref().len() >= SPILL {
                        self.written += encoder.get_ref().len() as u64;
                        emit(encoder.get_mut(), io).map_err(|e| (e, false))?;
                    }
                }
            }
            None => return Err((STALE.into(), true)),
        }
        Ok(())
    }
}

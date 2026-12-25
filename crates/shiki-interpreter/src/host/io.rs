//! `Io` streams (ADR 0082): buffered file readers and writers, in-memory
//! byte buffers and the standard streams. Every alias of a handle shares one
//! position. A read failure closes the stream, like `Fs.lines`.
//! `Fs.read_at`, `Fs.seek`, `Fs.position` and `Fs.write_at` address a file by
//! byte offset (ADR 0381).
use super::{Control, Policy, Result, Value, string};
use crate::standard;
use cap_std::fs::File;
use shiki_syntax::{Literal, Span};
use std::{
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

const CAPACITY: usize = 64 * 1024;
const CLOSED: &str = "stream closed";
const BUSY: &str = "stream busy";
const BEFORE_START: &str = "position is before the start of the file";
const PAST_END: &str = "position is past the end of the file";

/// A buffered byte source: `fill` returns an empty slice only at the end.
pub(super) trait Fill {
    fn fill(&mut self) -> Result<&[u8]>;
    fn consume(&mut self, n: usize);
}

/// An open file with a read position of its own. The descriptor's shared
/// cursor is never used, so `Fs.read_at` on another thread cannot move it.
struct Source {
    file: Arc<std::fs::File>,
    offset: u64,
}

impl Read for Source {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let n = read_from(&self.file, buffer, self.offset)?;
        self.offset += n as u64;
        Ok(n)
    }
}

// `BufReader` discards what it read ahead when it forwards a seek.
impl Seek for Source {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let SeekFrom::Start(offset) = to else {
            return Err(std::io::ErrorKind::Unsupported.into());
        };
        self.offset = offset;
        Ok(offset)
    }
}

fn read_from(file: &std::fs::File, buffer: &mut [u8], offset: u64) -> std::io::Result<usize> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_at(file, buffer, offset);
    #[cfg(windows)]
    return std::os::windows::fs::FileExt::seek_read(file, buffer, offset);
}

fn write_to(file: &std::fs::File, buffer: &[u8], offset: u64) -> std::io::Result<usize> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::write_at(file, buffer, offset);
    #[cfg(windows)]
    return std::os::windows::fs::FileExt::seek_write(file, buffer, offset);
}

/// A byte position of `0..=size`, the only ones a file of that size has.
fn position(offset: i128, size: u64) -> Result<u64> {
    if offset < 0 {
        return Err(BEFORE_START.into());
    }
    match u64::try_from(offset) {
        Ok(at) if at <= size => Ok(at),
        _ => Err(PAST_END.into()),
    }
}

impl Fill for BufReader<Source> {
    fn fill(&mut self) -> Result<&[u8]> {
        Ok(self.fill_buf()?)
    }
    fn consume(&mut self, n: usize) {
        BufRead::consume(self, n);
    }
}

/// How a bounded scan for a delimiter ended.
pub(super) enum Scan {
    Found(Vec<u8>),
    End(Vec<u8>),
    Full,
}

/// Read through `delimiter` (inclusive) without consuming more than `cap`
/// bytes. `Full` means `cap` bytes held no delimiter.
pub(super) fn scan(source: &mut impl Fill, delimiter: u8, cap: usize) -> Result<Scan> {
    let mut out = Vec::new();
    loop {
        let buffer = source.fill()?;
        if buffer.is_empty() {
            return Ok(Scan::End(out));
        }
        let room = cap - out.len();
        let window = &buffer[..buffer.len().min(room)];
        if let Some(i) = window.iter().position(|&b| b == delimiter) {
            out.extend_from_slice(&window[..=i]);
            source.consume(i + 1);
            return Ok(Scan::Found(out));
        }
        let n = window.len();
        out.extend_from_slice(window);
        source.consume(n);
        if out.len() == cap {
            return Ok(Scan::Full);
        }
    }
}

pub(super) fn read_size(value: &Value, limit: usize) -> Result<usize> {
    usize::try_from(value.integer())
        .ok()
        .filter(|n| (1..=limit).contains(n))
        .ok_or_else(|| format!("expected a read size of 1..{limit}").into())
}

/// `Io.read` takes at most `n` bytes, so a size above the handle's cap
/// reads up to the cap instead of failing.
pub(super) fn read_cap(value: &Value, cap: usize) -> Result<usize> {
    usize::try_from(value.integer())
        .ok()
        .filter(|n| *n >= 1)
        .map(|n| n.min(cap))
        .ok_or_else(|| "expected a positive read size".into())
}

pub(super) fn delimiter(value: &Value) -> Result<u8> {
    u8::try_from(value.integer()).map_err(|_| "expected a delimiter byte of 0..255".into())
}

/// `Io.read`, `Io.read_until` or `Io.read_line` on a buffered source, as
/// `(value, at_end)`. `chunk` bounds byte reads, `line` one line of text.
pub(super) fn read(
    source: &mut impl Fill,
    name: &str,
    args: &[Value],
    chunk: usize,
    line: usize,
) -> Result<Option<Value>> {
    match name {
        "Io.read" => {
            let size = read_cap(&args[1], chunk)?;
            let buffer = source.fill()?;
            if buffer.is_empty() {
                return Ok(None);
            }
            let n = buffer.len().min(size);
            let out = standard::array_slice(&buffer[..n])?;
            source.consume(n);
            Ok(Some(out))
        }
        "Io.read_until" => {
            let delimiter = delimiter(&args[1])?;
            let limit = read_size(&args[2], chunk)?;
            match scan(source, delimiter, limit)? {
                Scan::Found(data) => Ok(Some(standard::array(data)?)),
                Scan::End(data) if data.is_empty() => Ok(None),
                Scan::End(data) => Ok(Some(standard::array(data)?)),
                Scan::Full => Err(format!("delimiter not found within {limit} bytes").into()),
            }
        }
        _ => {
            // Two more bytes may belong to a CRLF terminator.
            let mut data = match scan(source, b'\n', line.saturating_add(2))? {
                Scan::Found(data) => data,
                Scan::End(data) if data.is_empty() => return Ok(None),
                Scan::End(data) => data,
                Scan::Full => return Err(format!("line exceeds {line} bytes").into()),
            };
            if data.last() == Some(&b'\n') {
                data.pop();
                if data.last() == Some(&b'\r') {
                    data.pop();
                }
            }
            if data.len() > line {
                return Err(format!("line exceeds {line} bytes").into());
            }
            let text = String::from_utf8(data).map_err(|_| "invalid UTF-8 line")?;
            Ok(Some(string(text)))
        }
    }
}

pub(super) fn option(value: Option<Value>) -> Result<Value> {
    let (tag, fields) = match value {
        Some(v) => ("Some", vec![v]),
        None => ("None", vec![]),
    };
    Value::variant(tag, fields, Span::default()).map_err(|d| d.message.into())
}

pub(super) fn unit() -> Value {
    Value::Lit(Literal::Unit)
}

/// `Io.write` data: UTF-8 text or bytes of 0..255.
pub(super) fn data(value: &Value) -> Result<std::borrow::Cow<'_, [u8]>> {
    match value {
        Value::Lit(Literal::String(s)) => Ok(std::borrow::Cow::Borrowed(s.as_bytes())),
        _ => Ok(std::borrow::Cow::Owned(standard::bytes(value)?)),
    }
}

pub(super) struct Reader {
    // None once closed. Held only to copy or clear the reference, so a
    // positional read never waits for a sequential one.
    file: Mutex<Option<Arc<std::fs::File>>>,
    cursor: Mutex<Cursor>,
}

enum Cursor {
    Open(BufReader<Source>),
    // Sequential reads answer None until a seek, even if the file grows.
    End(BufReader<Source>),
    Closed,
}

impl Reader {
    pub(super) fn handle(file: File) -> Value {
        let file = Arc::new(file.into_std());
        let source = Source {
            file: file.clone(),
            offset: 0,
        };
        let reader = Self {
            file: Mutex::new(Some(file)),
            cursor: Mutex::new(Cursor::Open(BufReader::with_capacity(CAPACITY, source))),
        };
        Value::Handle("FileReader", Arc::new(reader))
    }

    fn close(&self, cursor: &mut Cursor) {
        *cursor = Cursor::Closed;
        *self.file.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// `Fs.read_at`: up to `n` bytes from `offset`. Fewer mean that the file
    /// ends there. The sequential position is neither used nor changed, and
    /// a failure leaves the stream open.
    fn read_at(&self, offset: i64, n: &Value, chunk: usize) -> Result<Value> {
        let file = self
            .file
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or(CLOSED)?;
        let n = read_size(n, chunk)?;
        let size = file.metadata()?.len();
        let offset = position(offset.into(), size)?;
        let mut data = vec![0; n.min(usize::try_from(size - offset).unwrap_or(usize::MAX))];
        let mut filled = 0;
        while filled < data.len() {
            match read_from(&file, &mut data[filled..], offset + filled as u64) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        data.truncate(filled);
        Ok(standard::array(data)?)
    }
}

/// `Fs.read_at`, `Fs.seek` and `Fs.position` on a `FileReader` (ADR 0381).
pub(super) fn random_access(name: &str, args: &[Value], chunk: usize) -> Result<Value> {
    let reader = super::sync::handle::<Reader>(&args[0]);
    if name == "Fs.read_at" {
        return reader.read_at(args[1].integer(), &args[2], chunk);
    }
    let mut cursor = reader.cursor.try_lock().map_err(|_| BUSY)?;
    let (Cursor::Open(source) | Cursor::End(source)) = &mut *cursor else {
        return Err(CLOSED.into());
    };
    // What was read ahead has not been consumed yet.
    let current = source.get_ref().offset - source.buffer().len() as u64;
    if name == "Fs.position" {
        return Ok(super::int(current.try_into()?));
    }
    let size = source.get_ref().file.metadata()?.len();
    let base = match super::text(&args[1]) {
        "start" => 0,
        "current" => current,
        "end" => size,
        _ => return Err("expected a seek origin of start, current or end".into()),
    };
    let target = position(i128::from(base) + i128::from(args[2].integer()), size)?;
    source.seek(SeekFrom::Start(target))?;
    *cursor = match std::mem::replace(&mut *cursor, Cursor::Closed) {
        Cursor::End(source) => Cursor::Open(source),
        open => open,
    };
    Ok(super::int(target.try_into()?))
}

/// `Fs.write_at`: replace bytes of an existing file from `offset`. The write
/// may continue past the end but never leaves a gap, and the file may only
/// grow within `limit` (ADR 0381).
pub(super) fn write_at(file: File, offset: i64, mut data: &[u8], limit: usize) -> Result<()> {
    let size = file.metadata()?.len();
    let mut offset = position(offset.into(), size)?;
    let end = offset + data.len() as u64;
    if end > size && end > limit as u64 {
        return Err(format!("file would exceed {limit} bytes").into());
    }
    let file = file.into_std();
    while !data.is_empty() {
        match write_to(&file, data, offset) {
            Ok(0) => return Err(std::io::Error::from(std::io::ErrorKind::WriteZero).into()),
            Ok(n) => {
                offset += n as u64;
                data = &data[n..];
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// A file writer with its own buffer. The limit is checked against the
/// file's current size, not a size cached at open time, so other writers
/// and appends to the same file count (ADR 0082).
pub(super) struct Writer {
    file: Option<File>,
    buffer: Vec<u8>,
    // Appends go to the end of the file; otherwise bytes go to `position`.
    append: bool,
    position: u64,
    limit: u64,
}

impl Writer {
    pub(super) fn handle(file: File, append: bool, limit: usize) -> Value {
        let writer = Self {
            file: Some(file),
            buffer: Vec::new(),
            append,
            position: 0,
            limit: limit as u64,
        };
        Value::Handle("FileWriter", Arc::new(Mutex::new(writer)))
    }

    fn exceeded(&self) -> super::Error {
        format!("file would exceed {} bytes", self.limit).into()
    }

    /// Whether the file stays within the limit after the buffer and `extra`
    /// more bytes are written.
    fn fits(&self, extra: usize) -> Result<bool> {
        let file = self.file.as_ref().ok_or(CLOSED)?;
        let disk = file.metadata()?.len();
        let size = (self.buffer.len() as u64)
            .checked_add(extra as u64)
            .and_then(|pending| {
                if self.append {
                    disk.checked_add(pending)
                } else {
                    self.position.checked_add(pending).map(|end| end.max(disk))
                }
            });
        Ok(size.is_some_and(|size| size <= self.limit))
    }

    /// Write the buffer out, checking the limit again first. On failure the
    /// buffer is discarded and the writer closes: nothing retries later.
    fn spill(&mut self) -> Result<()> {
        if self.file.is_none() {
            return Err(CLOSED.into());
        }
        if self.buffer.is_empty() {
            return Ok(());
        }
        let result = match self.fits(0) {
            Ok(true) => {
                let file = self.file.as_mut().ok_or(CLOSED)?;
                file.write_all(&self.buffer).map_err(Into::into)
            }
            Ok(false) => Err(self.exceeded()),
            Err(error) => Err(error),
        };
        match result {
            Ok(()) => {
                self.position = self.position.saturating_add(self.buffer.len() as u64);
                self.buffer.clear();
                Ok(())
            }
            Err(error) => {
                self.close_discarding();
                Err(error)
            }
        }
    }

    fn close_discarding(&mut self) {
        self.buffer = Vec::new();
        self.file = None;
    }
}

impl Drop for Writer {
    // Dropping the last alias writes what is left; failures go unreported.
    fn drop(&mut self) {
        if self.file.is_some() {
            let _ = self.spill();
        }
    }
}

/// A first-in, first-out byte queue. `start` is the read position.
#[derive(Default)]
pub(super) struct Buffer {
    data: Vec<u8>,
    start: usize,
    closed: bool,
}

impl Fill for Buffer {
    fn fill(&mut self) -> Result<&[u8]> {
        Ok(&self.data[self.start..])
    }
    fn consume(&mut self, n: usize) {
        self.start += n;
        // Reclaim the consumed prefix once it dominates the allocation.
        if self.start == self.data.len() {
            self.data.clear();
            self.start = 0;
        } else if self.start > CAPACITY && self.start * 2 > self.data.len() {
            self.data.drain(..self.start);
            self.start = 0;
        }
    }
}

/// `Stdin`, `Stdout` and `Stderr` handles. Closing one never closes the
/// process stream.
#[derive(Default)]
pub(crate) struct Console {
    closed: AtomicBool,
}

impl Console {
    fn open(&self) -> Result<()> {
        if self.closed.load(Ordering::Acquire) {
            return Err(CLOSED.into());
        }
        Ok(())
    }
}

/// `Io.write`, `Io.flush` and `Io.close` on `Stdout`, which shares the sink
/// of `println` so the order of output is kept.
pub(crate) fn stdout(
    out: &mut dyn Write,
    name: &str,
    args: &[Value],
) -> std::result::Result<Value, String> {
    let console = super::sync::handle::<Console>(&args[0]);
    if name == "Io.close" {
        console.closed.store(true, Ordering::Release);
        return Ok(unit());
    }
    console.open().map_err(|e| e.to_string())?;
    match name {
        "Io.write" => {
            let bytes = data(&args[1]).map_err(|e| e.to_string())?;
            out.write_all(&bytes).map_err(|e| e.to_string())?;
        }
        "Io.flush" => out.flush().map_err(|e| e.to_string())?,
        _ => return Err(format!("{name} is not available on Stdout")),
    }
    Ok(unit())
}

/// Reject invalid sizes and delimiters before touching the stream.
pub(super) fn validate(name: &str, args: &[Value], chunk: usize) -> Result<()> {
    match name {
        "Io.read" => {
            read_cap(&args[1], chunk)?;
        }
        "Io.read_until" => {
            delimiter(&args[1])?;
            read_size(&args[2], chunk)?;
        }
        _ => {}
    }
    Ok(())
}

/// `Io` operations on the file streams of `Fs.open_reader`,
/// `Fs.create_writer` and `Fs.append_writer`. Native programs include
/// this module up to `impl Policy` and call this function (ADR 0183).
pub(super) fn file_stream(name: &str, args: &[Value], chunk: usize, limit: usize) -> Result<Value> {
    let Value::Handle(kind, _) = &args[0] else {
        unreachable!("checked stream handle")
    };
    match *kind {
        "FileReader" => {
            let reader = super::sync::handle::<Reader>(&args[0]);
            let mut cursor = reader.cursor.try_lock().map_err(|_| BUSY)?;
            if name == "Io.close" {
                reader.close(&mut cursor);
                return Ok(unit());
            }
            let source = match &mut *cursor {
                Cursor::Closed => return Err(CLOSED.into()),
                Cursor::End(_) => return option(None),
                Cursor::Open(source) => source,
            };
            // Argument errors leave the stream open; read errors close it.
            validate(name, args, chunk)?;
            match read(source, name, args, chunk, limit) {
                Ok(None) => {
                    if let Cursor::Open(source) = std::mem::replace(&mut *cursor, Cursor::Closed) {
                        *cursor = Cursor::End(source);
                    }
                    option(None)
                }
                Ok(value) => option(value),
                Err(error) => {
                    reader.close(&mut cursor);
                    Err(error)
                }
            }
        }
        "FileWriter" => {
            let cell = super::sync::handle::<Mutex<Writer>>(&args[0]);
            let mut writer = cell.try_lock().map_err(|_| BUSY)?;
            match name {
                "Io.close" => {
                    if writer.file.is_none() {
                        return Ok(unit());
                    }
                    let result = writer.spill();
                    writer.close_discarding();
                    result?;
                }
                "Io.write" => {
                    let bytes = data(&args[1])?;
                    // A rejected write leaves the writer open.
                    match writer.fits(bytes.len()) {
                        Ok(true) => {}
                        Ok(false) => return Err(writer.exceeded()),
                        Err(error) => {
                            writer.close_discarding();
                            return Err(error);
                        }
                    }
                    writer.buffer.extend_from_slice(&bytes);
                    if writer.buffer.len() >= CAPACITY {
                        writer.spill()?;
                    }
                }
                _ => writer.spill()?,
            }
            Ok(unit())
        }
        _ => unreachable!("checked file stream"),
    }
}

impl Policy {
    fn chunk(&self) -> usize {
        self.file_limit.0.min(standard::BYTE_LIMIT)
    }

    /// `Io` operations on handles other than `TcpStream` and `Stdout`.
    pub(super) fn io_op(&self, ctrl: &Control, name: &str, args: &[Value]) -> Result<Value> {
        let limit = self.file_limit.0;
        match name {
            "Io.stdin" | "Io.stdout" | "Io.stderr" => {
                let kind = match name {
                    "Io.stdin" => "Stdin",
                    "Io.stdout" => "Stdout",
                    _ => "Stderr",
                };
                return Ok(Value::Handle(kind, Arc::new(Console::default())));
            }
            "Io.buffer" => {
                let buffer = Mutex::new(Buffer::default());
                return Ok(Value::Handle("ByteBuffer", Arc::new(buffer)));
            }
            _ => {}
        }
        let Value::Handle(kind, _) = &args[0] else {
            unreachable!("checked stream handle")
        };
        match *kind {
            "FileReader" | "FileWriter" => file_stream(name, args, self.chunk(), limit),
            "ByteBuffer" => {
                let cell = super::sync::handle::<Mutex<Buffer>>(&args[0]);
                let mut buffer = cell.try_lock().map_err(|_| BUSY)?;
                if name == "Io.close" {
                    *buffer = Buffer {
                        closed: true,
                        ..Buffer::default()
                    };
                    return Ok(unit());
                }
                if buffer.closed {
                    return Err(CLOSED.into());
                }
                match name {
                    "Io.contents" => Ok(standard::array_slice(&buffer.data[buffer.start..])?),
                    "Io.flush" => Ok(unit()),
                    "Io.write" => {
                        let bytes = data(&args[1])?;
                        let unread = buffer.data.len() - buffer.start;
                        if unread.saturating_add(bytes.len()) > limit {
                            return Err(format!("buffer would exceed {limit} bytes").into());
                        }
                        buffer.data.extend_from_slice(&bytes);
                        Ok(unit())
                    }
                    _ => {
                        validate(name, args, self.chunk())?;
                        match read(&mut *buffer, name, args, self.chunk(), limit) {
                            Ok(value) => option(value),
                            Err(error) => {
                                *buffer = Buffer {
                                    closed: true,
                                    ..Buffer::default()
                                };
                                Err(error)
                            }
                        }
                    }
                }
            }
            "Stdin" => {
                let console = super::sync::handle::<Console>(&args[0]);
                if name == "Io.close" {
                    console.closed.store(true, Ordering::Release);
                    return Ok(unit());
                }
                console.open()?;
                validate(name, args, self.chunk())?;
                let result = self.stdin_read(ctrl, name, args, self.chunk(), limit);
                if result.is_err() {
                    console.closed.store(true, Ordering::Release);
                }
                result.and_then(option)
            }
            "Stderr" => {
                let console = super::sync::handle::<Console>(&args[0]);
                if name == "Io.close" {
                    console.closed.store(true, Ordering::Release);
                    return Ok(unit());
                }
                console.open()?;
                if !self.stderr {
                    return Err(format!("permission denied: {name}").into());
                }
                let mut stderr = std::io::stderr().lock();
                if name == "Io.write" {
                    stderr.write_all(&data(&args[1])?)?;
                }
                stderr.flush()?;
                Ok(unit())
            }
            _ => unreachable!("checked stream handle"),
        }
    }
}

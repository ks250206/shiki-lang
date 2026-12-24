//! The stateful part of provider ABI v1 (ADR 0382): one handle per wrapped
//! stream. The caller owns the handle and performs the I/O.
use super::{
    Buffer, Input,
    stream::{BUSY, Inner, Reply, Request, Result, Stream},
};
use std::{panic, ptr, slice, sync::Mutex};

pub struct Handle(Mutex<Stream>);

/// The order of `SHIKI_STREAM_READ` and the following constants.
#[derive(Clone, Copy)]
enum Op {
    Read,
    ReadAt,
    ReadWindow,
    Write,
    WriteWindow,
    Flush,
}

/// Performs one operation on the wrapped stream. Returns 0 with the bytes
/// read, 1 at the end of the stream, or 2 with an error text. They stay valid
/// until the next call.
type Call = unsafe extern "C" fn(
    context: *mut std::ffi::c_void,
    op: u32,
    a: i64,
    n: usize,
    data: Input,
    reply: *mut Input,
) -> u32;

#[repr(C)]
pub struct Io {
    context: *mut std::ffi::c_void,
    call: Call,
}

#[repr(C)]
pub struct Ints {
    data: *const i64,
    len: usize,
}

#[repr(C)]
pub struct CallRequest {
    name: Input,
    data: Input,
    ints: Ints,
    a: i64,
    b: i64,
    chunk: usize,
    line: usize,
}

/// # Safety
/// `data` must be null or readable for `len` elements.
unsafe fn view<'a, T>(data: *const T, len: usize) -> &'a [T] {
    if len == 0 || data.is_null() {
        &[]
    } else {
        unsafe { slice::from_raw_parts(data, len) }
    }
}

impl Io {
    fn run(&self, op: Op, a: i64, n: usize, data: &[u8]) -> Result<Option<Vec<u8>>> {
        let mut reply = Input {
            data: ptr::null(),
            len: 0,
        };
        let data = Input {
            data: data.as_ptr(),
            len: data.len(),
        };
        let status = unsafe { (self.call)(self.context, op as u32, a, n, data, &mut reply) };
        let bytes = unsafe { view(reply.data, reply.len) };
        match status {
            0 => Ok(Some(bytes.to_vec())),
            1 => Ok(None),
            _ => Err(String::from_utf8_lossy(bytes).into_owned()),
        }
    }
}

impl Inner for &Io {
    fn read(&mut self, n: usize) -> Result<Option<Vec<u8>>> {
        self.run(Op::Read, 0, n, &[])
    }
    fn read_at(&mut self, offset: i64, n: usize) -> Result<Vec<u8>> {
        Ok(self.run(Op::ReadAt, offset, n, &[])?.unwrap_or_default())
    }
    fn read_window(&mut self, generation: i64, n: usize) -> Result<Option<Vec<u8>>> {
        self.run(Op::ReadWindow, generation, n, &[])
    }
    fn write(&mut self, data: &[u8]) -> Result<()> {
        self.run(Op::Write, 0, 0, data).map(drop)
    }
    fn write_window(&mut self, generation: i64, data: &[u8]) -> Result<()> {
        self.run(Op::WriteWindow, generation, 0, data).map(drop)
    }
    fn flush(&mut self) -> Result<()> {
        self.run(Op::Flush, 0, 0, &[]).map(drop)
    }
}

const FAILED: u32 = 5;

/// Hand `bytes` to the caller, who frees them with `shiki_provider_v1_free`.
unsafe fn give(out: *mut Buffer, bytes: Vec<u8>) {
    let len = bytes.len();
    let data = if len == 0 {
        ptr::null_mut()
    } else {
        Box::into_raw(bytes.into_boxed_slice()).cast()
    };
    unsafe { out.write(Buffer { data, len }) };
}

unsafe fn text<'a>(input: &Input) -> &'a str {
    str::from_utf8(unsafe { view(input.data, input.len) }).unwrap_or_default()
}

/// Returns the reply kind of `SHIKI_STREAM_UNIT` and the following constants.
unsafe fn answer(out: *mut Buffer, run: impl FnOnce() -> Result<Reply>) -> u32 {
    let result = panic::catch_unwind(panic::AssertUnwindSafe(run)).unwrap_or_else(|payload| {
        std::mem::forget(payload);
        Err("internal stream error".into())
    });
    let (kind, bytes) = match result {
        Ok(Reply::Unit) => (0, vec![]),
        Ok(Reply::None) => (1, vec![]),
        Ok(Reply::Bytes(data)) => (2, data),
        Ok(Reply::Text(text)) => (3, text.into_bytes()),
        Ok(Reply::Ints(ints)) => (4, ints.iter().flat_map(|n| n.to_ne_bytes()).collect()),
        Err(message) => (FAILED, message.into_bytes()),
    };
    unsafe { give(out, bytes) };
    kind
}

/// # Safety
/// The views must be readable, `out` writable and `error` a fresh descriptor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_provider_v1_stream_open(
    name: Input,
    kind: Input,
    params: Ints,
    out: *mut *mut Handle,
    error: *mut Buffer,
) -> u32 {
    unsafe {
        out.write(ptr::null_mut());
        answer(error, || {
            let params = view(params.data, params.len);
            let stream = Stream::open(text(&name), text(&kind), params)?;
            out.write(Box::into_raw(Box::new(Handle(Mutex::new(stream)))));
            Ok(Reply::Unit)
        })
    }
}

/// # Safety
/// `stream` must be a live handle, the views of `request` readable, `io`
/// callable and `out` a fresh descriptor. Several threads may call at once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_provider_v1_stream_call(
    stream: *const Handle,
    request: *const CallRequest,
    io: *const Io,
    out: *mut Buffer,
) -> u32 {
    unsafe {
        answer(out, || {
            let (handle, r, mut io) = (&*stream, &*request, &*io);
            // A handle that panicked is not in a known state.
            let mut stream = handle.0.try_lock().map_err(|_| BUSY)?;
            let request = Request {
                name: text(&r.name),
                a: r.a,
                b: r.b,
                data: view(r.data.data, r.data.len),
                ints: view(r.ints.data, r.ints.len),
                chunk: r.chunk,
                line: r.line,
            };
            stream.call(&request, &mut io)
        })
    }
}

/// # Safety
/// `stream` must be null or a handle that no call uses, and is dead after it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_provider_v1_stream_drop(stream: *mut Handle) {
    if let Err(payload) = panic::catch_unwind(|| {
        if !stream.is_null() {
            drop(unsafe { Box::from_raw(stream) });
        }
    }) {
        std::mem::forget(payload);
    }
}

//! Streams that wrap another stream (ADR 0382). A wrapped handle keeps the
//! type of the handle inside it, and with it the effect that its operations
//! need. The codecs are shared with the native runtime.
use super::{Policy, Result as Fallible, Value, int, ints, io, string, text};
use crate::standard;
use std::sync::{Arc, Mutex};

#[path = "../../../shiki-providers/src/stream.rs"]
mod codec;
use codec::{BUSY, Inner, Reply, Request, Result, Stream};

struct Wrapped {
    inner: Value,
    stream: Mutex<Stream>,
}

fn wrapped(args: &[Value]) -> Option<&Wrapped> {
    match args.first() {
        Some(Value::Handle(_, data)) => data.downcast_ref(),
        _ => None,
    }
}

/// Whether `name` is an operation on a stream and its stream is a wrapped one.
/// Other operations, such as `Mutex.new`, only carry the handle.
pub(crate) fn wraps(name: &str, args: &[Value]) -> bool {
    let module = name.split_once('.').map(|(module, _)| module);
    matches!(module, Some("Io" | "Fs" | "Tcp" | "Compress")) && wrapped(args).is_some()
}

/// Performs an operation on the handle inside a wrapped stream.
pub(crate) type Perform<'a> = dyn FnMut(&str, &[Value]) -> Result<Value> + 'a;

struct Handle<'a, 'b> {
    inner: &'a Value,
    perform: &'a mut Perform<'b>,
}

impl Handle<'_, '_> {
    fn run(&mut self, name: &str, args: Vec<Value>) -> Result<Value> {
        let args = [vec![self.inner.clone()], args].concat();
        (self.perform)(name, &args)
    }
    fn piece(&mut self, name: &str, args: Vec<Value>) -> Result<Option<Vec<u8>>> {
        match self.run(name, args)? {
            Value::Variant(_, fields, _) => fields.first().map(standard::bytes).transpose(),
            _ => unreachable!("checked stream result"),
        }
    }
}

fn size(n: usize) -> Value {
    int(n as i64)
}

impl Inner for Handle<'_, '_> {
    fn read(&mut self, n: usize) -> Result<Option<Vec<u8>>> {
        self.piece("Io.read", vec![size(n)])
    }
    fn read_at(&mut self, offset: i64, n: usize) -> Result<Vec<u8>> {
        standard::bytes(&self.run("Fs.read_at", vec![int(offset), size(n)])?)
    }
    fn read_window(&mut self, generation: i64, n: usize) -> Result<Option<Vec<u8>>> {
        self.piece("Compress.window", vec![int(generation), size(n)])
    }
    fn write_window(&mut self, generation: i64, data: &[u8]) -> Result<()> {
        let args = vec![int(generation), standard::array_slice(data)?];
        self.run("Compress.window", args).map(drop)
    }
    fn write(&mut self, data: &[u8]) -> Result<()> {
        let data = standard::array_slice(data)?;
        self.run("Io.write", vec![data]).map(drop)
    }
    fn flush(&mut self) -> Result<()> {
        self.run("Io.flush", vec![]).map(drop)
    }
}

impl Policy {
    /// Open a wrapped stream or perform an operation on one.
    pub(crate) fn wrapped_stream(
        &self,
        name: &str,
        args: &[Value],
        perform: &mut Perform,
    ) -> Result<Value> {
        if matches!(name, "Compress.open_reader" | "Compress.open_writer") {
            let Value::Handle(kind, _) = &args[0] else {
                unreachable!("checked stream handle")
            };
            let stream = Stream::open(name, text(&args[1]), &ints(&args[2]))?;
            let wrapped = Wrapped {
                inner: args[0].clone(),
                stream: Mutex::new(stream),
            };
            return Ok(Value::Handle(kind, Arc::new(wrapped)));
        }
        let Some(wrapped) = wrapped(args) else {
            return Err("expected a stream from std.compress or std.archive".into());
        };
        let mut request = Request {
            name,
            chunk: self.file_limit.0.min(standard::BYTE_LIMIT),
            line: self.file_limit.0,
            ..Request::default()
        };
        let (mut data, mut numbers) = (Default::default(), vec![]);
        for (i, arg) in args.iter().enumerate().skip(1) {
            match arg {
                Value::Lit(shiki_syntax::Literal::Int(n)) if i == 1 => request.a = *n,
                Value::Lit(shiki_syntax::Literal::Int(n)) => request.b = *n,
                _ if name.ends_with("_frame") && i == 2 => numbers = ints(arg),
                _ if matches!(name, "Io.write" | "Compress.window" | "Compress.read_frame")
                    || name == "Compress.write_frame" =>
                {
                    data = io::data(arg).map_err(|e| e.to_string())?;
                }
                _ => {}
            }
        }
        request.data = &data;
        request.ints = &numbers;
        let mut handle = Handle {
            inner: &wrapped.inner,
            perform,
        };
        let reply = wrapped
            .stream
            .try_lock()
            .map_err(|_| BUSY)?
            .call(&request, &mut handle)?;
        let value = match reply {
            Reply::Unit => return Ok(io::unit()),
            Reply::Ints(numbers) => {
                let numbers = numbers.into_iter().map(int).collect();
                return Value::array(numbers, shiki_syntax::Span::default()).map_err(|d| d.message);
            }
            Reply::Bytes(data) if name.ends_with("_frame") => return standard::array(data),
            Reply::Bytes(data) => Some(standard::array(data)?),
            Reply::Text(line) => Some(string(line)),
            Reply::None => None,
        };
        let value: Fallible<Value> = io::option(value);
        value.map_err(|e| e.to_string())
    }
}

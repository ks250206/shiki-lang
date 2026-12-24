//! Tests of `stream.rs`, which the interpreter compiles too.
use super::stream::*;

/// A wrapped stream in memory that hands out `step` bytes at a time.
#[derive(Default)]
struct Memory {
    input: Vec<u8>,
    at: usize,
    step: usize,
    output: Vec<u8>,
    largest: usize,
}

impl Inner for Memory {
    fn read(&mut self, n: usize) -> Result<Option<Vec<u8>>> {
        let n = n.min(self.step).min(self.input.len() - self.at);
        self.at += n;
        Ok((n > 0).then(|| self.input[self.at - n..self.at].to_vec()))
    }
    fn read_at(&mut self, offset: i64, n: usize) -> Result<Vec<u8>> {
        let rest = &self.input[offset as usize..];
        Ok(rest[..n.min(rest.len()).min(self.step)].to_vec())
    }
    fn read_window(&mut self, _: i64, _: usize) -> Result<Option<Vec<u8>>> {
        unreachable!()
    }
    fn write_window(&mut self, _: i64, _: &[u8]) -> Result<()> {
        unreachable!()
    }
    fn write(&mut self, data: &[u8]) -> Result<()> {
        self.largest = self.largest.max(data.len());
        self.output.extend_from_slice(data);
        Ok(())
    }
    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

const KINDS: [&str; 4] = ["gzip", "zstd", "zlib", "deflate"];

fn request<'a>(name: &'a str, a: i64, data: &'a [u8]) -> Request<'a> {
    Request {
        name,
        a,
        data,
        chunk: 1 << 24,
        line: 1 << 22,
        ..Request::default()
    }
}

fn encode(kind: &str, pieces: &[&[u8]], finish: bool) -> Vec<u8> {
    let mut io = Memory::default();
    let mut stream = Stream::open("Compress.open_writer", kind, &[]).unwrap();
    for piece in pieces {
        stream
            .call(&request("Io.write", 0, piece), &mut io)
            .unwrap();
    }
    if finish {
        stream
            .call(&request("Compress.finish", 0, &[]), &mut io)
            .unwrap();
        assert_eq!(
            stream.call(&request("Io.close", 0, &[]), &mut io),
            Ok(Reply::Unit)
        );
    } else {
        let closed = stream.call(&request("Io.close", 0, &[]), &mut io);
        assert_eq!(closed, Err(UNFINISHED.into()));
    }
    drop(stream);
    assert!(io.largest <= CHUNK);
    io.output
}

/// The delivered bytes and the error that ended the stream.
fn decode(kind: &str, input: &[u8], step: usize, limit: i64) -> (Vec<u8>, Option<String>) {
    let mut io = Memory {
        input: input.to_vec(),
        step,
        ..Memory::default()
    };
    let mut stream = Stream::open("Compress.open_reader", kind, &[limit]).unwrap();
    let mut out = Vec::new();
    loop {
        match stream.call(&request("Io.read", 1 << 20, &[]), &mut io) {
            Ok(Reply::Bytes(data)) => {
                assert!(!data.is_empty() && data.len() <= CHUNK);
                out.extend(data);
            }
            Ok(Reply::None) => return (out, None),
            Err(error) => {
                let again = stream.call(&request("Io.read", 1, &[]), &mut io);
                assert_eq!(again, Err(CLOSED.into()));
                return (out, Some(error));
            }
            Ok(other) => panic!("{other:?}"),
        }
    }
}

/// Text that compresses and noise that does not.
fn sample(n: usize) -> Vec<u8> {
    let mut state = 7u32;
    (0..n)
        .map(|i| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            if i / 50_000 % 2 == 0 {
                b"streaming "[i % 10]
            } else {
                (state >> 24) as u8
            }
        })
        .collect()
}

#[test]
fn round_trips_in_any_pieces() {
    for n in [0, 1, 31, 32, 33, BLOCK - 1, BLOCK, BLOCK + 1, 700_000] {
        let data = sample(n);
        for kind in KINDS {
            let pieces: Vec<_> = data.chunks(77_777).collect();
            let packed = encode(kind, &pieces, true);
            assert_eq!(packed, encode(kind, &[&data], true), "{kind} {n}");
            // One byte at a time meets every point where input runs out.
            for step in if n < 100 { [1, 3] } else { [977, 1 << 20] } {
                let result = decode(kind, &packed, step, n.max(1) as i64);
                assert!(
                    result == (data.clone(), None),
                    "{kind} {n} {step} {:?}",
                    result.1
                );
            }
        }
    }
}

#[test]
fn agrees_with_the_buffered_codecs() {
    let data = sample(300_000);
    for kind in KINDS {
        let packed = crate_buffered(&format!("{kind}_compress"), &[&data]);
        assert!(
            decode(kind, &packed, 1000, 300_000) == (data.clone(), None),
            "{kind}"
        );
        let ours = encode(kind, &[&data], true);
        let name = format!("{kind}_decompress");
        assert!(crate_buffered(&name, &[&ours, b"300000"]) == data, "{kind}");
    }
    // The first block of a zstd frame starts with the header used here.
    assert!(crate_buffered("zstd_compress", &[b"x"]).starts_with(&ZSTD_HEADER));
}

fn crate_buffered(op: &str, args: &[&[u8]]) -> Vec<u8> {
    crate::compress::run(op, args).unwrap()
}

#[test]
fn limits_corruption_and_unfinished_streams() {
    let data = sample(200_000);
    for kind in KINDS {
        let packed = encode(kind, &[&data], true);
        for limit in [1, 65_535, 65_536, 199_999] {
            let (out, error) = decode(kind, &packed, 4096, limit);
            assert!(out == data[..limit as usize], "{kind} {limit}");
            assert_eq!(error.as_deref(), Some(EXCEEDED), "{kind} {limit}");
        }
        for cut in [1, 5, 9, packed.len() / 2, packed.len() - 1] {
            let (out, error) = decode(kind, &packed[..cut], 4096, 1 << 30);
            assert!(data.starts_with(&out));
            assert_eq!(error.as_deref(), Some(INVALID), "{kind} {cut}");
        }
        assert_eq!(
            decode(kind, &[], 1, 9),
            (vec![], Some(INVALID.into())),
            "{kind}"
        );
        let partial = encode(kind, &[&data], false);
        assert_eq!(
            decode(kind, &partial, 4096, 1 << 30).1.as_deref(),
            Some(INVALID)
        );
        if kind != "deflate" {
            let mut bad = packed.clone();
            *bad.last_mut().unwrap() ^= 1;
            assert_eq!(
                decode(kind, &bad, 4096, 1 << 30).1.as_deref(),
                Some(INVALID)
            );
        }
        let trailing = [&packed[..], b"garbage"].concat();
        let expected = match kind {
            "gzip" => Some(INVALID),
            "zstd" => Some(TRAILING),
            _ => None,
        };
        let (out, error) = decode(kind, &trailing, 4096, 1 << 30);
        assert!(out == data);
        assert_eq!(error.as_deref(), expected, "{kind}");
    }
    let (a, b) = (
        encode("gzip", &[b"one "], true),
        encode("gzip", &[b"two"], true),
    );
    for step in [1, 100] {
        let members = decode("gzip", &[&a[..], &b].concat(), step, 7);
        assert_eq!(members, (b"one two".to_vec(), None));
    }
    for (limit, error) in [
        (-1, "invalid decompression limit"),
        (0, "decompression limit out of range"),
    ] {
        let opened = Stream::open("Compress.open_reader", "gzip", &[limit]);
        assert_eq!(opened.err().as_deref(), Some(error));
    }
}

#[test]
fn a_flush_makes_the_written_bytes_readable() {
    for kind in KINDS {
        let mut io = Memory::default();
        let mut stream = Stream::open("Compress.open_writer", kind, &[]).unwrap();
        stream
            .call(&request("Io.write", 0, b"hello"), &mut io)
            .unwrap();
        assert!(io.output.is_empty());
        stream.call(&request("Io.flush", 0, &[]), &mut io).unwrap();
        let (out, error) = decode(kind, &io.output, 1, 99);
        // The zstd decoder keeps one window back until the frame ends.
        let expected: &[u8] = if kind == "zstd" { b"" } else { b"hello" };
        assert_eq!(
            (&out[..], error.as_deref()),
            (expected, Some(INVALID)),
            "{kind}"
        );
    }
}

#[test]
fn lines_and_delimiters() {
    let packed = encode("zstd", &[b"one\r\ntwo\n\n\xff\nlast"], true);
    let mut io = Memory {
        input: packed,
        step: 1,
        ..Memory::default()
    };
    let mut stream = Stream::open("Compress.open_reader", "zstd", &[99]).unwrap();
    let mut line = |limit| {
        let mut r = request("Io.read_line", 0, &[]);
        r.line = limit;
        stream.call(&r, &mut io)
    };
    assert_eq!(line(3), Ok(Reply::Text("one".into())));
    assert_eq!(line(3), Ok(Reply::Text("two".into())));
    assert_eq!(line(3), Ok(Reply::Text(String::new())));
    assert_eq!(line(3), Err("invalid UTF-8 line".into()));
    assert_eq!(line(3), Err(CLOSED.into()));
    let packed = encode("gzip", &[b"a,bcd,efg"], true);
    let mut io = Memory {
        input: packed,
        step: 7,
        ..Memory::default()
    };
    let mut stream = Stream::open("Compress.open_reader", "gzip", &[99]).unwrap();
    let mut until = |a, b| {
        let mut r = request("Io.read_until", a, &[]);
        r.b = b;
        stream.call(&r, &mut io)
    };
    assert_eq!(
        until(256, 9),
        Err("expected a delimiter byte of 0..255".into())
    );
    assert_eq!(
        until(44, 0),
        Err("expected a read size of 1..16777216".into())
    );
    assert_eq!(until(44, 9), Ok(Reply::Bytes(b"a,".to_vec())));
    assert_eq!(
        until(44, 3),
        Err("delimiter not found within 3 bytes".into())
    );
    assert_eq!(until(44, 3), Err(CLOSED.into()));
}

#[test]
fn a_wrapped_reader_is_no_writer() {
    let mut io = Memory::default();
    for (open, name) in [("reader", "Io.write"), ("writer", "Io.read")] {
        let params: &[i64] = if open == "reader" { &[1] } else { &[] };
        let mut stream = Stream::open(&format!("Compress.open_{open}"), "zlib", params).unwrap();
        assert_eq!(
            stream.call(&request(name, 1, &[]), &mut io),
            Err(UNAVAILABLE.into())
        );
    }
}

#[test]
fn xxh64_known_answers() {
    let sum = |data: &[u8]| {
        let mut hash = Xxh64::default();
        data.chunks(5).for_each(|piece| hash.update(piece));
        hash.sum()
    };
    assert_eq!(sum(b""), 0xef46_db37_51d8_e999);
    assert_eq!(sum(b"abc"), 0x44bc_2cf5_ad77_0999);
    assert_eq!(
        sum(b"Nobody inspects the spammish repetition"),
        0xfbce_a83c_8a37_8bf1
    );
}

/// The most bytes allocated at once by this thread.
struct Counting;
thread_local! {
    static LIVE: std::cell::Cell<(isize, isize)> = const { std::cell::Cell::new((0, 0)) };
}
fn counted(change: isize) {
    let _ = LIVE.try_with(|c| {
        let (live, peak) = c.get();
        c.set((live + change, peak.max(live + change)));
    });
}
// SAFETY: every call goes to the system allocator unchanged.
unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        counted(layout.size() as isize);
        unsafe { std::alloc::System.alloc(layout) }
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: std::alloc::Layout) {
        counted(-(layout.size() as isize));
        unsafe { std::alloc::System.dealloc(p, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Counts what is written and repeats one piece of input.
struct Endless<'a> {
    piece: &'a [u8],
    left: usize,
    written: usize,
}

impl Inner for Endless<'_> {
    fn read(&mut self, n: usize) -> Result<Option<Vec<u8>>> {
        let n = n.min(self.left).min(self.piece.len());
        self.left -= n;
        Ok((n > 0).then(|| self.piece[..n].to_vec()))
    }
    fn read_at(&mut self, _: i64, _: usize) -> Result<Vec<u8>> {
        unreachable!()
    }
    fn read_window(&mut self, _: i64, _: usize) -> Result<Option<Vec<u8>>> {
        unreachable!()
    }
    fn write_window(&mut self, _: i64, _: &[u8]) -> Result<()> {
        unreachable!()
    }
    fn write(&mut self, data: &[u8]) -> Result<()> {
        self.written += data.len();
        Ok(())
    }
    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

/// 32 MiB pass each codec in either direction, one line or 64 KiB at a time.
/// The memory in use at any time stays below 2 MiB.
#[test]
fn memory_is_bounded() {
    const TOTAL: usize = 32 << 20;
    let line = [&sample(4000)[..], b"\n"].concat();
    let line: Vec<_> = line.iter().map(|b| b & 127).collect();
    let block = line.repeat(16);
    let peak = |run: &mut dyn FnMut()| {
        let start = LIVE.get().0;
        LIVE.set((start, start));
        run();
        LIVE.get().1 - start
    };
    for kind in KINDS {
        let mut io = Endless {
            piece: &[],
            left: 0,
            written: 0,
        };
        let written = peak(&mut || {
            let mut stream = Stream::open("Compress.open_writer", kind, &[]).unwrap();
            for _ in 0..TOTAL / block.len() {
                stream
                    .call(&request("Io.write", 0, &block), &mut io)
                    .unwrap();
            }
            stream
                .call(&request("Compress.finish", 0, &[]), &mut io)
                .unwrap();
        });
        assert!(io.written > 0 && written < 2 << 20, "{kind}: {written}");

        let pieces: Vec<&[u8]> = vec![&block; TOTAL / block.len()];
        let mut io = Memory {
            input: encode(kind, &pieces, true),
            step: usize::MAX,
            ..Memory::default()
        };
        let mut count = 0;
        let read = peak(&mut || {
            let mut stream = Stream::open("Compress.open_reader", kind, &[TOTAL as i64]).unwrap();
            let mut next = request("Io.read_line", 0, &[]);
            next.line = 1 << 16;
            while let Reply::Text(_) = stream.call(&next, &mut io).unwrap() {
                count += 1;
            }
        });
        assert!(count >= TOTAL / block.len() * 16, "{kind}: {count}");
        assert!(read < 2 << 20, "{kind}: {read}");
    }

    // An archive entry of any size, read and skipped.
    let zeros = vec![0; CHUNK];
    let mut io = Endless {
        piece: &zeros,
        left: TOTAL * 2,
        written: 0,
    };
    let entries = peak(&mut || {
        let mut stream = Stream::open("Compress.open_reader", "archive", &[]).unwrap();
        let ints = [TOTAL as i64, 0];
        let mut frame = request("Compress.read_frame", 0, b"open");
        frame.ints = &ints;
        stream.call(&frame, &mut io).unwrap();
        let mut window = request("Compress.window", 1, &[]);
        window.b = 1 << 16;
        assert!(matches!(stream.call(&window, &mut io), Ok(Reply::Bytes(_))));
        frame.data = b"take";
        frame.ints = &[512];
        assert_eq!(stream.call(&frame, &mut io), Ok(Reply::Bytes(vec![0; 512])));
    });
    assert_eq!(io.left, TOTAL - 512);
    assert!(entries < 1 << 20, "{entries}");
}

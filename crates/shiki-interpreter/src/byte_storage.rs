//! ADR 0342. Only the explicit array compatibility view can materialize
//! boxed elements. A slice owns its backing allocation independently.
use crate::{array::Buffer, value::Value as V};
use shiki_syntax::{Diagnostic, Fallible, Literal as L, Span};
use std::sync::{Arc, Mutex, OnceLock};

pub struct Dense {
    data: Arc<Vec<u8>>,
    start: usize,
    end: usize,
    pub(crate) view: OnceLock<Box<[V]>>,
}

impl Dense {
    pub fn bytes(&self) -> &[u8] {
        &self.data[self.start..self.end]
    }
    pub fn values(&self) -> Vec<V> {
        self.bytes().iter().map(|&x| int(x as usize)).collect()
    }
    pub(crate) fn slice(&self, start: usize, end: usize) -> Self {
        Self {
            data: self.data.clone(),
            start: self.start + start,
            end: self.start + end,
            view: OnceLock::new(),
        }
    }
    fn value(self) -> V {
        V::Array(Buffer::Bytes(Arc::new(self)), 1)
    }
}
pub(crate) fn dense(data: Vec<u8>) -> V {
    Dense {
        start: 0,
        end: data.len(),
        data: Arc::new(data),
        view: OnceLock::new(),
    }
    .value()
}
fn int(x: usize) -> V {
    V::Lit(L::Int(x as i64))
}

// A builder publishes immutable prefixes. Even temporary evaluator copies
// may append to the current end. Branching from an older prefix detaches;
// freezing pins the vector so that the next write copies exactly once.
type Builder = Mutex<Arc<Vec<u8>>>;
fn builder(data: Vec<u8>) -> V {
    V::Handle("ByteBuf", Arc::new(Builder::new(Arc::new(data))))
}
pub(crate) fn run(op: &str, args: &[V], span: Span) -> Fallible<V> {
    let bad = || Diagnostic::new("SHK-R008", span, "invalid byte storage");
    let number = |i: usize| usize::try_from(args[i].integer()).map_err(|_| bad());
    let data = |i: usize| match &args[i] {
        V::Array(Buffer::Bytes(d), _) => Ok(d.as_ref()),
        _ => Err(bad()),
    };
    let storage = || match &args[0] {
        V::Handle("ByteBuf", b) => b.downcast_ref::<Builder>().ok_or_else(bad),
        _ => Err(bad()),
    };
    Ok(match op {
        "dense.new" => {
            let mut v = Vec::new();
            v.try_reserve_exact(number(0)?).map_err(|_| bad())?;
            builder(v)
        }
        "dense.filled" => {
            let n = number(0)?;
            let mut v = Vec::new();
            v.try_reserve_exact(n).map_err(|_| bad())?;
            v.resize(n, number(1)? as u8);
            dense(v)
        }
        "dense.len" => int(data(0)?.bytes().len()),
        "dense.at" => {
            let i = number(1)?;
            let x = if let Ok(d) = data(0) {
                d.bytes().get(i).copied()
            } else {
                storage()?.lock().unwrap().get(i).copied()
            };
            int(x.ok_or_else(bad)? as usize)
        }
        "dense.slice" => {
            let (start, end) = (number(1)?, number(2)?);
            if start > end {
                return Err(bad());
            }
            if let Ok(d) = data(0) {
                if end > d.bytes().len() {
                    return Err(bad());
                }
                d.slice(start, end).value()
            } else {
                let b = storage()?.lock().unwrap();
                if end > b.len() {
                    return Err(bad());
                }
                Dense {
                    data: b.clone(),
                    start,
                    end,
                    view: OnceLock::new(),
                }
                .value()
            }
        }
        "dense.push" | "dense.extend" => {
            let used = number(1)?;
            let single;
            let bytes = if op == "dense.push" {
                single = [number(2)? as u8];
                &single[..]
            } else {
                data(2)?.bytes()
            };
            let mut b = storage()?.lock().unwrap();
            if used == b.len() {
                Arc::make_mut(&mut *b).extend_from_slice(bytes);
                args[0].clone()
            } else {
                let mut v = b.get(..used).ok_or_else(bad)?.to_vec();
                v.extend_from_slice(bytes);
                builder(v)
            }
        }
        "dense.utf8" => {
            let V::Lit(L::String(s)) = &args[0] else {
                return Err(bad());
            };
            dense(s.as_bytes().to_vec())
        }
        "dense.valid_utf8" => V::Lit(L::Bool(std::str::from_utf8(data(0)?.bytes()).is_ok())),
        "dense.text" => V::Lit(L::String(
            std::str::from_utf8(data(0)?.bytes())
                .map_err(|_| bad())?
                .into(),
        )),
        "dense.array" => args[0].clone(),
        "dense.pack" => {
            let V::Array(xs, _) = &args[0] else {
                return Err(bad());
            };
            if matches!(xs, Buffer::Bytes(_)) {
                args[0].clone()
            } else {
                dense((0..xs.len()).map(|i| xs.item(i).integer() as u8).collect())
            }
        }
        _ => return Err(bad()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packed(v: &V) -> &Dense {
        let V::Array(Buffer::Bytes(bytes), _) = v else {
            panic!("not dense")
        };
        bytes
    }

    #[test]
    fn one_byte_payload_and_shared_views() {
        let v = run("dense.filled", &[int(1 << 20), int(0xff)], Span::default()).unwrap();
        let d = packed(&v);
        assert_eq!(std::mem::size_of_val(d.bytes()), 1 << 20);
        assert_eq!(d.data.capacity(), 1 << 20);
        let view = d.slice(20, 4096);
        assert!(Arc::ptr_eq(&view.data, &d.data));
        assert_eq!(view.bytes().as_ptr(), d.bytes()[20..].as_ptr());
        assert!(view.view.get().is_none() && d.view.get().is_none());
    }

    #[test]
    fn append_reuses_capacity_and_freezing_detaches() {
        let span = Span::default();
        let buf = run("dense.new", &[int(8192)], span).unwrap();
        let V::Handle(_, handle) = &buf else {
            unreachable!()
        };
        let storage = handle.downcast_ref::<Builder>().unwrap();
        let pointer = storage.lock().unwrap().as_ptr();
        for i in 0..4096 {
            run("dense.push", &[buf.clone(), int(i), int(42)], span).unwrap();
        }
        assert_eq!(pointer, storage.lock().unwrap().as_ptr());
        let view = run("dense.slice", &[buf.clone(), int(0), int(4096)], span).unwrap();
        assert_eq!(pointer, packed(&view).bytes().as_ptr());
        run("dense.push", &[buf.clone(), int(4096), int(43)], span).unwrap();
        assert_ne!(pointer, storage.lock().unwrap().as_ptr());
        assert_eq!(packed(&view).bytes(), &[42; 4096]);
    }

    #[test]
    fn valid_utf8_rfc3629_edge_cases() {
        let span = Span::default();
        let check = |bytes: &[u8], expected: bool| {
            let v = dense(bytes.to_vec());
            let out = run("dense.valid_utf8", &[v], span).unwrap();
            let V::Lit(L::Bool(got)) = out else {
                panic!("expected Bool");
            };
            assert_eq!(got, expected, "bytes={bytes:02x?}");
        };
        // Valid: empty, ASCII, embedded NUL, BOM, 2/3/4-byte boundary scalars.
        check(b"", true);
        check(b"hello world 0123456789", true);
        check(b"\0A\0B\0", true);
        check(&[0xef, 0xbb, 0xbf, b'A'], true);
        check(&[0xc2, 0x80], true);
        check(&[0xdf, 0xbf], true);
        check(&[0xe0, 0xa0, 0x80], true);
        check(&[0xed, 0x9f, 0xbf], true);
        check(&[0xee, 0x80, 0x80], true);
        check(&[0xef, 0xbf, 0xbf], true);
        check(&[0xf0, 0x90, 0x80, 0x80], true);
        check(&[0xf4, 0x8f, 0xbf, 0xbf], true);
        // Invalid: lone continuation, invalid starts, overlongs, surrogates, > U+10FFFF, truncated.
        for bad in [
            &[0x80][..],
            &[0xbf],
            &[0xc0],
            &[0xc1],
            &[0xc0, 0xaf],
            &[0xc1, 0xbf],
            &[0xe0, 0x80, 0xaf],
            &[0xe0, 0x9f, 0xbf],
            &[0xf0, 0x80, 0x80, 0xaf],
            &[0xf0, 0x8f, 0xbf, 0xbf],
            &[0xed, 0xa0, 0x80],
            &[0xed, 0xbf, 0xbf],
            &[0xf4, 0x90, 0x80, 0x80],
            &[0xc2],
            &[0xe2, 0x82],
            &[0xf0, 0x9f, 0x98],
            &[0xf5, 0x80, 0x80, 0x80],
            &[0xff],
        ] {
            check(bad, false);
        }
        // Sliced Dense view with invalid bytes outside the slice.
        let wrapped = dense(vec![
            0xff, 0xc2, 0xa2, 0xe2, 0x82, 0xac, 0xf0, 0x9f, 0x98, 0x80, 0x80,
        ]);
        let valid_slice = run("dense.slice", &[wrapped.clone(), int(1), int(10)], span).unwrap();
        assert!(matches!(
            run("dense.valid_utf8", &[valid_slice], span).unwrap(),
            V::Lit(L::Bool(true))
        ));
        let split_slice = run("dense.slice", &[wrapped, int(1), int(9)], span).unwrap();
        assert!(matches!(
            run("dense.valid_utf8", &[split_slice], span).unwrap(),
            V::Lit(L::Bool(false))
        ));
    }
}

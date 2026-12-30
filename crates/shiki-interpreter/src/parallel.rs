//! ADR 0327. The partition affects scheduling only. Each range contains
//! whole canonical leaves, and errors are consumed in range order.
use crate::value::Value;
use shiki_syntax::{Fallible, Span};
use std::ops::Range;

const BLOCK: usize = 256;
#[cfg(not(target_family = "wasm"))]
thread_local! { static ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

pub struct ArrayJob<'a> {
    pub op: &'a str,
    pub args: &'a [Value],
    pub span: Span,
}

impl ArrayJob<'_> {
    fn input(&self) -> &crate::array::Buffer {
        let Value::Array(xs, _) = &self.args[0] else {
            unreachable!()
        };
        xs
    }

    pub fn leaves(
        &self,
        blocks: Range<usize>,
        mut call: impl FnMut(Vec<Value>) -> Fallible<Value>,
    ) -> Fallible<Vec<Value>> {
        let xs = self.input();
        let mut output = Vec::new();
        for b in blocks {
            let start = b * BLOCK;
            let end = (start + BLOCK).min(xs.len());
            if self.op == "reduce" {
                let mut acc = xs.item(start);
                for i in start + 1..end {
                    acc = call(vec![acc, xs.item(i)])?;
                }
                output.push(acc);
            } else {
                for i in start..end {
                    if self.op == "chunks" {
                        let bounds = xs.item(i);
                        let Value::Array(part, _) =
                            call(vec![bounds.field("0"), bounds.field("1")])?
                        else {
                            unreachable!("checked chunk callback")
                        };
                        output.extend((0..part.len()).map(|j| part.item(j)));
                        continue;
                    }
                    let v = call(vec![xs.item(i)])?;
                    if self.op == "map" {
                        output.push(v);
                    } else if v.truth() {
                        output.push(xs.item(i));
                    }
                }
            }
        }
        Ok(output)
    }

    #[cfg(target_family = "wasm")]
    pub fn serial(&self, mut call: impl FnMut(Vec<Value>) -> Fallible<Value>) -> Fallible<Value> {
        let level = self.leaves(0..self.input().len().div_ceil(BLOCK), &mut call)?;
        self.finish(level, call)
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn run(
        &self,
        stack: usize,
        threaded: bool,
        worker: impl Fn(Range<usize>) -> Fallible<Vec<Value>> + Sync,
        mut call: impl FnMut(Vec<Value>) -> Fallible<Value>,
    ) -> Fallible<Value> {
        let n = self.input().len();
        let blocks = n.div_ceil(BLOCK);
        let width = if !threaded || n < 512 || ACTIVE.get() {
            1
        } else {
            std::thread::available_parallelism()
                .map_or(1, usize::from)
                .min(64)
                .min(blocks)
        };
        let level = if width == 1 {
            self.leaves(0..blocks, &mut call)?
        } else {
            std::thread::scope(|scope| -> Fallible<Vec<Value>> {
                let worker = &worker;
                let mut handles = Vec::new();
                for i in 0..width {
                    let range = i * blocks / width..(i + 1) * blocks / width;
                    let part = range.clone();
                    let handle = std::thread::Builder::new().stack_size(stack).spawn_scoped(
                        scope,
                        move || {
                            ACTIVE.set(true);
                            worker(part)
                        },
                    );
                    handles.push((range, handle));
                }
                let mut values = Vec::new();
                for (range, handle) in handles {
                    values.extend(match handle {
                        Ok(h) => h.join().map_err(|_| {
                            shiki_syntax::Diagnostic::new(
                                "SHK-R010",
                                self.span,
                                "parallel array worker failed",
                            )
                        })??,
                        Err(_) => self.leaves(range, &mut call)?,
                    });
                }
                Ok(values)
            })?
        };
        self.finish(level, call)
    }

    fn finish(
        &self,
        mut level: Vec<Value>,
        mut call: impl FnMut(Vec<Value>) -> Fallible<Value>,
    ) -> Fallible<Value> {
        if self.op != "reduce" {
            return Value::array(level, self.span);
        }
        while level.len() > 1 {
            let mut next = Vec::with_capacity(level.len().div_ceil(2));
            let mut pairs = level.into_iter();
            while let Some(left) = pairs.next() {
                next.push(match pairs.next() {
                    Some(right) => call(vec![left, right])?,
                    None => left,
                });
            }
            level = next;
        }
        let init = self.args[1].clone();
        match level.pop() {
            Some(root) => call(vec![init, root]),
            None => Ok(init),
        }
    }
}

pub fn operation(name: &str) -> Option<&str> {
    let op = name.strip_prefix("par_")?;
    matches!(op, "map" | "filter" | "reduce").then_some(op)
}

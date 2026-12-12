//! Typed VM handles own the same registrations exposed to Rust embedders.
use super::{Result, Value, int, string, sync::handle, text};
use crate::gc::{GcHeap, GcRoot, GcWeak};
use shiki_syntax::{Literal, Span, TUPLE};
use std::sync::Arc;

fn root(value: GcRoot) -> Value {
    Value::Handle("GcRoot", Arc::new(value))
}

fn optional(value: Option<GcRoot>) -> Result<Value> {
    let span = Span::default();
    match value {
        Some(v) => Value::variant("Some", vec![root(v)], span),
        None => Value::variant("None", vec![], span),
    }
    .map_err(|e| e.message.into())
}

pub(super) fn call(name: &str, args: &[Value]) -> Result<Value> {
    let heap = || handle::<GcHeap>(&args[0]);
    let node = || handle::<GcRoot>(&args[0]);
    Ok(match name {
        "Gc.heap" => Value::Handle("GcHeap", Arc::new(GcHeap::new())),
        "Gc.alloc" => root(heap().alloc(text(&args[1]))?),
        "Gc.get" => string(node().get()),
        "Gc.id" => int(node().id()),
        "Gc.link" | "Gc.unlink" => {
            let target = handle::<GcRoot>(&args[1]);
            Value::Lit(Literal::Bool(if name == "Gc.link" {
                node().link(&target)?
            } else {
                node().unlink(&target)?
            }))
        }
        "Gc.child" => {
            let index = usize::try_from(args[1].integer()).map_err(|_| "invalid GC child index")?;
            optional(node().child(index))?
        }
        "Gc.weak" => Value::Handle("GcWeak", Arc::new(node().weak())),
        "Gc.upgrade" => optional(handle::<GcWeak>(&args[0]).upgrade())?,
        "Gc.collect" => int(heap().collect() as i64),
        "Gc.stats" => {
            let stats = heap().stats();
            Value::variant(
                TUPLE,
                vec![
                    int(stats.nodes as i64),
                    int(stats.edges as i64),
                    int(stats.bytes as i64),
                    int(stats.collections),
                ],
                Span::default(),
            )
            .map_err(|e| e.message)?
        }
        _ => unreachable!("checked Gc operation"),
    })
}

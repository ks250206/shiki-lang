//! Traversal state shared by the interpreter and compiled programs. A recipe
//! never holds a live generator. Branches open on demand and close in reverse
//! order, including on a short circuit or a callback trap.
use crate::{
    operations::Operations,
    value::{Key, Pipeline, Source, Stage, Value},
};
use shiki_syntax::{Literal, Span, TUPLE};
use std::{
    ops::Bound::{self, Excluded, Included, Unbounded},
    sync::Arc,
};

pub(crate) struct Cursor<P> {
    input: Input<P>,
    stages: Vec<Stage>,
    span: Span,
}

enum Input<P> {
    Items(Box<dyn Iterator<Item = Value>>, u8),
    Producer(P),
    Pending(Arc<Pipeline>),
    Zip(Box<Cursor<P>>, Box<Cursor<P>>, Option<u128>),
    Chain(Option<Box<Cursor<P>>>, Box<Cursor<P>>),
    // A missing function flattens the items themselves.
    FlatMap(Box<Cursor<P>>, Option<Value>, Option<Box<Cursor<P>>>),
    // Outer cursor, separator, whether first item was yielded, and stashed next item.
    Intersperse(Box<Cursor<P>>, Value, bool, Option<Value>),
    // The recipe, the current pass, and whether it produced an item.
    Cycle(Arc<Pipeline>, Box<Cursor<P>>, bool),
    Reverse(Arc<Pipeline>),
    Unfold(Option<Value>),
}

impl<P> Cursor<P> {
    fn pending(p: &Arc<Pipeline>, span: Span) -> Box<Self> {
        Box::new(Self {
            input: Input::Pending(p.clone()),
            stages: vec![],
            span,
        })
    }

    pub(crate) fn new<M: Operations<Producer = P>>(vm: &M, p: &Pipeline, span: Span) -> Self {
        // A stateless transformation commutes with reverse traversal. Never
        // evaluate discarded leading elements of a reversible input.
        if let Source::Reverse(source) = &p.source
            && matches!(
                source.source,
                Source::Array(_)
                    | Source::Chars(_)
                    | Source::Window(_)
                    | Source::Text(_)
                    | Source::Range(_)
                    | Source::Inclusive(_)
                    | Source::Fixed(..)
                    | Source::Stepped { .. }
            )
            && source
                .stages
                .iter()
                .all(|s| matches!(s, Stage::Map(_) | Stage::Filter(_) | Stage::FilterMap(_)))
        {
            return Self {
                input: Input::Items(owned_items(&source.source, true), 0),
                stages: source.stages.iter().chain(&p.stages).cloned().collect(),
                span,
            };
        }
        let child = |p| Self::pending(p, span);
        let input = match &p.source {
            Source::Generator(name, args) => Input::Producer(vm.producer(name, args, span)),
            Source::Zip(a, b) => Input::Zip(child(a), child(b), upper_bound(b)),
            Source::Chain(a, b) => Input::Chain(Some(child(a)), child(b)),
            Source::FlatMap(a, f) => Input::FlatMap(child(a), Some(f.clone()), None),
            Source::Flatten(a) => Input::FlatMap(child(a), None, None),
            Source::Intersperse(a, sep) => Input::Intersperse(child(a), sep.clone(), false, None),
            Source::Cycle(a) => Input::Cycle(a.clone(), child(a), false),
            Source::Reverse(p) => Input::Reverse(p.clone()),
            Source::Unfold(state) => Input::Unfold(Some(state.clone())),
            source => Input::Items(owned_items(source, false), 0),
        };
        Self {
            input,
            stages: p.stages.clone(),
            span,
        }
    }

    pub(crate) fn next<M: Operations<Producer = P>>(
        &mut self,
        vm: &mut M,
    ) -> Result<Option<Value>, M::Error> {
        self.poll(vm, 0)
    }

    fn poll<M: Operations<Producer = P>>(
        &mut self,
        vm: &mut M,
        level: usize,
    ) -> Result<Option<Value>, M::Error> {
        // A flat_map callback can return a fresh pipeline containing itself,
        // so the static limit on the original recipe alone is insufficient.
        if level >= 512 {
            return Err(shiki_syntax::Diagnostic::new(
                "SHK-R005",
                self.span,
                "iterator depth limit exceeded",
            )
            .into());
        }
        if level == 0 && matches!(self.input, Input::Items(..)) {
            return self.pull(vm, 1);
        }
        M::on_stack(|| self.pull(vm, level + 1))
    }

    fn pull<M: Operations<Producer = P>>(
        &mut self,
        vm: &mut M,
        level: usize,
    ) -> Result<Option<Value>, M::Error> {
        let span = self.span;
        if let Input::Pending(p) = &self.input {
            *self = Self::new(vm, p, span);
        }
        let input = &mut self.input;
        vm.next_item(&mut self.stages, span, |vm| match input {
            Input::Items(items, ticks) => {
                // A single request can skip billions of raw values without
                // running any guest expressions or yielding an item.
                *ticks = ticks.wrapping_add(1);
                if *ticks == 0 || vm.comptime_budget() {
                    vm.check_cancelled(span)?;
                }
                Ok(items.next())
            }
            Input::Producer(producer) => vm.resume(producer, span),
            Input::Unfold(state) => {
                let Some(current) = state.take() else {
                    return Ok(None);
                };
                let Value::Variant(tag, fields, _) =
                    vm.call_method(current, "@next", vec![], span)?
                else {
                    unreachable!("checked Option")
                };
                if tag != "Some" {
                    return Ok(None);
                }
                let Value::Variant(_, pair, _) = &fields[0] else {
                    unreachable!("checked tuple")
                };
                *state = Some(pair[1].clone());
                Ok(Some(pair[0].clone()))
            }
            Input::Zip(left, right, remaining) => {
                if *remaining == Some(0) {
                    return Ok(None);
                }
                let Some(a) = left.poll(vm, level)? else {
                    return Ok(None);
                };
                let Some(b) = right.poll(vm, level)? else {
                    return Ok(None);
                };
                if let Some(limit) = remaining {
                    *limit -= 1;
                }
                Ok(Some(Value::variant(TUPLE, vec![a, b], span)?))
            }
            Input::Chain(left, right) => {
                if let Some(cursor) = left {
                    if let Some(item) = cursor.poll(vm, level)? {
                        return Ok(Some(item));
                    }
                    left.take().unwrap().close(vm)?;
                }
                right.poll(vm, level)
            }
            Input::FlatMap(outer, function, inner) => loop {
                if let Some(cursor) = inner {
                    if let Some(item) = cursor.poll(vm, level)? {
                        return Ok(Some(item));
                    }
                    inner.take().unwrap().close(vm)?;
                }
                let Some(item) = outer.poll(vm, level)? else {
                    return Ok(None);
                };
                let inner_items = match function {
                    Some(f) => vm.apply(f, vec![item], span)?,
                    None => match item {
                        Value::Variant(tag, fields, _) if tag == "Some" || tag == "Ok" => {
                            return Ok(Some(fields[0].clone()));
                        }
                        Value::Variant(tag, _, _) if tag == "None" || tag == "Err" => continue,
                        other => other,
                    },
                };
                let (p, _) = inner_items.pipeline();
                *inner = Some(Self::pending(&p, span));
            },
            Input::Intersperse(outer, sep, started, pending) => {
                if let Some(item) = pending.take() {
                    return Ok(Some(item));
                }
                let Some(item) = outer.poll(vm, level)? else {
                    return Ok(None);
                };
                if !*started {
                    *started = true;
                    return Ok(Some(item));
                }
                *pending = Some(item);
                Ok(Some(sep.clone()))
            }
            // An empty pass ends the cycle, so an empty input stays empty.
            Input::Cycle(recipe, pass, produced) => loop {
                if let Some(item) = pass.poll(vm, level)? {
                    *produced = true;
                    return Ok(Some(item));
                }
                if !std::mem::take(produced) {
                    return Ok(None);
                }
                let finished = std::mem::replace(pass, Self::pending(recipe, span));
                finished.close(vm)?;
            },
            Input::Reverse(p) => {
                // A forward-only input must be finite. Buffer it only on
                // the first actual pull, never for a downstream take(0).
                let mut values = Vec::new();
                let mut cursor = Self::new(vm, p, span);
                let result: Result<(), M::Error> = (|| {
                    while let Some(value) = cursor.poll(vm, level)? {
                        values.push(value);
                    }
                    Ok(())
                })();
                result.and(cursor.close(vm))?;
                let mut items = Box::new(values.into_iter().rev());
                let value = items.next();
                *input = Input::Items(items, 0);
                Ok(value)
            }
            Input::Pending(_) => unreachable!("opened before polling"),
        })
    }

    pub(crate) fn close<M: Operations<Producer = P>>(self, vm: &mut M) -> Result<(), M::Error> {
        M::on_stack(|| match self.input {
            Input::Producer(producer) => vm.close(producer),
            Input::Zip(left, right, _) => right.close(vm).and(left.close(vm)),
            Input::Chain(Some(left), _) => left.close(vm),
            Input::Chain(None, right) => right.close(vm),
            Input::FlatMap(outer, _, inner) => inner
                .map_or(Ok(()), |cursor| cursor.close(vm))
                .and(outer.close(vm)),
            Input::Intersperse(outer, ..) => outer.close(vm),
            Input::Cycle(_, pass, _) => pass.close(vm),
            _ => Ok(()),
        })
    }
}

fn make_entry_tuple(k: &Key, v: &Value) -> Value {
    let d = 1 + v.shallow_depth();
    Value::Variant(TUPLE.into(), Arc::from([k.value(), v.clone()]), d)
}

// A suspended loop must own its input. Pull small chunks from BTreeMap/BTreeSet
// so we amortize root-to-leaf descents and key clones by 64x while keeping
// memory bounded even when the caller consumes just one element.
fn owned_items(source: &Source, rev: bool) -> Box<dyn Iterator<Item = Value>> {
    const CHUNK: usize = 64;
    fn direction(
        it: impl DoubleEndedIterator<Item = Value> + 'static,
        rev: bool,
    ) -> Box<dyn Iterator<Item = Value>> {
        if rev {
            Box::new(it.rev())
        } else {
            Box::new(it)
        }
    }
    match source.clone() {
        Source::Array(xs) => direction((0..xs.len()).map(move |i| xs.item(i)), rev),
        Source::Window(w) => direction((w.lo..w.hi).map(move |i| w.buffer.item(i)), rev),
        Source::Text(v) => crate::views::chars(v, rev),
        Source::Heap(q) => Box::new(q.priority_order()),
        Source::Chars(s) => {
            let (mut start, mut end) = (0, s.len());
            Box::new(std::iter::from_fn(move || {
                let mut chars = s[start..end].chars();
                let ch = if rev {
                    let c = chars.next_back()?;
                    end -= c.len_utf8();
                    c
                } else {
                    let c = chars.next()?;
                    start += c.len_utf8();
                    c
                };
                Some(Value::Lit(Literal::Char(ch)))
            }))
        }
        Source::Fixed(start, end, inclusive) => {
            let one = start.width().from_int(1).expect("1 fits every width");
            let within =
                move |x: &shiki_syntax::Fixed| *x >= start && (*x < end || inclusive && *x <= end);
            let first = if rev {
                if inclusive {
                    Some(end)
                } else {
                    end.binary("-", one)
                }
            } else {
                Some(start)
            };
            let step = if rev { "-" } else { "+" };
            Box::new(
                std::iter::successors(first.filter(within), move |x| {
                    x.binary(step, one).filter(within)
                })
                .map(|x| Value::Lit(Literal::Fixed(Box::new(x)))),
            )
        }
        Source::Range(range) => direction(range.map(|n| Value::Lit(Literal::Int(n))), rev),
        Source::Inclusive(range) => direction(range.map(|n| Value::Lit(Literal::Int(n))), rev),
        Source::Stepped { start, step, count } => direction(
            (0..count).map(move |i| {
                let n = i128::from(start) + i128::from(i) * i128::from(step);
                Value::Lit(Literal::Int(n as i64))
            }),
            rev,
        ),
        Source::Keys(map) | Source::Values(map) | Source::Entries(map) => {
            let mode = match source {
                Source::Keys(_) => 0u8,
                Source::Values(_) => 1u8,
                _ => 2u8,
            };
            let mut start: Bound<Key> = Unbounded;
            let mut buf: Vec<Value> = Vec::new();
            let mut done = false;
            Box::new(std::iter::from_fn(move || {
                if let Some(v) = buf.pop() {
                    return Some(v);
                }
                if done {
                    return None;
                }
                let mut last: Option<&Key> = None;
                for k in map
                    .ordered_keys()
                    .range((start.as_ref(), Unbounded))
                    .take(CHUNK)
                {
                    buf.push(match mode {
                        0 => k.value(),
                        1 => map.get(k).unwrap().clone(),
                        _ => make_entry_tuple(k, map.get(k).unwrap()),
                    });
                    last = Some(k);
                }
                if buf.len() < CHUNK {
                    done = true;
                } else if let Some(k) = last {
                    start = Excluded(k.clone());
                }
                buf.reverse();
                buf.pop()
            }))
        }
        Source::MapRange(map, mut start, end) => {
            let mut buf: Vec<Value> = Vec::new();
            let mut done = false;
            Box::new(std::iter::from_fn(move || {
                if let Some(v) = buf.pop() {
                    return Some(v);
                }
                if done {
                    return None;
                }
                let mut last: Option<&Key> = None;
                for k in map
                    .ordered_keys()
                    .range((start.as_ref(), end.as_ref()))
                    .take(CHUNK)
                {
                    buf.push(make_entry_tuple(k, map.get(k).unwrap()));
                    last = Some(k);
                }
                if buf.len() < CHUNK || matches!((last, &end), (Some(k), Included(e)) if k == e) {
                    done = true;
                } else if let Some(k) = last {
                    start = Excluded(k.clone());
                }
                buf.reverse();
                buf.pop()
            }))
        }
        Source::Set(set) => {
            let mut start: Bound<Key> = Unbounded;
            let mut buf: Vec<Value> = Vec::new();
            let mut done = false;
            Box::new(std::iter::from_fn(move || {
                if let Some(v) = buf.pop() {
                    return Some(v);
                }
                if done {
                    return None;
                }
                let mut last: Option<&Key> = None;
                for k in set.range((start.as_ref(), Unbounded)).take(CHUNK) {
                    buf.push(k.value());
                    last = Some(k);
                }
                if buf.len() < CHUNK {
                    done = true;
                } else if let Some(k) = last {
                    start = Excluded(k.clone());
                }
                buf.reverse();
                buf.pop()
            }))
        }
        Source::SetRange(set, mut start, end) => {
            let mut buf: Vec<Value> = Vec::new();
            let mut done = false;
            Box::new(std::iter::from_fn(move || {
                if let Some(v) = buf.pop() {
                    return Some(v);
                }
                if done {
                    return None;
                }
                let mut last: Option<&Key> = None;
                for k in set.range((start.as_ref(), end.as_ref())).take(CHUNK) {
                    buf.push(k.value());
                    last = Some(k);
                }
                if buf.len() < CHUNK || matches!((last, &end), (Some(k), Included(e)) if k == e) {
                    done = true;
                } else if let Some(k) = last {
                    start = Excluded(k.clone());
                }
                buf.reverse();
                buf.pop()
            }))
        }
        Source::EnumSet(set) => {
            let items = set.to_values();
            direction(items.into_iter(), rev)
        }
        Source::EnumMapKeys(map) => direction(
            (0..map.values.len()).map(move |i| map.layout.variant_value(i)),
            rev,
        ),
        Source::EnumMapValues(map) => direction(
            (0..map.values.len()).map(move |i| map.values[i].clone()),
            rev,
        ),
        Source::EnumMapEntries(map) => direction(
            (0..map.values.len()).map(move |i| {
                let k = map.layout.variant_value(i);
                let v = map.values[i].clone();
                let d = 1 + v.shallow_depth().max(1);
                Value::Variant(TUPLE.into(), Arc::from([k, v]), d)
            }),
            rev,
        ),
        _ => unreachable!("handled by Cursor"),
    }
}

// zip pulls left first. A known right-hand bound prevents even one extra
// callback on the left. Use u128 because Int.MIN..=Int.MAX has 2^64 items.
pub(crate) fn upper_bound(p: &Pipeline) -> Option<u128> {
    let initial = match &p.source {
        Source::Heap(q) => Some(q.len() as u128),
        Source::Array(xs) => Some(xs.len() as u128),
        Source::Window(w) => Some(w.len() as u128),
        Source::Text(v) => Some(v.len() as u128),
        Source::Keys(m) | Source::Values(m) | Source::Entries(m) | Source::MapRange(m, ..) => {
            Some(m.len() as u128)
        }
        Source::Set(s) | Source::SetRange(s, ..) => Some(s.len() as u128),
        Source::EnumSet(s) => Some(s.len() as u128),
        Source::EnumMapKeys(m) | Source::EnumMapValues(m) | Source::EnumMapEntries(m) => {
            Some(m.values.len() as u128)
        }
        Source::Range(r) => Some((i128::from(r.end) - i128::from(r.start)).max(0) as u128),
        Source::Inclusive(r) => {
            Some((i128::from(*r.end()) - i128::from(*r.start()) + 1).max(0) as u128)
        }
        Source::Stepped { count, .. } => Some(u128::from(*count)),
        Source::Reverse(before) => upper_bound(before),
        Source::Intersperse(before, _) => upper_bound(before).and_then(|n| {
            if n == 0 {
                Some(0)
            } else {
                n.checked_add(n - 1)
            }
        }),
        _ => None,
    };
    p.stages.iter().fold(initial, |limit, stage| match stage {
        Stage::Take(n) => Some(limit.unwrap_or(u128::MAX).min(u128::from(*n))),
        Stage::Skip(n) => limit.map(|len| len.saturating_sub(u128::from(*n))),
        Stage::StepBy { step, .. } => limit.map(|len| len.div_ceil(u128::from(*step))),
        _ => limit,
    })
}

/// Exact element count for pipelines with no callbacks, generators or filters.
pub(crate) fn exact_len(p: &Pipeline) -> Option<u128> {
    let mut len = match &p.source {
        Source::Heap(q) => q.len() as u128,
        Source::Array(xs) => xs.len() as u128,
        Source::Window(w) => w.len() as u128,
        Source::Text(v) => v.len() as u128,
        Source::Keys(m) | Source::Values(m) | Source::Entries(m) => m.len() as u128,
        Source::Set(s) => s.len() as u128,
        Source::EnumSet(s) => s.len() as u128,
        Source::EnumMapKeys(m) | Source::EnumMapValues(m) | Source::EnumMapEntries(m) => {
            m.values.len() as u128
        }
        Source::Range(r) => (i128::from(r.end) - i128::from(r.start)).max(0) as u128,
        Source::Inclusive(r) => (i128::from(*r.end()) - i128::from(*r.start()) + 1).max(0) as u128,
        Source::Stepped { count, .. } => u128::from(*count),
        Source::Reverse(before) => exact_len(before)?,
        Source::Intersperse(before, _) => {
            let n = exact_len(before)?;
            if n == 0 { 0 } else { n.checked_add(n - 1)? }
        }
        Source::Zip(a, b) => exact_len(a)?.min(exact_len(b)?),
        Source::Chain(a, b) => exact_len(a)?.checked_add(exact_len(b)?)?,
        _ => return None,
    };
    for stage in &p.stages {
        match stage {
            Stage::Take(n) => len = len.min(u128::from(*n)),
            Stage::Skip(n) => len = len.saturating_sub(u128::from(*n)),
            Stage::StepBy { step, remaining } => {
                if *remaining != 0 {
                    return None;
                }
                len = len.div_ceil(u128::from(*step));
            }
            _ => return None,
        }
    }
    Some(len)
}

/// Whether `Source::Reverse(p)` traverses `p` backwards lazily without
/// buffering elements.
pub(crate) fn is_direct_reverse(p: &Pipeline) -> bool {
    p.stages.is_empty()
        && matches!(
            p.source,
            Source::Array(_)
                | Source::Chars(_)
                | Source::Range(_)
                | Source::Inclusive(_)
                | Source::Fixed(..)
                | Source::Stepped { .. }
        )
}

//! Traversal state shared by the interpreter and compiled programs. A recipe
//! never holds a live generator. Branches open on demand and close in reverse
//! order, including on a short circuit or a callback trap.
use crate::{
    operations::Operations,
    value::{Key, Pipeline, Source, Stage, Value},
};
use shiki_syntax::{Literal, Span, TUPLE};
use std::{
    ops::Bound::{Excluded, Unbounded},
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
    FlatMap(Box<Cursor<P>>, Value, Option<Box<Cursor<P>>>),
    Reverse(Arc<Pipeline>),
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
                Source::Array(_) | Source::Chars(_) | Source::Range(_) | Source::Inclusive(_)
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
            Source::FlatMap(a, f) => Input::FlatMap(child(a), f.clone(), None),
            Source::Reverse(p) => Input::Reverse(p.clone()),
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
                if *ticks == 0 {
                    vm.check_cancelled(span)?;
                }
                Ok(items.next())
            }
            Input::Producer(producer) => vm.resume(producer, span),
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
                let (p, _) = vm.apply(function, vec![item], span)?.pipeline();
                *inner = Some(Self::pending(&p, span));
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
            _ => Ok(()),
        })
    }
}

// A suspended loop must own its input. Keep only the last map/set key or
// array index even when the loop consumes just one element.
fn owned_items(source: &Source, rev: bool) -> Box<dyn Iterator<Item = Value>> {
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
    let mut previous = None::<Key>;
    match source.clone() {
        Source::Array(xs) => direction((0..xs.len()).map(move |i| xs.item(i)), rev),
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
        Source::Range(range) => direction(range.map(|n| Value::Lit(Literal::Int(n))), rev),
        Source::Inclusive(range) => direction(range.map(|n| Value::Lit(Literal::Int(n))), rev),
        Source::Keys(map) | Source::Values(map) => {
            let keys = matches!(source, Source::Keys(_));
            Box::new(std::iter::from_fn(move || {
                let start = previous.as_ref().map_or(Unbounded, Excluded);
                let (k, v) = map.range((start, Unbounded)).next()?;
                previous = Some(k.clone());
                Some(if keys { k.value() } else { v.clone() })
            }))
        }
        Source::Set(set) => Box::new(std::iter::from_fn(move || {
            let start = previous.as_ref().map_or(Unbounded, Excluded);
            let key = set.range((start, Unbounded)).next()?;
            previous = Some(key.clone());
            Some(key.value())
        })),
        _ => unreachable!("handled by Cursor"),
    }
}

// zip pulls left first. A known right-hand bound prevents even one extra
// callback on the left. Use u128 because Int.MIN..=Int.MAX has 2^64 items.
fn upper_bound(p: &Pipeline) -> Option<u128> {
    let initial = match &p.source {
        Source::Heap(q) => Some(q.len() as u128),
        Source::Array(xs) => Some(xs.len() as u128),
        Source::Keys(m) | Source::Values(m) => Some(m.len() as u128),
        Source::Set(s) => Some(s.len() as u128),
        Source::Range(r) => Some((i128::from(r.end) - i128::from(r.start)).max(0) as u128),
        Source::Inclusive(r) => {
            Some((i128::from(*r.end()) - i128::from(*r.start()) + 1).max(0) as u128)
        }
        Source::Reverse(before) => upper_bound(before),
        _ => None,
    };
    p.stages.iter().fold(initial, |limit, stage| match stage {
        Stage::Take(n) => Some(limit.unwrap_or(u128::MAX).min(u128::from(*n))),
        Stage::Skip(n) => limit.map(|len| len.saturating_sub(u128::from(*n))),
        Stage::StepBy { step, .. } => limit.map(|len| len.div_ceil(u128::from(*step))),
        _ => limit,
    })
}

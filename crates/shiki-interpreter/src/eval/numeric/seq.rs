//! Loops over the lazy sequences of ranges and arrays (#1159):
//! `iter()`, `enumerate()`, `zip()`, `step_by()` and `rev()`, in any order,
//! run as counted loops without building an iterator or a tuple.
//!
//! Every item of such a sequence is a function of its position. A range or
//! the index of an array starts somewhere and moves by a fixed step, and
//! `rev` and `step_by` change only those two numbers. Positions are compared
//! with the last one rather than the count, because `Int.MIN..=Int.MAX`
//! holds 2^64 integers. Starts and steps wrap: an item that is reached is
//! always in range.
//!
//! The evaluator traps where `enumerate` would give the index `Int.MAX`. A
//! sequence that gets there ends before that item, with a mark that the
//! next pull traps. The bounds are settled before the loop starts, so an
//! iteration pays nothing for it.
use super::*;

/// The items at each position.
pub(super) enum Seq {
    /// Integers, or the items of an array at them.
    Leaf {
        items: Option<Reg>,
        /// The first integer: 0 when absent.
        start: Option<Reg>,
        /// The distance between two integers: 1 when absent.
        step: Option<Reg>,
    },
    Pair(Box<Seq>, Box<Seq>),
}

/// A sequence and the registers that tell whether it is empty and, if not,
/// its last position.
struct Bounded {
    seq: Seq,
    empty: Reg,
    last: Reg,
    /// Whether the pull after the last item traps instead of ending the
    /// sequence, where `enumerate` may run out of indices.
    overflow: Option<Reg>,
    /// `empty` and `last` as if no index ran out, where the evaluator knows
    /// them before it pulls (`cursor::upper_bound`): `zip` ends there
    /// without another pull.
    bound: Option<(Reg, Reg)>,
    /// Whether it has no more items than some array.
    short: bool,
}

/// The first index that `enumerate` cannot give: it counts one past each.
fn lost_index() -> u64 {
    #[cfg(test)]
    if let Some(index) = super::constructs::LOST_INDEX.get() {
        return index;
    }
    i64::MAX as u64
}

impl Seq {
    fn leaves(&mut self, change: &mut impl FnMut(&mut Option<Reg>, &mut Option<Reg>)) {
        match self {
            Self::Leaf { start, step, .. } => change(start, step),
            Self::Pair(a, b) => {
                a.leaves(change);
                b.leaves(change);
            }
        }
    }
}

/// The register that holds the integer of each leaf at the current
/// position, in order, and the step to add to it.
type Cursors = Vec<(Reg, Option<Reg>)>;

impl<'e> Compiler<'e> {
    /// Whether `e` is a chain of the sequence methods over a range or an
    /// `iter()`. A plain range or array has loops of its own.
    pub(super) fn is_sequence(&self, e: &Expr) -> bool {
        let ExprKind::Method(base, name, args) = &e.kind else {
            return false;
        };
        if self.rewritten(e) || !self.built_in(name) {
            return false;
        }
        match (name.text.as_str(), &args[..]) {
            ("iter", []) => true,
            ("rev" | "enumerate", []) | ("step_by", [_]) => self.is_source(base),
            ("zip", [_]) => self.is_source(base),
            _ => false,
        }
    }

    fn is_source(&self, e: &Expr) -> bool {
        self.is_range(e) || self.is_sequence(e)
    }

    fn is_range(&self, e: &Expr) -> bool {
        matches!(&e.kind, ExprKind::Binary(op, ..) if op == "..<" || op == "..=")
            && !self.rewritten(e)
    }

    /// Evaluate a sequence in the evaluator's order: each receiver before
    /// its arguments, and a step is checked before anything after it runs.
    fn sequence(&mut self, e: &'e Expr) -> Option<Bounded> {
        if self.is_range(e) {
            let ExprKind::Binary(op, low, high) = &e.kind else {
                unreachable!("a range")
            };
            // A later argument may assign what the bounds were read from.
            let low = self.snapshot(low)?;
            let high = self.snapshot(high)?;
            if (low.ty, high.ty) != (Scalar(Int), Scalar(Int)) {
                return self.type_reject();
            }
            return Some(self.bounded(None, Some(low), low, high, op == "..="));
        }
        if !self.is_sequence(e) {
            // `zip` takes an array as it takes its `iter()`.
            return self.items(e);
        }
        let ExprKind::Method(base, name, args) = &e.kind else {
            unreachable!("a sequence method")
        };
        if name.text == "iter" {
            return self.items(base);
        }
        let mut s = self.sequence(base)?;
        match name.text.as_str() {
            "rev" => {
                // All of it is pulled before the last item is known.
                if let Some(overflow) = s.overflow {
                    s.empty = self.bits(Op::BitOr, s.empty, overflow);
                }
                let last = s.last;
                s.seq.leaves(&mut |start, step| {
                    // The last integer becomes the first.
                    let distance = match step {
                        None => last,
                        Some(step) => self.wrapping(IntBinary::WrappingMul, last, *step, e.span),
                    };
                    *start = Some(match start {
                        None => distance,
                        Some(start) => {
                            self.wrapping(IntBinary::WrappingAdd, *start, distance, e.span)
                        }
                    });
                    let back = match step {
                        None => self.constant(Int, u64::MAX),
                        Some(step) => {
                            let d = self.reg(Scalar(Int));
                            self.emit(Op::IntUn(IntUnary::WrappingNeg, d.id, step.id));
                            d
                        }
                    };
                    *step = Some(back);
                });
            }
            "step_by" => {
                let k = self.expr(&args[0])?;
                if k.ty != Scalar(Int) {
                    return self.type_reject();
                }
                let k = self.snapshot_word(k);
                let before = s.last;
                s.last = self.stepped(before, k, e.span);
                if let Some((_, last)) = &mut s.bound {
                    *last = if last.id == before.id {
                        s.last
                    } else {
                        self.stepped(*last, k, e.span)
                    };
                }
                s.seq.leaves(&mut |_, step| {
                    *step = Some(match step {
                        None => k,
                        Some(step) => self.wrapping(IntBinary::WrappingMul, *step, k, e.span),
                    });
                });
            }
            // The position is one more sequence of integers.
            "enumerate" => {
                let index = Seq::Leaf {
                    items: None,
                    start: None,
                    step: None,
                };
                s.seq = Seq::Pair(Box::new(index), Box::new(s.seq));
                if !s.short {
                    let lost = self.constant(Int, lost_index());
                    let kept = self.constant(Int, lost_index() - 1);
                    let overflow = self.bits(Op::LeU64, lost, s.last);
                    s.overflow = Some(match s.overflow {
                        None => overflow,
                        Some(earlier) => self.bits(Op::BitOr, earlier, overflow),
                    });
                    let last = self.reg(Scalar(Int));
                    self.emit(Op::MinU64(last.id, s.last.id, kept.id));
                    s.last = last;
                }
            }
            _ => {
                let other = self.sequence(&args[0])?;
                let empty = self.bits(Op::BitOr, s.empty, other.empty);
                let last = self.reg(Scalar(Int));
                self.emit(Op::MinU64(last.id, s.last.id, other.last.id));
                s = Bounded {
                    overflow: self.zip_overflow(&s, &other, empty, last),
                    seq: Seq::Pair(Box::new(s.seq), Box::new(other.seq)),
                    empty,
                    last,
                    bound: None,
                    short: s.short || other.short,
                };
            }
        }
        Some(s)
    }

    /// Whether the pull after the last pair of `a.zip(b)` traps. It pulls
    /// `a` first, but neither where `b` is known to have ended.
    fn zip_overflow(&mut self, a: &Bounded, b: &Bounded, empty: Reg, last: Reg) -> Option<Reg> {
        if a.overflow.is_none() && b.overflow.is_none() {
            return None;
        }
        let never = self.constant(Bool, 0);
        let [of_a, of_b] = [a, b].map(|s| s.overflow.unwrap_or(never));
        // The one that ends first decides, and `a` where both do.
        let no_later = self.bits(Op::LeU64, a.last, b.last);
        let b_has_items = self.not(b.empty);
        let no_later = self.bits(Op::BitAnd, no_later, b_has_items);
        let a_ends = self.bits(Op::BitOr, a.empty, no_later);
        let b_ends = self.not(a_ends);
        let from_a = self.bits(Op::BitAnd, a_ends, of_a);
        let from_b = self.bits(Op::BitAnd, b_ends, of_b);
        let overflow = self.bits(Op::BitOr, from_a, from_b);
        let Some((bound_empty, bound_last)) = b.bound else {
            return Some(overflow);
        };
        let at_bound = self.bits(Op::EqU64, last, bound_last);
        let has_items = self.not(empty);
        let at_bound = self.bits(Op::BitAnd, at_bound, has_items);
        let at_bound = self.bits(Op::BitOr, at_bound, bound_empty);
        let pulls = self.not(at_bound);
        Some(self.bits(Op::BitAnd, overflow, pulls))
    }

    /// A Bool from two words.
    fn bits(&mut self, op: fn(usize, usize, usize) -> Op, x: Reg, y: Reg) -> Reg {
        let d = self.reg(Scalar(Bool));
        self.emit(op(d.id, x.id, y.id));
        d
    }

    fn not(&mut self, x: Reg) -> Reg {
        let d = self.reg(Scalar(Bool));
        self.emit(Op::NotBool(d.id, x.id));
        d
    }

    fn stepped(&mut self, before: Reg, k: Reg, span: Span) -> Reg {
        let last = self.reg(Scalar(Int));
        self.emit(Op::StepBy(
            last.id as u32,
            before.id as u32,
            k.id as u32,
            span,
        ));
        last
    }

    fn bounded(
        &mut self,
        items: Option<Reg>,
        start: Option<Reg>,
        low: Reg,
        high: Reg,
        inclusive: bool,
    ) -> Bounded {
        let [empty, last] = [self.reg(Scalar(Bool)), self.reg(Scalar(Int))];
        self.emit(Op::RangeLast(
            empty.id as u32,
            last.id as u32,
            low.id as u32,
            high.id as u32,
            inclusive,
        ));
        Bounded {
            seq: Seq::Leaf {
                items,
                start,
                step: None,
            },
            empty,
            last,
            overflow: None,
            bound: Some((empty, last)),
            short: items.is_some(),
        }
    }

    /// The items of an array as it is when the loop starts.
    fn items(&mut self, e: &'e Expr) -> Option<Bounded> {
        let (snapshot, len) = self.array_snapshot(e)?;
        let zero = self.constant(Int, 0);
        Some(self.bounded(Some(snapshot), None, zero, len, false))
    }

    fn snapshot_word(&mut self, r: Reg) -> Reg {
        let d = self.reg(r.ty);
        self.emit(Op::Copy(d.id, r.id));
        d
    }

    fn wrapping(&mut self, op: IntBinary, x: Reg, y: Reg, span: Span) -> Reg {
        let d = self.reg(Scalar(Int));
        self.emit(Op::IntBin(op, d.id, x.id, y.id, span));
        d
    }

    /// Bind the items at the current position to a loop pattern.
    fn bind_item(
        &mut self,
        p: &'e shiki_syntax::Pattern,
        seq: &Seq,
        cursors: &mut impl Iterator<Item = Reg>,
        span: Span,
    ) -> Option<()> {
        match seq {
            Seq::Pair(a, b) => match &p.kind {
                PatKind::Variant(tag, parts)
                    if crate::types::tag(&tag.text) == shiki_syntax::TUPLE =>
                {
                    let [first, second] = &parts[..] else {
                        return None;
                    };
                    self.bind_item(first, a, cursors, span)?;
                    self.bind_item(second, b, cursors, span)
                }
                PatKind::Wild => {
                    seq.skip(cursors);
                    Some(())
                }
                // The pair itself has a name.
                _ => {
                    let pair = self.item(seq, cursors, span)?;
                    self.bind_loaded(p, pair)
                }
            },
            Seq::Leaf { items, .. } => {
                if matches!(&p.kind, PatKind::Wild)
                    || matches!(&p.kind, PatKind::Bind(n) if n.text == "_")
                {
                    cursors.next();
                    return Some(());
                }
                let item = self.item(seq, cursors, span)?;
                // A loop variable cannot be assigned, so an integer is read
                // from its cursor.
                if items.is_none()
                    && let PatKind::Bind(n) = &p.kind
                {
                    self.locals.push((&n.text, item));
                    return Some(());
                }
                self.bind_loaded(p, item)
            }
        }
    }

    fn bind_loaded(&mut self, p: &'e shiki_syntax::Pattern, item: Reg) -> Option<()> {
        if let PatKind::Bind(n) = &p.kind {
            self.bind_local((&n.text, item));
            return Some(());
        }
        // The parts are copied out of the item, which ends here.
        let mut next = vec![];
        self.val_pattern(p, item, &mut next)?;
        if !next.is_empty() {
            return None;
        }
        self.done(item);
        Some(())
    }

    /// The items at the current position as one value.
    fn item(
        &mut self,
        seq: &Seq,
        cursors: &mut impl Iterator<Item = Reg>,
        span: Span,
    ) -> Option<Reg> {
        match seq {
            Seq::Leaf { items, .. } => {
                let i = cursors.next().expect("a cursor for each leaf");
                match items {
                    None => Some(i),
                    Some(xs) => self.load(*xs, i, span),
                }
            }
            Seq::Pair(a, b) => {
                let regs = [self.item(a, cursors, span)?, self.item(b, cursors, span)?];
                let ty = self.shape(Shape::Tuple(regs.iter().map(|r| r.ty).collect()));
                let mut parts = Vec::with_capacity(2);
                for r in regs {
                    let take = self.temp(r);
                    parts.push((self.slot(r)?, take));
                }
                let tag = crate::value::Tag::from_static(shiki_syntax::TUPLE);
                self.make(ty, Make::Variant(tag, parts), span)
            }
        }
    }

    /// `for p in e` over a sequence. The loop's probe is open already.
    pub(super) fn sequence_loop(
        &mut self,
        p: &'e shiki_syntax::Pattern,
        e: &'e Expr,
        label: Option<&Name>,
        body: &'e Expr,
        span: Span,
        probe: Option<usize>,
    ) -> Option<()> {
        let snapshots = self.snapshots.len();
        let mut s = self.sequence(e)?;
        let position = self.reg(Scalar(Int));
        let zero = self.constant(Int, 0);
        let empty = self.pc();
        self.emit(Op::Branch(s.empty.id, true, 0));
        self.emit(Op::Copy(position.id, zero.id));
        let mut cursors: Cursors = vec![];
        s.seq.leaves(&mut |start, step| {
            // The integers from 0 in steps of 1 are the positions.
            if start.is_none() && step.is_none() {
                cursors.push((position, None));
                return;
            }
            let cursor = self.reg(Scalar(Int));
            self.emit(Op::Copy(cursor.id, start.unwrap_or(zero).id));
            cursors.push((cursor, *step));
        });
        let start = self.pc();
        let depth = self.locals.len();
        self.bind_item(p, &s.seq, &mut cursors.iter().map(|c| c.0), e.span)?;
        self.loops.push(LoopCtx {
            label: label.map(|l| l.text.clone()),
            local_depth: self.locals.len(),
            breaks: vec![],
            continues: vec![],
        });
        self.loop_body(probe, body)?;
        let ctx = self.loops.pop().unwrap();
        let next = self.pc();
        let done = self.reg(Scalar(Bool));
        self.emit(Op::EqU64(done.id, position.id, s.last.id));
        let end = self.pc();
        self.emit(Op::Branch(done.id, true, 0));
        self.emit(Op::IncI64(position.id));
        for (cursor, step) in cursors {
            match step {
                _ if cursor.id == position.id => {}
                None => self.emit(Op::IncI64(cursor.id)),
                Some(step) => self.emit(Op::IntBin(
                    IntBinary::WrappingAdd,
                    cursor.id,
                    cursor.id,
                    step.id,
                    span,
                )),
            }
        }
        self.emit(Op::Jump(start, span));
        self.patch(empty);
        self.patch(end);
        if let Some(overflow) = s.overflow {
            let ends = self.pc();
            self.emit(Op::Branch(overflow.id, false, 0));
            self.emit(Op::IndexOverflow(span));
            self.patch(ends);
        }
        let after = self.pc();
        for b in ctx.breaks {
            self.patch_to(b, after);
        }
        for c in ctx.continues {
            self.patch_to(c, next);
        }
        self.end_loops(1);
        // The loop variables and the snapshots end with the loop.
        while self.locals.len() > depth {
            let (_, r) = self.locals.pop().unwrap();
            self.release(r);
        }
        while self.snapshots.len() > snapshots {
            let r = self.snapshots.pop().unwrap();
            self.release(r);
        }
        Some(())
    }
}

impl Seq {
    fn skip(&self, cursors: &mut impl Iterator<Item = Reg>) {
        match self {
            Self::Leaf { .. } => {
                cursors.next();
            }
            Self::Pair(a, b) => {
                a.skip(cursors);
                b.skip(cursors);
            }
        }
    }
}

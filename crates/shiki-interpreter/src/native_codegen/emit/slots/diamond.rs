//! Run both arms of a small scalar conditional and select the results (#1255).
//!
//! `crc = if crc & 1 != 0 { (crc >> 1) ^ poly } else { crc >> 1 }` branches on
//! data, so half of the predictions fail, and each costs more than both arms.
//! Registers are all that such a [`Diamond`] touches.
//!
//! An arm may trap only on overflow. The result of the operation that
//! overflows is then simply unused, and its flag counts only if the condition
//! takes that arm. In this case the original branch runs after all. Its arm
//! repeats the operations, and traps at the same place with the same message. A
//! division by zero would stop the program at once, so such an arm keeps its
//! branch. A counted loop can have a copy in either case.
use super::*;
use crate::ir::{intrinsic::Intrinsic, seq};

/// Operations other than literals, per arm.
const MAX_OPS: usize = 4;
/// Values that differ between the arms.
const MAX_RESULTS: usize = 4;

/// The branch of a block whose two edges meet again in `join`. Each passes at
/// most one block, its arm, that only this edge enters.
pub(super) struct Diamond {
    pub arms: [Option<usize>; 2],
    pub join: usize,
}

impl Diamond {
    pub fn blocks(&self) -> impl Iterator<Item = usize> {
        self.arms.into_iter().flatten().chain([self.join])
    }
}

fn sides(f: &Function, head: usize) -> Option<[&Edge; 2]> {
    match &f.blocks[head].terminator.as_ref()?.kind {
        Exit::Branch { then_, else_, .. } => Some([then_, else_]),
        _ => None,
    }
}

/// The shape alone. No edge of it may close a cycle, which `forward` decides.
pub(super) fn shape(
    f: &Function,
    preds: &[Vec<usize>],
    head: usize,
    forward: impl Fn(usize, usize) -> bool,
) -> Option<Diamond> {
    let [x, y] = sides(f, head)?.map(|e| e.target.0);
    let arm = |b: usize| match &f.blocks[b].terminator.as_ref()?.kind {
        Exit::Jump(e) if preds[b] == [head] => Some(e.target.0),
        _ => None,
    };
    let (arms, join) = match (arm(x), arm(y)) {
        _ if x == y => ([None, None], x),
        (Some(a), Some(b)) if a == b => ([Some(x), Some(y)], a),
        (Some(a), _) if a == y => ([Some(x), None], y),
        (_, Some(b)) if b == x => ([None, Some(y)], x),
        _ => return None,
    };
    let place = |b: usize| (f.blocks[b].unwind, f.inline_path(b));
    let d = Diamond { arms, join };
    let edges = [x, y].map(|b| (head, b)).into_iter();
    let mut edges = edges.chain(arms.iter().flatten().map(|&b| (b, join)));
    (join != head && edges.all(|(a, b)| forward(a, b) && place(a) == place(b))).then_some(d)
}

/// Whether the operation reads and writes only registers and can at most
/// overflow. The caller has checked the registers.
fn speculated(i: &Instruction, integers: &BTreeMap<ValueId, i64>) -> bool {
    use Intrinsic::*;
    match &i.op {
        Op::Literal(_)
        | Op::Variant(..)
        | Op::IsVariant(..)
        | Op::Not(_)
        | Op::Compare(..)
        | Op::CheckedAdd(..)
        | Op::CheckedSub(..)
        | Op::CheckedMul(..)
        | Op::CheckedNeg(_) => true,
        // Other divisors need a multiplication, or can be zero.
        Op::CheckedDiv(_, n) | Op::CheckedRem(_, n) => {
            let n = integers.get(n).copied();
            n.is_some_and(|n| n > 0 && n.count_ones() == 1)
        }
        Op::Intrinsic(op, _) => matches!(
            op,
            CharCode
                | EnumOrdinal
                | IntShl
                | IntShr
                | IntUshr
                | IntWrappingAdd
                | IntWrappingSub
                | IntWrappingMul
                | IntPopcnt
                | IntBitAnd
                | IntBitOr
                | IntBitXor
        ),
        _ => false,
    }
}

/// What [`analyze`] reads.
pub(super) struct Context<'a> {
    pub f: &'a Function,
    pub plan: &'a abi::Frame,
    pub regs: &'a BTreeMap<ValueId, scalar::Register>,
    pub integers: &'a BTreeMap<ValueId, i64>,
    pub early: &'a [Vec<early::Early>],
    /// None without a Slot frame.
    pub map: Option<&'a SlotMap>,
    pub polled: &'a BTreeSet<(usize, usize)>,
}

impl Context<'_> {
    /// Whether an edge with only registers as arguments does nothing else.
    fn plain(&self, from: usize, exit: usize, target: ir::BlockId) -> bool {
        let t = &self.plan.blocks[from].exits[exit];
        t.cleanup.is_empty()
            && t.acquire.is_empty()
            && t.abandon.is_empty()
            && self
                .map
                .is_none_or(|m| m.dead(self.plan, self.f, from, target, false).is_empty())
    }

    fn arm(&self, b: usize) -> bool {
        let word = |v: &ValueId| self.regs.get(v).is_some_and(|r| r.ty == I64);
        let block = &self.f.blocks[b];
        let early = self.early.get(b);
        let steps = block.instructions.iter().zip(&self.plan.blocks[b].steps);
        block.params.iter().all(|d| word(&d.id))
            && steps.enumerate().all(|(at, (i, step))| {
                speculated(i, self.integers)
                    && scalar::inlined(i, self.plan, self.regs)
                    && word(&i.result.id)
                    && seq::operands(&i.op)
                        .iter()
                        .all(|v| self.regs.contains_key(v))
                    && step.acquire.is_none()
                    && step.consume.is_none()
                    && !step.last_projection
                    && step.last_borrows.is_empty()
                    && early.is_none_or(|e| !e[at].record && e[at].arrays.is_empty())
            })
            && block
                .instructions
                .iter()
                .filter(|i| !matches!(i.op, Op::Literal(_) | Op::Variant(..)))
                .count()
                <= MAX_OPS
            && self.plain(b, 0, self.target(b))
    }

    fn target(&self, arm: usize) -> ir::BlockId {
        match &self.f.blocks[arm].terminator.as_ref().unwrap().kind {
            Exit::Jump(e) => e.target,
            _ => unreachable!("the exit of an arm"),
        }
    }
}

/// The diamonds inside of loops by the block that branches. Elsewhere one branch
/// costs nothing that counts.
pub(super) fn analyze(x: &Context<'_>) -> BTreeMap<usize, Diamond> {
    let mut found = BTreeMap::new();
    if x.polled.is_empty() {
        return found;
    }
    let preds = crate::ir::opt::bounds::predecessors(x.f);
    for head in 0..x.f.blocks.len() {
        let forward = |a, b| !x.polled.contains(&(a, b));
        let Some(d) = shape(x.f, &preds, head, forward) else {
            continue;
        };
        let results = &x.f.blocks[d.join].params;
        // Cranelift has no conditional move for F64 on every target.
        let word = |d: &ir::core::Definition| x.regs.get(&d.id).is_some_and(|r| r.ty == I64);
        if (1..=MAX_RESULTS).contains(&results.len())
            && results.iter().all(word)
            && d.arms.iter().flatten().all(|&b| x.arm(b))
            && (sides(x.f, head).unwrap().iter().enumerate()).all(|(k, e)| {
                e.args.len() == x.f.blocks[e.target.0].params.len() && x.plain(head, k, e.target)
            })
        {
            found.insert(head, d);
        }
    }
    if !found.is_empty() {
        let mut looped = BTreeSet::new();
        for (_, body) in general::natural_loops(&preds, x.polled, x.f.blocks.len(), |_, _| ()) {
            looped.extend(body);
        }
        found.retain(|head, _| looped.contains(head));
    }
    found
}

impl<M: Module> Slots<'_, '_, M> {
    /// Emit the exit of `head` without its branch and go to `dest`, the join.
    /// The blocks of `original` start the edges of the branch.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn select_arms(
        &mut self,
        f: &Function,
        plan: &abi::Frame,
        head: usize,
        d: &Diamond,
        original: [Block; 2],
        dest: Block,
        failure: Block,
    ) -> Result<(), Error> {
        let Exit::Branch { condition, .. } = f.blocks[head].terminator.as_ref().unwrap().kind
        else {
            unreachable!("the branch of a diamond");
        };
        let results = &f.blocks[d.join].params;
        let condition = self.read(condition);
        let mut bad = None;
        let mut values = vec![];
        for (k, mut edge) in sides(f, head).unwrap().into_iter().enumerate() {
            if let Some(arm) = d.arms[k] {
                let block = &f.blocks[arm];
                self.pass_words(edge, &block.params);
                debug_assert!(self.overflow.is_none());
                self.overflow = Some(vec![]);
                for i in &block.instructions {
                    let value = self.inline(i, plan, failure)?.expect("a scalar operation");
                    self.define(i.result.id, value);
                }
                for flag in self.overflow.take().unwrap() {
                    let b = &mut self.body.b;
                    let cc = [IntCC::NotEqual, IntCC::Equal][k];
                    let taken = b.ins().icmp_imm_s(cc, condition, 0);
                    let flag = b.ins().band(taken, flag);
                    bad = Some(bad.map_or(flag, |bad| b.ins().bor(bad, flag)));
                }
                let Exit::Jump(next) = &block.terminator.as_ref().unwrap().kind else {
                    unreachable!("the exit of an arm");
                };
                edge = next;
            }
            let args = edge.args.iter().zip(results);
            values.push(
                args.map(|(&v, d)| self.edge_value(d.id, v))
                    .collect::<Vec<_>>(),
            );
        }
        if let Some(bad) = bad {
            let ok = self.cold(bad);
            let [yes, no] = original;
            self.body.b.ins().brif(condition, yes, &[], no, &[]);
            self.body.b.switch_to_block(ok);
        }
        for ((d, &yes), &no) in results.iter().zip(&values[0]).zip(&values[1]) {
            let value = if yes == no {
                yes
            } else {
                self.body.b.ins().select(condition, yes, no)
            };
            self.define(d.id, value);
        }
        self.body.b.ins().jump(dest, &[]);
        Ok(())
    }

    /// The parallel copy of an edge that only has registers.
    fn pass_words(&mut self, e: &Edge, params: &[ir::core::Definition]) {
        let args = e.args.iter().zip(params);
        let values: Vec<_> = args
            .map(|(&v, d)| (d.id, self.edge_value(d.id, v)))
            .collect();
        for (id, value) in values {
            self.define(id, value);
        }
    }
}

//! Chains of equality tests on one `Int` or `Char` (#1144). `match n { 0 => a,
//! 1 => b, .. }` lowers to one block per literal, and each failed test only
//! enters the next one. The first block can select the arm at once, because
//! the tests between them compute nothing that an arm can observe.
use super::*;

/// Below this size a table is no faster than the tests.
const MIN_CASES: usize = 16;

pub(super) struct Chain {
    pub value: ValueId,
    /// The literal and the block whose `then_` edge it takes, first test first.
    pub cases: Vec<(u64, usize)>,
    /// The block whose `else_` edge every other value takes.
    pub last: usize,
    /// Literals of the skipped blocks that an arm reads as well.
    pub literals: Vec<(usize, usize)>,
}

/// The value and the literal that the branch of a block compares.
fn test(f: &Function, b: usize, literals: &BTreeMap<ValueId, u64>) -> Option<(ValueId, u64)> {
    let block = &f.blocks[b];
    let Exit::Branch { condition, .. } = &block.terminator.as_ref()?.kind else {
        return None;
    };
    block.instructions.iter().find_map(|i| match i.op {
        Op::Compare(ir::core::Compare::Eq, x, y) if i.result.id == *condition => literals
            .get(&y)
            .map(|&k| (x, k))
            .or_else(|| literals.get(&x).map(|&k| (y, k))),
        _ => None,
    })
}

/// The chains by first block. `linked` refuses an edge that does more than
/// enter the next test.
pub(super) fn analyze(
    f: &Function,
    linked: impl Fn(usize, usize) -> bool,
) -> BTreeMap<usize, Chain> {
    let literals: BTreeMap<_, _> = f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter_map(|i| match i.op {
            Op::Literal(Literal::Int(n)) => Some((i.result.id, n as u64)),
            Op::Literal(Literal::Char(c)) => Some((i.result.id, u64::from(u32::from(c)))),
            _ => None,
        })
        .collect();
    let tests: Vec<_> = (0..f.blocks.len()).map(|b| test(f, b, &literals)).collect();
    if tests.iter().flatten().count() < MIN_CASES {
        return BTreeMap::new();
    }
    let mut preds = vec![0usize; f.blocks.len()];
    let mut uses = BTreeMap::<ValueId, usize>::new();
    for b in &f.blocks {
        for to in ir::successors(b) {
            preds[to.0] += 1;
        }
        let exit = ir::seq::exit_uses(&b.terminator.as_ref().unwrap().kind);
        let operands = b.instructions.iter().flat_map(|i| ir::seq::operands(&i.op));
        for v in operands.chain(exit) {
            *uses.entry(v).or_default() += 1;
        }
    }
    let next: Vec<_> = (0..f.blocks.len())
        .map(|b| {
            let (value, _) = tests[b]?;
            let Exit::Branch { else_, .. } = &f.blocks[b].terminator.as_ref()?.kind else {
                return None;
            };
            let to = else_.target.0;
            let block = &f.blocks[to];
            let Exit::Branch { condition, .. } = &block.terminator.as_ref()?.kind else {
                return None;
            };
            let pure = block.instructions.iter().all(|i| match i.op {
                Op::Literal(_) => true,
                _ => i.result.id == *condition && uses[condition] == 1,
            });
            // The caller enters block 0 as well.
            (to != 0
                && tests[to]?.0 == value
                && pure
                && preds[to] == 1
                && else_.args.is_empty()
                && block.params.is_empty()
                && block.unwind == f.blocks[b].unwind
                && linked(b, to))
            .then_some(to)
        })
        .collect();
    let inner: BTreeSet<_> = next.iter().flatten().copied().collect();
    let mut chains = BTreeMap::new();
    for head in (0..f.blocks.len()).filter(|b| next[*b].is_some() && !inner.contains(b)) {
        let mut chain = Chain {
            value: tests[head].unwrap().0,
            cases: Vec::new(),
            last: head,
            literals: Vec::new(),
        };
        let mut seen = BTreeSet::new();
        let mut at = Some(head);
        while let Some(b) = at {
            // An earlier test already took this literal.
            let key = tests[b].unwrap().1;
            if seen.insert(key) {
                chain.cases.push((key, b));
            }
            if b != head {
                let block = &f.blocks[b];
                // Only the comparison goes away with the block. A literal
                // with any other reader has to be defined for its arm.
                let compared: Vec<_> = match block.terminator.as_ref().map(|t| &t.kind) {
                    Some(Exit::Branch { condition, .. }) => block
                        .instructions
                        .iter()
                        .filter(|i| i.result.id == *condition)
                        .flat_map(|i| ir::seq::operands(&i.op))
                        .collect(),
                    _ => Vec::new(),
                };
                for (k, i) in block.instructions.iter().enumerate() {
                    let id = i.result.id;
                    let here = compared.iter().filter(|&&v| v == id).count();
                    if matches!(i.op, Op::Literal(_)) && uses.get(&id).copied().unwrap_or(0) > here
                    {
                        chain.literals.push((b, k));
                    }
                }
            }
            chain.last = b;
            at = next[b];
        }
        if chain.cases.len() >= MIN_CASES {
            chains.insert(head, chain);
        }
    }
    chains
}

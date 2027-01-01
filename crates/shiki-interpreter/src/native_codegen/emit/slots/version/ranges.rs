//! Guard the end points of a short affine expression, including every
//! intermediate operation. None of these facts apply to the generic copy.
use super::*;

#[derive(Clone, Copy)]
pub(crate) enum Argument {
    Literal(i64),
    Invariant(ValueId),
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Operation {
    Add,
    Sub,
    Mul,
}

#[derive(Clone, Default)]
pub(crate) struct Offset {
    pub constant: Option<Argument>,
    pub steps: Vec<(ValueId, Operation, Argument)>,
}

pub(super) struct Ranges<'a> {
    locals: &'a BTreeSet<ValueId>,
    header: &'a ir::core::BasicBlock,
    literals: &'a BTreeMap<ValueId, i64>,
    offsets: BTreeMap<ValueId, Offset>,
}

impl<'a> Ranges<'a> {
    pub fn new(
        l: &bounds::CountedLoop,
        header: &'a ir::core::BasicBlock,
        locals: &'a BTreeSet<ValueId>,
        literals: &'a BTreeMap<ValueId, i64>,
    ) -> Self {
        Self {
            header,
            locals,
            literals,
            offsets: BTreeMap::from([(l.counter, Offset::default())]),
        }
    }

    pub fn argument(&self, id: ValueId) -> Option<Argument> {
        if let Some(&n) = self.literals.get(&id) {
            Some(Argument::Literal(n))
        } else if self.locals.contains(&id) || self.header.params.iter().any(|d| d.id == id) {
            None
        } else {
            Some(Argument::Invariant(id))
        }
    }

    pub fn forward(&mut self, arg: ValueId, dst: ValueId) {
        if let Some(offset) = self.offsets.get(&arg).cloned() {
            self.offsets.insert(dst, offset);
        }
    }

    pub fn arithmetic(&mut self, i: &Instruction, arrays: &mut Arrays) {
        let (mut x, op, mut y) = match i.op {
            Op::CheckedAdd(x, y) => (x, Operation::Add, y),
            Op::CheckedSub(x, y) => (x, Operation::Sub, y),
            Op::CheckedMul(x, y) => (x, Operation::Mul, y),
            _ => return,
        };
        if !matches!(op, Operation::Sub) && self.offsets.contains_key(&y) {
            std::mem::swap(&mut x, &mut y);
        }
        let (Some(offset), Some(arg)) = (self.offsets.get(&x), self.argument(y)) else {
            return;
        };
        if offset.steps.len() >= 3 {
            return;
        }
        let d = i.result.id;
        // On the taken edge 0 <= i < bound <= MAX.
        if offset.steps.is_empty()
            && matches!(arg, Argument::Literal(1))
            && matches!(op, Operation::Add | Operation::Sub)
        {
            arrays.safe.insert(d);
        }
        let mut offset = offset.clone();
        offset.steps.push((d, op, arg));
        self.offsets.insert(d, offset);
    }

    pub fn guard(
        &self,
        source: ValueId,
        index: ValueId,
        site: ValueId,
        arrays: &mut Arrays,
    ) -> bool {
        if let Some(offset) = self.offsets.get(&index) {
            if offset.steps.is_empty() {
                arrays.counted.insert(source);
            } else {
                arrays.safe.extend(offset.steps.iter().map(|s| s.0));
                arrays.offsets.push((source, offset.clone()));
            }
        } else if let Some(arg) = self.argument(index) {
            arrays.offsets.push((
                source,
                Offset {
                    constant: Some(arg),
                    steps: Vec::new(),
                },
            ));
        } else {
            return false;
        }
        arrays.guarded.insert(site);
        true
    }
}

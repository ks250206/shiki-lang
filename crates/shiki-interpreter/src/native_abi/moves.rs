//! Moving one child out of a uniquely owned container (ADR 0348, #659).
//!
//! `St { xs: s.xs.push(i), ..s }` reads `s.xs`, updates it, and only then
//! reads the other fields. While `s` waits for them it still holds the array,
//! so an ordinary read gives the array a second owner and the push copies it.
//! A *take* moves the child out instead and leaves a hole:
//!
//! ```text
//! whole --take--> hole --(other fields only)--> dead
//!                   \--same index or key written--> whole (a new value)
//! ```
//!
//! The plan proves that no path reads the hole: neither a later use of the
//! container, nor the unwind handler of any block where the hole exists. The
//! runtime takes only from a container that nobody else can see (one owner,
//! not borrowed) and otherwise retains the child as before. A trap without a
//! handler, a cancelled frame, or an aborted handler drops the container,
//! and dropping skips the hole. So every value a program can still name
//! after a failure is complete.
//!
//! [`plan_moves`] decides with a backward analysis of later observations.
//! [`verify_moves`] follows the holes forward and shares only the value
//! classes with it.
use super::*;
use crate::ir::{
    FnId, IrTy, Literal, Program, ValueId, VariantId,
    core::{BasicBlock, Callee, Edge, Exit, Function, Instruction, Op},
    opt::cse::{Pure, edges, pure},
};
use std::collections::{BTreeMap, BTreeSet, HashMap};

mod pins;
pub use pins::{Pin, pins};

/// Fields beyond this many are not tracked one by one.
const FIELDS: usize = 128;

type Class = usize;

/// Values which are equal whenever both are defined. SSA values never change,
/// so a pure operation on equal operands gives equal results. `roots` are the
/// values a class depends on: a new definition of one of them, in the next
/// iteration of a loop, starts a new class instance.
struct Classes {
    of: HashMap<ValueId, Class>,
    roots: Vec<BTreeSet<ValueId>>,
    /// Checked Int offsets, keyed by the actual SSA result. Only the base
    /// may have a hole when reading through this index.
    neighbors: HashMap<ValueId, Class>,
    /// Fused tree_get results and the Map from which their root was read.
    maps: HashMap<ValueId, ValueId>,
}

impl Classes {
    fn new(p: &Program<Function>, f: &Function) -> Self {
        let mut out = Self {
            of: HashMap::new(),
            roots: vec![],
            neighbors: HashMap::new(),
            maps: HashMap::new(),
        };
        let maps: BTreeSet<_> = f
            .blocks
            .iter()
            .flat_map(|b| {
                b.params
                    .iter()
                    .chain(b.instructions.iter().map(|i| &i.result))
            })
            .filter(|d| is_map(p, &d.ty))
            .map(|d| d.id)
            .collect();
        let mut nonzero = BTreeSet::new();
        let mut known: HashMap<(Pure, Vec<Class>), Class> = HashMap::new();
        for b in &f.blocks {
            for pair in b.instructions.windows(2) {
                if let Op::Field(m, field) = pair[0].op
                    && field.0 == 0
                    && maps.contains(&m)
                    && let Some((root, _)) = map_read(p, &pair[1].op)
                    && root == pair[0].result.id
                {
                    out.maps.insert(pair[1].result.id, m);
                }
            }
            for d in &b.params {
                out.opaque(d.id);
            }
            for i in &b.instructions {
                let id = i.result.id;
                // No range inference or offset arithmetic. A successful checked
                // add/sub of a nonzero Int literal cannot return the base,
                // even for MIN. Overflow traps before the index is used.
                match i.op {
                    Op::Literal(Literal::Int(n)) if n != 0 => {
                        nonzero.insert(id);
                    }
                    Op::CheckedAdd(base, k) | Op::CheckedSub(base, k)
                        if i.result.ty == IrTy::Int && nonzero.contains(&k) =>
                    {
                        let class = out.class(base);
                        out.neighbors.insert(id, class);
                    }
                    _ => {}
                }
                let Some(name) = pure(&i.op) else {
                    out.opaque(id);
                    continue;
                };
                // A use before the definition in block order is its own root.
                let args: Vec<_> = crate::ir::seq::operands(&i.op)
                    .into_iter()
                    .map(|v| out.class(v))
                    .collect();
                let roots = args.iter().flat_map(|&c| out.roots[c].clone()).collect();
                let next = out.roots.len();
                let class = *known.entry((name, args)).or_insert(next);
                if class == next {
                    out.roots.push(roots);
                }
                // A forward use may already have made `id` a root.
                out.of.entry(id).or_insert(class);
            }
        }
        out
    }

    fn opaque(&mut self, v: ValueId) {
        self.class(v);
    }

    fn class(&mut self, v: ValueId) -> Class {
        let next = self.roots.len();
        let class = *self.of.entry(v).or_insert(next);
        if class == next {
            self.roots.push(BTreeSet::from([v]));
        }
        class
    }
}

/// How a later step sees a container. Absent from [`Uses`] means never.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Use {
    /// Only these fields of a record. Zero needs the container itself, such
    /// as its length, but none of its children.
    Fields(u128),
    /// Safe with a hole at this class only: a consuming write there, or
    /// a read at a checked nonzero offset from it. Joining different
    /// classes fails closed, as does redefining any root of this class.
    Except(Class),
    All,
}

impl Use {
    fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Fields(a), Self::Fields(b)) => Self::Fields(a | b),
            (Self::Fields(0), u) | (u, Self::Fields(0)) => u,
            (a, b) if a == b => a,
            _ => Self::All,
        }
    }
}

type Uses = BTreeMap<ValueId, Use>;

fn see(uses: &mut Uses, v: ValueId, u: Use) {
    uses.entry(v).and_modify(|x| *x = x.join(u)).or_insert(u);
}

fn merge(into: &mut Uses, from: &Uses) {
    for (&v, &u) in from {
        see(into, v, u);
    }
}

/// The access one instruction makes to a container.
enum Access {
    Field(ValueId, usize),
    /// Read of an element or a map value under an index or a key.
    Entry(ValueId, ValueId),
    /// The source of a view. It moves into the view as a whole.
    Source(ValueId),
}

fn map_call(p: &Program<Function>, id: FnId) -> Option<&str> {
    let (module, name) = p.functions[id.0].signature.item.name.rsplit_once("::")?;
    matches!(module, "<prelude>" | "std::wasmgc_prelude").then_some(name)
}

/// The container and the key which this call reads. Its runtime kernel looks
/// at the caller's slot, so a take can empty the entry there.
fn map_read(p: &Program<Function>, op: &Op) -> Option<(ValueId, ValueId)> {
    let Op::Call {
        target: Callee::Direct(id),
        args,
        ..
    } = op
    else {
        return None;
    };
    match (map_call(p, *id)?, args.as_slice()) {
        ("map_get" | "tree_get", &[m, k]) => Some((m, k)),
        _ => None,
    }
}

/// The container, the key and the new value of an entry write.
fn write(p: &Program<Function>, op: &Op) -> Option<(ValueId, ValueId, ValueId)> {
    match op {
        Op::Update {
            source,
            index,
            value,
        } => Some((*source, *index, *value)),
        Op::Call {
            target: Callee::Direct(id),
            args,
            ..
        } => match (map_call(p, *id)?, args.as_slice()) {
            ("map_insert" | "tree_put", &[m, k, v]) => Some((m, k, v)),
            _ => None,
        },
        _ => None,
    }
}

fn access(p: &Program<Function>, op: &Op) -> Option<Access> {
    Some(match op {
        Op::Field(v, k) => Access::Field(*v, k.0),
        Op::Index(v, k) => Access::Entry(*v, *k),
        Op::View { source, .. } => Access::Source(*source),
        _ => {
            let (m, k) = map_read(p, op)?;
            Access::Entry(m, k)
        }
    })
}

/// Every use an instruction makes, with what it can see of its operand.
fn uses(p: &Program<Function>, classes: &Classes, op: &Op) -> Vec<(ValueId, Use)> {
    if let Some((c, k, v)) = write(p, op)
        && c != v
        && c != k
    {
        return vec![
            (c, Use::Except(classes.of[&k])),
            (k, Use::All),
            (v, Use::All),
        ];
    }
    match op {
        Op::Field(v, k) if k.0 < FIELDS => vec![(*v, Use::Fields(1 << k.0))],
        Op::Length(v) => vec![(*v, Use::Fields(0))],
        Op::Index(v, k) if classes.neighbors.contains_key(k) => {
            vec![(*v, Use::Except(classes.neighbors[k])), (*k, Use::All)]
        }
        // `start..<end` never holds the element at `end`. So `pop` may move
        // the last element out before its view truncates the array.
        Op::View { source, start, end } if source != start && source != end => vec![
            (*source, Use::Except(classes.of[end])),
            (*start, Use::All),
            (*end, Use::All),
        ],
        _ => crate::ir::seq::operands(op)
            .into_iter()
            .map(|v| (v, Use::All))
            .collect(),
    }
}

fn successors(b: &BasicBlock) -> Vec<&Edge> {
    b.terminator.as_ref().map_or(vec![], |t| edges(&t.kind))
}

/// For each successor of each block: the container and the key of a map read
/// which is known to have found nothing there. A read that finds nothing
/// takes nothing, so on that edge the container has no hole under the key.
/// The read dominates its test, and the container and the key dominate the
/// read, so all three belong to the same iteration of a loop.
fn absent(
    p: &Program<Function>,
    f: &Function,
    classes: &Classes,
) -> Vec<Vec<Option<(ValueId, Class)>>> {
    let ops: HashMap<_, _> = f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .map(|i| (i.result.id, &i.op))
        .collect();
    let read = |v: &ValueId| {
        map_read(p, ops.get(v)?).map(|(m, k)| (*classes.maps.get(v).unwrap_or(&m), classes.of[&k]))
    };
    // `Option` is a built-in enum: `None` is variant 0 and `Some` variant 1.
    let (none, some) = (VariantId(0), VariantId(1));
    f.blocks
        .iter()
        .map(|b| match b.terminator.as_ref().map(|t| &t.kind) {
            Some(Exit::Branch { condition, .. }) => match ops.get(condition) {
                Some(Op::IsVariant(v, k)) if *k == none => vec![read(v), None],
                Some(Op::IsVariant(v, k)) if *k == some => vec![None, read(v)],
                _ => vec![None; 2],
            },
            Some(Exit::Switch { value, cases, .. }) => {
                let rest = cases.iter().any(|c| c.variant == some);
                let mut out: Vec<_> = cases
                    .iter()
                    .map(|c| read(value).filter(|_| c.variant == none))
                    .collect();
                out.push(read(value).filter(|_| rest));
                out
            }
            _ => vec![None; successors(b).len()],
        })
        .collect()
}

/// Going backwards over a definition: earlier code cannot name the value,
/// and an index computed from it earlier belongs to another iteration.
fn define(uses: &mut Uses, classes: &Classes, v: ValueId) {
    uses.remove(&v);
    for u in uses.values_mut() {
        if let Use::Except(c) = *u
            && classes.roots[c].contains(&v)
        {
            *u = Use::All;
        }
    }
}

struct Flow<'a> {
    program: &'a Program<Function>,
    f: &'a Function,
    classes: Classes,
    absent: Vec<Vec<Option<(ValueId, Class)>>>,
    /// What each block can see on entry.
    entry: Vec<Uses>,
}

impl<'a> Flow<'a> {
    fn new(program: &'a Program<Function>, f: &'a Function) -> Self {
        let classes = Classes::new(program, f);
        let mut flow = Self {
            program,
            f,
            absent: absent(program, f, &classes),
            classes,
            entry: vec![Uses::new(); f.blocks.len()],
        };
        loop {
            let mut changed = false;
            for b in (0..f.blocks.len()).rev() {
                let next = flow.walk(b, |_, _| {});
                if next != flow.entry[b] {
                    flow.entry[b] = next;
                    changed = true;
                }
            }
            if !changed {
                return flow;
            }
        }
    }

    /// Visit block `b` backwards. `visit` sees what follows each instruction,
    /// including the handler that a later failure in the block enters.
    fn walk(&self, b: usize, mut visit: impl FnMut(usize, &Uses)) -> Uses {
        let block = &self.f.blocks[b];
        let handler = block.unwind.map(|h| &self.entry[h.0]);
        let mut live = handler.cloned().unwrap_or_default();
        for (e, absent) in successors(block).into_iter().zip(&self.absent[b]) {
            let mut next = self.entry[e.target.0].clone();
            // Any use is fine for a take under the absent key, and only
            // for that one.
            if let Some((m, k)) = absent
                && let Some(u) = next.get_mut(m)
                && !matches!(u, Use::Fields(0))
            {
                *u = Use::Except(*k);
            }
            merge(&mut live, &next);
        }
        if let Some(t) = &block.terminator {
            for v in crate::ir::seq::exit_uses(&t.kind) {
                see(&mut live, v, Use::All);
            }
        }
        for (i, inst) in block.instructions.iter().enumerate().rev() {
            visit(i, &live);
            define(&mut live, &self.classes, inst.result.id);
            for (v, u) in uses(self.program, &self.classes, &inst.op) {
                see(&mut live, v, u);
            }
        }
        for d in &block.params {
            define(&mut live, &self.classes, d.id);
        }
        // A handler has no parameters. Its uses hold from the entry on.
        if let Some(h) = handler {
            merge(&mut live, h);
        }
        live
    }
}

/// Containers whose storage has takeable children. The runtime checks the
/// physical layout again.
fn takes_from(frame: &Frame, v: ValueId) -> bool {
    matches!(
        frame.values.get(&v),
        Some(Repr::BoxedAdt | Repr::Array | Repr::Slice)
    )
}

fn candidate(p: &Program<Function>, frame: &Frame, i: &Instruction) -> bool {
    let heap = frame
        .values
        .get(&i.result.id)
        .is_some_and(|r| r.mode(false) == PassMode::Own);
    heap && match access(p, &i.op) {
        Some(Access::Field(v, k)) => k < FIELDS && takes_from(frame, v),
        Some(Access::Entry(v, _)) => takes_from(frame, v),
        Some(Access::Source(v)) => matches!(i.result.ty, IrTy::Slice(_)) && takes_from(frame, v),
        None => false,
    }
}

/// Run after [`elide_rc`] and before [`plan_reuse`].
pub fn plan_moves(program: &Verified<'_>, plan: &mut Plan) {
    let p = program.program();
    for (f, frame) in p.functions.iter().zip(&mut plan.functions) {
        if !frame.rc_elision
            || frame.declaration
            || !f
                .blocks
                .iter()
                .flat_map(|b| &b.instructions)
                .any(|i| candidate(p, frame, i))
        {
            continue;
        }
        let flow = Flow::new(p, f);
        for (b, block) in f.blocks.iter().enumerate() {
            let mut chosen = vec![];
            flow.walk(b, |i, live| {
                let inst = &block.instructions[i];
                // The last field read moves the field out and releases the
                // record itself. `live` can still name the record then: the
                // handler of a loop body can read a parameter of the block it
                // protects, and those uses also reach the blocks before it,
                // where they mean the record of the previous iteration.
                if !candidate(p, frame, inst) || frame.blocks[b].steps[i].last_projection {
                    return;
                }
                let take = match access(p, &inst.op).expect("candidate") {
                    Access::Field(v, k) => match live.get(&v) {
                        None => true,
                        Some(Use::Fields(mask)) => mask & (1 << k) == 0,
                        _ => false,
                    },
                    Access::Entry(v, k) => match live.get(&v) {
                        None | Some(Use::Fields(0)) => true,
                        Some(Use::Except(c)) => *c == flow.classes.of[&k],
                        _ => false,
                    },
                    Access::Source(v) => !live.contains_key(&v),
                };
                if take {
                    // A dead root alone does not authorize a take from m.
                    // Only the same-key consuming write may observe m again.
                    let map = flow.classes.maps.get(&inst.result.id).copied().filter(|m| {
                        let (root, k) = map_read(p, &inst.op).unwrap();
                        !live.contains_key(&root)
                            && live.get(m) == Some(&Use::Except(flow.classes.of[&k]))
                    });
                    chosen.push((i, map));
                }
            });
            for (i, map) in chosen {
                frame.blocks[b].steps[i].take = true;
                frame.blocks[b].steps[i].take_map = map;
            }
        }
    }
}

/// What is missing from a container.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hole {
    Fields(u128),
    Entry(Class),
    /// Multiple or unknown keys. The length is still available, but no
    /// element can be read and no single update can fill all the holes.
    Entries,
    /// A view took the entire owner, including its length.
    Whole,
}

type Holes = BTreeMap<ValueId, Hole>;

fn dig(holes: &mut Holes, v: ValueId, h: Hole) {
    holes
        .entry(v)
        .and_modify(|x| {
            *x = match (*x, h) {
                (Hole::Fields(a), Hole::Fields(b)) => Hole::Fields(a | b),
                (a, b) if a == b => a,
                (Hole::Entry(_) | Hole::Entries, Hole::Entry(_) | Hole::Entries) => Hole::Entries,
                _ => Hole::Whole,
            }
        })
        .or_insert(h);
}

fn redefine(holes: &mut Holes, classes: &Classes, v: ValueId) {
    holes.remove(&v);
    for h in holes.values_mut() {
        if let Hole::Entry(c) = *h
            && classes.roots[c].contains(&v)
        {
            *h = Hole::Entries;
        }
    }
}

/// Follow every hole forward along normal and unwind edges, and reject any
/// step that could read it. Code generation emits blocks that nothing reaches
/// too, so check those as well.
pub(super) fn verify_moves(program: &Verified<'_>, plan: &Plan) -> Result<(), &'static str> {
    let p = program.program();
    for (f, frame) in p.functions.iter().zip(&plan.functions) {
        if !frame
            .blocks
            .iter()
            .flat_map(|b| &b.steps)
            .any(|s| s.take || s.take_map.is_some())
        {
            continue;
        }
        if !frame.rc_elision || f.blocks.len() != frame.blocks.len() {
            return Err("take control flow");
        }
        for (block, b) in f.blocks.iter().zip(&frame.blocks) {
            if b.steps.len() != block.instructions.len() {
                return Err("take control flow");
            }
            // A take leaves its container alive. Releasing it in the same step
            // (`last_projection`) or handing its cell on (`acquire`) would
            // give two contradicting orders for one operation.
            if block.instructions.iter().zip(&b.steps).any(|(i, s)| {
                s.take && (!candidate(p, frame, i) || s.last_projection || s.acquire.is_some())
            }) {
                return Err("invalid take");
            }
        }
        let classes = Classes::new(p, f);
        let absent = absent(p, f, &classes);
        let mut entry: Vec<Option<Holes>> = vec![None; f.blocks.len()];
        entry[0] = Some(Holes::new());
        let mut work = BTreeSet::from([0]);
        while let Some(b) = work.pop_first().or_else(|| {
            let b = entry.iter().position(Option::is_none)?;
            entry[b] = Some(Holes::new());
            Some(b)
        }) {
            let block = &f.blocks[b];
            let steps = &frame.blocks[b].steps;
            let mut holes = entry[b].clone().expect("reached");
            let mut unwound = holes.clone();
            for d in &block.params {
                redefine(&mut holes, &classes, d.id);
            }
            for (i, s) in block.instructions.iter().zip(steps) {
                for (v, u) in uses(p, &classes, &i.op) {
                    let complete = match (holes.get(&v), u) {
                        (None, _) => true,
                        (Some(Hole::Fields(a)), Use::Fields(b)) => a & b == 0,
                        (Some(Hole::Entry(a)), Use::Except(b)) => *a == b,
                        (Some(Hole::Entry(_) | Hole::Entries), Use::Fields(0)) => true,
                        _ => false,
                    };
                    if !complete {
                        return Err("read of a taken value");
                    }
                }
                redefine(&mut holes, &classes, i.result.id);
                if let Some(m) = s.take_map {
                    if !s.take || classes.maps.get(&i.result.id) != Some(&m) {
                        return Err("invalid map take");
                    }
                    let (root, k) = map_read(p, &i.op).unwrap();
                    dig(&mut holes, root, Hole::Whole);
                    dig(&mut holes, m, Hole::Entry(classes.of[&k]));
                } else if s.take {
                    match access(p, &i.op).expect("candidate") {
                        Access::Field(v, k) => dig(&mut holes, v, Hole::Fields(1 << k)),
                        Access::Entry(v, k) => dig(&mut holes, v, Hole::Entry(classes.of[&k])),
                        Access::Source(v) => dig(&mut holes, v, Hole::Whole),
                    }
                }
                for (&v, &h) in &holes {
                    dig(&mut unwound, v, h);
                }
            }
            if let Some(t) = &block.terminator
                && crate::ir::seq::exit_uses(&t.kind)
                    .iter()
                    .any(|v| holes.contains_key(v))
            {
                return Err("read of a taken value");
            }
            let mut flow = |target: usize, holes: &Holes| {
                let next = match &entry[target] {
                    None => holes.clone(),
                    Some(old) => {
                        let mut next = old.clone();
                        for (&v, &h) in holes {
                            dig(&mut next, v, h);
                        }
                        next
                    }
                };
                if entry[target].as_ref() != Some(&next) {
                    entry[target] = Some(next);
                    work.insert(target);
                }
            };
            for (e, absent) in successors(block).into_iter().zip(&absent[b]) {
                let mut holes = holes.clone();
                if let Some((m, k)) = absent
                    && holes.get(m) == Some(&Hole::Entry(*k))
                {
                    holes.remove(m);
                }
                flow(e.target.0, &holes);
            }
            if let Some(h) = block.unwind {
                flow(h.0, &unwound);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir;

    const TYPES: &str = "struct St { xs: Array[Int], k: Int }\n";

    fn core(src: &str) -> Program<Function> {
        let ast = shiki_syntax::parse(&format!("{TYPES}{src}")).unwrap();
        let checked = crate::check(&ast).unwrap();
        ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap()
    }

    fn planned(verified: &Verified<'_>) -> Plan {
        let mut plan = lower(verified).unwrap();
        plan_moves(verified, &mut plan);
        verify_repr_plan(verified, &plan, true).unwrap();
        plan
    }

    /// Send both ways of the only branch to its first arm. The second arm
    /// stays in the program, where nothing reaches it.
    fn skip_else(core: &mut Program<Function>) -> (usize, usize) {
        let mut dead = vec![];
        for (f, function) in core.functions.iter_mut().enumerate() {
            for block in &mut function.blocks {
                let Some(t) = &mut block.terminator else {
                    continue;
                };
                if let Exit::Branch { then_, else_, .. } = &t.kind
                    && f == 0
                {
                    dead.push((f, else_.target.0));
                    t.kind = Exit::Jump(Edge {
                        target: then_.target,
                        args: then_.args.clone(),
                    });
                }
            }
        }
        assert_eq!(dead.len(), 1);
        dead[0]
    }

    #[test]
    fn only_checked_nonzero_literal_offsets_hide_the_taken_index() {
        for (index, allowed) in [
            ("i + 1", true),
            ("i - 2", true),
            ("i + 0", false),
            ("i - 0", false),
            ("j", false),
            ("i + j", false),
            ("j + 1", false),
            ("1 - i", false),
        ] {
            let core = core(&format!(
                "fn rows(g: Array[Array[Int]], i: Int, j: Int) -> (Array[Int], Array[Int], Int) {{
                    let a = g[i]
                    let b = g[{index}]
                    (a, b, g.len())
                }}
                fn main() {{ assert rows([[1], [2], [3]], 1, 1).2 == 3 }}"
            ));
            let verified = ir::verify(&core).unwrap();
            let mut plan = planned(&verified);
            let first = plan.functions[0]
                .blocks
                .iter_mut()
                .flat_map(|b| &mut b.steps)
                .find(|s| matches!(s.kind, Kind::Project { checked: true }))
                .unwrap();
            assert_eq!(first.take, allowed, "{index}");
            if !allowed {
                first.take = true;
                assert_eq!(
                    verify_moves(&verified, &plan),
                    Err("read of a taken value"),
                    "{index}"
                );
            }
        }
    }

    #[test]
    fn a_view_hides_only_the_element_at_its_end() {
        for (start, end, allowed) in [
            ("0", "n - 1", true),
            ("1", "n - 1", true),
            ("0", "n", false),
            ("0", "n - 2", false),
            ("n - 1", "n", false),
            ("0", "k", false),
        ] {
            let core = core(&format!(
                "fn last(g: Array[Array[Int]], k: Int) -> (Array[Int], Array[Array[Int]]) {{
                    let n = g.len()
                    let a = g[n - 1]
                    (a, g.view({start}, {end}).to_array())
                }}
                fn main() {{ assert last([[1], [2], [3]], 2).0 == [3] }}"
            ));
            let verified = ir::verify(&core).unwrap();
            let mut plan = planned(&verified);
            let index = plan.functions[0]
                .blocks
                .iter_mut()
                .flat_map(|b| &mut b.steps)
                .find(|s| matches!(s.kind, Kind::Project { checked: true }))
                .unwrap();
            assert_eq!(index.take, allowed, "{start}..<{end}");
            if !allowed {
                index.take = true;
                assert_eq!(
                    verify_moves(&verified, &plan),
                    Err("read of a taken value"),
                    "{start}..<{end}"
                );
            }
        }
    }

    #[test]
    fn a_take_does_not_release_its_container() {
        // The only read of `s` moves the field out and releases the record.
        let core = core(
            "fn f(s: St) -> Array[Int] { s.xs }\nfn main() { assert f(St { xs: [1], k: 0 }).len() == 1 }",
        );
        let verified = ir::verify(&core).unwrap();
        let mut plan = planned(&verified);
        let mut tried = 0;
        for f in 0..plan.functions.len() {
            for b in 0..plan.functions[f].blocks.len() {
                for s in 0..plan.functions[f].blocks[b].steps.len() {
                    let step = &mut plan.functions[f].blocks[b].steps[s];
                    if !step.last_projection {
                        continue;
                    }
                    assert!(!step.take);
                    step.take = true;
                    tried += 1;
                    assert_eq!(
                        verify_repr_plan(&verified, &plan, true),
                        Err("invalid take")
                    );
                    plan.functions[f].blocks[b].steps[s].take = false;
                }
            }
        }
        assert_eq!(tried, 1);
    }

    #[test]
    fn takes_in_unreachable_blocks_are_verified() {
        let mut core = core(
            "fn f(s: St, c: Bool) -> St { if c { s } else { St { xs: s.xs.push(1), k: s.k } } }\nfn main() { assert f(St { xs: [], k: 0 }, true).k == 0 }",
        );
        let (f, b) = skip_else(&mut core);
        let verified = ir::verify(&core).unwrap();
        let mut plan = planned(&verified);
        let take = plan.functions[f].blocks[b]
            .steps
            .iter()
            .position(|s| s.take)
            .unwrap();

        // An integer field owns nothing to move.
        let instructions = &core.functions[f].blocks[b].instructions;
        let other = instructions
            .iter()
            .position(|i| matches!(i.op, Op::Field(_, k) if k.0 != 0))
            .unwrap_or_else(|| panic!("{instructions:?}"));
        plan.functions[f].blocks[b].steps[take].take = false;
        plan.functions[f].blocks[b].steps[other].take = true;
        assert_eq!(
            verify_repr_plan(&verified, &plan, true),
            Err("invalid take")
        );
        plan.functions[f].blocks[b].steps[other].take = false;
        plan.functions[f].blocks[b].steps[take].take = true;
        verify_repr_plan(&verified, &plan, true).unwrap();

        // A step list that does not match its block.
        plan.functions[f].blocks[b].steps.pop();
        assert_eq!(verify_moves(&verified, &plan), Err("take control flow"));
    }

    #[test]
    fn a_hole_read_in_an_unreachable_block_is_rejected() {
        // Nothing reaches the second arm, which still names all of `s` after
        // the field was read.
        let mut core = core(
            "fn f(s: St, c: Bool) -> (Array[Int], St) { if c { ([], s) } else { (s.xs.push(1), s) } }\nfn main() { assert f(St { xs: [], k: 0 }, true).1.k == 0 }",
        );
        let (f, b) = skip_else(&mut core);
        let verified = ir::verify(&core).unwrap();
        let mut plan = planned(&verified);
        let field = core.functions[f].blocks[b]
            .instructions
            .iter()
            .position(|i| matches!(i.op, Op::Field(..)))
            .unwrap();
        plan.functions[f].blocks[b].steps[field].take = true;
        assert_eq!(
            verify_repr_plan(&verified, &plan, true),
            Err("read of a taken value")
        );
    }
}

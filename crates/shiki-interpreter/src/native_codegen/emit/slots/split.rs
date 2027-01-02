//! Split records at the edges of their unboxed flows (#1244, #1245).
//!
//! [`fields::select`] needs every producer and consumer of a flow to agree, so
//! a single escape boxes the whole flow. This pass finds the largest flows
//! which can leave their boxes and rewrites the Core around them before the
//! ownership plan is made. Every definition becomes one value per scalar, array
//! or opaque handle inside ([`fields::leaf`]), and a record is built again only
//! where something needs one:
//!
//! - in front of a direct call or a return of the flow. Such a record has no
//!   other use, so it crosses the call in registers and stack words.
//! - in front of a use that needs a real box: an escape, a print, an indirect
//!   call, a container. It is ordinary Core, hence the ordinary plan owns it,
//!   also on every unwind path.
//!
//! Reading the fields of an existing box never allocates. Building a box does,
//! so every box is paid for by an allocation that the split removes
//! ([`Value::fresh`]). Such a saving follows the value through joins, calls and
//! storage reuse, and no path may spend it twice ([`torn`]). The rewritten
//! program therefore trades allocations one for one or saves them. The only
//! exception is a use outside of the loops in which a flow builds its records:
//! there a box costs little, and without it that one use would put the boxes of
//! the whole flow back, across every call ([`budget`], #1263).
//!
//! A constructor can also fail, if its value nests too deep. Where the types
//! and the code around it do not rule that out, a record which nobody reads
//! stays in its place ([`depth`]). It costs neither a box nor a reference.
use super::*;
use crate::ir::{
    FieldId,
    core::{BasicBlock, Definition, Edge},
    opt::{
        clone_program, compact_function, inline, visit_exit_values, visit_exit_values_mut,
        visit_op_values, visit_op_values_mut,
    },
};
use fields::{Fields, children};
use std::cell::LazyCell;

type Node = (usize, ValueId);
/// A parameter of a function, or its result.
type Crossing = (usize, Option<usize>);
/// The result of a function, as one more value of it.
const RESULT: ValueId = ValueId(usize::MAX);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Param,
    Join,
    Record,
    Call,
    Field,
    /// An element of an array, whose fields can be read in place.
    Row,
    Result,
    /// Already boxed by its producer.
    Boxed,
}

/// A position in front of an instruction, or of the terminator.
type Site = (usize, usize);

struct Value {
    kind: Kind,
    /// The field that a [`Kind::Field`] reads.
    child: Option<usize>,
    shape: Fields,
    ty: IrTy,
    /// Behind the definition.
    at: Site,
    producers: Vec<Node>,
    /// Every use but the read of a scalar field. Without a node it needs a box.
    uses: Vec<(Site, Option<Node>)>,
    /// The producers that hand a parameter their only reference. The storage
    /// of any other argument is shared, so the callee cannot reuse it.
    givers: Vec<Node>,
    /// Constructors that reuse the storage of this value (#617), and the value
    /// of which this one reuses the storage.
    heirs: Vec<Node>,
    donor: Option<ValueId>,
    /// Part of an unboxed flow.
    member: bool,
    /// Leaving the box saves one allocation for each definition, so a box built
    /// later replaces it. Storage reuse hands this on: an heir is fresh if its
    /// donor is, and if the donor left its box as well.
    fresh: bool,
    /// The same for the records inside. A constructor may keep the box of a
    /// child, but whoever only gets the scalars has to build the child as well.
    whole: bool,
    /// A member which is built again, or hands its fields to one that is.
    wants: bool,
    /// An heir of this value wants its storage.
    lends: bool,
    /// A caller that can give up the storage of this parameter saves it.
    gives: bool,
    /// Some path would build two boxes for one definition. The values behind
    /// this one cannot rely on its saving.
    torn: bool,
    /// A parameter that is lent or enters a frame, which some caller has to
    /// hold without a box already, or a new result, which some caller has to
    /// use without one. Every call inside a recursion has to do so as well.
    /// See [`solve`].
    strict: bool,
    /// Connected to the parameter or the result of a direct call.
    useful: bool,
    /// The blocks in which a box costs little, see [`budget`].
    cheap: Cheap,
}

type Values = BTreeMap<Node, Value>;
/// Each attempt excludes the functions that the last one relied on in vain.
const ATTEMPTS: usize = 6;

/// The blocks of every function that its entry reaches, in their order. The
/// verifier accepts others, whose uses must not decide about a flow.
fn reached(p: &Program<Function>) -> Vec<Vec<usize>> {
    let blocks = |f: &Function| {
        if f.blocks.is_empty() {
            return vec![];
        }
        let mut order = control_flow(f).1;
        order.sort_unstable();
        order
    };
    p.functions.iter().map(blocks).collect()
}

/// Whether `b` still has code.
fn filled(b: &BasicBlock) -> bool {
    !b.instructions.is_empty()
        || b.unwind.is_some()
        || !matches!(b.terminator.as_ref().unwrap().kind, Exit::Unreachable)
}

/// Record parameters that a handler of their own block, or a block behind it,
/// uses. A trap enters the handler from the entry of the block, where the
/// parameters exist, but neither their fields nor a box built in the block.
fn caught(f: &Function, live: &[usize]) -> BTreeSet<ValueId> {
    let mut out = BTreeSet::new();
    for &b in live {
        let block = &f.blocks[b];
        let Some(handler) = block.unwind else {
            continue;
        };
        let params: BTreeSet<_> = block
            .params
            .iter()
            .filter(|d| matches!(d.ty, IrTy::Adt(..)))
            .map(|d| d.id)
            .collect();
        if params.is_empty() {
            continue;
        }
        // Entering the block again defines its parameters anew.
        let mut seen = BTreeSet::from([b]);
        let mut work = vec![handler.0];
        while let Some(b) = work.pop() {
            if seen.insert(b) {
                let block = &f.blocks[b];
                let mut read = |v| {
                    if params.contains(&v) {
                        out.insert(v);
                    }
                };
                for i in &block.instructions {
                    visit_op_values(&i.op, &mut read);
                }
                visit_exit_values(&block.terminator.as_ref().unwrap().kind, &mut read);
                work.extend(ir::successors(block).into_iter().map(|b| b.0));
            }
        }
    }
    out
}

fn collect(
    p: &Program<Function>,
    plans: &[abi::Frame],
    live: &[Vec<usize>],
    direct: &dyn Fn(usize) -> bool,
    framed: &dyn Fn(usize) -> bool,
    closed: &BTreeSet<usize>,
) -> Values {
    let mut shapes = BTreeMap::<IrTy, Option<Fields>>::new();
    let mut values = Values::new();
    // The prelude has kernels and fused bodies that depend on its exact form.
    let open = |n: usize| {
        let f = &p.functions[n];
        plans[n].rc_elision
            && f.declaration.is_none()
            && f.prelude_item().is_none()
            && !closed.contains(&n)
    };
    // These pass a box that they keep.
    let blocks = |n: usize| live[n].iter().map(move |&b| &p.functions[n].blocks[b]);
    let mut boxes = direct::indirect((0..p.functions.len()).flat_map(blocks));
    for n in 0..p.functions.len() {
        for i in blocks(n).flat_map(|b| &b.instructions) {
            if let Op::Call {
                target: Callee::Direct(id),
                ..
            } = i.op
                && !open(n)
            {
                boxes.insert(id.0);
            }
        }
    }
    for (n, (f, plan)) in p.functions.iter().zip(plans).enumerate() {
        if !open(n) {
            continue;
        }
        let mut shape = |d: &Definition| {
            if !matches!(d.ty, IrTy::Adt(..)) || plan.values.get(&d.id) != Some(&Repr::BoxedAdt) {
                return None;
            }
            *shapes
                .entry(d.ty.clone())
                .or_insert_with(|| Fields::of(p, &d.ty).ok())
        };
        // The leading parameters of a case hold its payload, and a handler
        // has no explicit edge.
        let mut implicit = vec![0; f.blocks.len()];
        for b in blocks(n) {
            for (e, _) in map::edges(&b.terminator.as_ref().unwrap().kind) {
                // Another edge to the same block can pass the payload itself.
                let n = &mut implicit[e.target.0];
                *n = (*n).max(f.blocks[e.target.0].params.len() - e.args.len());
            }
        }
        for h in blocks(n).filter_map(|b| b.unwind) {
            implicit[h.0] = f.blocks[h.0].params.len();
        }
        let caught = caught(f, &live[n]);
        // `self -> Self` hands the state back to a caller that gave it up.
        let state = f.blocks.first().is_some_and(|b| {
            let owned =
                |d: &Definition| !plan.accepts_pin(d.id) && holds(p, &f.signature.result, &d.ty);
            b.params.iter().any(owned)
        });
        let mut add = |d: &Definition, kind, at, strict| {
            let shape = if d.id == RESULT {
                Fields::of(p, &d.ty).ok()
            } else {
                shape(d)
            };
            if let Some(shape) = shape {
                let value = Value {
                    kind,
                    child: None,
                    shape,
                    ty: d.ty.clone(),
                    at,
                    producers: vec![],
                    uses: vec![],
                    givers: vec![],
                    heirs: vec![],
                    donor: None,
                    member: kind != Kind::Boxed,
                    fresh: match kind {
                        Kind::Boxed => false,
                        Kind::Param => !boxes.contains(&n),
                        // The array stores the words of such a row, hence
                        // reading the whole element copies it into a box.
                        Kind::Row => version::Row::of(p, &d.ty).is_some_and(|row| row.refs == 0),
                        _ => true,
                    },
                    whole: true,
                    wants: false,
                    lends: false,
                    gives: kind == Kind::Param && !boxes.contains(&n),
                    torn: false,
                    strict: strict && !shape.scalar(),
                    useful: false,
                    cheap: Cheap::default(),
                };
                values.insert((n, d.id), value);
            }
        };
        for &bi in &live[n] {
            let b = &f.blocks[bi];
            for (k, d) in b.params.iter().enumerate() {
                // A box which the caller keeps costs one pointer. Without it,
                // every call would retain each owner inside.
                let lent = bi == 0 && plan.accepts_pin(d.id);
                let kind = if caught.contains(&d.id) {
                    Kind::Boxed
                } else if bi == 0 {
                    if direct(n) && !(lent && boxes.contains(&n)) {
                        Kind::Param
                    } else {
                        Kind::Boxed
                    }
                } else if k < implicit[bi] {
                    Kind::Boxed
                } else {
                    Kind::Join
                };
                // A box which the callee owns has to be taken apart as well,
                // and a frame then puts its fields into Slots one by one.
                let strict = lent || bi == 0 && framed(n);
                add(d, kind, (bi, 0), strict);
            }
            for (at, i) in b.instructions.iter().enumerate() {
                let kind = match i.op {
                    Op::Record(_) => Kind::Record,
                    Op::Field(..) => Kind::Field,
                    Op::Index(..) => Kind::Row,
                    Op::Call {
                        target: Callee::Direct(id),
                        ..
                    } if direct(id.0) && open(id.0) => Kind::Call,
                    _ => Kind::Boxed,
                };
                add(&i.result, kind, (bi, at + 1), false);
            }
            if let Exit::Return(v) = b.terminator.as_ref().unwrap().kind
                && direct(n)
            {
                let d = Definition {
                    id: RESULT,
                    ty: f.signature.result.clone(),
                    span: f.signature.item.span,
                };
                if plan.values.get(&v) == Some(&Repr::BoxedAdt) {
                    add(&d, Kind::Result, (bi, 0), framed(n) && !state);
                }
            }
        }
    }
    link(p, plans, live, &mut values);
    values
}

/// Connect every use to the value that it flows into.
fn link(p: &Program<Function>, plans: &[abi::Frame], live: &[Vec<usize>], values: &mut Values) {
    let mut links: Vec<(Node, Site, Option<Node>)> = vec![];
    // An opaque field holds the box of a record. To store one is to box it, and
    // to read one leaves the parent alone, like the read of a scalar.
    let opaque =
        |values: &Values, v: Node, k: FieldId| values.get(&v).is_some_and(|v| !v.shape.nests(k.0));
    for (n, f) in p.functions.iter().enumerate() {
        if values.range((n, ValueId(0))..=(n, RESULT)).next().is_none() {
            continue;
        }
        for step in live[n].iter().flat_map(|&b| &plans[n].blocks[b].steps) {
            let heir = (n, step.result);
            if let Some(donor) = step.consume {
                if let Some(v) = values.get_mut(&heir) {
                    v.donor = Some(donor);
                }
                if let Some(v) = values.get_mut(&(n, donor)) {
                    v.heirs.push(heir);
                }
            }
        }
        for &bi in &live[n] {
            let b = &f.blocks[bi];
            for (at, i) in b.instructions.iter().enumerate() {
                let site = (bi, at);
                let dst = (n, i.result.id);
                match &i.op {
                    Op::Record(fields) => {
                        links.extend(fields.iter().map(|&(k, v)| {
                            let parent = (!opaque(values, dst, k)).then_some(dst);
                            ((n, v), site, parent)
                        }));
                    }
                    Op::Field(v, k) => {
                        if opaque(values, (n, *v), *k) {
                            if let Some(d) = values.get_mut(&dst) {
                                (d.kind, d.member, d.fresh) = (Kind::Boxed, false, false);
                            }
                        } else if let Some(d) = values.get_mut(&dst) {
                            d.child = Some(k.0);
                            links.push(((n, *v), site, Some(dst)));
                        }
                    }
                    Op::Call {
                        target: Callee::Direct(id),
                        args,
                        ..
                    } => {
                        let params = p.functions[id.0].blocks.first().map(|b| &b.params);
                        let moves = &plans[n].blocks[bi].steps[at].args;
                        for (k, &v) in args.iter().enumerate() {
                            let d = params.and_then(|p| p.get(k)).map(|d| (id.0, d.id));
                            links.push(((n, v), site, d));
                            if let Some(d) = d.and_then(|d| values.get_mut(&d))
                                && moves.contains(&abi::Action::Move(v))
                                && args.iter().filter(|&&x| x == v).count() == 1
                            {
                                d.givers.push((n, v));
                            }
                        }
                        links.push(((id.0, RESULT), site, Some(dst)));
                    }
                    op => visit_op_values(op, |v| links.push(((n, v), site, None))),
                }
            }
            let site = (bi, b.instructions.len());
            let exit = &b.terminator.as_ref().unwrap().kind;
            match exit {
                Exit::Return(v) => links.push(((n, *v), site, Some((n, RESULT)))),
                Exit::Switch { value, .. } => links.push(((n, *value), site, None)),
                _ => {}
            }
            for (e, _) in map::edges(exit) {
                let params = &f.blocks[e.target.0].params;
                let explicit = &params[params.len() - e.args.len()..];
                for (&v, d) in e.args.iter().zip(explicit) {
                    links.push(((n, v), site, Some((n, d.id))));
                }
            }
        }
    }
    for (src, site, dst) in links {
        // A parent without a shape, a framed callee and so on.
        let dst = dst.filter(|d| values.contains_key(d));
        if let Some(v) = values.get_mut(&src) {
            v.uses.push((site, dst));
            if let Some(d) = dst {
                values.get_mut(&d).unwrap().producers.push(src);
            }
        }
    }
}

/// The boxes of a record that one use has to be able to replace.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    All,
    /// Without the children, for an heir of the storage.
    Outer,
    Child(usize),
}

#[derive(Clone, Copy)]
struct Spend {
    block: usize,
    /// Along the edge to this block only.
    target: Option<usize>,
    part: Part,
}

impl Spend {
    fn overlaps(self, other: Self) -> bool {
        self.part == other.part || self.part == Part::All || other.part == Part::All
    }

    /// Both are in one block. Two edges of one terminator exclude each other.
    fn beside(self, other: Self) -> bool {
        self.block == other.block
            && self.overlaps(other)
            && (self.target.is_none() || other.target.is_none() || self.target == other.target)
    }
}

/// Whether one definition of `key` may have to pay twice for a box: two values
/// behind it are built again on one path, or one of them more than once.
fn torn(p: &Program<Function>, values: &Values, key: Node) -> bool {
    let v = &values[&key];
    let blocks = &p.functions[key.0].blocks;
    // All uses that need a box share the one of `v` itself.
    let (mut own, mut passed) = (vec![], vec![]);
    for &((block, _), d) in &v.uses {
        match d.map(|d| &values[&d]).filter(|d| d.member) {
            None => own.push(Spend {
                block,
                target: None,
                part: Part::All,
            }),
            Some(d) if d.wants || d.lends && (d.kind != Kind::Param || d.givers.contains(&key)) => {
                passed.push(Spend {
                    block,
                    target: (d.kind == Kind::Join).then_some(d.at.0),
                    part: d.child.map_or(Part::All, Part::Child),
                });
            }
            Some(_) => {}
        }
    }
    for h in &v.heirs {
        if let Some(h) = values.get(h).filter(|h| h.wants || h.lends) {
            passed.push(Spend {
                block: h.at.0,
                target: None,
                part: Part::Outer,
            });
        }
    }
    let meets = |from: Spend, to: &[Spend]| {
        let mut seen = BTreeSet::from([v.at.0]);
        let mut work = match from.target {
            Some(b) => vec![b],
            None => ir::successors(&blocks[from.block])
                .into_iter()
                .map(|b| b.0)
                .collect(),
        };
        while let Some(b) = work.pop() {
            if seen.insert(b) {
                if to.iter().any(|t| t.block == b && t.overlaps(from)) {
                    return true;
                }
                work.extend(ir::successors(&blocks[b]).into_iter().map(|b| b.0));
            }
        }
        false
    };
    passed.iter().enumerate().any(|(k, &x)| {
        own.iter().chain(&passed[..k]).any(|&y| x.beside(y))
            || meets(x, &passed)
            || !own.is_empty() && meets(x, &own)
    }) || !passed.is_empty() && own.iter().any(|&x| meets(x, &passed))
}

/// Whether `v` needs its box only on some paths behind its block, once on each.
/// Such a record leaves its box even without a call.
fn cold(f: &Function, values: &Values, v: &Value) -> bool {
    let mut boxed = BTreeSet::new();
    for &((b, _), d) in &v.uses {
        match d.map(|d| &values[&d]).filter(|d| d.member) {
            None => {
                boxed.insert(b);
            }
            Some(d) if d.wants || d.kind == Kind::Join => return false,
            Some(_) => {}
        }
    }
    !boxed.is_empty() && !boxed.contains(&v.at.0) && !again(f, v.at.0, &boxed)
}

/// Whether some path from one of the `uses` reaches another without passing
/// the definition.
fn again(f: &Function, at: usize, uses: &BTreeSet<usize>) -> bool {
    let mut seen = BTreeSet::from([at]);
    let mut work: Vec<_> = uses
        .iter()
        .flat_map(|&b| ir::successors(&f.blocks[b]))
        .collect();
    while let Some(b) = work.pop() {
        if seen.insert(b.0) {
            if uses.contains(&b.0) {
                return true;
            }
            work.extend(ir::successors(&f.blocks[b.0]));
        }
    }
    false
}

/// The recursion of each function, named by one of its members.
fn recursions(p: &Program<Function>, live: &[Vec<usize>]) -> Vec<Option<usize>> {
    let mut edges = vec![vec![]; p.functions.len()];
    let mut reverse = edges.clone();
    for (n, f) in p.functions.iter().enumerate() {
        let blocks = live[n].iter().map(|&b| &f.blocks[b]);
        for i in blocks.flat_map(|b| &b.instructions) {
            if let Op::Call {
                target: Callee::Direct(id),
                ..
            } = i.op
            {
                edges[n].push(id.0);
                reverse[id.0].push(n);
            }
        }
    }
    inline::cycles(&edges, &reverse).1
}

/// How many loops around a call may count (#1263).
const MAX_LOOPS: u8 = 8;

/// A flow may build a box in every block inside fewer loops than this.
type Cheap = u8;

/// The loops around every block.
fn loops(f: &Function) -> Vec<u8> {
    let mut preds = vec![vec![]; f.blocks.len()];
    for (b, block) in f.blocks.iter().enumerate() {
        for t in ir::successors(block) {
            preds[t.0].push(b);
        }
    }
    let mut bodies = BTreeMap::<usize, BTreeSet<usize>>::new();
    for (latch, header) in control_flow(f).0 {
        let body = bodies.entry(header).or_default();
        body.insert(header);
        let mut work = vec![latch];
        while let Some(b) = work.pop() {
            if body.insert(b) {
                work.extend(&preds[b]);
            }
        }
    }
    let mut out = vec![0u8; f.blocks.len()];
    for b in bodies.into_values().flatten() {
        out[b] = MAX_LOOPS.min(out[b] + 1);
    }
    out
}

/// The loops around the constructors of a flow that has to pay for a box.
const HOT: u8 = 2;

/// Let a flow pay for a box that no saved allocation replaces (#1263).
///
/// One print or one closure over a state would otherwise box it in every loop
/// of the program, along with each method that the loops call. Compare the two
/// within one activation of the function that needs the box, so that it does
/// not matter who calls it: the flow has to be constructed inside more loops
/// than there are around the box, be it here or in a callee. Then one box
/// outside of a loop stands against all those that the loop no longer builds.
///
/// A single loop seldom pays, as it may end at once or reuse one storage all
/// along, so some activation has to nest [`HOT`] of them around a constructor.
/// Nor do scalars: loads from a reused box cost little. The owners of a state
/// in a box are retained for each access, and moved out and back by each update.
fn budget(p: &Program<Function>, live: &[Vec<usize>], values: &mut Values) -> Vec<Vec<u8>> {
    // A flow and the storage that it reuses are one state.
    let keys: Vec<_> = values.keys().copied().collect();
    let index: BTreeMap<_, _> = keys.iter().copied().zip(0..).collect();
    let mut up: Vec<usize> = (0..keys.len()).collect();
    fn root(up: &mut [usize], mut n: usize) -> usize {
        while up[n] != n {
            up[n] = up[up[n]];
            n = up[n];
        }
        n
    }
    for (k, v) in values.iter() {
        let uses = v.uses.iter().filter_map(|u| u.1.as_ref());
        for d in uses.chain(&v.heirs).filter_map(|d| index.get(d)) {
            let [a, b] = [index[k], *d].map(|n| root(&mut up, n));
            up[a] = b;
        }
    }
    let flows: BTreeMap<_, _> = keys
        .iter()
        .map(|&k| (k, root(&mut up, index[&k])))
        .collect();
    let mut depth = vec![vec![]; p.functions.len()];
    let mut calls = vec![vec![]; p.functions.len()];
    // The most loops around a constructor of each flow, in one activation.
    let mut most = vec![BTreeMap::<usize, u8>::new(); p.functions.len()];
    let mut callers = vec![BTreeSet::new(); p.functions.len()];
    for (n, f) in p.functions.iter().enumerate() {
        if live[n].is_empty() {
            continue;
        }
        let around = loops(f);
        for &b in &live[n] {
            for i in &f.blocks[b].instructions {
                match i.op {
                    Op::Call {
                        target: Callee::Direct(id),
                        ..
                    } => {
                        calls[n].push((id.0, around[b]));
                        callers[id.0].insert(n);
                    }
                    Op::Record(_) => {
                        if let Some(&flow) = flows.get(&(n, i.result.id)) {
                            let all = most[n].entry(flow).or_default();
                            *all = around[b].max(*all);
                        }
                    }
                    _ => {}
                }
            }
        }
        depth[n] = around;
    }
    let mut queue: BTreeSet<_> = (0..depth.len()).collect();
    while let Some(n) = queue.pop_first() {
        let mut changed = false;
        for &(callee, around) in &calls[n] {
            for (flow, inner) in most[callee].clone() {
                let sum = MAX_LOOPS.min(around + inner);
                // A constructor outside of every loop is news as well: the
                // callers only know the flows which are in this map.
                if most[n].get(&flow).is_none_or(|&all| sum > all) {
                    most[n].insert(flow, sum);
                    changed = true;
                }
            }
        }
        if changed {
            queue.extend(&callers[n]);
        }
    }
    let hot = |flow| most.iter().any(|m| m.get(flow).is_some_and(|&n| n >= HOT));
    let hot: BTreeSet<_> = flows.values().filter(|flow| hot(flow)).collect();
    for (k, v) in values.iter_mut() {
        if v.shape.scalar() || !hot.contains(&flows[k]) {
            continue;
        }
        v.cheap = most[k.0].get(&flows[k]).copied().unwrap_or(0);
    }
    depth
}

/// Whether the [`budget`] covers every box that a member without a saving needs:
/// those of its uses, and those of the constructors that miss its storage.
fn affordable(p: &Program<Function>, values: &Values, depth: &[Vec<u8>], key: Node) -> bool {
    let v = &values[&key];
    let cheap = |b: &usize| depth[key.0][*b] < v.cheap;
    let member = |d: &Node| values.get(d).is_some_and(|d| d.member);
    let boxed = |u: &&(Site, Option<Node>)| !u.1.is_some_and(|d| member(&d));
    let uses: BTreeSet<_> = v.uses.iter().filter(boxed).map(|u| u.0.0).collect();
    let heirs = v.heirs.iter().filter(|h| !member(h));
    uses.iter().all(cheap)
        && heirs.filter_map(|h| values.get(h)).all(|h| cheap(&h.at.0))
        // A constructor gains nothing if each use wants its box.
        && (v.kind != Kind::Record || v.uses.iter().any(|u| !boxed(&u)))
        // Where [`Edit::place`] may build the only box.
        && (cheap(&v.at.0) || !again(&p.functions[key.0], v.at.0, &uses))
}

/// The greatest solution: leave a box unless some use needs one which the
/// value cannot build anew.
fn solve(p: &Program<Function>, live: &[Vec<usize>], values: &mut Values, depth: &[Vec<u8>]) {
    let recursions = recursions(p, live);
    let keys: Vec<_> = values.keys().copied().collect();
    let mut queue: BTreeSet<Node> = keys.iter().copied().collect();
    while let Some(key) = queue.pop_first() {
        let v = &values[&key];
        let member = |k: &Node| values[k].member;
        let paid = |k: &Node| values[k].member && values[k].fresh && !values[k].torn;
        let solid = |k: &Node| paid(k) && values[k].whole;
        let fresh = v.fresh
            && match v.kind {
                // A boxed child keeps its own box inside a rebuilt parent.
                Kind::Record => {
                    let donor = v.donor.map(|d| (key.0, d));
                    let lends = |d: &Node| {
                        values.get(d).is_some_and(|v| match v.kind {
                            Kind::Param => v.member && v.gives && !v.torn,
                            _ => solid(d),
                        })
                    };
                    donor.is_none_or(|d| lends(&d))
                        && v.producers.iter().all(|k| !member(k) || paid(k))
                }
                Kind::Row => true,
                _ => !v.producers.is_empty() && v.producers.iter().all(solid),
            };
        let boxed = |v: &Value| v.uses.iter().any(|(_, d)| !d.is_some_and(|d| member(&d)));
        let needs = match v.kind {
            Kind::Result => {
                let behind = v.uses.iter().filter_map(|(_, d)| d.as_ref());
                let mut behind = behind.filter(|d| boxed(&values[d]));
                boxed(v) || behind.any(|&d| fresh || !affordable(p, values, depth, d))
            }
            // Without its own allocation to save, the storage would be missed.
            _ => {
                let heir = |k: &Node| values.get(k).is_some_and(|v| v.member);
                (boxed(v) || !fresh && !v.heirs.iter().all(heir))
                    && (fresh || !affordable(p, values, depth, key))
            }
        };
        // Whether the other side of a strict crossing is in the same recursion.
        let inner = |k: &Node| {
            let all = recursions[key.0];
            all.is_some() && all == recursions[k.0]
        };
        let source = match v.kind {
            Kind::Call | Kind::Field => v.producers.iter().all(member) && !v.producers.is_empty(),
            // To take a box with owners apart costs more than to pass it, so
            // some caller has to keep the record unboxed already. Recursive
            // calls cannot tell, they would only vouch for themselves. But
            // they outnumber the others: if one of them takes its argument out
            // of a box, like the walk over a tree does, all of them pay for
            // the one box that the outermost call saves (#1262).
            Kind::Param if v.strict => {
                v.producers.iter().any(|k| k.0 != key.0 && member(k))
                    && v.producers.iter().all(|k| member(k) || !inner(k))
            }
            // The frame of the callee can as well build the box which all of
            // its callers need right away, or those inside a recursion do.
            Kind::Result if v.strict => {
                let unboxed = |d: &Option<Node>| {
                    let Some(d) = d.map(|d| &values[&d]) else {
                        return false;
                    };
                    let inside = |u: &Option<Node>| u.is_some_and(|u| member(&u));
                    let here = |site: &Site| site.0 == d.at.0;
                    !d.uses.iter().any(|(site, u)| here(site) && !inside(u))
                };
                v.uses.iter().any(|(_, d)| unboxed(d))
                    && v.uses
                        .iter()
                        .all(|(_, d)| unboxed(d) || !d.as_ref().is_some_and(inner))
            }
            _ => true,
        };
        let next = v.member && source && (!needs || fresh);
        let wants = next
            && (boxed(v)
                || v.uses
                    .iter()
                    .any(|(_, d)| d.is_some_and(|d| values[&d].wants)));
        let lends = next
            && (v
                .heirs
                .iter()
                .any(|h| values.get(h).is_some_and(|h| h.wants || h.lends))
                || v.uses.iter().any(|(_, d)| {
                    d.is_some_and(|d| {
                        let d = &values[&d];
                        d.lends && (d.kind != Kind::Param || d.givers.contains(&key))
                    })
                }));
        let whole = v.kind != Kind::Record || v.producers.iter().all(solid);
        let gives = v.gives && v.givers.iter().all(solid);
        let torn = v.torn || v.kind != Kind::Result && torn(p, values, key);
        let new = (next, fresh, whole, gives, wants, lends, torn);
        let old = (
            v.member, v.fresh, v.whole, v.gives, v.wants, v.lends, v.torn,
        );
        if new != old {
            let v = values.get_mut(&key).unwrap();
            (
                v.member, v.fresh, v.whole, v.gives, v.wants, v.lends, v.torn,
            ) = new;
            let v = &values[&key];
            queue.extend(v.heirs.iter().filter(|k| values.contains_key(k)));
            queue.extend(
                v.donor
                    .map(|d| (key.0, d))
                    .filter(|k| values.contains_key(k)),
            );
            queue.extend(v.producers.iter().copied());
            queue.extend(v.uses.iter().filter_map(|u| u.1));
            // A result also looks at the uses behind its calls.
            for k in &v.producers {
                queue.extend(values[k].producers.iter().copied());
            }
        }
    }
    // A loop that carries an element of an array keeps its fields too, but
    // stays within the header limit of the versioned loops.
    let mut work: Vec<Node> = values
        .iter()
        .filter(|(key, v)| {
            v.member
                && match v.kind {
                    Kind::Param | Kind::Result => true,
                    Kind::Join => {
                        v.shape.len() <= 8
                            && v.producers.iter().any(|k| values[k].kind == Kind::Row)
                    }
                    Kind::Record => cold(&p.functions[key.0], values, v),
                    _ => false,
                }
        })
        .map(|(&k, _)| k)
        .collect();
    while let Some(key) = work.pop() {
        let v = values.get_mut(&key).unwrap();
        if !v.member || std::mem::replace(&mut v.useful, true) {
            continue;
        }
        work.extend(v.producers.iter().copied());
        work.extend(v.uses.iter().filter_map(|u| u.1));
    }
}

impl Value {
    fn inside(&self) -> bool {
        self.member && self.useful
    }
}

/// Whether the strict flow analysis cannot already unbox the members of `f`.
fn needed(values: &Values, n: usize, framed: bool) -> bool {
    let inside = |k: &Node| values[k].inside();
    values
        .range((n, ValueId(0))..=(n, RESULT))
        .any(|(&(_, id), v)| {
            let crossing = match v.kind {
                // The caller reads a flat argument out of its box.
                Kind::Param => false,
                _ => v.producers.iter().any(|k| !inside(k)),
            };
            v.inside()
                && (crossing
                    || v.kind == Kind::Row
                    || framed && v.kind == Kind::Join
                    || id != RESULT && v.uses.iter().any(|(_, d)| !d.is_some_and(|d| inside(&d))))
                || !v.inside()
                    && !v.shape.flat()
                    && v.uses.iter().any(|(_, d)| d.is_some_and(|d| inside(&d)))
        })
}

/// New instructions in front of a site: the scalars of the definition before
/// it, then a box of that definition, then the records for the site itself.
type Code = BTreeMap<(usize, usize, u8), Vec<Instruction>>;

struct Edit<'a> {
    p: &'a Program<Function>,
    n: usize,
    f: &'a Function,
    values: &'a Values,
    defs: BTreeMap<ValueId, (&'a Op, shiki_syntax::Span)>,
    lanes: BTreeMap<ValueId, Vec<ValueId>>,
    boxes: BTreeMap<(ValueId, usize), ValueId>,
    /// The constructors that have to check the depth of their value.
    deep: depth::Checks,
    /// The members whose boxes are known.
    placed: BTreeSet<ValueId>,
    next: usize,
    code: Code,
}

impl Edit<'_> {
    fn value(&self, v: ValueId) -> Option<&Value> {
        self.values.get(&(self.n, v))
    }
    fn inside(&self, v: ValueId) -> bool {
        self.value(v).is_some_and(Value::inside)
    }
    fn id(&mut self) -> ValueId {
        self.next += 1;
        ValueId(self.next - 1)
    }
    fn ids(&mut self, n: usize) -> Vec<ValueId> {
        (0..n).map(|_| self.id()).collect()
    }
    fn emit(&mut self, at: (usize, usize, u8), id: ValueId, ty: IrTy, op: Op) {
        let block = &self.f.blocks[at.0];
        let span = match block.instructions.get(at.1) {
            Some(i) => i.result.span,
            None => block.terminator.as_ref().unwrap().span,
        };
        self.code.entry(at).or_default().push(Instruction {
            result: Definition { id, ty, span },
            op,
        });
    }

    /// Read every scalar below `src`.
    fn unpack(&mut self, at: (usize, usize, u8), ty: &IrTy, src: ValueId, out: &mut &[ValueId]) {
        for (k, (ty, nested)) in children(self.p, ty).into_iter().enumerate() {
            let op = Op::Field(src, FieldId(k));
            if nested {
                let child = self.id();
                self.emit(at, child, ty.clone(), op);
                self.unpack(at, &ty, child, out);
            } else {
                let (&id, rest) = out.split_first().unwrap();
                *out = rest;
                self.emit(at, id, ty, op);
            }
        }
    }

    fn pack(&mut self, at: (usize, usize, u8), ty: &IrTy, lanes: &mut &[ValueId]) -> ValueId {
        let op = self.record(at, ty, lanes);
        let id = self.id();
        self.emit(at, id, ty.clone(), op);
        id
    }

    fn record(&mut self, at: (usize, usize, u8), ty: &IrTy, lanes: &mut &[ValueId]) -> Op {
        let mut fields = vec![];
        for (k, (ty, nested)) in children(self.p, ty).into_iter().enumerate() {
            let v = if nested {
                self.pack(at, &ty, lanes)
            } else {
                let (&v, rest) = lanes.split_first().unwrap();
                *lanes = rest;
                v
            };
            fields.push((FieldId(k), v));
        }
        Op::Record(fields)
    }

    /// An operand with a place of its own, which may have been a leaf of a
    /// member.
    fn scalar(&mut self, v: ValueId) -> ValueId {
        if let Some(&(&Op::Field(x, k), _)) = self.defs.get(&v)
            && self.inside(x)
            && !self.value(x).unwrap().shape.nests(k.0)
        {
            let at = self.value(x).unwrap().shape.leaf_range(k.0).unwrap().start;
            return self.lanes(x)[at];
        }
        v
    }

    /// The scalars of a member. They dominate every use of it.
    fn lanes(&mut self, v: ValueId) -> Vec<ValueId> {
        if let Some(lanes) = self.lanes.get(&v) {
            return lanes.clone();
        }
        let value = self.value(v).unwrap();
        let (shape, at) = (value.shape, value.at);
        let lanes = match (value.kind, self.defs.get(&v).map(|d| d.0)) {
            (Kind::Record, Some(Op::Record(fields))) => {
                let mut fields = fields.clone();
                fields.sort_by_key(|f| f.0.0);
                let mut out = vec![];
                for (k, x) in fields {
                    if !shape.nests(k.0) {
                        out.push(self.plain(at.0, x));
                    } else if self.inside(x) {
                        out.extend(self.lanes(x));
                    } else if self.value(x).is_some() {
                        // In front of the constructor.
                        out.extend(self.read((at.0, at.1 - 1, 2), x));
                    } else {
                        let x = self.scalar(x);
                        out.push(x);
                    }
                }
                out
            }
            (Kind::Field, Some(&Op::Field(x, k))) => {
                let range = self.value(x).unwrap().shape.leaf_range(k.0).unwrap();
                self.lanes(x)[range].to_vec()
            }
            (Kind::Join, _) => self.ids(shape.leaves()),
            _ => self.read((at.0, at.1, 0), v),
        };
        self.lanes.insert(v, lanes.clone());
        lanes
    }

    /// The scalars of a record that exists at `at`.
    fn read(&mut self, at: (usize, usize, u8), v: ValueId) -> Vec<ValueId> {
        let value = self.value(v).unwrap();
        let (n, ty) = (value.shape.leaves(), value.ty.clone());
        let ids = self.ids(n);
        let v = self.scalar(v);
        self.unpack(at, &ty, v, &mut ids.as_slice());
        ids
    }

    /// The operand of a use that belongs to the flow.
    fn unboxed(&mut self, site: Site, v: ValueId) -> ValueId {
        let at = (site.0, site.1, 2);
        let lanes = if self.inside(v) {
            self.lanes(v)
        } else {
            self.read(at, v)
        };
        let ty = self.value(v).unwrap().ty.clone();
        self.pack(at, &ty, &mut lanes.as_slice())
    }

    /// Build a member anew. A constructor keeps the boxes of its children.
    fn rebuild(&mut self, at: (usize, usize, u8), v: ValueId) -> ValueId {
        let value = self.value(v).unwrap();
        let (ty, shape, block) = (value.ty.clone(), value.shape, value.at.0);
        if let Some(&(Op::Record(fields), _)) = self.defs.get(&v) {
            let mut out = vec![];
            for &(k, x) in fields {
                let x = if shape.nests(k.0) && self.inside(x) {
                    self.rebuild(at, x)
                } else {
                    self.plain(block, x)
                };
                out.push((k, x));
            }
            let id = self.id();
            self.emit(at, id, ty, Op::Record(out));
            return id;
        }
        let lanes = self.lanes(v);
        self.pack(at, &ty, &mut lanes.as_slice())
    }

    /// Choose where to box a member. Next to its uses a box costs nothing on
    /// the paths without one, as long as no path reaches two of them for one
    /// definition. Otherwise build it where the original was.
    fn place(&mut self, v: ValueId) {
        if !self.placed.insert(v) {
            return;
        }
        let value = self.value(v).unwrap();
        let (kind, at) = (value.kind, value.at);
        let mut first = BTreeMap::new();
        for &((b, i), dst) in &value.uses {
            if !dst.is_some_and(|d| self.values[&d].inside()) {
                let site = first.entry(b).or_insert(i);
                *site = i.min(*site);
            }
        }
        if first.is_empty() {
            return;
        }
        // Nothing but the definition itself precedes a use in its own block.
        let own = first.get(&at.0).copied();
        let blocks = first.keys().copied().collect();
        if let Some(i) = own {
            let id = self.rebuild((at.0, i, 2), v);
            self.boxes.extend(first.keys().map(|&b| ((v, b), id)));
        } else if again(self.f, at.0, &blocks) {
            debug_assert!(kind != Kind::Result);
            let id = self.rebuild((at.0, at.1, 1), v);
            self.boxes.extend(first.keys().map(|&b| ((v, b), id)));
        } else {
            for (b, i) in first {
                let id = self.rebuild((b, i, 2), v);
                self.boxes.insert((v, b), id);
            }
        }
    }

    /// The operand of any other use.
    fn plain(&mut self, block: usize, v: ValueId) -> ValueId {
        if self.inside(v) {
            // The lanes of a parent can ask for the box of an opaque field.
            self.place(v);
            self.boxes[&(v, block)]
        } else {
            self.scalar(v)
        }
    }

    fn edge(&mut self, site: Site, e: &mut Edge) {
        let params = &self.f.blocks[e.target.0].params;
        let explicit = &params[params.len() - e.args.len()..];
        let mut out = vec![];
        for (&v, d) in e.args.iter().zip(explicit) {
            if !self.inside(d.id) {
                out.push(self.plain(site.0, v));
            } else if e.target.0 == 0 {
                out.push(self.unboxed(site, v));
            } else if self.inside(v) {
                out.extend(self.lanes(v));
            } else {
                out.extend(self.read((site.0, site.1, 2), v));
            }
        }
        e.args = out;
    }

    /// Rewrite `blocks`, of which those without a way from the entry are empty.
    fn run(mut self, blocks: &mut [BasicBlock]) {
        let p = self.p;
        let order = control_flow(self.f).1;
        let members: Vec<_> = order
            .iter()
            .flat_map(|&b| {
                let b = &self.f.blocks[b];
                let results = b.instructions.iter().map(|i| &i.result);
                b.params.iter().chain(results).map(|d| d.id)
            })
            .filter(|&v| self.inside(v))
            .collect();
        let live: BTreeSet<_> = order.into_iter().collect();
        for &v in &members {
            self.lanes(v);
        }
        for &v in &members {
            self.place(v);
        }
        let mut rest = vec![];
        for (bi, block) in blocks.iter_mut().enumerate() {
            if !live.contains(&bi) {
                debug_assert!(!filled(block));
                rest.push(vec![]);
                continue;
            }
            for d in std::mem::take(&mut block.params) {
                if bi == 0 || !self.inside(d.id) {
                    block.params.push(d);
                    continue;
                }
                let ids = self.lanes(d.id);
                let mut types = vec![];
                leaves(p, &d.ty, &mut types);
                block
                    .params
                    .extend(ids.into_iter().zip(types).map(|(id, ty)| Definition {
                        id,
                        ty,
                        span: d.span,
                    }));
            }
            let mut kept = vec![];
            let instructions = std::mem::take(&mut block.instructions);
            let end = instructions.len();
            for (at, mut i) in instructions.into_iter().enumerate() {
                let dropped = match &i.op {
                    Op::Record(_) => self.inside(i.result.id),
                    // A child outside of the flow comes out of a real box,
                    // unless it is one.
                    Op::Field(v, k) => {
                        let child = self.value(i.result.id);
                        self.inside(*v)
                            && (child.is_none_or(Value::inside)
                                || !self.value(*v).unwrap().shape.nests(k.0))
                    }
                    _ => false,
                };
                if dropped {
                    if self.deep.contains_key(&i.result.id) {
                        let lanes = self.lanes(i.result.id);
                        i.op = self.record((bi, at, 2), &i.result.ty, &mut lanes.as_slice());
                        kept.push((at, i));
                    }
                    continue;
                }
                if let Op::Call {
                    target: Callee::Direct(id),
                    args,
                    ..
                } = &mut i.op
                {
                    let params = p.functions[id.0].blocks.first().map(|b| &b.params);
                    for (k, v) in args.iter_mut().enumerate() {
                        let param = params
                            .and_then(|p| p.get(k))
                            .and_then(|d| self.values.get(&(id.0, d.id)));
                        // The call reads a flat record out of its box.
                        *v = if param.is_some_and(Value::inside)
                            && (self.inside(*v) || !self.value(*v).unwrap().shape.flat())
                        {
                            self.unboxed((bi, at), *v)
                        } else {
                            self.plain(bi, *v)
                        };
                    }
                } else {
                    visit_op_values_mut(&mut i.op, |v| *v = self.plain(bi, *v));
                }
                kept.push((at, i));
            }
            let exit = &mut block.terminator.as_mut().unwrap().kind;
            match exit {
                Exit::Jump(e) | Exit::TailJump(e) => self.edge((bi, end), e),
                Exit::Branch {
                    condition,
                    then_,
                    else_,
                } => {
                    *condition = self.plain(bi, *condition);
                    self.edge((bi, end), then_);
                    self.edge((bi, end), else_);
                }
                Exit::Switch {
                    value,
                    cases,
                    default,
                } => {
                    *value = self.plain(bi, *value);
                    for case in cases {
                        self.edge((bi, end), &mut case.edge);
                    }
                    if let Some(e) = default {
                        self.edge((bi, end), e);
                    }
                }
                Exit::Return(v) => {
                    let result = self.values.get(&(self.n, RESULT));
                    *v = if result.is_some_and(Value::inside) {
                        self.unboxed((bi, end), *v)
                    } else {
                        self.plain(bi, *v)
                    };
                }
                exit => visit_exit_values_mut(exit, |v| *v = self.plain(bi, *v)),
            }
            rest.push(kept);
        }
        // A later block can ask for code in an earlier one.
        for (bi, (block, kept)) in blocks.iter_mut().zip(rest).enumerate() {
            let mut kept = kept.into_iter().peekable();
            for at in 0..=self.f.blocks[bi].instructions.len() {
                for phase in 0..3 {
                    let code = self.code.remove(&(bi, at, phase)).unwrap_or_default();
                    block.instructions.extend(code);
                }
                if let Some((_, i)) = kept.next_if(|(k, _)| *k == at) {
                    block.instructions.push(i);
                }
            }
        }
        debug_assert!(self.code.is_empty());
    }
}

/// Whether the lanes of `ty` contain those of a record `part`.
fn holds(p: &Program<Function>, ty: &IrTy, part: &IrTy) -> bool {
    let inside = |(ty, nested): (IrTy, bool)| nested && holds(p, &ty, part);
    matches!(part, IrTy::Adt(..)) && ty == part || children(p, ty).into_iter().any(inside)
}

fn leaves(p: &Program<Function>, ty: &IrTy, out: &mut Vec<IrTy>) {
    for (ty, nested) in children(p, ty) {
        if nested {
            leaves(p, &ty, out);
        } else {
            out.push(ty);
        }
    }
}

/// Drop the fields that nobody reads after all. An element of an array stays
/// for its bounds check.
fn sweep(f: &mut Function, first: usize) {
    let mut uses = BTreeMap::<ValueId, usize>::new();
    for b in &f.blocks {
        for i in &b.instructions {
            visit_op_values(&i.op, |v| *uses.entry(v).or_default() += 1);
        }
        visit_exit_values(&b.terminator.as_ref().unwrap().kind, |v| {
            *uses.entry(v).or_default() += 1
        });
    }
    for b in f.blocks.iter_mut().rev() {
        let mut kept = vec![];
        for i in std::mem::take(&mut b.instructions).into_iter().rev() {
            let unread = uses.get(&i.result.id).is_none_or(|&n| n == 0);
            if i.result.id.0 >= first && unread && matches!(i.op, Op::Field(..)) {
                visit_op_values(&i.op, |v| *uses.get_mut(&v).unwrap() -= 1);
            } else {
                kept.push(i);
            }
        }
        kept.reverse();
        b.instructions = kept;
    }
}

/// One rewritten program, if anything has to change, and the parameters and
/// results that it needs unboxed.
fn attempt(
    p: &Program<Function>,
    plans: &[abi::Frame],
    calls: &[Result<DirectCall, Exclusion>],
    opaque: &BTreeSet<usize>,
    closed: &BTreeSet<usize>,
) -> (Option<Program<Function>>, Vec<Crossing>) {
    let direct =
        |n: usize| !opaque.contains(&n) && calls[n].as_ref().is_ok_and(|c| c.accepts_fields());
    // A function with a frame keeps it behind a private boundary.
    let framed = |n: usize| calls[n].as_ref().map_or(true, |c| c.framed.is_some());
    let live = reached(p);
    let mut values = collect(p, plans, &live, &direct, &framed, closed);
    let depth = budget(p, &live, &mut values);
    solve(p, &live, &mut values, &depth);
    let edited: Vec<_> = (0..p.functions.len())
        .filter(|&n| needed(&values, n, framed(n) || !direct(n)))
        .collect();
    let assumed = values
        .iter()
        .filter(|(_, v)| v.inside() && matches!(v.kind, Kind::Param | Kind::Result))
        .map(|(&(n, v), _)| {
            let params = &p.functions[n].blocks[0].params;
            (n, params.iter().position(|d| d.id == v))
        })
        .collect();
    // What nothing reaches could still keep the flows boxed later.
    let mut dead = vec![];
    if values.values().any(Value::inside) {
        for (n, f) in p.functions.iter().enumerate() {
            // The prelude keeps its exact form.
            if f.prelude_item().is_none() {
                let blocks = (0..f.blocks.len()).filter(|b| live[n].binary_search(b).is_err());
                dead.extend(blocks.filter(|&b| filled(&f.blocks[b])).map(|b| (n, b)));
            }
        }
    }
    if edited.is_empty() && dead.is_empty() {
        return (None, assumed);
    }
    let mut out = clone_program(p);
    let mut changed = BTreeSet::new();
    for (n, b) in dead {
        changed.insert(n);
        let block = &mut out.functions[n].blocks[b];
        block.instructions.clear();
        block.unwind = None;
        block.terminator.as_mut().unwrap().kind = Exit::Unreachable;
    }
    for n in edited {
        let f = &p.functions[n];
        let mut defs = BTreeMap::new();
        let mut next = 0;
        for b in &f.blocks {
            next = b.params.iter().map(|d| d.id.0 + 1).fold(next, usize::max);
            for i in &b.instructions {
                next = next.max(i.result.id.0 + 1);
                defs.insert(i.result.id, (&i.op, i.result.span));
            }
        }
        let edit = Edit {
            p,
            n,
            f,
            values: &values,
            defs,
            lanes: BTreeMap::new(),
            boxes: BTreeMap::new(),
            deep: depth::checks(p, f, |v| values.get(&(n, v)).is_some_and(Value::inside)),
            placed: BTreeSet::new(),
            next,
            code: Code::new(),
        };
        edit.run(&mut out.functions[n].blocks);
        sweep(&mut out.functions[n], next);
        changed.insert(n);
    }
    for n in changed {
        compact_function(&mut out.functions[n]);
    }
    (Some(out), assumed)
}

/// Rewrite `p`, or keep it if nothing is to be gained. `plan` verifies and
/// plans a candidate, and `solve` selects its conventions. A candidate counts
/// only if every record that it relies on really leaves its box and no function
/// loses its direct convention. Otherwise solve again without those at fault.
/// Nor may a recursion with a frame outgrow the native stack, which had only
/// the addresses of its boxes before.
pub(in crate::native_codegen) fn split<T>(
    p: &Program<Function>,
    plans: &[abi::Frame],
    solve: impl Fn(&Program<Function>, &[abi::Frame], bool) -> direct::Selection,
    plan: impl Fn(&Program<Function>) -> Option<T>,
    frames: impl Fn(&T) -> &[abi::Frame],
) -> Option<(Program<Function>, T)> {
    let calls = solve(p, plans, false).0;
    if !calls.iter().flatten().any(DirectCall::accepts_fields) {
        return None;
    }
    let before = LazyCell::new(|| solve(p, plans, true));
    let stacks = LazyCell::new(|| direct::crowded(p, &before.0, &before.1));
    let (mut opaque, mut closed) = (BTreeSet::new(), BTreeSet::new());
    for _ in 0..ATTEMPTS {
        let (core, assumed) = attempt(p, plans, &calls, &opaque, &closed);
        if core.is_none() && assumed.is_empty() {
            return None;
        }
        let split = match core {
            Some(core) => {
                let planned = plan(&core);
                debug_assert!(planned.is_some(), "the split program must verify");
                Some((core, planned?))
            }
            None => None,
        };
        // If every flow agrees as it is, only the stack can still reject one.
        let solved = split
            .as_ref()
            .map(|(core, planned)| solve(core, frames(planned), true));
        let (after, shapes, narrow) = solved.as_ref().unwrap_or(&before);
        let size = opaque.len() + closed.len();
        // A function without the stack is at fault, not the flows around it.
        opaque.extend(narrow);
        opaque.extend(
            (0..after.len())
                .filter(|&n| matches!(after[n], Err(Exclusion::Root("stack-budget", _)))),
        );
        if opaque.len() + closed.len() == size {
            let core = split.as_ref().map_or(p, |(core, _)| core);
            for (n, bytes) in direct::crowded(core, after, shapes) {
                if stacks.get(&n).is_none_or(|&old| bytes > old) {
                    closed.insert(n);
                }
            }
            let lost = |n: &usize| after[*n].is_err() && before.0[*n].is_ok();
            opaque.extend((0..after.len()).filter(lost));
            for (n, param) in assumed {
                let unboxed = after[n].as_ref().is_ok_and(|call| {
                    let pass = param.map_or(call.result, |k| call.params[k]);
                    matches!(pass, direct::Pass::Fields(_))
                });
                if !unboxed {
                    opaque.insert(n);
                }
            }
        }
        if opaque.len() + closed.len() == size {
            return split;
        }
    }
    None
}

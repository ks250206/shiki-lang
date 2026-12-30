//! Verified Core IR on the Phase 0 register VM (ADR 0263, #463).
//!
//! Each Core function becomes one code vector of the existing [`Op`]
//! instructions, run by the same [`execute_ops_from`] loop as compiled
//! loop nests and `FnTemplate`s; nothing here interprets instructions.
//! Every SSA value owns the word register with its own index. Literals are
//! constants, so they live in the frame's initial image instead of in code.
//! Block arguments become parallel copies before a jump. A direct call is an
//! `Op::CallSelf` through this module's call-site table, and a call frame is
//! a fresh copy of the callee's image on an explicit, pooled stack, so
//! recursion grows neither the Rust stack nor any shared state.
//!
//! Compilation is the eligibility check: anything outside the Phase 1c
//! subset (Unit, Int, Bool, String, `Array[T]`, `Slice[T]`, `StrView` and
//! closed instances of declared ADTs; literals, checked Int arithmetic,
//! comparisons, records, fields and variants, closure environments,
//! direct, indirect and trait object calls with closed rows, synchronous
//! operation handlers (ADR 0280), `Console`, the sequence operations of ADR 0268; jump, branch, switch,
//! return, trap, resume and unreachable; ADR 0265–0269) is rejected as
//! [`Unsupported`] before a single instruction has run.
//!
//! Unit, Int, Bool, environments and function values live in word
//! registers. Strings, arrays, views and ADT values live in the value
//! register with the same index, as the evaluator's [`Value`]s, so every
//! result, trap and printed form is the evaluator's: a struct as a record,
//! a variant or tuple as a tagged value (ADR 0236, #465). A switch tests
//! tags in case order and moves the payload into the case block's
//! parameters on the taken edge only. A sequence instruction is one
//! [`Op::CoreSeq`] into this module's table. An update or push takes its
//! source out of the register when that is the source's last use, so the
//! storage is reused when nothing else shares it, and copied when an alias
//! does (ADR 0268). A value the block's cleanup handler may read is never
//! taken there, since any trapping instruction may enter the handler.
//!
//! Cleanup handlers (ADR 0269, #468): each protected block's code range
//! maps to its handler's code. A trap, from an instruction, a `trap` exit
//! or a callee, is traced where it happens and kept in flight unless one
//! already is; then the innermost frame whose faulting instruction lies in
//! a protected range continues at that handler, and frames without one are
//! popped. `resume` raises the trap in flight again. `Console` writes and
//! contract traps are host actions of [`Op::Host`].
//!
//! A trait object value is two words: the concrete value in its own
//! register and the index of its method table in a companion register.
//! `make_dyn` copies the value and fixes the companion in the frame image,
//! since each site always builds the same table. Block arguments, call
//! arguments and results move both words. A `Callee::Dyn` site picks its
//! callee from the receiver's table and passes only the concrete word as
//! the implementation's receiver.
use super::{
    Access, FieldRef, Kind, Make, Op, Poll, Slot, StepExit, Tables, UNIT, Value, execute_ops_from,
    get, put,
};
use crate::ir::intrinsic::Intrinsic;
use crate::ir::scientific;
use crate::ir::{
    AdtId, FnId, IrTy, Literal, Program, Shape, Unsupported, ValueId, Verified,
    core::{self as c, Callee, Compare, Edge, Exit},
};
use crate::value::{RecordLayout, Tag};
mod arena;
mod primitives;
use arena::{Arena, Field};
use shiki_syntax::{Diagnostic, Fallible, Literal as Lit, Span};
use std::sync::Arc;

/// A whole verified Core program as Phase 0 VM code.
pub(crate) struct CoreVm {
    functions: Vec<CoreFn>,
    // Structural value.cmp follows the declaration, not the storage order.
    shapes: Vec<Shape>,
    operation_names: Vec<String>,
    /// Interned `make_dyn` method tables: Core function indices per slot.
    vtables: Vec<Vec<usize>>,
    /// The records, fields, tags and sequence instructions of every
    /// function.
    tables: Tables,
}

/// What an [`Op::Host`] does.
enum Host {
    FloatCompare(Compare, usize, usize, usize),
    Primitive {
        op: Intrinsic,
        args: Vec<Slot>,
        dst: Slot,
        ty: IrTy,
        codec: Option<Box<crate::codec::Shape>>,
        span: Span,
    },
    /// `print`/`println`/`eprintln` of the value in register `reg`.
    Write {
        stderr: bool,
        newline: bool,
        reg: usize,
        ty: IrTy,
        span: Span,
    },
    Trap {
        code: &'static str,
        message: String,
        span: Span,
    },
    Resume,
}

/// The runtime trap codes a Core `trap` exit may raise.
/// `SHK-R011` is a failed async main result (ADR 0114, 0289).
const TRAP_CODES: [&str; 9] = [
    "SHK-R001", "SHK-R002", "SHK-R003", "SHK-R004", "SHK-R005", "SHK-R006", "SHK-R007", "SHK-R011",
    "SHK-R012",
];

/// Where `Console` text goes: `(to_stderr, text)`.
pub(crate) type Output<'o> = &'o mut dyn FnMut(bool, &str) -> std::io::Result<()>;

/// The index in [`crate::ir::CONSOLE`] of operation `op` of `p`.
fn console(p: &Program<c::Function>, op: crate::ir::EffectOpId) -> Option<usize> {
    let operation = p.operations.get(op.0)?;
    if operation.signature.is_some() {
        return None;
    }
    let name = &operation.item.name;
    crate::ir::CONSOLE.iter().position(|c| c == name)
}

/// Whether the VM can perform every operation of `effects`.
fn hosted(p: &Program<c::Function>, effects: &crate::ir::Effects) -> bool {
    effects.tail.is_none()
        && effects
            .operations
            .iter()
            .all(|op| p.operations.get(op.0).is_some())
}

struct CoreFn {
    direct_lambda: bool,
    item_target: Option<usize>,
    /// The name a backtrace shows, as the evaluator shows it.
    name: String,
    span: Span,
    code: Vec<Op>,
    /// The register files at entry: zero and unit, except constants.
    init: Vec<u64>,
    vinit: Vec<Value>,
    params: Vec<(usize, IrTy)>,
    /// Parameter registers with a trait object's companion after its value,
    /// and whether each is a word register.
    inputs: Vec<(usize, bool)>,
    result: IrTy,
    calls: Vec<Site>,
    /// The companion register of each trait object definition.
    pair: Vec<Option<usize>>,
    /// A trait method declaration: no code, only a table slot.
    declaration: bool,
    hosts: Vec<Host>,
    /// Protected code ranges `start..end` and their handler's first pc.
    handlers: Vec<(usize, usize, usize)>,
}

enum Action {
    TailEnter,
    Direct(usize),
    /// The register holding the receiver's table index, and the slot.
    Dyn {
        table: usize,
        slot: usize,
    },
    Indirect(usize),
    /// The first operation, the body, and one clause for each operation from
    /// the first (ADR 0280, ADR 0398).
    Handle(usize, usize, Vec<usize>),
    Perform(usize),
    /// Which of this operation and the next one the innermost active binding
    /// has: 1, 2, or 0 without a binding (`Console.route`).
    Route(usize),
    Environment(usize),
    Capture(usize, usize),
}

struct Site {
    action: Action,
    /// Source registers in the order of the callee's `inputs`, and whether
    /// each is a word register.
    args: Vec<(usize, bool)>,
    ret: usize,
    /// Whether the result is a word.
    ret_word: bool,
    ret_pair: Option<usize>,
}

/// One sequence instruction (ADR 0268). Registers are SSA value indices;
/// `u32` names a value register unless it says word.
#[derive(Clone)]
pub(super) enum SeqInst {
    Array(u32, Vec<Slot>, Span),
    Filled(u32, u32, u32, Tag, Tag, Span),
    /// Word `d` = elements or chars of `s`.
    Length(u32, u32),
    ByteLength(u32, u32),
    /// `d` = element word `i` of `s`.
    IndexProven(Slot, u32, u32, Span),
    Index(Slot, u32, u32, Span),
    /// `d` = `s.view(w[lo], w[hi])`.
    View(u32, u32, u32, u32, Span),
    /// `d` = `s` with element word `i` replaced; `s` moved out if `take`.
    Update(u32, u32, bool, u32, Slot, Span),
    Push(u32, u32, bool, Slot, Span),
    Own(u32, u32, Span),
}

/// Run a sequence instruction on the evaluator's values, with its traps.
pub(super) fn seq(
    inst: &SeqInst,
    w: &mut [u64],
    a: &mut [Option<std::sync::Arc<crate::array::Packed>>],
    v: &mut [Value],
) -> Fallible<()> {
    let int = |r: u32, w: &[u64]| Value::Lit(Lit::Int(w[r as usize] as i64));
    match inst {
        SeqInst::Array(d, items, span) => {
            let items = items.iter().map(|&s| get(w, a, v, s, false)).collect();
            v[*d as usize] = Value::array(items, *span)?;
        }
        SeqInst::Filled(d, size, item, ok, fail, span) => {
            let n = w[*size as usize] as i64;
            v[*d as usize] = if (0..=16_777_216).contains(&n) {
                let mut array = Value::array(Vec::new(), *span)?;
                let value = &v[*item as usize];
                for _ in 0..n {
                    array.grow_in_place("push", value.clone(), *span)?;
                }
                Value::tagged_array(ok.clone(), [array], *span)?
            } else {
                let msg = "SHK-R007 invalid array length: expected 0..=16777216";
                Value::tagged_array(fail.clone(), [Value::Lit(Lit::String(msg.into()))], *span)?
            };
        }
        SeqInst::Length(d, s) => {
            w[*d as usize] = match &v[*s as usize] {
                Value::Array(xs, _) => xs.len(),
                Value::Slice(window, _) => window.len(),
                Value::Lit(Lit::String(text)) => text.char_len(),
                Value::StrView(view) => view.len(),
                _ => unreachable!("typed sequence"),
            } as u64;
        }
        SeqInst::ByteLength(d, s) => {
            w[*d as usize] = match &v[*s as usize] {
                Value::Lit(Lit::String(text)) => text.len(),
                Value::StrView(view) => view.as_str().len(),
                _ => unreachable!("typed string"),
            } as u64;
        }
        SeqInst::IndexProven(d, s, i, span) => {
            // Skip Shiki offset validation only. Storage indexing stays safe.
            let k = w[*i as usize] as usize;
            let item = match &v[*s as usize] {
                Value::Array(xs, _) => xs.item(k),
                Value::Slice(xs, _) => xs.item(k),
                other => other.at(k as i64, *span)?,
            };
            put(w, a, v, *d, item);
        }
        SeqInst::Index(d, s, i, span) => {
            let item = v[*s as usize].at(w[*i as usize] as i64, *span)?;
            put(w, a, v, *d, item);
        }
        SeqInst::View(d, s, lo, hi, span) => {
            let args = [int(*lo, w), int(*hi, w)];
            v[*d as usize] = crate::views::method(&v[*s as usize], "view", &args, *span)?;
        }
        SeqInst::Update(d, s, take, i, item, span) => {
            let item = get(w, a, v, *item, false);
            // `Value::replace_item` copies storage only when it is shared.
            let mut array = get(w, a, v, Slot::Val(*s), *take);
            array.replace_item(w[*i as usize] as i64, item, *span)?;
            v[*d as usize] = array;
        }
        SeqInst::Push(d, s, take, item, span) => {
            let item = get(w, a, v, *item, false);
            let mut array = get(w, a, v, Slot::Val(*s), *take);
            array.grow_in_place("push", item, *span)?;
            v[*d as usize] = array;
        }
        SeqInst::Own(d, s, span) => {
            let op = match &v[*s as usize] {
                Value::Slice(..) => "to_array",
                _ => "to_string",
            };
            v[*d as usize] = crate::views::method(&v[*s as usize], op, &[], *span)?;
        }
    }
    Ok(())
}

fn unsupported(span: Span, feature: &'static str) -> Unsupported {
    Unsupported { span, feature }
}

/// Where a value of this type lives: `Some(kind)` in a word register,
/// `None` in a value register.
fn register(p: &Program<c::Function>, ty: &IrTy, span: Span) -> Result<Option<Kind>, Unsupported> {
    match ty {
        IrTy::Unit | IrTy::Int | IrTy::Environment(_) => Ok(Some(Kind::Int)),
        IrTy::Char => Ok(Some(Kind::Char)),
        IrTy::Bool => Ok(Some(Kind::Bool)),
        IrTy::Dyn(_, args) if args.is_empty() => Ok(Some(Kind::Int)),
        IrTy::Function(ps, r, e) if hosted(p, e) => {
            for t in ps {
                register(p, t, span)?;
            }
            register(p, r, span)?;
            Ok(Some(Kind::Int))
        }
        IrTy::Octets | IrTy::F32 | IrTy::F64 | IrTy::Tensor(..) | IrTy::String | IrTy::StrView => {
            Ok(None)
        }
        IrTy::Array(t) | IrTy::Slice(t) => element(p, t, span).map(|_| None),
        IrTy::Adt(id, args) if id.0 < p.adts.len() => {
            for a in args {
                stored(p, a, span)?;
            }
            Ok(None)
        }
        _ => Err(unsupported(span, "type")),
    }
}

/// Element types are the evaluator's values a register round-trips: Int,
/// Bool, the sequences themselves and ADT values.
fn element(p: &Program<c::Function>, ty: &IrTy, span: Span) -> Result<(), Unsupported> {
    match ty {
        IrTy::F32
        | IrTy::F64
        | IrTy::Tensor(..)
        | IrTy::Int
        | IrTy::Bool
        | IrTy::Char
        | IrTy::String
        | IrTy::Octets
        | IrTy::StrView => Ok(()),
        // WgIter stores its next/back closures. The word is an index in
        // this run's environment arena and never crosses a host boundary.
        IrTy::Function(..) => register(p, ty, span).map(|_| ()),
        IrTy::Array(t) | IrTy::Slice(t) => element(p, t, span),
        IrTy::Adt(..) => register(p, ty, span).map(|_| ()),
        _ => Err(unsupported(span, "type")),
    }
}

/// Types an ADT field or payload may have: element types and Unit. Words
/// that are not the evaluator's values (environments and trait
/// objects) cannot be stored in one.
fn stored(p: &Program<c::Function>, ty: &IrTy, span: Span) -> Result<(), Unsupported> {
    match ty {
        IrTy::Unit => Ok(()),
        _ => element(p, ty, span),
    }
}

/// Whether values of `ty` live in value registers rather than words:
/// strings, arrays, views and ADT values. Every copy, call argument,
/// result, capture and parallel-copy temporary of such a value moves the
/// value register; every other value moves its word.
fn is_value_reg(ty: &IrTy) -> bool {
    matches!(
        ty,
        IrTy::F32
            | IrTy::F64
            | IrTy::Tensor(..)
            | IrTy::Adt(..)
            | IrTy::String
            | IrTy::Octets
            | IrTy::Array(_)
            | IrTy::Slice(_)
            | IrTy::StrView
    )
}

fn is_word(ty: &IrTy) -> bool {
    !is_value_reg(ty)
}

fn is_dyn(t: &IrTy) -> bool {
    matches!(t, IrTy::Dyn(..))
}

/// The slot of SSA value `v` of type `ty`, already checked by `register`.
/// A Unit has no word to convert, so value instructions read it from its
/// own value register, which always holds `()`.
fn slot(ty: &IrTy, v: ValueId) -> Slot {
    let i = v.0 as u32;
    match ty {
        IrTy::Unit => Slot::Val(i),
        IrTy::Char => Slot::Word(Kind::Char, i),
        IrTy::Bool => Slot::Word(Kind::Bool, i),
        t if is_word(t) => Slot::Word(Kind::Int, i),
        _ => Slot::Val(i),
    }
}

fn bits(l: Literal) -> u64 {
    match l {
        Literal::Unit => 0,
        Literal::Int(i) => i as u64,
        Literal::Bool(b) => u64::from(b),
        Literal::F64(b) => b,
        Literal::Char(c) => u64::from(c),
    }
}

/// A word result as the evaluator's value.
fn word_value(ty: &IrTy, w: u64) -> Value {
    match ty {
        IrTy::Int => Value::Lit(Lit::Int(w as i64)),
        IrTy::Char => Value::Lit(Lit::Char(char::from_u32(w as u32).unwrap())),
        IrTy::Bool => Value::Lit(Lit::Bool(w != 0)),
        _ => UNIT,
    }
}

enum Inputs<'a> {
    Literals(&'a [Literal]),
    Callback(u64, Value),
}

impl CoreVm {
    /// Compile every function or reject the program. Pure: no output, no
    /// global state, nothing executed.
    pub(crate) fn compile(verified: &Verified<'_>, bce: bool) -> Result<Self, Unsupported> {
        let p = verified.program();
        // Only the pure domains implemented by standard::provider_packet
        // are available. Reject unknown or mixed unsupported calls up front.
        if let Some(span) = p.provider_call() {
            let domains = p.provider_domains();
            if domains.is_empty()
                || domains
                    .iter()
                    .any(|d| !matches!(*d, "unicode" | "formats" | "pattern" | "binary"))
            {
                return Err(unsupported(span, "provider call"));
            }
        }
        let mut vtables = Vec::new();
        let mut tables = Tables::default();
        let mut layouts = Layouts::default();
        let functions = p
            .functions
            .iter()
            .map(|f| compile_fn(p, f, bce, &mut vtables, &mut tables, &mut layouts))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            shapes: p.adts.iter().map(|adt| adt.shape.clone()).collect(),
            functions,
            operation_names: p.operations.iter().map(|o| o.item.name.clone()).collect(),
            vtables,
            tables,
        })
    }

    /// The parameter types of `f`, or `None` for a function id this
    /// program does not have.
    pub(crate) fn params(&self, f: FnId) -> Option<Vec<IrTy>> {
        let function = self.functions.get(f.0)?;
        Some(function.params.iter().map(|(_, t)| t.clone()).collect())
    }

    /// Run `entry` to completion on a fresh frame stack, with `Console`
    /// text sent to `out`. Re-running gives the same result: frames are
    /// rebuilt from the images every time.
    pub(crate) fn call(
        &self,
        entry: FnId,
        args: &[Literal],
        poll: Poll,
        out: Output<'_>,
    ) -> Fallible<Value> {
        self.execute(entry, Inputs::Literals(args), poll, out, &mut Arena::new())
    }

    fn execute(
        &self,
        entry: FnId,
        inputs: Inputs<'_>,
        poll: Poll,
        out: Output<'_>,
        arena: &mut Arena,
    ) -> Fallible<Value> {
        struct Saved {
            // Only Handle installs a binding. Perform masks exactly one binding
            // until its handler returns or unwinds, including through cleanups.
            // The binding of a group is one, so all its operations are masked.
            binding: Option<Binding>,
            mask_distance: Option<usize>,
            active: bool,
            func: usize,
            pc: usize,
            ret: usize,
            ret_word: bool,
            ret_pair: Option<usize>,
            entered: Span,
            words: Vec<u64>,
            vals: Vec<Value>,
        }
        /// The clauses of the operations from `first` on.
        struct Binding {
            first: usize,
            clause: u64,
            rest: Box<[u64]>,
        }
        impl Binding {
            fn clause(&self, op: usize) -> Option<u64> {
                match op.checked_sub(self.first)? {
                    0 => Some(self.clause),
                    i => self.rest.get(i - 1).copied(),
                }
            }
        }
        fn pop(stack: &mut Vec<Saved>) -> Option<Saved> {
            let frame = stack.pop()?;
            if let Some(distance) = frame.mask_distance {
                let index = stack.len() - distance;
                stack[index].active = true;
            }
            Some(frame)
        }
        let Some(f) = self.functions.get(entry.0) else {
            return Err(Diagnostic::new(
                "SHK-T001",
                Span::default(),
                format!("Core call to unknown function f{}", entry.0),
            ));
        };
        let literal_ty = |t: &IrTy| {
            matches!(
                t,
                IrTy::Unit | IrTy::Int | IrTy::Bool | IrTy::Char | IrTy::F64
            )
        };
        if let Inputs::Literals(args) = inputs
            && (args.len() != f.params.len() || !f.params.iter().all(|(_, t)| literal_ty(t)))
        {
            return Err(Diagnostic::new(
                "SHK-T001",
                Span::default(),
                "Core call arguments do not match the parameters",
            ));
        }
        if f.declaration || (is_word(&f.result) && !literal_ty(&f.result)) {
            return Err(Diagnostic::new(
                "SHK-T001",
                Span::default(),
                format!("Core function f{} cannot be called with literals", entry.0),
            ));
        }
        let mut words = f.init.clone();
        let mut vals = f.vinit.clone();
        match inputs {
            Inputs::Literals(args) => {
                for ((reg, _), a) in f.params.iter().zip(args) {
                    if let Literal::F64(x) = a {
                        vals[*reg] = Value::Lit(Lit::Float(f64::from_bits(*x)));
                    } else {
                        words[*reg] = bits(*a);
                    }
                }
            }
            Inputs::Callback(key, point) => {
                let [(env, _), (arg, _)] = f.params.as_slice() else {
                    return Err(Diagnostic::new("SHK-T001", f.span, "invalid Core callback"));
                };
                words[*env] = key;
                vals[*arg] = point;
            }
        }
        // A verified environment identifies its code uniquely. Its arena
        // index is also the closure word, valid while a register reaches it.
        // Handles below base encode the code ID with a shared empty environment.
        let base = self.functions.len();
        let mut stack: Vec<Saved> = Vec::new();
        let mut pool: Vec<(Vec<u64>, Vec<Value>)> = Vec::new();
        let (mut cur, mut pc, mut entered) = (entry.0, 0usize, Span::default());
        let mut call_polls = 0u8;
        // A converted leaf has one recursive site and no nested calls.
        // Keep its logical frames in constant space until a fault needs them.
        let tail = std::cell::Cell::new((0usize, Span::default()));
        // The trap in flight: the first one raised wins (ADR 0269).
        let mut pending: Option<Diagnostic> = None;
        // As `Vm::attach_backtrace`: the innermost frame at the fault, each
        // caller at the call that entered the frame inside it.
        let trace = |mut d: Diagnostic,
                     inner: Option<(usize, Span)>,
                     cur: usize,
                     entered: Span,
                     stack: &[Saved]| {
            if d.backtrace.is_some() {
                return d;
            }
            let mut loc = d.span;
            let frames = inner
                .into_iter()
                .chain(std::iter::repeat_n((cur, tail.get().1), tail.get().0))
                .chain(std::iter::once((cur, entered)))
                .chain(stack.iter().rev().map(|s| (s.func, s.entered)));
            for (func, via) in frames {
                if !loc.is_synthetic() {
                    d.push_frame(self.functions[func].name.clone(), loc);
                }
                loc = via;
            }
            d
        };
        'run: loop {
            let f = &self.functions[cur];
            let step = execute_ops_from(
                &f.code,
                &mut pc,
                &mut words,
                &mut [],
                &[],
                &mut vals,
                &self.tables,
                poll,
            );
            // A fault raised by this step, already traced; `None` for `resume`.
            let fault = match step {
                Err(d) => Some(trace(d, None, cur, entered, &stack)),
                Ok(StepExit::Host(action)) => match &f.hosts[action as usize] {
                    Host::FloatCompare(op, d, x, y) => {
                        let number = |v: &Value| match v {
                            Value::Lit(Lit::Narrow(_, x)) => *x,
                            _ => v.float().unwrap(),
                        };
                        let a = number(&vals[*x]);
                        let b = number(&vals[*y]);
                        words[*d] = u64::from(match op {
                            Compare::Eq => a == b,
                            Compare::Ne => a != b,
                            Compare::Lt => a < b,
                            Compare::Le => a <= b,
                            Compare::Gt => a > b,
                            Compare::Ge => a >= b,
                        });
                        continue;
                    }
                    Host::Primitive {
                        op,
                        args,
                        dst,
                        ty,
                        codec,
                        span,
                    } => {
                        let values: Vec<_> = args
                            .iter()
                            .map(|&s| get(&words, &mut [], &mut vals, s, false))
                            .collect();
                        let result = primitives::run(
                            *op,
                            &values,
                            ty,
                            &self.shapes,
                            codec.as_deref(),
                            *span,
                            |key, point| {
                                let id = if key < base {
                                    key
                                } else {
                                    arena.code(key - base)
                                };
                                let depth = arena.depth;
                                if depth + stack.len() + 1 >= crate::CALL_DEPTH_LIMIT {
                                    return Err(Diagnostic::new(
                                        "SHK-R005",
                                        *span,
                                        "call depth limit exceeded",
                                    ));
                                }
                                arena.depth += stack.len() + 1;
                                let made = arena.len();
                                let pinned = std::mem::replace(&mut arena.pinned, made);
                                let result = crate::grow_stack(|| {
                                    self.execute(
                                        FnId(id),
                                        Inputs::Callback(key as u64, point),
                                        poll,
                                        out,
                                        arena,
                                    )
                                });
                                arena.depth = depth;
                                arena.pinned = pinned;
                                result
                            },
                        );
                        match result {
                            Ok(value) => {
                                put(&mut words, &mut [], &mut vals, *dst, value);
                                continue;
                            }
                            Err(d) => Some(trace(d, None, cur, entered, &stack)),
                        }
                    }
                    Host::Write {
                        stderr,
                        newline,
                        reg,
                        ty,
                        span,
                    } => {
                        let value = if is_word(ty) {
                            word_value(ty, words[*reg])
                        } else {
                            vals[*reg].clone()
                        };
                        let end = if *newline { "\n" } else { "" };
                        match out(*stderr, &format!("{value}{end}")) {
                            Ok(()) => continue,
                            Err(e) => {
                                let d = Diagnostic::new("SHK-R006", *span, e.to_string());
                                Some(trace(d, None, cur, entered, &stack))
                            }
                        }
                    }
                    Host::Trap {
                        code,
                        message,
                        span,
                    } => {
                        let d = Diagnostic::new(code, *span, message.as_str());
                        Some(trace(d, None, cur, entered, &stack))
                    }
                    // The trap in flight is raised again below.
                    Host::Resume => None,
                },
                Ok(StepExit::Return(reg)) => {
                    let word = is_word(&f.result);
                    let value = words[reg];
                    let companion = f.pair[reg].map(|c| words[c]);
                    let moved = if word {
                        UNIT
                    } else {
                        std::mem::replace(&mut vals[reg], UNIT)
                    };
                    let Some(caller) = pop(&mut stack) else {
                        return Ok(if word {
                            word_value(&f.result, value)
                        } else {
                            moved
                        });
                    };
                    let callee_words = std::mem::replace(&mut words, caller.words);
                    let callee_vals = std::mem::replace(&mut vals, caller.vals);
                    pool.push((callee_words, callee_vals));
                    if caller.ret_word {
                        words[caller.ret] = value;
                    } else {
                        vals[caller.ret] = moved;
                    }
                    if let (Some(dst), Some(w)) = (caller.ret_pair, companion) {
                        words[dst] = w;
                    }
                    tail.set((0, Span::default()));
                    (cur, pc, entered) = (caller.func, caller.pc, caller.entered);
                    continue;
                }
                Ok(StepExit::CallSelf(site, resume, span)) => 'call: {
                    let site = &f.calls[site as usize];
                    let mut binding = None;
                    let mut masked = None;
                    let (target, env) = match &site.action {
                        &Action::Environment(id) => {
                            if site.args.is_empty() {
                                words[site.ret] = id as u64;
                                pc = resume;
                                continue 'run;
                            }
                            if arena.full() {
                                let mut mark = arena.mark(base);
                                mark.registers(&words, &vals);
                                for frame in &stack {
                                    mark.registers(&frame.words, &frame.vals);
                                    if let Some(binding) = &frame.binding {
                                        mark.words(&[binding.clause]);
                                        mark.words(&binding.rest);
                                    }
                                }
                                let reached = mark.finish();
                                arena.sweep(reached);
                            }
                            let fields = site.args.iter().map(|&(r, word)| {
                                if word {
                                    Field::Word(words[r])
                                } else {
                                    Field::Val(vals[r].clone())
                                }
                            });
                            let index = arena.insert(id, fields);
                            words[site.ret] = (base + index) as u64;
                            #[cfg(test)]
                            ENV_ALLOCATIONS.with(|n| n.set(n.get() + 1));
                            pc = resume;
                            continue 'run;
                        }
                        &Action::Capture(src, index) => {
                            match arena.field(words[src] as usize - base, index) {
                                Field::Word(w) => words[site.ret] = *w,
                                Field::Val(v) => vals[site.ret] = v.clone(),
                            }
                            pc = resume;
                            continue 'run;
                        }
                        &Action::Route(op) => {
                            let innermost = stack.iter().rev().find_map(|s| {
                                let binding = s.binding.as_ref().filter(|_| s.active)?;
                                (0..2).find(|i| binding.clause(op + i).is_some())
                            });
                            words[site.ret] = innermost.map_or(0, |i| i as u64 + 1);
                            pc = resume;
                            continue 'run;
                        }
                        Action::TailEnter => (cur, None),
                        &Action::Direct(id) => (id, None),
                        &Action::Dyn { table, slot } => {
                            (self.vtables[words[table] as usize][slot], None)
                        }
                        Action::Indirect(_) | Action::Handle(..) | Action::Perform(_) => {
                            let handle = match &site.action {
                                Action::Indirect(src) => words[*src],
                                Action::Handle(first, body, clauses) => {
                                    let clause = |v: &usize| words[*v];
                                    binding = Some(Binding {
                                        first: *first,
                                        clause: clause(&clauses[0]),
                                        rest: clauses[1..].iter().map(clause).collect(),
                                    });
                                    words[*body]
                                }
                                &Action::Perform(op) => {
                                    let Some((index, handle)) =
                                        stack.iter().enumerate().rev().find_map(|(i, s)| {
                                            let handle = s.binding.as_ref()?.clause(op)?;
                                            s.active.then_some((i, handle))
                                        })
                                    else {
                                        let d = Diagnostic::new(
                                            "SHK-E001",
                                            span,
                                            format!(
                                                "unhandled operation {}",
                                                self.operation_names[op]
                                            ),
                                        );
                                        break 'call Some(trace(d, None, cur, entered, &stack));
                                    };
                                    masked = Some(index);
                                    handle
                                }
                                _ => unreachable!(),
                            };
                            let key = handle as usize;
                            let id = if key < base {
                                key
                            } else {
                                arena.code(key - base)
                            };
                            match self.functions[id].item_target {
                                Some(target) => (target, None),
                                None => (id, Some(handle)),
                            }
                        }
                    };
                    let callee = &self.functions[target];
                    call_polls = call_polls.wrapping_add(1);
                    if call_polls == 0
                        && let Some(check) = poll
                        && let Err(d) = check(span)
                    {
                        break 'call Some(trace(d, None, cur, entered, &stack));
                    }
                    // As `Vm::invoke_body`: entering a frame while
                    // CALL_DEPTH_LIMIT frames are active traps at the callee.
                    if arena.depth + stack.len() + tail.get().0 + 1 >= crate::CALL_DEPTH_LIMIT {
                        // Vm::apply checks depth at the call before pushing a closure.
                        if env.is_some() || callee.direct_lambda {
                            let d = Diagnostic::new("SHK-R005", span, "call depth limit exceeded");
                            break 'call Some(trace(d, None, cur, entered, &stack));
                        }
                        let d =
                            Diagnostic::new("SHK-R005", callee.span, "call depth limit exceeded");
                        break 'call Some(trace(d, Some((target, span)), cur, entered, &stack));
                    }
                    if matches!(site.action, Action::TailEnter) {
                        tail.set((tail.get().0 + 1, span));
                        pc = resume;
                        continue 'run;
                    }
                    let (mut next, mut next_vals) = pool.pop().unwrap_or_default();
                    next.clear();
                    next.extend_from_slice(&callee.init);
                    next_vals.clear();
                    next_vals.extend_from_slice(&callee.vinit);
                    // The closure word, if any, is the environment parameter.
                    let mut inputs = callee.inputs.iter();
                    if let Some(handle) = env
                        && let Some(&(dst, _)) = inputs.next()
                    {
                        next[dst] = handle;
                    }
                    for (&(src, word), &(dst, _)) in site.args.iter().zip(inputs) {
                        if word {
                            next[dst] = words[src];
                        } else {
                            next_vals[dst] = vals[src].clone();
                        }
                    }
                    if let Some(index) = masked {
                        stack[index].active = false;
                    }
                    stack.push(Saved {
                        binding,
                        mask_distance: masked.map(|index| stack.len() - index),
                        active: true,
                        func: cur,
                        pc: resume,
                        ret: site.ret,
                        ret_word: site.ret_word,
                        ret_pair: site.ret_pair,
                        entered,
                        words: std::mem::replace(&mut words, next),
                        vals: std::mem::replace(&mut vals, next_vals),
                    });
                    (cur, pc, entered) = (target, 0, span);
                    continue 'run;
                }
                Ok(StepExit::Done) => unreachable!("verified Core blocks end in exits"),
            };
            // A trap is in flight: the first one raised wins. Enter the
            // innermost handler that covers the faulting instruction,
            // popping frames without one.
            if let Some(d) = fault {
                pending.get_or_insert(d);
            }
            loop {
                let at = pc - 1;
                if let Some(&(_, _, h)) = self.functions[cur]
                    .handlers
                    .iter()
                    .find(|(start, end, _)| (*start..*end).contains(&at))
                {
                    pc = h;
                    break;
                }
                let Some(caller) = pop(&mut stack) else {
                    return Err(pending.take().expect("trap in flight"));
                };
                let callee_words = std::mem::replace(&mut words, caller.words);
                let callee_vals = std::mem::replace(&mut vals, caller.vals);
                pool.push((callee_words, callee_vals));
                tail.set((0, Span::default()));
                (cur, pc, entered) = (caller.func, caller.pc, caller.entered);
            }
        }
    }
}

use crate::ir::seq::last_uses;

fn compile_fn(
    p: &Program<c::Function>,
    f: &c::Function,
    bce: bool,
    vtables: &mut Vec<Vec<usize>>,
    tables: &mut Tables,
    layouts: &mut Layouts,
) -> Result<CoreFn, Unsupported> {
    let proven = if bce {
        crate::ir::opt::bounds::proven_in_bounds(f)
    } else {
        Default::default()
    };
    let sig = &f.signature;
    let span = sig.item.span;
    if !hosted(p, &sig.effects) {
        return Err(unsupported(span, "effects"));
    }
    register(p, &sig.result, span)?;
    if f.blocks.is_empty() {
        // Verified: a bodiless function is a trait method declaration.
        return Ok(CoreFn {
            direct_lambda: false,
            item_target: None,
            name: crate::types::display_name(&sig.item.name),
            span,
            code: vec![],
            init: vec![],
            vinit: vec![],
            params: vec![],
            inputs: vec![],
            result: sig.result.clone(),
            calls: vec![],
            pair: vec![],
            declaration: true,
            hosts: vec![],
            handlers: vec![],
        });
    }
    let mut registers = 0;
    let mut objects = vec![];
    let mut types: Vec<Option<&IrTy>> = Vec::new();
    for b in &f.blocks {
        for d in b
            .params
            .iter()
            .chain(b.instructions.iter().map(|i| &i.result))
        {
            register(p, &d.ty, d.span)?;
            registers = registers.max(d.id.0 + 1);
            if is_dyn(&d.ty) {
                objects.push(d.id.0);
            }
            if types.len() <= d.id.0 {
                types.resize(d.id.0 + 1, None);
            }
            types[d.id.0] = Some(&d.ty);
        }
    }
    let mut pair = vec![None; registers];
    for (k, &d) in objects.iter().enumerate() {
        pair[d] = Some(registers + k);
    }
    let ty = |v: ValueId| types[v.0].expect("verified definition");
    // A value and its companion, each with whether it is a word.
    let regs =
        |v: ValueId| std::iter::once((v.0, is_word(ty(v)))).chain(pair[v.0].map(|c| (c, true)));
    let last = last_uses(f);
    let mut out = FnBuilder {
        code: vec![],
        calls: vec![],
        scratch: registers + objects.len(),
        fixups: vec![],
        zero: None,
        hosts: vec![],
    };
    let mut init = vec![0; out.scratch];
    let mut vinit = vec![UNIT; out.scratch];
    let mut starts = Vec::with_capacity(f.blocks.len());
    for (bi, b) in f.blocks.iter().enumerate() {
        starts.push(out.code.len());
        for (k, i) in b.instructions.iter().enumerate() {
            let d = i.result.id.0;
            let at = i.result.span;
            let rty = &i.result.ty;
            let r = |v: ValueId| v.0 as u32;
            let mut seq = |inst: SeqInst, out: &mut FnBuilder| -> Result<(), Unsupported> {
                let k = u32::try_from(tables.seqs.len())
                    .map_err(|_| unsupported(at, "sequence instructions"))?;
                tables.seqs.push(inst);
                out.code.push(Op::CoreSeq(k));
                Ok(())
            };
            let take = |v: ValueId| last[bi][k].contains(&v);
            match &i.op {
                c::Op::Intrinsic(op, args) if op.xid_bit().is_some() => {
                    out.code
                        .push(Op::CoreXid(d, args[0].0, op.xid_bit() == Some(1)));
                }
                c::Op::Intrinsic(op, args) => {
                    if !primitives::supported(*op) {
                        return Err(unsupported(at, "intrinsic"));
                    }
                    let codec = match op {
                        Intrinsic::JsonEncode => scientific::codec_shape(&p.adts, ty(args[0])),
                        Intrinsic::JsonDecode => scientific::result(&p.adts, rty)
                            .and_then(|r| scientific::codec_shape(&p.adts, r)),
                        _ => None,
                    }
                    .map(Box::new);
                    let host = out.host(Host::Primitive {
                        op: *op,
                        args: args.iter().map(|v| slot(ty(*v), *v)).collect(),
                        dst: slot(rty, i.result.id),
                        ty: if matches!(op, Intrinsic::ValueCmp | Intrinsic::EnumOrdinal) {
                            ty(args[0])
                        } else {
                            rty
                        }
                        .clone(),
                        codec,
                        span: at,
                    });
                    out.code.push(Op::Host(host));
                }
                c::Op::Literal(Literal::F64(bits)) => {
                    vinit[d] = Value::Lit(Lit::Float(f64::from_bits(*bits)))
                }
                c::Op::Compare(cmp, x, y) if matches!(ty(*x), IrTy::F32 | IrTy::F64) => {
                    let host = out.host(Host::FloatCompare(*cmp, d, x.0, y.0));
                    out.code.push(Op::Host(host));
                }
                c::Op::Literal(l) => init[d] = bits(*l),
                c::Op::Text(t) => vinit[d] = Value::Lit(Lit::String(t.as_str().into())),
                c::Op::CheckedAdd(x, y) => out.code.push(Op::AddI64(d, x.0, y.0, at)),
                c::Op::CheckedSub(x, y) => out.code.push(Op::SubI64(d, x.0, y.0, at)),
                c::Op::CheckedMul(x, y) => out.code.push(Op::MulI64(d, x.0, y.0, at)),
                c::Op::CheckedDiv(x, y) => out.code.push(Op::DivI64(d, x.0, y.0, at)),
                c::Op::CheckedRem(x, y) => out.code.push(Op::RemI64(d, x.0, y.0, at)),
                // `-x` is `0 - x`, as the evaluator's overflow reports it.
                c::Op::CheckedNeg(x) => {
                    let zero = out.zero();
                    out.code.push(Op::SubI64(d, zero, x.0, at));
                }
                // Verified: scalar operands, which are words.
                c::Op::Compare(cmp, x, y) => out.code.push(match cmp {
                    Compare::Eq => Op::EqU64(d, x.0, y.0),
                    Compare::Ne => Op::NeU64(d, x.0, y.0),
                    Compare::Lt => Op::LtI64(d, x.0, y.0),
                    Compare::Le => Op::LeI64(d, x.0, y.0),
                    Compare::Gt => Op::GtI64(d, x.0, y.0),
                    Compare::Ge => Op::GeI64(d, x.0, y.0),
                }),
                c::Op::Not(x) => out.code.push(Op::NotBool(d, x.0)),
                c::Op::NativeText(_) | c::Op::NativeCallCheck(_) => {
                    return Err(unsupported(at, "native text"));
                }
                c::Op::Concat(x, y) => out.code.push(Op::StrAdd(d as u32, r(*x), r(*y))),
                c::Op::Array(items) => seq(
                    SeqInst::Array(
                        d as u32,
                        items.iter().map(|v| slot(ty(*v), *v)).collect(),
                        at,
                    ),
                    &mut out,
                )?,
                c::Op::Length(s) => seq(SeqInst::Length(d as u32, r(*s)), &mut out)?,
                c::Op::ByteLength(s) => seq(SeqInst::ByteLength(d as u32, r(*s)), &mut out)?,
                c::Op::Index(s, k) => seq(
                    (if proven.contains(&i.result.id) {
                        SeqInst::IndexProven
                    } else {
                        SeqInst::Index
                    })(slot(&i.result.ty, i.result.id), r(*s), r(*k), at),
                    &mut out,
                )?,
                c::Op::View { source, start, end } => seq(
                    SeqInst::View(d as u32, r(*source), r(*start), r(*end), at),
                    &mut out,
                )?,
                c::Op::Update {
                    source,
                    index,
                    value,
                } => seq(
                    SeqInst::Update(
                        d as u32,
                        r(*source),
                        take(*source),
                        r(*index),
                        slot(ty(*value), *value),
                        at,
                    ),
                    &mut out,
                )?,
                c::Op::Push(source, value) => seq(
                    SeqInst::Push(
                        d as u32,
                        r(*source),
                        take(*source),
                        slot(ty(*value), *value),
                        at,
                    ),
                    &mut out,
                )?,
                c::Op::Own(s) => seq(SeqInst::Own(d as u32, r(*s), at), &mut out)?,
                // Do not copy a growing, shared loop argument on each VM edge.
                // Only the compiler prelude has this name and WgOr convention.
                c::Op::Call {
                    target: Callee::Direct(id),
                    args,
                    ..
                } if p.functions[id.0].signature.item.name == "<prelude>::array_filled"
                    && args.len() == 2
                    && ty(args[0]) == &IrTy::Int
                    && matches!(ty(args[1]), IrTy::F32 | IrTy::F64)
                    && let IrTy::Adt(adt, _) = rty
                    && let Shape::Enum(vs) = &p.adts[adt.0].shape
                    && vs.len() == 2
                    && vs[0].0.name.ends_with("WgOk")
                    && vs[1].0.name.ends_with("WgFail") =>
                {
                    let ok = Tag::from(vs[0].0.name.clone());
                    let fail = Tag::from(vs[1].0.name.clone());
                    seq(
                        SeqInst::Filled(d as u32, r(args[0]), r(args[1]), ok, fail, at),
                        &mut out,
                    )?;
                }
                c::Op::Call {
                    target,
                    args,
                    effects,
                } => {
                    if !hosted(p, effects) {
                        return Err(unsupported(at, "effectful call"));
                    }
                    let (action, receiver) = match target {
                        // Verified: never a bodiless declaration.
                        Callee::Direct(id) => (Action::Direct(id.0), None),
                        Callee::Closure(v) => (Action::Indirect(v.0), None),
                        Callee::Dyn { receiver, method } => {
                            // Verified: the target is a trait method declaration.
                            let (_, slot) = p.functions[method.0]
                                .declaration
                                .ok_or(unsupported(at, "dyn method"))?;
                            let table = pair[receiver.0].ok_or(unsupported(at, "dyn receiver"))?;
                            (Action::Dyn { table, slot }, Some((receiver.0, true)))
                        }
                    };
                    let args = receiver
                        .into_iter()
                        .chain(args.iter().flat_map(|a| regs(*a)))
                        .collect();
                    out.site(action, args, d, is_word(&i.result.ty), pair[d], at)?;
                }
                c::Op::Environment(g, args) => {
                    // Environment fields and projections are single registers.
                    if args.iter().any(|a| pair[a.0].is_some()) {
                        return Err(unsupported(at, "trait object capture"));
                    }
                    let args = args.iter().map(|a| (a.0, is_word(ty(*a)))).collect();
                    out.site(Action::Environment(g.0), args, d, true, None, at)?
                }
                c::Op::Capture(env, index) => {
                    if pair[d].is_some() {
                        return Err(unsupported(at, "trait object capture"));
                    }
                    let action = Action::Capture(env.0, index.0);
                    out.site(action, vec![], d, is_word(&i.result.ty), None, at)?
                }
                c::Op::Closure(_, env) => out.code.push(Op::Copy(d, env.0)),
                c::Op::Handle(op, body, h) => {
                    out.site(
                        Action::Handle(op.0, body.0, vec![h.0]),
                        vec![],
                        d,
                        is_word(rty),
                        pair[d],
                        at,
                    )?;
                }
                c::Op::HandleGroup(g, body, clauses) => {
                    let clauses = clauses.iter().map(|(_, v)| v.0).collect();
                    out.site(
                        Action::Handle(p.groups[g.0].first.0, body.0, clauses),
                        vec![],
                        d,
                        is_word(rty),
                        pair[d],
                        at,
                    )?;
                }
                c::Op::Perform(op, args) if p.operations[op.0].item.name == "$dbg" => {
                    if std::env::var("SHIKI_NO_DBG").as_deref() != Ok("1") {
                        for (i, v) in args.iter().enumerate() {
                            stored(p, ty(*v), at)?;
                            let host = out.host(Host::Write {
                                stderr: true,
                                newline: i + 1 == args.len(),
                                reg: v.0,
                                ty: ty(*v).clone(),
                                span: at,
                            });
                            out.code.push(Op::Host(host));
                        }
                    }
                }
                // No handler can bind a host operation such as `$cell.get`.
                // Refuse it here, so that the caller can choose another
                // executor of the same Core.
                c::Op::Perform(op, _)
                    if console(p, *op).is_none() && p.operations[op.0].signature.is_none() =>
                {
                    return Err(unsupported(at, "host operation"));
                }
                c::Op::Perform(op, args) if console(p, *op).is_none() => {
                    let action = match crate::ir::routed(p, *op) {
                        Some(first) => Action::Route(first.0),
                        None => Action::Perform(op.0),
                    };
                    out.site(
                        action,
                        args.iter().flat_map(|a| regs(*a)).collect(),
                        d,
                        is_word(rty),
                        pair[d],
                        at,
                    )?;
                }
                c::Op::Perform(op, args) => match (console(p, *op), args.as_slice()) {
                    // Functions, environments and trait objects have no
                    // printed form of their own here.
                    (Some(k), [v]) if stored(p, ty(*v), at).is_ok() => {
                        let host = out.host(Host::Write {
                            stderr: k == 2,
                            newline: k != 0,
                            reg: v.0,
                            ty: ty(*v).clone(),
                            span: at,
                        });
                        out.code.push(Op::Host(host));
                    }
                    _ => return Err(unsupported(at, "perform")),
                },
                c::Op::Record(fields) => {
                    let IrTy::Adt(id, _) = rty else {
                        unreachable!("verified record")
                    };
                    let mut args: Vec<_> = fields.iter().collect();
                    args.sort_by_key(|(f, _)| *f);
                    let args = args
                        .into_iter()
                        .map(|(_, v)| part(p, ty(*v), *v, at))
                        .collect::<Result<Vec<_>, _>>()?;
                    let r = layouts.record(p, *id);
                    let make = if r.tuple {
                        Make::Variant(r.tag, args)
                    } else {
                        Make::Record(
                            RecordLayout {
                                name: r.tag,
                                names: r.names,
                                slots: r.slots,
                            },
                            args,
                        )
                    };
                    out.code
                        .push(Op::Make(d as u32, tables.makes.len() as u32, at));
                    tables.makes.push(make);
                }
                c::Op::Field(v, field) => {
                    let IrTy::Adt(id, _) = ty(*v) else {
                        unreachable!("verified field")
                    };
                    let f = layouts.field(p, tables, *id, field.0);
                    out.code.push(Op::Field(
                        slot(rty, i.result.id),
                        v.0 as u32,
                        f,
                        Access::Copy,
                    ));
                }
                c::Op::Variant(variant, args) => {
                    let IrTy::Adt(id, _) = rty else {
                        unreachable!("verified variant")
                    };
                    let (tag, _) = layouts.tag(p, tables, *id, variant.0);
                    let args = args
                        .iter()
                        .map(|v| part(p, ty(*v), *v, at))
                        .collect::<Result<Vec<_>, _>>()?;
                    out.code
                        .push(Op::Make(d as u32, tables.makes.len() as u32, at));
                    tables.makes.push(Make::Variant(tag, args));
                }
                c::Op::IsVariant(v, variant) => {
                    let IrTy::Adt(id, _) = ty(*v) else {
                        unreachable!("verified variant test")
                    };
                    let (_, tag) = layouts.tag(p, tables, *id, variant.0);
                    out.code.push(Op::TagIs(d as u32, v.0 as u32, tag));
                }
                c::Op::MakeDyn { value, methods } => {
                    // The concrete value is one word; a sequence object would
                    // need its value register too.
                    if !is_word(ty(*value)) {
                        return Err(unsupported(at, "trait object of a sequence"));
                    }
                    let table: Vec<usize> = methods.iter().map(|m| m.0).collect();
                    let index = match vtables.iter().position(|t| *t == table) {
                        Some(k) => k,
                        None => {
                            vtables.push(table);
                            vtables.len() - 1
                        }
                    };
                    let companion = pair[d].ok_or(unsupported(at, "dyn"))?;
                    init[companion] = index as u64;
                    out.code.push(Op::Copy(d, value.0));
                }
            }
        }
        let t = b
            .terminator
            .as_ref()
            .ok_or(unsupported(b.span, "open block"))?;
        match &t.kind {
            Exit::Return(v) => out.code.push(Op::Return(v.0)),
            Exit::Jump(e) | Exit::TailJump(e) => {
                if matches!(t.kind, Exit::TailJump(_)) {
                    out.site(Action::TailEnter, vec![], 0, false, None, t.span)?;
                }
                out.edge(f, &pair, e, &[], t.span)
            }
            Exit::Branch {
                condition,
                then_,
                else_,
            } => {
                // Fall into the then edge; jump to the else edge's copies.
                let test = out.code.len();
                out.code.push(Op::Branch(condition.0, false, usize::MAX));
                out.edge(f, &pair, then_, &[], t.span);
                let otherwise = out.code.len();
                out.code[test] = Op::Branch(condition.0, false, otherwise);
                out.edge(f, &pair, else_, &[], t.span);
            }
            Exit::Switch {
                value,
                cases,
                default,
            } => {
                let IrTy::Adt(id, _) = ty(*value) else {
                    unreachable!("verified switch")
                };
                let flag = out.scratch;
                out.scratch += 1;
                for (k, case) in cases.iter().enumerate() {
                    // The last case of an exhaustive switch needs no test.
                    let tested = default.is_some() || k + 1 < cases.len();
                    let test = out.code.len();
                    if tested {
                        let (_, tag) = layouts.tag(p, tables, *id, case.variant.0);
                        out.code.push(Op::TagIs(flag as u32, value.0 as u32, tag));
                        out.code.push(Op::Branch(flag, false, usize::MAX));
                    }
                    let fields = match &p.adts[id.0].shape {
                        Shape::Enum(vs) => vs[case.variant.0].1.len(),
                        Shape::Record(_) => unreachable!("verified switch"),
                    };
                    let payload: Vec<Source> = (0..fields as u32)
                        .map(|k| Source::Part(*value, k))
                        .collect();
                    out.edge(f, &pair, &case.edge, &payload, t.span);
                    if tested {
                        let next = out.code.len();
                        out.code[test + 1] = Op::Branch(flag, false, next);
                    }
                }
                if let Some(e) = default {
                    out.edge(f, &pair, e, &[], t.span);
                }
            }
            Exit::Trap { code, message } => {
                let code = TRAP_CODES
                    .iter()
                    .find(|c| **c == code.as_str())
                    .ok_or(unsupported(t.span, "trap code"))?;
                let host = out.host(Host::Trap {
                    code,
                    message: message.clone(),
                    span: t.span,
                });
                out.code.push(Op::Host(host));
            }
            Exit::Resume => {
                let host = out.host(Host::Resume);
                out.code.push(Op::Host(host));
            }
            Exit::Unreachable => out.code.push(Op::Unreachable(t.span)),
        }
    }
    starts.push(out.code.len());
    let handlers = f
        .blocks
        .iter()
        .enumerate()
        .filter_map(|(b, block)| {
            block
                .unwind
                .map(|h| (starts[b], starts[b + 1], starts[h.0]))
        })
        .collect();
    for (at, block) in std::mem::take(&mut out.fixups) {
        let Op::Jump(_, span) = out.code[at] else {
            unreachable!("jump fixup")
        };
        out.code[at] = Op::Jump(starts[block], span);
    }
    init.resize(out.scratch, 0);
    vinit.resize(out.scratch, UNIT);
    let entry = &f.blocks[0];
    let inputs = entry.params.iter().flat_map(|d| regs(d.id)).collect();
    pair.resize(out.scratch, None);
    Ok(CoreFn {
        direct_lambda: f.direct_lambda,
        item_target: f.item_target().map(|id| id.0),
        name: crate::types::display_name(&sig.item.name),
        span,
        code: out.code,
        init,
        vinit,
        params: entry
            .params
            .iter()
            .map(|d| (d.id.0, d.ty.clone()))
            .collect(),
        inputs,
        result: sig.result.clone(),
        calls: out.calls,
        pair,
        declaration: false,
        hosts: out.hosts,
        handlers,
    })
}

/// A field or payload of an ADT value being built, read from its slot.
fn part(
    p: &Program<c::Function>,
    ty: &IrTy,
    v: ValueId,
    span: Span,
) -> Result<(Slot, bool), Unsupported> {
    stored(p, ty, span)?;
    Ok((slot(ty, v), false))
}

/// Where a parameter of an edge's target gets its value.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    /// A register: a word, or a value register if the flag says so.
    Reg(usize, bool),
    /// Part `k` of the payload of the variant value in register `v`.
    Part(ValueId, u32),
}

/// The value-table entries of the ADTs met so far, shared by every
/// function of the program.
#[derive(Default)]
struct Layouts {
    records: std::collections::HashMap<usize, Record>,
    tags: std::collections::HashMap<(usize, usize), (Tag, u32)>,
    fields: std::collections::HashMap<(usize, usize), u32>,
}

/// A record ADT as the evaluator stores it: field names sorted, each
/// declared field at `slots[k]` of them. A tuple keeps declaration order.
#[derive(Clone)]
struct Record {
    tag: Tag,
    declared: Vec<String>,
    names: Arc<[String]>,
    slots: Box<[usize]>,
    tuple: bool,
}

impl Layouts {
    fn record(&mut self, p: &Program<c::Function>, id: AdtId) -> Record {
        self.records
            .entry(id.0)
            .or_insert_with(|| {
                let adt = &p.adts[id.0];
                let declared: Vec<String> = match &adt.shape {
                    Shape::Record(fields) => fields.iter().map(|f| f.item.name.clone()).collect(),
                    Shape::Enum(_) => vec![],
                };
                let mut sorted = declared.clone();
                sorted.sort();
                let slots = declared
                    .iter()
                    .map(|n| sorted.binary_search(n).expect("declared field"))
                    .collect();
                Record {
                    tag: Tag::from(adt.item.name.as_str()),
                    declared,
                    names: sorted.into(),
                    slots,
                    tuple: adt.item.name == shiki_syntax::TUPLE,
                }
            })
            .clone()
    }

    fn field(&mut self, p: &Program<c::Function>, t: &mut Tables, id: AdtId, f: usize) -> u32 {
        if let Some(i) = self.fields.get(&(id.0, f)) {
            return *i;
        }
        let r = self.record(p, id);
        let i = t.fields.len() as u32;
        t.fields.push(FieldRef {
            name: r.declared[f].clone(),
            slot: if r.tuple { f } else { r.slots[f] },
            names: (!r.tuple).then_some(r.names),
        });
        self.fields.insert((id.0, f), i);
        i
    }

    /// The tag of variant `v` of enum `id`, and its index in `tags`.
    fn tag(&mut self, p: &Program<c::Function>, t: &mut Tables, id: AdtId, v: usize) -> (Tag, u32) {
        self.tags
            .entry((id.0, v))
            .or_insert_with(|| {
                let Shape::Enum(variants) = &p.adts[id.0].shape else {
                    unreachable!("verified enum")
                };
                let name = variants[v].0.name.clone();
                let i = t.tags.len() as u32;
                t.tags.push(name.clone());
                let tag = if p.adts[id.0].named_variants.contains(&v) {
                    Tag::named(name, variants[v].1.iter().map(|f| f.item.name.clone()))
                } else {
                    Tag::from(name)
                };
                (tag, i)
            })
            .clone()
    }
}

struct FnBuilder {
    code: Vec<Op>,
    calls: Vec<Site>,
    /// The first register past every SSA value; grows with copy
    /// temporaries and switch flags.
    scratch: usize,
    /// Jumps whose target is the start of a block.
    fixups: Vec<(usize, usize)>,
    /// A word register that always holds zero, for `-x`.
    zero: Option<usize>,
    hosts: Vec<Host>,
}

impl FnBuilder {
    fn site(
        &mut self,
        action: Action,
        args: Vec<(usize, bool)>,
        ret: usize,
        ret_word: bool,
        ret_pair: Option<usize>,
        span: Span,
    ) -> Result<(), Unsupported> {
        let site = u32::try_from(self.calls.len()).map_err(|_| unsupported(span, "call sites"))?;
        self.calls.push(Site {
            action,
            args,
            ret,
            ret_word,
            ret_pair,
        });
        self.code.push(Op::CallSelf(site, span));
        Ok(())
    }

    fn host(&mut self, host: Host) -> u32 {
        self.hosts.push(host);
        (self.hosts.len() - 1) as u32
    }

    fn zero(&mut self) -> usize {
        *self.zero.get_or_insert_with(|| {
            self.scratch += 1;
            self.scratch - 1
        })
    }

    /// Move `src` into register `d` of a parameter of type `ty` (a word
    /// register unless `ty` is a value-register type).
    fn transfer(&mut self, d: usize, ty: &IrTy, src: Source) {
        match src {
            Source::Reg(s, true) => self.code.push(Op::Copy(d, s)),
            Source::Reg(s, false) => self.code.push(Op::CopyV(d as u32, s as u32)),
            Source::Part(v, k) => {
                let i = d as u32;
                let dst = match ty {
                    IrTy::Char => Slot::Word(Kind::Char, i),
                    IrTy::Bool => Slot::Word(Kind::Bool, i),
                    t if is_word(t) => Slot::Word(Kind::Int, i),
                    _ => Slot::Val(i),
                };
                self.code.push(Op::Payload(dst, v.0 as u32, k));
            }
        }
    }

    /// Transfer `implicit` and then the edge's arguments to the target's
    /// parameters simultaneously, through temporaries when a parameter is
    /// also a source, then jump. Each temporary lives in the same kind of
    /// register as its parameter: a value register for every type that
    /// [`is_value_reg`], so two arrays, strings or ADT values swapped across
    /// a loop backedge go through value-register temporaries.
    fn edge(
        &mut self,
        f: &c::Function,
        pair: &[Option<usize>],
        e: &Edge,
        implicit: &[Source],
        span: Span,
    ) {
        let params = &f.blocks[e.target.0].params;
        // An argument moves the kind of register its parameter has.
        let sources = implicit
            .iter()
            .map(|s| (*s, None))
            .chain(e.args.iter().map(|v| (Source::Reg(v.0, true), Some(v.0))));
        let mut moves: Vec<(usize, Source, IrTy)> = vec![];
        for (d, (src, from)) in params.iter().zip(sources) {
            // A Unit carries no state: its word is always zero and its
            // value register always holds `()`, so it needs no copy.
            if d.ty == IrTy::Unit {
                continue;
            }
            let src = match src {
                Source::Reg(s, _) => Source::Reg(s, is_word(&d.ty)),
                part => part,
            };
            if src != Source::Reg(d.id.0, is_word(&d.ty)) {
                moves.push((d.id.0, src, d.ty.clone()));
            }
            // A trait object's companion word moves with it.
            if let (Some(dc), Some(sc)) = (pair[d.id.0], from.and_then(|s| pair[s]))
                && dc != sc
            {
                moves.push((dc, Source::Reg(sc, true), IrTy::Int));
            }
        }
        let reads = |s: &Source, d: usize, word: bool| match *s {
            Source::Reg(r, w) => r == d && w == word,
            // A payload is read from the variant's value register.
            Source::Part(v, _) => v.0 == d && !word,
        };
        let overlaps = moves
            .iter()
            .any(|(d, _, t)| moves.iter().any(|(_, s, _)| reads(s, *d, is_word(t))));
        if overlaps {
            let base = self.scratch;
            self.scratch += moves.len();
            for (k, (_, s, t)) in moves.iter().enumerate() {
                self.transfer(base + k, t, *s);
            }
            for (k, (d, _, t)) in moves.iter().enumerate() {
                self.transfer(*d, t, Source::Reg(base + k, is_word(t)));
            }
        } else {
            for (d, s, t) in &moves {
                self.transfer(*d, t, *s);
            }
        }
        self.fixups.push((self.code.len(), e.target.0));
        self.code.push(Op::Jump(usize::MAX, span));
    }
}

#[cfg(test)]
thread_local! {static ENV_ALLOCATIONS: std::cell::Cell<usize> = const {std::cell::Cell::new(0)};}

#[cfg(test)]
mod tests {
    #[test]
    fn local_environment_allocations() {
        use crate::ir::{
            opt::{OptConfig, OptPass},
            prepare_main_with_config,
        };
        let ast = shiki_syntax::parse(include_str!("../../../tests/escape/loop.shiki")).unwrap();
        let checked = crate::check(&ast).unwrap();
        for enabled in [false, true] {
            let main = prepare_main_with_config(
                &checked,
                &OptConfig::all().set(OptPass::EscapeAnalysis, enabled),
            )
            .unwrap();
            ENV_ALLOCATIONS.set(0);
            main.run().unwrap();
            assert_eq!(ENV_ALLOCATIONS.get(), usize::from(!enabled));
        }
    }

    use super::*;

    #[test]
    fn cancellation_inside_handler_unwinds_suspended_body() {
        let ast = shiki_syntax::parse(
            "effect Ask() -> Int
fn body() -> Int effects { Ask, Console } {
  defer { println(4) }
  errdefer { println(3) }
  Ask()
}
fn main() effects { Console } {
  defer { println(5) }
  println(Ask.handle(body, fn() effects { Console } {
    defer { println(2) }
    errdefer { println(1) }
    let mut i = 0
    while i < 1000000 { i += 1 }
    i
  }))
}",
        )
        .unwrap();
        let checked = crate::check(&ast).unwrap();
        let main = crate::ir::prepare_main(&checked).unwrap();
        let vm = CoreVm::compile(&crate::ir::verify(main.program()).unwrap(), false).unwrap();
        let mut log = String::new();
        let cancel = |span| Err(Diagnostic::new("SHK-R009", span, "task cancelled"));
        let err = vm
            .call(
                main.executable().function("main").unwrap(),
                &[],
                Some(&cancel),
                &mut |_, text| {
                    log.push_str(text);
                    Ok(())
                },
            )
            .err()
            .expect("cancelled");
        assert_eq!(err.code, "SHK-R009");
        assert_eq!(log, "1\n2\n3\n4\n5\n");
    }

    /// Whether each `Update` and `Push` of the function named `name` takes
    /// its source out of the register, in instruction order.
    fn takes(src: &str, name: &str) -> Vec<bool> {
        let ast = shiki_syntax::parse(src).unwrap();
        let checked = crate::check(&ast).unwrap();
        let p = crate::ir::lower_checked_to_core(&checked).unwrap();
        let f = p
            .functions
            .iter()
            .find(|f| f.signature.item.name == name)
            .unwrap();
        let last = last_uses(f);
        let mut out = vec![];
        for (b, block) in f.blocks.iter().enumerate() {
            for (k, i) in block.instructions.iter().enumerate() {
                if let c::Op::Update { source, .. } | c::Op::Push(source, _) = &i.op {
                    out.push(last[b][k].contains(source));
                }
            }
        }
        out
    }

    #[test]
    fn an_element_assignment_reuses_the_target_after_its_bounds_check() {
        // The bounds check reads `a` before the update in the same block:
        // the update is still its last use (ADR 0268).
        let src = "fn set() -> Array[Int] { let mut a = [1, 2, 3]; a[1] = 9; a }
fn nested() -> Array[Array[Int]] { let mut m = [[1, 2], [3, 4]]; m[1][0] = 7; m }
fn pushed() -> Array[Int] { let mut a = [1]; a = a.push(2); a = a.push(3); a }
fn joined(c: Bool) -> Array[Int] { let mut a = [1, 2]; if c { a[0] = 5 } else { () }; a[1] += 40; a }";
        assert_eq!(takes(src, "set"), vec![true]);
        // The inner row is an alias of `m`'s element: moved, then copied at
        // run time because `m` still shares it; `m` itself is reused.
        assert_eq!(takes(src, "nested"), vec![true, true]);
        assert_eq!(takes(src, "pushed"), vec![true, true]);
        assert_eq!(takes(src, "joined"), vec![true, true]);
    }

    #[test]
    fn a_later_use_or_a_use_in_another_block_keeps_the_source() {
        let src = "fn kept() -> Int { let mut a = [1, 2, 3]; let b = a.push(4); a.len() + b.len() }
fn both() -> Array[Array[Int]] { let a = [1, 2]; [a.push(3), a] }
fn later(c: Bool) -> Int { let a = [1, 2]; let b = a.push(3); if c { a.len() } else { b.len() } }";
        assert_eq!(takes(src, "kept"), vec![false]);
        assert_eq!(takes(src, "both"), vec![false]);
        assert_eq!(takes(src, "later"), vec![false]);
        // An update in one arm is the last use of a value defined before the
        // branch on that path; the other arm still reads it.
        let src = "fn arm(c: Bool) -> Int { let mut a = [1, 2]; if c { a[0] = 5; a.len() } else { a.len() } }";
        assert_eq!(takes(src, "arm"), vec![true]);
    }

    #[test]
    fn a_value_a_cleanup_handler_reads_is_never_taken_in_its_protected_block() {
        // A `push` may trap after taking its source; the handler of its
        // block then prints `a`, so `a` stays in its register (ADR 0269).
        // Without a cleanup reading it, the push still reuses the storage.
        let src = "fn kept() -> Int effects { Console } { let mut a = [1]; defer { println(a) }; a = a.push(2); a.len() }
fn other() -> Int effects { Console } { let mut a = [1]; let b = [0]; defer { println(b) }; a = a.push(2); a.len() }
fn plain() -> Int { let mut a = [1]; a = a.push(2); a.len() }";
        assert_eq!(takes(src, "kept"), vec![false]);
        assert_eq!(takes(src, "other"), vec![true]);
        assert_eq!(takes(src, "plain"), vec![true]);
    }
}

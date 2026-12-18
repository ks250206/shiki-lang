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
//! Compilation is the eligibility check: anything outside the Phase 1b
//! subset (Unit, Int, Bool; literals, checked addition, direct calls with
//! a closed empty effect row; jump, branch and return) is rejected as
//! [`Unsupported`] before a single instruction has run.
use super::{Op, Poll, StepExit, Tables, execute_ops_from};
use crate::ir::{
    FnId, IrTy, Literal, Program, Unsupported, Verified,
    core::{self as c, Callee, Edge, Exit},
};
use shiki_syntax::{Diagnostic, Fallible, Span};

/// A whole verified Core program as Phase 0 VM code.
pub(crate) struct CoreVm {
    functions: Vec<CoreFn>,
    /// Value instructions are not used; the loop takes the table anyway.
    tables: Tables,
}

struct CoreFn {
    /// The name a backtrace shows, as the evaluator shows it.
    name: String,
    span: Span,
    code: Vec<Op>,
    /// The register file at entry: zero, except literal constants.
    init: Vec<u64>,
    params: Vec<(usize, IrTy)>,
    result: IrTy,
    calls: Vec<Site>,
}

struct Site {
    callee: usize,
    args: Vec<usize>,
    ret: usize,
}

fn unsupported(span: Span, feature: &'static str) -> Unsupported {
    Unsupported { span, feature }
}

fn word_type(ty: &IrTy, span: Span) -> Result<(), Unsupported> {
    match ty {
        IrTy::Unit | IrTy::Int | IrTy::Bool => Ok(()),
        _ => Err(unsupported(span, "type")),
    }
}

fn bits(l: Literal) -> u64 {
    match l {
        Literal::Unit => 0,
        Literal::Int(i) => i as u64,
        Literal::Bool(b) => u64::from(b),
    }
}

fn literal(ty: &IrTy, w: u64) -> Literal {
    match ty {
        IrTy::Int => Literal::Int(w as i64),
        IrTy::Bool => Literal::Bool(w != 0),
        _ => Literal::Unit,
    }
}

impl CoreVm {
    /// Compile every function or reject the program. Pure: no output, no
    /// global state, nothing executed.
    pub(crate) fn compile(verified: &Verified<'_>) -> Result<Self, Unsupported> {
        let p = verified.program();
        let functions = p
            .functions
            .iter()
            .map(|f| compile_fn(p, f))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            functions,
            tables: Tables::default(),
        })
    }

    /// The parameter types of `f`, or `None` for a function id this
    /// program does not have.
    pub(crate) fn params(&self, f: FnId) -> Option<Vec<IrTy>> {
        let function = self.functions.get(f.0)?;
        Some(function.params.iter().map(|(_, t)| t.clone()).collect())
    }

    /// Run `entry` to completion on a fresh frame stack. Re-running gives the
    /// same result: frames are rebuilt from the images every time.
    pub(crate) fn call(&self, entry: FnId, args: &[Literal], poll: Poll) -> Fallible<Literal> {
        struct Saved {
            func: usize,
            pc: usize,
            ret: usize,
            entered: Span,
            words: Vec<u64>,
        }
        let Some(f) = self.functions.get(entry.0) else {
            return Err(Diagnostic::new(
                "SHK-T001",
                Span::default(),
                format!("Core call to unknown function f{}", entry.0),
            ));
        };
        if args.len() != f.params.len() {
            return Err(Diagnostic::new(
                "SHK-T001",
                Span::default(),
                "Core call arguments do not match the parameters",
            ));
        }
        let mut words = f.init.clone();
        for ((reg, _), a) in f.params.iter().zip(args) {
            words[*reg] = bits(*a);
        }
        let mut stack: Vec<Saved> = Vec::new();
        let mut pool: Vec<Vec<u64>> = Vec::new();
        let (mut cur, mut pc, mut entered) = (entry.0, 0usize, Span::default());
        let mut call_polls = 0u8;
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
        loop {
            let f = &self.functions[cur];
            let step = execute_ops_from(
                &f.code,
                &mut pc,
                &mut words,
                &mut [],
                &[],
                &mut [],
                &self.tables,
                poll,
            );
            match step {
                Err(d) => return Err(trace(d, None, cur, entered, &stack)),
                Ok(StepExit::Return(reg)) => {
                    let value = words[reg];
                    let Some(caller) = stack.pop() else {
                        return Ok(literal(&f.result, value));
                    };
                    pool.push(std::mem::replace(&mut words, caller.words));
                    words[caller.ret] = value;
                    (cur, pc, entered) = (caller.func, caller.pc, caller.entered);
                }
                Ok(StepExit::CallSelf(site, resume, span)) => {
                    let site = &f.calls[site as usize];
                    let callee = &self.functions[site.callee];
                    call_polls = call_polls.wrapping_add(1);
                    if call_polls == 0
                        && let Some(check) = poll
                        && let Err(d) = check(span)
                    {
                        return Err(trace(d, None, cur, entered, &stack));
                    }
                    // As `Vm::invoke_body`: entering a frame while
                    // CALL_DEPTH_LIMIT frames are active traps at the callee.
                    if stack.len() + 1 >= crate::CALL_DEPTH_LIMIT {
                        let d =
                            Diagnostic::new("SHK-R005", callee.span, "call depth limit exceeded");
                        return Err(trace(d, Some((site.callee, span)), cur, entered, &stack));
                    }
                    let mut next = pool.pop().unwrap_or_default();
                    next.clear();
                    next.extend_from_slice(&callee.init);
                    for (&src, (dst, _)) in site.args.iter().zip(&callee.params) {
                        next[*dst] = words[src];
                    }
                    stack.push(Saved {
                        func: cur,
                        pc: resume,
                        ret: site.ret,
                        entered,
                        words: std::mem::replace(&mut words, next),
                    });
                    (cur, pc, entered) = (site.callee, 0, span);
                }
                Ok(StepExit::Done) => unreachable!("verified Core blocks end in exits"),
            }
        }
    }
}

fn compile_fn(p: &Program<c::Function>, f: &c::Function) -> Result<CoreFn, Unsupported> {
    let sig = &f.signature;
    let span = sig.item.span;
    if sig.effects.tail.is_some() || !sig.effects.operations.is_empty() {
        return Err(unsupported(span, "effects"));
    }
    word_type(&sig.result, span)?;
    if f.blocks.is_empty() {
        return Err(unsupported(span, "function without body"));
    }
    let mut registers = 0;
    for b in &f.blocks {
        for d in b
            .params
            .iter()
            .chain(b.instructions.iter().map(|i| &i.result))
        {
            word_type(&d.ty, d.span)?;
            registers = registers.max(d.id.0 + 1);
        }
    }
    let mut out = FnBuilder {
        code: vec![],
        calls: vec![],
        scratch: registers,
        fixups: vec![],
    };
    let mut init = vec![0; registers];
    let mut starts = Vec::with_capacity(f.blocks.len());
    for b in &f.blocks {
        starts.push(out.code.len());
        for i in &b.instructions {
            let d = i.result.id.0;
            match &i.op {
                c::Op::Literal(l) => init[d] = bits(*l),
                c::Op::CheckedAdd(x, y) => out.code.push(Op::AddI64(d, x.0, y.0, i.result.span)),
                c::Op::Call {
                    target: Callee::Direct(id),
                    args,
                    effects,
                } if effects.tail.is_none() && effects.operations.is_empty() => {
                    if p.functions[id.0].blocks.is_empty() {
                        return Err(unsupported(i.result.span, "call without body"));
                    }
                    let site = u32::try_from(out.calls.len())
                        .map_err(|_| unsupported(i.result.span, "call sites"))?;
                    out.calls.push(Site {
                        callee: id.0,
                        args: args.iter().map(|a| a.0).collect(),
                        ret: d,
                    });
                    out.code.push(Op::CallSelf(site, i.result.span));
                }
                c::Op::Call {
                    target: Callee::Direct(_),
                    ..
                } => return Err(unsupported(i.result.span, "effectful call")),
                c::Op::Call { .. } => return Err(unsupported(i.result.span, "indirect call")),
                c::Op::CheckedDiv(..) => return Err(unsupported(i.result.span, "division")),
                c::Op::Perform(..) => return Err(unsupported(i.result.span, "perform")),
                c::Op::Record(_) | c::Op::Field(..) => {
                    return Err(unsupported(i.result.span, "record"));
                }
                c::Op::Variant(..) | c::Op::IsVariant(..) => {
                    return Err(unsupported(i.result.span, "variant"));
                }
                c::Op::Array(_) | c::Op::Length(_) | c::Op::Index(..) | c::Op::View { .. } => {
                    return Err(unsupported(i.result.span, "array"));
                }
                c::Op::Environment(..) | c::Op::Capture(..) | c::Op::Closure(..) => {
                    return Err(unsupported(i.result.span, "closure"));
                }
            }
        }
        let t = b
            .terminator
            .as_ref()
            .ok_or(unsupported(b.span, "open block"))?;
        match &t.kind {
            Exit::Return(v) => out.code.push(Op::Return(v.0)),
            Exit::Jump(e) => out.edge(f, e, t.span),
            Exit::Branch {
                condition,
                then_,
                else_,
            } => {
                // Fall into the then edge; jump to the else edge's copies.
                let test = out.code.len();
                out.code.push(Op::Branch(condition.0, false, usize::MAX));
                out.edge(f, then_, t.span);
                let otherwise = out.code.len();
                out.code[test] = Op::Branch(condition.0, false, otherwise);
                out.edge(f, else_, t.span);
            }
            Exit::Switch { .. } => return Err(unsupported(t.span, "switch")),
            Exit::Trap { .. } => return Err(unsupported(t.span, "trap")),
            Exit::Unreachable => return Err(unsupported(t.span, "unreachable")),
        }
    }
    for (at, block) in std::mem::take(&mut out.fixups) {
        let Op::Jump(_, span) = out.code[at] else {
            unreachable!("jump fixup")
        };
        out.code[at] = Op::Jump(starts[block], span);
    }
    init.resize(out.scratch, 0);
    let entry = &f.blocks[0];
    Ok(CoreFn {
        name: crate::types::display_name(&sig.item.name),
        span,
        code: out.code,
        init,
        params: entry
            .params
            .iter()
            .map(|d| (d.id.0, d.ty.clone()))
            .collect(),
        result: sig.result.clone(),
        calls: out.calls,
    })
}

struct FnBuilder {
    code: Vec<Op>,
    calls: Vec<Site>,
    /// The first register past every SSA value; grows with copy temporaries.
    scratch: usize,
    /// Jumps whose target is the start of a block.
    fixups: Vec<(usize, usize)>,
}

impl FnBuilder {
    /// Transfer the arguments to the destination parameters simultaneously,
    /// through temporaries when a parameter is also a source, then jump.
    fn edge(&mut self, f: &c::Function, e: &Edge, span: Span) {
        let params = &f.blocks[e.target.0].params;
        let moves: Vec<(usize, usize)> = params
            .iter()
            .zip(&e.args)
            .map(|(d, s)| (d.id.0, s.0))
            .filter(|(d, s)| d != s)
            .collect();
        let overlaps = moves.iter().any(|(d, _)| moves.iter().any(|(_, s)| s == d));
        if overlaps {
            let base = self.scratch;
            self.scratch += moves.len();
            for (k, (_, s)) in moves.iter().enumerate() {
                self.code.push(Op::Copy(base + k, *s));
            }
            for (k, (d, _)) in moves.iter().enumerate() {
                self.code.push(Op::Copy(*d, base + k));
            }
        } else {
            for (d, s) in &moves {
                self.code.push(Op::Copy(*d, *s));
            }
        }
        self.fixups.push((self.code.len(), e.target.0));
        self.code.push(Op::Jump(usize::MAX, span));
    }
}

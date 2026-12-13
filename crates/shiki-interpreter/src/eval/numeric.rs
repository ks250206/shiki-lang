//! Compile a closed numeric loop nest once, avoiding repeated scope lookups,
//! Value construction and recursive dispatch for each scalar operation. Any
//! unsupported expression rejects the whole nest before touching the environment.
//! Control flow with observable calls, contracts, cancellation and debugging
//! stays in the ordinary evaluator.
use super::{Env, UNIT, Value};
use crate::array::{Buffer, Kind, Packed, offset};
use Kind::{Bool, Float, Int};
use shiki_syntax::{
    Diagnostic, Expr, ExprKind, Fallible, Literal, LoopForm, Name, PatKind, Place, Span, Statement,
    Width,
};
use std::{collections::HashMap, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Type {
    Scalar(Kind),
    Array(Kind),
    EmptyArray,
}
use Type::{Array, EmptyArray, Scalar};

#[derive(Clone, Copy)]
struct Reg {
    ty: Type,
    id: usize,
}

#[derive(Clone, Copy)]
enum Op {
    Copy(usize, usize),
    Alias(usize, usize),
    Release(usize),
    Len(usize, usize),
    Load(usize, usize, usize, Span),
    Store(usize, usize, usize),
    Push(usize, usize),
    IncI64(usize),
    AddI64(usize, usize, usize, Span),
    SubI64(usize, usize, usize, Span),
    MulI64(usize, usize, usize, Span),
    DivI64(usize, usize, usize, Span),
    RemI64(usize, usize, usize, Span),
    AbsI64(usize, usize, Span),
    BitAnd(usize, usize, usize),
    BitOr(usize, usize, usize),
    BitXor(usize, usize, usize),
    LtI64(usize, usize, usize),
    LeI64(usize, usize, usize),
    GtI64(usize, usize, usize),
    GeI64(usize, usize, usize),
    EqU64(usize, usize, usize),
    NeU64(usize, usize, usize),
    NotBool(usize, usize),
    IntToF64(usize, usize),
    AddF64(usize, usize, usize),
    SubF64(usize, usize, usize),
    MulF64(usize, usize, usize),
    DivF64(usize, usize, usize),
    RemF64(usize, usize, usize),
    MinF64(usize, usize, usize),
    MaxF64(usize, usize, usize),
    LtF64(usize, usize, usize),
    LeF64(usize, usize, usize),
    GtF64(usize, usize, usize),
    GeF64(usize, usize, usize),
    EqF64(usize, usize, usize),
    NeF64(usize, usize, usize),
    NegF64(usize, usize),
    AbsF64(usize, usize),
    SqrtF64(usize, usize),
    SinF64(usize, usize),
    CosF64(usize, usize),
    ExpF64(usize, usize),
    LnF64(usize, usize),
    TanhF64(usize, usize),
    FloorF64(usize, usize),
    CeilF64(usize, usize),
    RoundF64(usize, usize),
    TruncF64(usize, usize),
    IsFiniteF64(usize, usize),
    Branch(usize, bool, usize),
    Jump(usize, Span),
}

#[derive(Default)]
struct Frame {
    words: Vec<u64>,
    arrays: Vec<Option<Arc<Packed>>>,
    code: Vec<Op>,
}

#[inline]
fn f(bits: u64) -> f64 {
    f64::from_bits(bits)
}

#[inline]
fn overflow(span: Span) -> Diagnostic {
    Diagnostic::new("SHK-R001", span, "integer overflow")
}

impl Frame {
    fn execute(&mut self) -> Fallible<()> {
        execute_ops(&self.code, &mut self.words, &mut self.arrays)
    }
}

fn execute_ops(code: &[Op], w: &mut [u64], a: &mut [Option<Arc<Packed>>]) -> Fallible<()> {
    use Op::*;
    let mut pc = 0;
    #[cfg(target_family = "wasm")]
    let mut ticks: u8 = 0;
    while pc < code.len() {
        let op = code[pc];
        pc += 1;
        match op {
            Copy(d, s) => w[d] = w[s],
            Alias(d, s) => a[d] = a[s].clone(),
            Release(d) => a[d] = None,
            Len(d, s) => w[d] = a[s].as_ref().map_or(0, |p| p.data.len()) as u64,
            Load(d, s, i, span) => {
                let xs = &a[s].as_ref().unwrap().data;
                w[d] = xs[offset(w[i] as i64, xs.len(), span)?];
            }
            Store(d, i, s) => Packed::write(a[d].as_mut().unwrap(), w[i] as usize, w[s]),
            Push(d, s) => {
                let packed = Arc::make_mut(a[d].as_mut().unwrap());
                packed.push_word(w[s]);
            }
            IncI64(d) => w[d] = w[d].wrapping_add(1),
            AddI64(d, x, y, span) => {
                w[d] = (w[x] as i64)
                    .checked_add(w[y] as i64)
                    .ok_or_else(|| overflow(span))? as u64;
            }
            SubI64(d, x, y, span) => {
                w[d] = (w[x] as i64)
                    .checked_sub(w[y] as i64)
                    .ok_or_else(|| overflow(span))? as u64;
            }
            MulI64(d, x, y, span) => {
                w[d] = (w[x] as i64)
                    .checked_mul(w[y] as i64)
                    .ok_or_else(|| overflow(span))? as u64;
            }
            DivI64(d, x, y, span) => {
                if w[y] == 0 {
                    return Err(Diagnostic::new("SHK-R002", span, "division by zero"));
                }
                w[d] = (w[x] as i64)
                    .checked_div(w[y] as i64)
                    .ok_or_else(|| overflow(span))? as u64;
            }
            RemI64(d, x, y, span) => {
                if w[y] == 0 {
                    return Err(Diagnostic::new("SHK-R002", span, "division by zero"));
                }
                w[d] = (w[x] as i64)
                    .checked_rem(w[y] as i64)
                    .ok_or_else(|| overflow(span))? as u64;
            }
            AbsI64(d, x, span) => {
                w[d] = (w[x] as i64).checked_abs().ok_or_else(|| overflow(span))? as u64;
            }
            BitAnd(d, x, y) => w[d] = w[x] & w[y],
            BitOr(d, x, y) => w[d] = w[x] | w[y],
            BitXor(d, x, y) => w[d] = w[x] ^ w[y],
            LtI64(d, x, y) => w[d] = u64::from((w[x] as i64) < (w[y] as i64)),
            LeI64(d, x, y) => w[d] = u64::from((w[x] as i64) <= (w[y] as i64)),
            GtI64(d, x, y) => w[d] = u64::from((w[x] as i64) > (w[y] as i64)),
            GeI64(d, x, y) => w[d] = u64::from((w[x] as i64) >= (w[y] as i64)),
            EqU64(d, x, y) => w[d] = u64::from(w[x] == w[y]),
            NeU64(d, x, y) => w[d] = u64::from(w[x] != w[y]),
            NotBool(d, x) => w[d] = w[x] ^ 1,
            IntToF64(d, x) => w[d] = (w[x] as i64 as f64).to_bits(),
            AddF64(d, x, y) => w[d] = (f(w[x]) + f(w[y])).to_bits(),
            SubF64(d, x, y) => w[d] = (f(w[x]) - f(w[y])).to_bits(),
            MulF64(d, x, y) => w[d] = (f(w[x]) * f(w[y])).to_bits(),
            DivF64(d, x, y) => w[d] = (f(w[x]) / f(w[y])).to_bits(),
            RemF64(d, x, y) => w[d] = (f(w[x]) % f(w[y])).to_bits(),
            MinF64(d, x, y) => {
                let (a, b) = (f(w[x]), f(w[y]));
                w[d] = (if a.is_nan() || b < a { b } else { a }).to_bits();
            }
            MaxF64(d, x, y) => {
                let (a, b) = (f(w[x]), f(w[y]));
                w[d] = (if a.is_nan() || b > a { b } else { a }).to_bits();
            }
            LtF64(d, x, y) => w[d] = u64::from(f(w[x]) < f(w[y])),
            LeF64(d, x, y) => w[d] = u64::from(f(w[x]) <= f(w[y])),
            GtF64(d, x, y) => w[d] = u64::from(f(w[x]) > f(w[y])),
            GeF64(d, x, y) => w[d] = u64::from(f(w[x]) >= f(w[y])),
            EqF64(d, x, y) => w[d] = u64::from(f(w[x]) == f(w[y])),
            NeF64(d, x, y) => w[d] = u64::from(f(w[x]) != f(w[y])),
            NegF64(d, x) => w[d] = (-f(w[x])).to_bits(),
            AbsF64(d, x) => w[d] = f(w[x]).abs().to_bits(),
            SqrtF64(d, x) => w[d] = f(w[x]).sqrt().to_bits(),
            SinF64(d, x) => w[d] = f(w[x]).sin().to_bits(),
            CosF64(d, x) => w[d] = f(w[x]).cos().to_bits(),
            ExpF64(d, x) => w[d] = f(w[x]).exp().to_bits(),
            LnF64(d, x) => w[d] = f(w[x]).ln().to_bits(),
            TanhF64(d, x) => w[d] = f(w[x]).tanh().to_bits(),
            FloorF64(d, x) => w[d] = f(w[x]).floor().to_bits(),
            CeilF64(d, x) => w[d] = f(w[x]).ceil().to_bits(),
            RoundF64(d, x) => w[d] = f(w[x]).round().to_bits(),
            TruncF64(d, x) => w[d] = f(w[x]).trunc().to_bits(),
            IsFiniteF64(d, x) => w[d] = u64::from(f(w[x]).is_finite()),
            Branch(i, b, target) if (w[i] != 0) == b => pc = target,
            Branch(..) => {}
            Jump(target, _span) => {
                #[cfg(target_family = "wasm")]
                if target < pc {
                    ticks = ticks.wrapping_add(1);
                    if ticks == 0 {
                        crate::portable::check(_span)?;
                    }
                }
                pc = target;
            }
        }
    }
    Ok(())
}

#[derive(Clone)]
pub(super) struct Template {
    code: Vec<Op>,
    init_words: Vec<u64>,
    num_arrays: usize,
    captures: Vec<(String, Reg)>,
}

pub(super) enum CacheEntry {
    Reject,
    Compiled(Vec<Template>),
}

pub(super) type Cache = HashMap<(usize, Span), CacheEntry>;

#[derive(Clone, Copy)]
struct Capture<'a> {
    scope: usize,
    name: &'a str,
    reg: Reg,
}

struct LoopCtx {
    label: Option<String>,
    local_depth: usize,
    breaks: Vec<usize>,
    continues: Vec<usize>,
}

struct Compiler<'a, 'e> {
    env: &'e Env,
    // Fixed-width literals (`let b: U8 = 200`) stay in the evaluator.
    literals: &'e HashMap<Span, Width>,
    locals: Vec<(&'a str, Reg)>,
    captures: Vec<Capture<'a>>,
    loops: Vec<LoopCtx>,
    frame: Frame,
    dynamic_reject: bool,
}

fn execute_template(tmpl: &Template, env: &mut Env) -> Option<Fallible<()>> {
    // Resolve every capture in `env` and verify its runtime type matches the template.
    let mut resolved: Vec<(usize, &str, Reg)> = Vec::with_capacity(tmpl.captures.len());
    let mut words = tmpl.init_words.clone();
    for (name, reg) in &tmpl.captures {
        let (scope, value) = env
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, s)| s.get(name.as_str()).map(|v| (i, v)))?;
        match reg.ty {
            Array(k) => {
                if matches!(env[scope], super::ScopeFrame::Shared(_)) {
                    return None;
                }
                match value {
                    Value::Array(Buffer::Packed(xs), 1) if xs.kind == k => {}
                    Value::Array(Buffer::Values(vs), 1) if vs.is_empty() => {}
                    _ => return None,
                }
            }
            EmptyArray => {
                if matches!(env[scope], super::ScopeFrame::Shared(_)) {
                    return None;
                }
                match value {
                    Value::Array(Buffer::Values(vs), 1) if vs.is_empty() => {}
                    _ => return None,
                }
            }
            Scalar(k) => {
                let (actual_k, w) = Kind::scalar(value)?;
                if actual_k != k {
                    return None;
                }
                words[reg.id] = w;
            }
        }
        resolved.push((scope, name.as_str(), *reg));
    }

    let mut arrays: Vec<Option<Arc<Packed>>> = vec![None; tmpl.num_arrays];
    for &(scope, name, reg) in &resolved {
        if let Array(k) = reg.ty {
            let value = env[scope].get_mut(name).unwrap();
            let taken = std::mem::replace(value, UNIT);
            let packed = match taken {
                Value::Array(Buffer::Packed(xs), 1) => xs,
                Value::Array(Buffer::Values(vs), 1) if vs.is_empty() => Arc::new(Packed::empty(k)),
                _ => unreachable!(),
            };
            arrays[reg.id] = Some(packed);
        }
    }

    let result = execute_ops(&tmpl.code, &mut words, &mut arrays);

    for (scope, name, reg) in resolved {
        if let Some(slot) = env[scope].get_mut(name) {
            match reg.ty {
                Array(_) => {
                    let packed = arrays[reg.id].take().unwrap();
                    *slot = if packed.data.is_empty() {
                        Value::Array(Buffer::Values(Arc::new(Vec::new())), 1)
                    } else {
                        Value::Array(Buffer::Packed(packed), 1)
                    };
                }
                EmptyArray => {}
                Scalar(k) => *slot = k.value(words[reg.id]),
            }
        }
    }
    Some(result)
}

pub(super) fn run(
    expr: &Expr,
    env: &mut Env,
    literals: &HashMap<Span, Width>,
    cache: &mut Cache,
) -> Option<Fallible<()>> {
    let key = (expr as *const Expr as usize, expr.span);
    if let Some(entry) = cache.get(&key) {
        match entry {
            CacheEntry::Reject => return None,
            CacheEntry::Compiled(tmpls) => {
                for tmpl in tmpls {
                    if let Some(res) = execute_template(tmpl, env) {
                        return Some(res);
                    }
                }
            }
        }
    }
    let mut compiler = Compiler {
        env,
        literals,
        locals: vec![],
        captures: vec![],
        loops: vec![],
        frame: Frame::default(),
        dynamic_reject: false,
    };
    if compiler.statement_expr(expr).is_none() {
        if !compiler.dynamic_reject && !cache.contains_key(&key) {
            cache.insert(key, CacheEntry::Reject);
        }
        return None;
    }
    let Compiler {
        captures,
        mut frame,
        ..
    } = compiler;
    let tmpl = Template {
        code: frame.code.clone(),
        init_words: frame.words.clone(),
        num_arrays: frame.arrays.len(),
        captures: captures
            .iter()
            .map(|c| (c.name.to_owned(), c.reg))
            .collect(),
    };
    match cache.get_mut(&key) {
        Some(CacheEntry::Compiled(tmpls)) => {
            if tmpls.len() >= 4 {
                tmpls.remove(0);
            }
            tmpls.push(tmpl);
        }
        _ => {
            cache.insert(key, CacheEntry::Compiled(vec![tmpl]));
        }
    }
    // Move (don't clone) captures into registers: a uniquely held array must
    // stay unique. Restore every binding on errors too, for outer defers.
    for c in &captures {
        if let Array(k) = c.reg.ty {
            let value = env[c.scope].get_mut(c.name).unwrap();
            let packed = match std::mem::replace(value, UNIT) {
                Value::Array(Buffer::Packed(xs), 1) => xs,
                Value::Array(Buffer::Values(vs), 1) if vs.is_empty() => Arc::new(Packed::empty(k)),
                _ => unreachable!(),
            };
            frame.arrays[c.reg.id] = Some(packed);
        }
    }
    let result = frame.execute();
    for c in captures {
        if let Some(slot) = env[c.scope].get_mut(c.name) {
            match c.reg.ty {
                Array(_) => {
                    let packed = frame.arrays[c.reg.id].take().unwrap();
                    *slot = if packed.data.is_empty() {
                        Value::Array(Buffer::Values(Arc::new(Vec::new())), 1)
                    } else {
                        Value::Array(Buffer::Packed(packed), 1)
                    };
                }
                EmptyArray => {}
                Scalar(k) => *slot = k.value(frame.words[c.reg.id]),
            }
        }
    }
    Some(result)
}

impl<'a> Compiler<'a, '_> {
    fn emit(&mut self, op: Op) {
        self.frame.code.push(op);
    }
    fn pc(&self) -> usize {
        self.frame.code.len()
    }
    fn patch(&mut self, at: usize) {
        let end = self.pc();
        match &mut self.frame.code[at] {
            Op::Branch(_, _, target) | Op::Jump(target, _) => *target = end,
            _ => unreachable!(),
        }
    }
    fn patch_to(&mut self, at: usize, target_pc: usize) {
        match &mut self.frame.code[at] {
            Op::Branch(_, _, target) | Op::Jump(target, _) => *target = target_pc,
            _ => unreachable!(),
        }
    }
    fn reg(&mut self, ty: Type) -> Reg {
        let id = match ty {
            Array(_) | EmptyArray => {
                self.frame.arrays.push(None);
                self.frame.arrays.len() - 1
            }
            Scalar(_) => {
                self.frame.words.push(0);
                self.frame.words.len() - 1
            }
        };
        Reg { ty, id }
    }
    fn constant(&mut self, k: Kind, word: u64) -> Reg {
        let r = self.reg(Scalar(k));
        self.frame.words[r.id] = word;
        r
    }
    fn lookup(&mut self, name: &'a Name) -> Option<Reg> {
        let name = name.text.as_str();
        if let Some((_, r)) = self.locals.iter().rev().find(|(n, _)| *n == name) {
            return Some(*r);
        }
        if let Some(c) = self.captures.iter().find(|c| c.name == name) {
            return Some(c.reg);
        }
        let (scope, value) = self
            .env
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, s)| s.get(name).map(|v| (i, v)))?;
        let reg = match value {
            Value::Array(Buffer::Packed(xs), 1) => {
                // Only capture mutable arrays if their frame is writable (not Shared).
                if matches!(self.env[scope], super::ScopeFrame::Shared(_)) {
                    self.dynamic_reject = true;
                    return None;
                }
                self.reg(Array(xs.kind))
            }
            Value::Array(Buffer::Values(vs), 1) if vs.is_empty() => {
                if matches!(self.env[scope], super::ScopeFrame::Shared(_)) {
                    self.dynamic_reject = true;
                    return None;
                }
                self.reg(EmptyArray)
            }
            _ => {
                let Some((k, w)) = Kind::scalar(value) else {
                    self.dynamic_reject = true;
                    return None;
                };
                self.constant(k, w)
            }
        };
        self.captures.push(Capture { scope, name, reg });
        Some(reg)
    }
    fn type_reject<T>(&mut self) -> Option<T> {
        self.dynamic_reject = true;
        None
    }
    fn assign(&mut self, d: Reg, s: Reg) -> Option<()> {
        if d.ty != s.ty || d.ty == EmptyArray {
            return self.type_reject();
        }
        self.emit(match d.ty {
            Scalar(_) => Op::Copy(d.id, s.id),
            Array(_) => Op::Alias(d.id, s.id),
            EmptyArray => unreachable!(),
        });
        Some(())
    }
    fn snapshot(&mut self, e: &'a Expr) -> Option<Reg> {
        let s = self.expr(e)?;
        let d = self.reg(s.ty);
        self.assign(d, s)?;
        Some(d)
    }
    fn load(&mut self, a: Reg, i: Reg, span: Span) -> Option<Reg> {
        let Array(k) = a.ty else {
            return self.type_reject();
        };
        if i.ty != Scalar(Int) {
            return self.type_reject();
        }
        let d = self.reg(Scalar(k));
        self.emit(Op::Load(d.id, a.id, i.id, span));
        Some(d)
    }
    /// The compiled loop a `break` or `continue` leaves (ADR 0099 labels).
    fn loop_index(&self, label: Option<&Name>) -> Option<usize> {
        match label {
            None => self.loops.len().checked_sub(1),
            Some(l) => self
                .loops
                .iter()
                .rposition(|c| c.label.as_deref() == Some(l.text.as_str())),
        }
    }

    fn release_since(&mut self, depth: usize) {
        for i in (depth..self.locals.len()).rev() {
            let r = self.locals[i].1;
            if matches!(r.ty, Type::Array(_)) {
                self.frame.code.push(Op::Release(r.id));
            }
        }
    }
    fn statement(&mut self, stmt: &'a Statement) -> Option<()> {
        match stmt {
            Statement::Let { name, value, .. } => {
                if name.text == "_" {
                    self.expr(value)?;
                } else {
                    let r = self.snapshot(value)?;
                    self.locals.push((&name.text, r));
                }
            }
            Statement::Assign(n, path, op, rhs)
                if op == "="
                    && path.is_empty()
                    && let ExprKind::Method(base, method, args) = &rhs.kind
                    && method.text == "push"
                    && args.len() == 1
                    && matches!(&base.kind, ExprKind::Var(v) if v.text == n.text) =>
            {
                let d = self.lookup(n)?;
                let item = self.expr(&args[0])?;
                let Scalar(item_k) = item.ty else {
                    return self.type_reject();
                };
                match d.ty {
                    Array(k) if k == item_k => {}
                    EmptyArray => {
                        let new_ty = Array(item_k);
                        if let Some(c) = self
                            .captures
                            .iter_mut()
                            .find(|c| c.reg.id == d.id && c.reg.ty == EmptyArray)
                        {
                            c.reg.ty = new_ty;
                        }
                        for (_, r) in &mut self.locals {
                            if r.id == d.id && r.ty == EmptyArray {
                                r.ty = new_ty;
                            }
                        }
                    }
                    _ => return self.type_reject(),
                }
                self.emit(Op::Push(d.id, item.id));
            }
            Statement::Assign(n, path, op, rhs) => {
                let d = self.lookup(n)?;
                // Struct fields and nested elements use the ordinary evaluator.
                let index = match path.as_slice() {
                    [] => None,
                    [Place::Index(e)] => Some(e),
                    _ => return None,
                };
                let (old, index) = if let Some(e) = index {
                    let i = self.expr(e)?;
                    (self.load(d, i, e.span)?, Some(i))
                } else {
                    (d, None)
                };
                let r = self.expr(rhs)?;
                let value = if op == "=" {
                    r
                } else {
                    self.binary(&op[..1], old, r, n.span)?
                };
                if let Some(i) = index {
                    if value.ty != old.ty {
                        return self.type_reject();
                    }
                    self.emit(Op::Store(d.id, i.id, value.id));
                } else {
                    self.assign(d, value)?;
                }
            }
            Statement::Discard(e) => self.statement_expr(e)?,
            _ => return None,
        }
        Some(())
    }
    fn statement_expr(&mut self, e: &'a Expr) -> Option<()> {
        stacker::maybe_grow(512 * 1024, 2 * 1024 * 1024, || self.control(e))
    }
    fn control(&mut self, e: &'a Expr) -> Option<()> {
        use ExprKind::*;
        let depth = self.locals.len();
        match &e.kind {
            Block(stmts, tail) => {
                for s in stmts {
                    self.statement(s)?;
                }
                if let Some(e) = tail {
                    self.statement_expr(e)?;
                }
            }
            If(c, yes, no) => {
                let branch = self.condition(c)?;
                self.statement_expr(yes)?;
                if let Some(no) = no {
                    let j = self.pc();
                    self.emit(Op::Jump(0, e.span));
                    self.patch(branch);
                    self.statement_expr(no)?;
                    self.patch(j);
                } else {
                    self.patch(branch);
                }
            }
            // A labeled exit to a loop outside this compiled region keeps
            // the general evaluator.
            Break(label, None) => {
                let target = self.loop_index(label.as_ref())?;
                let loop_depth = self.loops[target].local_depth;
                self.release_since(loop_depth);
                let j = self.pc();
                self.emit(Op::Jump(0, e.span));
                self.loops[target].breaks.push(j);
            }
            Continue(label) => {
                let target = self.loop_index(label.as_ref())?;
                let loop_depth = self.loops[target].local_depth;
                self.release_since(loop_depth);
                let j = self.pc();
                self.emit(Op::Jump(0, e.span));
                self.loops[target].continues.push(j);
            }
            For(p, items, s, body)
                if s.form == LoopForm::Ordinary
                    && s.invariants.is_empty()
                    && s.decreases.is_none() =>
            {
                let Binary(op, lo, hi) = &items.kind else {
                    return None;
                };
                if op != "..<" && op != "..=" {
                    return None;
                }
                let inclusive = op == "..=";
                let counter = self.snapshot(lo)?;
                let limit = self.snapshot(hi)?;
                if counter.ty != Scalar(Int) || limit.ty != Scalar(Int) {
                    return self.type_reject();
                }
                match &p.kind {
                    PatKind::Bind(n) => self.locals.push((&n.text, counter)),
                    PatKind::Wild => {}
                    _ => return None,
                }
                let loop_local_depth = self.locals.len();
                self.loops.push(LoopCtx {
                    label: s.label.as_ref().map(|l| l.text.clone()),
                    local_depth: loop_local_depth,
                    breaks: vec![],
                    continues: vec![],
                });
                let start = self.pc();
                let test = self.binary(
                    if inclusive { "<=" } else { "<" },
                    counter,
                    limit,
                    items.span,
                )?;
                let branch = self.pc();
                self.emit(Op::Branch(test.id, false, 0));
                self.statement_expr(body)?;
                let cont_target = self.pc();
                if inclusive {
                    // Stop before incrementing when counter == limit (prevents i64::MAX wrap).
                    let at_end = self.binary("==", counter, limit, items.span)?;
                    let done_branch = self.pc();
                    self.emit(Op::Branch(at_end.id, true, 0));
                    self.emit(Op::IncI64(counter.id));
                    self.emit(Op::Jump(start, e.span));
                    self.patch(done_branch);
                } else {
                    self.emit(Op::IncI64(counter.id));
                    self.emit(Op::Jump(start, e.span));
                }
                self.patch(branch);
                let ctx = self.loops.pop().unwrap();
                let end_pc = self.pc();
                for b in ctx.breaks {
                    self.patch_to(b, end_pc);
                }
                for c in ctx.continues {
                    self.patch_to(c, cont_target);
                }
            }
            While(c, s, body)
                if s.form == LoopForm::Ordinary
                    && s.invariants.is_empty()
                    && s.decreases.is_none() =>
            {
                let loop_local_depth = self.locals.len();
                self.loops.push(LoopCtx {
                    label: s.label.as_ref().map(|l| l.text.clone()),
                    local_depth: loop_local_depth,
                    breaks: vec![],
                    continues: vec![],
                });
                let start = self.pc();
                let branch = self.condition(c)?;
                self.statement_expr(body)?;
                self.emit(Op::Jump(start, e.span));
                self.patch(branch);
                let ctx = self.loops.pop().unwrap();
                let end_pc = self.pc();
                for b in ctx.breaks {
                    self.patch_to(b, end_pc);
                }
                for c_pc in ctx.continues {
                    self.patch_to(c_pc, start);
                }
            }
            Lit(Literal::Unit) => {}
            _ => {
                self.expr(e)?;
            }
        }
        // End shared references at the lexical block boundary. Otherwise
        // an expired snapshot could force an unnecessary copy next time.
        while self.locals.len() > depth {
            let (_, r) = self.locals.pop().unwrap();
            if matches!(r.ty, Type::Array(_)) {
                self.emit(Op::Release(r.id));
            }
        }
        Some(())
    }
    fn condition(&mut self, c: &'a Expr) -> Option<usize> {
        let r = self.expr(c)?;
        if r.ty != Scalar(Bool) {
            return self.type_reject();
        }
        let pc = self.pc();
        self.emit(Op::Branch(r.id, false, 0));
        Some(pc)
    }
    // Expression operands are pure; no assignments, blocks or callbacks.
    fn expr(&mut self, e: &'a Expr) -> Option<Reg> {
        stacker::maybe_grow(512 * 1024, 2 * 1024 * 1024, || self.expression(e))
    }
    fn expression(&mut self, e: &'a Expr) -> Option<Reg> {
        use ExprKind::*;
        match &e.kind {
            Lit(l) => {
                if self.literals.contains_key(&e.span) {
                    return None;
                }
                let (k, w) = Kind::scalar(&Value::Lit(l.clone()))?;
                Some(self.constant(k, w))
            }
            Var(n) => self.lookup(n),
            Index(xs, index) => {
                let a = self.expr(xs)?;
                let i = self.expr(index)?;
                self.load(a, i, index.span)
            }
            If(c, yes, Some(no)) => {
                let branch = self.condition(c)?;
                let a = self.expr(yes)?;
                let d = self.reg(a.ty);
                self.assign(d, a)?;
                let j = self.pc();
                self.emit(Op::Jump(0, e.span));
                self.patch(branch);
                let b = self.expr(no)?;
                self.assign(d, b)?;
                self.patch(j);
                Some(d)
            }
            Binary(op, x, y) if matches!(op.as_str(), "&&" | "||") => {
                let d = self.snapshot(x)?;
                if d.ty != Scalar(Bool) {
                    return self.type_reject();
                }
                let pc = self.pc();
                self.emit(Op::Branch(d.id, op == "||", 0));
                let s = self.expr(y)?;
                self.assign(d, s)?;
                self.patch(pc);
                Some(d)
            }
            Binary(op, x, y) => {
                let l = self.expr(x)?;
                let r = self.expr(y)?;
                self.binary(op, l, r, e.span)
            }
            Method(x, n, args) if args.is_empty() => {
                let x = self.expr(x)?;
                match (x.ty, n.text.as_str()) {
                    (Type::Array(_) | Type::EmptyArray, "len") => {
                        let d = self.reg(Scalar(Int));
                        self.emit(Op::Len(d.id, x.id));
                        Some(d)
                    }
                    (Scalar(Int), "to_f64") => {
                        let d = self.reg(Scalar(Float));
                        self.emit(Op::IntToF64(d.id, x.id));
                        Some(d)
                    }
                    (Scalar(Int), "abs") => {
                        let d = self.reg(Scalar(Int));
                        self.emit(Op::AbsI64(d.id, x.id, e.span));
                        Some(d)
                    }
                    (Scalar(Float), "abs") => self.un_f64(x, Op::AbsF64),
                    (Scalar(Float), "sqrt") => self.un_f64(x, Op::SqrtF64),
                    (Scalar(Float), "sin") => self.un_f64(x, Op::SinF64),
                    (Scalar(Float), "cos") => self.un_f64(x, Op::CosF64),
                    (Scalar(Float), "exp") => self.un_f64(x, Op::ExpF64),
                    (Scalar(Float), "ln") => self.un_f64(x, Op::LnF64),
                    (Scalar(Float), "tanh") => self.un_f64(x, Op::TanhF64),
                    (Scalar(Float), "floor") => self.un_f64(x, Op::FloorF64),
                    (Scalar(Float), "ceil") => self.un_f64(x, Op::CeilF64),
                    (Scalar(Float), "round") => self.un_f64(x, Op::RoundF64),
                    (Scalar(Float), "trunc") => self.un_f64(x, Op::TruncF64),
                    (Scalar(Float), "is_finite") => {
                        let d = self.reg(Scalar(Bool));
                        self.emit(Op::IsFiniteF64(d.id, x.id));
                        Some(d)
                    }
                    _ => {
                        if !self.captures.is_empty() {
                            self.dynamic_reject = true;
                        }
                        None
                    }
                }
            }
            Method(x, n, args) if args.len() == 1 => {
                let x = self.expr(x)?;
                let y = self.expr(&args[0])?;
                match (x.ty, y.ty, n.text.as_str()) {
                    (Scalar(Float), Scalar(Float), "min") => {
                        let d = self.reg(Scalar(Float));
                        self.emit(Op::MinF64(d.id, x.id, y.id));
                        Some(d)
                    }
                    (Scalar(Float), Scalar(Float), "max") => {
                        let d = self.reg(Scalar(Float));
                        self.emit(Op::MaxF64(d.id, x.id, y.id));
                        Some(d)
                    }
                    _ => {
                        if !self.captures.is_empty() {
                            self.dynamic_reject = true;
                        }
                        None
                    }
                }
            }
            Unary(op, x) => {
                let x = self.expr(x)?;
                match (x.ty, op.as_str()) {
                    (Scalar(Float), "-") => self.un_f64(x, Op::NegF64),
                    (Scalar(Bool), "!") => {
                        let d = self.reg(Scalar(Bool));
                        self.emit(Op::NotBool(d.id, x.id));
                        Some(d)
                    }
                    (Scalar(Int), "-") => {
                        let zero = self.constant(Int, 0);
                        self.binary("-", zero, x, e.span)
                    }
                    (Scalar(Int), "~") => {
                        let ones = self.constant(Int, u64::MAX);
                        self.binary("^", x, ones, e.span)
                    }
                    _ => self.type_reject(),
                }
            }
            _ => None,
        }
    }
    fn un_f64(&mut self, x: Reg, ctor: fn(usize, usize) -> Op) -> Option<Reg> {
        let d = self.reg(Scalar(Float));
        self.emit(ctor(d.id, x.id));
        Some(d)
    }
    fn binary(&mut self, op: &str, x: Reg, y: Reg, span: Span) -> Option<Reg> {
        if x.ty != y.ty {
            return self.type_reject();
        }
        let Scalar(k) = x.ty else {
            return self.type_reject();
        };
        let (out_k, inst) = match (k, op) {
            (Int, "+") => (Int, Op::AddI64(0, x.id, y.id, span)),
            (Int, "-") => (Int, Op::SubI64(0, x.id, y.id, span)),
            (Int, "*") => (Int, Op::MulI64(0, x.id, y.id, span)),
            (Int, "/") => (Int, Op::DivI64(0, x.id, y.id, span)),
            (Int, "%") => (Int, Op::RemI64(0, x.id, y.id, span)),
            (Int, "&") => (Int, Op::BitAnd(0, x.id, y.id)),
            (Int, "|") => (Int, Op::BitOr(0, x.id, y.id)),
            (Int, "^") => (Int, Op::BitXor(0, x.id, y.id)),
            (Int, "<") => (Bool, Op::LtI64(0, x.id, y.id)),
            (Int, "<=") => (Bool, Op::LeI64(0, x.id, y.id)),
            (Int, ">") => (Bool, Op::GtI64(0, x.id, y.id)),
            (Int, ">=") => (Bool, Op::GeI64(0, x.id, y.id)),
            (Float, "+") => (Float, Op::AddF64(0, x.id, y.id)),
            (Float, "-") => (Float, Op::SubF64(0, x.id, y.id)),
            (Float, "*") => (Float, Op::MulF64(0, x.id, y.id)),
            (Float, "/") => (Float, Op::DivF64(0, x.id, y.id)),
            (Float, "%") => (Float, Op::RemF64(0, x.id, y.id)),
            (Float, "<") => (Bool, Op::LtF64(0, x.id, y.id)),
            (Float, "<=") => (Bool, Op::LeF64(0, x.id, y.id)),
            (Float, ">") => (Bool, Op::GtF64(0, x.id, y.id)),
            (Float, ">=") => (Bool, Op::GeF64(0, x.id, y.id)),
            (Float, "==") => (Bool, Op::EqF64(0, x.id, y.id)),
            (Float, "!=") => (Bool, Op::NeF64(0, x.id, y.id)),
            (_, "==") => (Bool, Op::EqU64(0, x.id, y.id)),
            (_, "!=") => (Bool, Op::NeU64(0, x.id, y.id)),
            _ => return self.type_reject(),
        };
        let d = self.reg(Scalar(out_k));
        let inst = match inst {
            Op::AddI64(_, a, b, s) => Op::AddI64(d.id, a, b, s),
            Op::SubI64(_, a, b, s) => Op::SubI64(d.id, a, b, s),
            Op::MulI64(_, a, b, s) => Op::MulI64(d.id, a, b, s),
            Op::DivI64(_, a, b, s) => Op::DivI64(d.id, a, b, s),
            Op::RemI64(_, a, b, s) => Op::RemI64(d.id, a, b, s),
            Op::BitAnd(_, a, b) => Op::BitAnd(d.id, a, b),
            Op::BitOr(_, a, b) => Op::BitOr(d.id, a, b),
            Op::BitXor(_, a, b) => Op::BitXor(d.id, a, b),
            Op::LtI64(_, a, b) => Op::LtI64(d.id, a, b),
            Op::LeI64(_, a, b) => Op::LeI64(d.id, a, b),
            Op::GtI64(_, a, b) => Op::GtI64(d.id, a, b),
            Op::GeI64(_, a, b) => Op::GeI64(d.id, a, b),
            Op::AddF64(_, a, b) => Op::AddF64(d.id, a, b),
            Op::SubF64(_, a, b) => Op::SubF64(d.id, a, b),
            Op::MulF64(_, a, b) => Op::MulF64(d.id, a, b),
            Op::DivF64(_, a, b) => Op::DivF64(d.id, a, b),
            Op::RemF64(_, a, b) => Op::RemF64(d.id, a, b),
            Op::LtF64(_, a, b) => Op::LtF64(d.id, a, b),
            Op::LeF64(_, a, b) => Op::LeF64(d.id, a, b),
            Op::GtF64(_, a, b) => Op::GtF64(d.id, a, b),
            Op::GeF64(_, a, b) => Op::GeF64(d.id, a, b),
            Op::EqF64(_, a, b) => Op::EqF64(d.id, a, b),
            Op::NeF64(_, a, b) => Op::NeF64(d.id, a, b),
            Op::EqU64(_, a, b) => Op::EqU64(d.id, a, b),
            Op::NeU64(_, a, b) => Op::NeU64(d.id, a, b),
            _ => unreachable!(),
        };
        self.emit(inst);
        Some(d)
    }
}

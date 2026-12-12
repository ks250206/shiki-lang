//! Compile a closed numeric loop nest once, avoiding repeated scope lookups,
//! Value construction and recursive dispatch for each scalar operation. Any
//! unsupported expression rejects the whole nest before touching the environment.
//! Control flow with observable calls, contracts, cancellation, debugging and
//! the browser's instruction budget stays in the ordinary evaluator.
use super::{Env, UNIT, Value};
use crate::array::{Buffer, Kind, Packed, offset};
use Kind::{Bool, Float, Int};
use shiki_syntax::{
    Diagnostic, Expr, ExprKind, Fallible, Literal, LoopForm, Name, PatKind, Span, Statement,
};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq)]
enum Type {
    Scalar(Kind),
    Array(Kind),
}
use Type::{Array, Scalar};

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
    Math(usize, usize, usize, fn(u64, u64) -> u64),
    Checked(usize, usize, usize, fn(i64, i64) -> Option<i64>, Span),
    Nonzero(usize, Span),
    Branch(usize, bool, usize),
    Jump(usize),
}

#[derive(Default)]
struct Frame {
    words: Vec<u64>,
    arrays: Vec<Option<Arc<Packed>>>,
    code: Vec<Op>,
}

impl Frame {
    fn execute(&mut self) -> Fallible<()> {
        use Op::*;
        let Self {
            words: w,
            arrays: a,
            code,
        } = self;
        let mut pc = 0;
        while pc < code.len() {
            let op = code[pc];
            pc += 1;
            match op {
                Copy(d, s) => w[d] = w[s],
                Alias(d, s) => a[d] = a[s].clone(),
                Release(d) => a[d] = None,
                Len(d, s) => w[d] = a[s].as_ref().unwrap().data.len() as u64,
                Load(d, s, i, span) => {
                    let xs = &a[s].as_ref().unwrap().data;
                    w[d] = xs[offset(w[i] as i64, xs.len(), span)?];
                }
                Store(d, i, s) => Packed::write(a[d].as_mut().unwrap(), w[i] as usize, w[s]),
                Math(d, x, y, f) => w[d] = f(w[x], w[y]),
                Checked(d, x, y, f, span) => {
                    w[d] = f(w[x] as i64, w[y] as i64)
                        .ok_or_else(|| Diagnostic::new("SHK-R001", span, "integer overflow"))?
                        as u64
                }
                Nonzero(i, span) if w[i] == 0 => {
                    return Err(Diagnostic::new("SHK-R002", span, "division by zero"));
                }
                Branch(i, b, target) if (w[i] != 0) == b => pc = target,
                Jump(target) => pc = target,
                _ => {}
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Capture<'a> {
    scope: usize,
    name: &'a str,
    reg: Reg,
}

struct Compiler<'a, 'e> {
    env: &'e Env,
    locals: Vec<(&'a str, Reg)>,
    captures: Vec<Capture<'a>>,
    frame: Frame,
}

pub(super) fn run(expr: &Expr, env: &mut Env) -> Option<Fallible<()>> {
    let mut compiler = Compiler {
        env,
        locals: vec![],
        captures: vec![],
        frame: Frame::default(),
    };
    compiler.statement_expr(expr)?;
    let Compiler {
        captures,
        mut frame,
        ..
    } = compiler;
    // Move (don't clone) captures into registers: a uniquely held array must
    // stay unique. Restore every binding on errors too, for outer defers.
    for c in &captures {
        if let Array(_) = c.reg.ty {
            let value = env[c.scope].get_mut(c.name).unwrap();
            let Value::Array(Buffer::Packed(xs), _) = std::mem::replace(value, UNIT) else {
                unreachable!()
            };
            frame.arrays[c.reg.id] = Some(xs);
        }
    }
    let result = frame.execute();
    for c in captures {
        *env[c.scope].get_mut(c.name).unwrap() = match c.reg.ty {
            Array(_) => Value::Array(Buffer::Packed(frame.arrays[c.reg.id].take().unwrap()), 1),
            Scalar(k) => k.value(frame.words[c.reg.id]),
        };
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
            Op::Branch(_, _, target) | Op::Jump(target) => *target = end,
            _ => unreachable!(),
        }
    }
    fn reg(&mut self, ty: Type) -> Reg {
        let id = match ty {
            Array(_) => {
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
            Value::Array(Buffer::Packed(xs), 1) => self.reg(Array(xs.kind)),
            _ => {
                let (k, w) = Kind::scalar(value)?;
                self.constant(k, w)
            }
        };
        self.captures.push(Capture { scope, name, reg });
        Some(reg)
    }
    fn assign(&mut self, d: Reg, s: Reg) -> Option<()> {
        if d.ty != s.ty {
            return None;
        }
        self.emit(match d.ty {
            Scalar(_) => Op::Copy(d.id, s.id),
            Array(_) => Op::Alias(d.id, s.id),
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
        let Array(k) = a.ty else { return None };
        if i.ty != Scalar(Int) {
            return None;
        }
        let d = self.reg(Scalar(k));
        self.emit(Op::Load(d.id, a.id, i.id, span));
        Some(d)
    }
    fn statement(&mut self, stmt: &'a Statement) -> Option<()> {
        match stmt {
            Statement::Let { name, value, .. } => {
                if name.text == "_" {
                    // Evaluate traps, but don't retain an unused array alias.
                    self.expr(value)?;
                } else {
                    let r = self.snapshot(value)?;
                    self.locals.push((&name.text, r));
                }
            }
            Statement::Assign(n, index, op, rhs) => {
                let d = self.lookup(n)?;
                let (old, index) = if let Some(e) = index {
                    let i = self.expr(e)?;
                    (self.load(d, i, e.span)?, Some(i))
                } else {
                    (d, None)
                };
                // The index is checked before the RHS, which is side-effect
                // free in this subset: neither index nor length can change.
                let r = self.expr(rhs)?;
                let value = if op == "=" {
                    r
                } else {
                    self.binary(&op[..1], old, r, n.span)?
                };
                if let Some(i) = index {
                    if value.ty != old.ty {
                        return None;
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
                    self.emit(Op::Jump(0));
                    self.patch(branch);
                    self.statement_expr(no)?;
                    self.patch(j);
                } else {
                    self.patch(branch);
                }
            }
            For(p, items, s, body)
                if s.form == LoopForm::Ordinary
                    && s.invariants.is_empty()
                    && s.decreases.is_none() =>
            {
                let Binary(op, lo, hi) = &items.kind else {
                    return None;
                };
                if op != "..<" {
                    return None;
                }
                let counter = self.snapshot(lo)?;
                let limit = self.snapshot(hi)?;
                if counter.ty != Scalar(Int) || limit.ty != Scalar(Int) {
                    return None;
                }
                match &p.kind {
                    PatKind::Bind(n) => self.locals.push((&n.text, counter)),
                    PatKind::Wild => {}
                    _ => return None,
                }
                let start = self.pc();
                let test = self.binary("<", counter, limit, items.span)?;
                let branch = self.pc();
                self.emit(Op::Branch(test.id, false, 0));
                self.statement_expr(body)?;
                // Half-open ranges cannot increment past i64::MAX.
                self.emit(Op::Math(counter.id, counter.id, counter.id, |x, _| {
                    x.wrapping_add(1)
                }));
                self.emit(Op::Jump(start));
                self.patch(branch);
            }
            While(c, s, body)
                if s.form == LoopForm::Ordinary
                    && s.invariants.is_empty()
                    && s.decreases.is_none() =>
            {
                let start = self.pc();
                let branch = self.condition(c)?;
                self.statement_expr(body)?;
                self.emit(Op::Jump(start));
                self.patch(branch);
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
            return None;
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
                let (k, w) = Kind::scalar(&Value::Lit(l.clone()))?;
                Some(self.constant(k, w))
            }
            Var(n) => self.lookup(n),
            Index(xs, index) => {
                let a = self.expr(xs)?;
                let i = self.expr(index)?;
                self.load(a, i, index.span)
            }
            Binary(op, x, y) if matches!(op.as_str(), "&&" | "||") => {
                let d = self.snapshot(x)?;
                if d.ty != Scalar(Bool) {
                    return None;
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
                    (Type::Array(_), "len") => {
                        let d = self.reg(Scalar(Int));
                        self.emit(Op::Len(d.id, x.id));
                        Some(d)
                    }
                    (Scalar(Float), "abs") => {
                        self.math(Float, x, x, |a, _| f64::from_bits(a).abs().to_bits())
                    }
                    (Scalar(Int), "to_f64") => {
                        self.math(Float, x, x, |a, _| (a as i64 as f64).to_bits())
                    }
                    _ => None,
                }
            }
            Unary(op, x) => {
                let x = self.expr(x)?;
                match (x.ty, op.as_str()) {
                    (Scalar(Float), "-") => {
                        self.math(Float, x, x, |a, _| (-f64::from_bits(a)).to_bits())
                    }
                    (Scalar(Bool), "!") => self.math(Bool, x, x, |a, _| a ^ 1),
                    (Scalar(Int), "-") => {
                        let zero = self.constant(Int, 0);
                        self.binary("-", zero, x, e.span)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }
    fn math(&mut self, k: Kind, x: Reg, y: Reg, f: fn(u64, u64) -> u64) -> Option<Reg> {
        let d = self.reg(Scalar(k));
        self.emit(Op::Math(d.id, x.id, y.id, f));
        Some(d)
    }
    fn binary(&mut self, op: &str, x: Reg, y: Reg, span: Span) -> Option<Reg> {
        fn float(bits: u64) -> f64 {
            f64::from_bits(bits)
        }
        if x.ty != y.ty {
            return None;
        }
        let Scalar(k) = x.ty else { return None };
        match (k, op) {
            (Int, "+" | "-" | "*" | "/" | "%") => {
                if matches!(op, "/" | "%") {
                    self.emit(Op::Nonzero(y.id, span));
                }
                let f = match op {
                    "+" => i64::checked_add,
                    "-" => i64::checked_sub,
                    "*" => i64::checked_mul,
                    "/" => i64::checked_div,
                    _ => i64::checked_rem,
                };
                let d = self.reg(Scalar(Int));
                self.emit(Op::Checked(d.id, x.id, y.id, f, span));
                Some(d)
            }
            (Float, "+") => self.math(Float, x, y, |a, b| (float(a) + float(b)).to_bits()),
            (Float, "-") => self.math(Float, x, y, |a, b| (float(a) - float(b)).to_bits()),
            (Float, "*") => self.math(Float, x, y, |a, b| (float(a) * float(b)).to_bits()),
            (Float, "/") => self.math(Float, x, y, |a, b| (float(a) / float(b)).to_bits()),
            (Float, "%") => self.math(Float, x, y, |a, b| (float(a) % float(b)).to_bits()),
            (Float, "<") => self.math(Bool, x, y, |a, b| u64::from(float(a) < float(b))),
            (Float, "<=") => self.math(Bool, x, y, |a, b| u64::from(float(a) <= float(b))),
            (Float, ">") => self.math(Bool, x, y, |a, b| u64::from(float(a) > float(b))),
            (Float, ">=") => self.math(Bool, x, y, |a, b| u64::from(float(a) >= float(b))),
            (Float, "==") => self.math(Bool, x, y, |a, b| u64::from(float(a) == float(b))),
            (Float, "!=") => self.math(Bool, x, y, |a, b| u64::from(float(a) != float(b))),
            (Int, "<") => self.math(Bool, x, y, |a, b| u64::from((a as i64) < b as i64)),
            (Int, "<=") => self.math(Bool, x, y, |a, b| u64::from((a as i64) <= b as i64)),
            (Int, ">") => self.math(Bool, x, y, |a, b| u64::from((a as i64) > b as i64)),
            (Int, ">=") => self.math(Bool, x, y, |a, b| u64::from((a as i64) >= b as i64)),
            (_, "==") => self.math(Bool, x, y, |a, b| u64::from(a == b)),
            (_, "!=") => self.math(Bool, x, y, |a, b| u64::from(a != b)),
            _ => None,
        }
    }
}

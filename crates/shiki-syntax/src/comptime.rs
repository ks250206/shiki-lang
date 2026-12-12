//! Closed expression templates. Both expansion and evaluation consume a
//! validated tree with lexical slots. No host callback or general evaluator
//! is available here, even when compiling a program with host privileges.
use super::*;
use std::{collections::HashMap, sync::Arc};

/// The application includes the ! and arguments. The signature's name and
/// types retain their original file and byte ranges, even after linking.
#[derive(Debug)]
pub struct MacroExpansion {
    pub call: Span,
    pub definition: Arc<Prototype>,
}

#[derive(Default)]
pub(super) struct Context {
    macros: HashMap<String, Template>,
    generated: usize,
    pub expansions: Vec<MacroExpansion>,
}

struct Template {
    signature: Arc<Prototype>,
    body: Tree,
    size: usize,
}

const MAX_NODES: usize = 4096;
const MAX_DEPTH: usize = 64;
const MAX_GENERATED: usize = 65536;

// A block may start with little stack left in the enclosing Pratt parser.
// Reserve space for the entire bounded traversal, including tree drops.
fn with_stack<R>(f: impl FnOnce() -> R) -> R {
    stacker::maybe_grow(1024 * 1024, 2 * 1024 * 1024, f)
}

fn unsupported(span: Span, message: &str) -> Diagnostic {
    Diagnostic::new("SHK-C001", span, message)
}

fn limit(span: Span) -> Diagnostic {
    Diagnostic::new(
        "SHK-C002",
        span,
        "compile-time size or depth limit exceeded",
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scalar {
    Int,
    Bool,
}

impl Scalar {
    fn read(ty: &Type, span: Span) -> Fallible<Self> {
        if let Type::Named(name, args) = ty
            && args.is_empty()
        {
            match name.text.as_str() {
                "Int" | "I64" => return Ok(Self::Int),
                "Bool" => return Ok(Self::Bool),
                _ => {}
            }
        }
        Err(unsupported(
            ty.span().unwrap_or(span),
            "expected Int or Bool in compile-time code",
        ))
    }

    fn expect(self, expected: Self, span: Span) -> Fallible<()> {
        if self != expected {
            return Err(Diagnostic::new(
                "SHK-T001",
                span,
                format!("expected {expected:?}, found {self:?}"),
            ));
        }
        Ok(())
    }
}

// The restricted tree deliberately has no calls, mutation, back edges or
// source-level identifiers. A variable is the index of its lexical binding.
struct Tree {
    span: Span,
    ty: Scalar,
    kind: Node,
}

enum Node {
    Literal(Literal),
    Slot(usize, Span),
    Unary(String, Box<Tree>),
    Binary(String, Box<Tree>, Box<Tree>),
    If(Box<Tree>, Box<Tree>, Box<Tree>),
    Block(Vec<(Span, Tree)>, Box<Tree>),
}

#[derive(Default)]
struct Validator<'a> {
    locals: Vec<(&'a str, Scalar)>,
    size: usize,
}

impl<'a> Validator<'a> {
    // Check *both* branches, including the skipped operand of && and ||.
    // Evaluation can then safely use the ordinary short-circuit semantics.
    fn check(&mut self, expr: &'a Expr, depth: usize) -> Fallible<Tree> {
        use ExprKind::*;
        use Scalar::{Bool, Int};
        let span = expr.span;
        self.size += 1;
        if depth >= MAX_DEPTH || self.size > MAX_NODES {
            return Err(limit(span));
        }
        let (ty, kind) = match &expr.kind {
            Lit(l @ Literal::Int(_)) => (Int, Node::Literal(l.clone())),
            Lit(l @ Literal::Bool(_)) => (Bool, Node::Literal(l.clone())),
            Var(name) if name.text != "_" => {
                let Some(slot) = self.locals.iter().rposition(|(n, _)| *n == name.text) else {
                    return Err(unsupported(
                        name.span,
                        "free variable in compile-time expression",
                    ));
                };
                (self.locals[slot].1, Node::Slot(slot, name.span))
            }
            Unary(op, arg) if matches!(op.as_str(), "!" | "-") => {
                let arg = self.check(arg, depth + 1)?;
                let ty = if op == "!" { Bool } else { Int };
                arg.ty.expect(ty, arg.span)?;
                (ty, Node::Unary(op.clone(), Box::new(arg)))
            }
            Binary(op, left, right) => {
                let left = self.check(left, depth + 1)?;
                let right = self.check(right, depth + 1)?;
                let (operand, result) = match op.as_str() {
                    "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" => (Int, Int),
                    "<" | "<=" | ">" | ">=" => (Int, Bool),
                    "==" | "!=" => (left.ty, Bool),
                    "&&" | "||" => (Bool, Bool),
                    _ => return Err(unsupported(span, "unsupported compile-time operator")),
                };
                left.ty.expect(operand, left.span)?;
                right.ty.expect(operand, right.span)?;
                (
                    result,
                    Node::Binary(op.clone(), Box::new(left), Box::new(right)),
                )
            }
            If(cond, yes, Some(no)) => {
                let cond = self.check(cond, depth + 1)?;
                cond.ty.expect(Bool, cond.span)?;
                let yes = self.check(yes, depth + 1)?;
                let no = self.check(no, depth + 1)?;
                no.ty.expect(yes.ty, no.span)?;
                (
                    yes.ty,
                    Node::If(Box::new(cond), Box::new(yes), Box::new(no)),
                )
            }
            Block(stmts, Some(tail)) => {
                let base = self.locals.len();
                let mut lets = vec![];
                for stmt in stmts {
                    let Statement::Let {
                        mutable: false,
                        name,
                        annotation,
                        value,
                    } = stmt
                    else {
                        return Err(unsupported(
                            span,
                            "only immutable let statements are allowed in compile-time blocks",
                        ));
                    };
                    let value = self.check(value, depth + 1)?;
                    if let Some(t) = annotation {
                        value.ty.expect(Scalar::read(t, name.span)?, value.span)?;
                    }
                    self.locals.push((&name.text, value.ty));
                    lets.push((name.span, value));
                }
                let tail = self.check(tail, depth + 1)?;
                self.locals.truncate(base);
                (tail.ty, Node::Block(lets, Box::new(tail)))
            }
            _ => {
                return Err(unsupported(
                    span,
                    "expected a pure, bounded Int or Bool expression",
                ));
            }
        };
        Ok(Tree { span, ty, kind })
    }
}

impl Context {
    pub fn contains(&self, name: &str) -> bool {
        self.macros.contains_key(name)
    }

    pub fn define(&mut self, signature: Prototype, body: &Expr) -> Fallible<()> {
        let name = &signature.name;
        if self.contains(&name.text) {
            return Err(Diagnostic::new("SHK-N002", name.span, "duplicate macro"));
        }
        if !signature.effects.is_empty() {
            return Err(unsupported(name.span, "a macro cannot declare effects"));
        }
        let Some(result) = &signature.result else {
            return Err(unsupported(name.span, "macro requires a result type"));
        };
        let mut validator = Validator::default();
        if signature.params.len() >= MAX_NODES {
            return Err(limit(name.span));
        }
        for (param, ty) in &signature.params {
            if validator.locals.iter().any(|(n, _)| *n == param.text) {
                return Err(Diagnostic::new(
                    "SHK-N002",
                    param.span,
                    "duplicate macro parameter",
                ));
            }
            validator
                .locals
                .push((&param.text, Scalar::read(ty, param.span)?));
        }
        validator.size = validator.locals.len();
        let body = with_stack(|| validator.check(body, 0))?;
        body.ty
            .expect(Scalar::read(result, name.span)?, body.span)?;
        let size = validator.size;
        self.macros.insert(
            name.text.clone(),
            Template {
                signature: Arc::new(signature),
                body,
                size,
            },
        );
        Ok(())
    }

    pub fn expand(&mut self, name: Name, args: Vec<Expr>, call: Span) -> Fallible<ExprKind> {
        let Some(template) = self.macros.get(&name.text) else {
            return Err(Diagnostic::new(
                "SHK-N001",
                name.span,
                "expected a previously defined macro in this file",
            ));
        };
        let params = &template.signature.params;
        if params.len() != args.len() {
            return Err(Diagnostic::new(
                "SHK-T002",
                call,
                format!(
                    "expected {} macro arguments, found {}",
                    params.len(),
                    args.len()
                ),
            ));
        }
        // Charge before copying. Nested applications in a later definition
        // are charged again for their full, already expanded size at use.
        self.generated += template.size + 1;
        if self.generated > MAX_GENERATED {
            return Err(limit(call));
        }
        self.expansions.push(MacroExpansion {
            call,
            definition: template.signature.clone(),
        });
        // Only the caller's expressions enter these initializers, once each
        // and in source order. The ordinary checker validates their types.
        let bindings = params
            .iter()
            .zip(args)
            .enumerate()
            .map(|(slot, ((param, ty), value))| Statement::Let {
                mutable: false,
                name: fresh(call, slot, param.span),
                annotation: Some(ty.clone()),
                value,
            })
            .collect();
        let body = with_stack(|| template.body.emit(call, params.len()));
        Ok(ExprKind::Block(bindings, Some(Box::new(body))))
    }
}

// '$' cannot occur in a source identifier. Slots are reused only in
// disjoint scopes; no user binding can shadow or be shadowed by a slot.
fn fresh(call: Span, slot: usize, span: Span) -> Name {
    Name {
        text: format!("$m{}_{}", call.start, slot),
        span,
        public: false,
    }
}

impl Tree {
    fn emit(&self, call: Span, base: usize) -> Expr {
        use ExprKind::*;
        let child = |e: &Tree| Box::new(e.emit(call, base));
        let kind = match &self.kind {
            Node::Literal(l) => Lit(l.clone()),
            Node::Slot(slot, span) => Var(fresh(call, *slot, *span)),
            Node::Unary(op, a) => Unary(op.clone(), child(a)),
            Node::Binary(op, a, b) => Binary(op.clone(), child(a), child(b)),
            Node::If(cond, yes, no) => If(child(cond), child(yes), Some(child(no))),
            Node::Block(lets, tail) => {
                let statements = lets
                    .iter()
                    .enumerate()
                    .map(|(i, (span, value))| {
                        let slot = base + i;
                        Statement::Let {
                            mutable: false,
                            name: fresh(call, slot, *span),
                            annotation: None,
                            value: value.emit(call, slot),
                        }
                    })
                    .collect();
                Block(
                    statements,
                    Some(Box::new(tail.emit(call, base + lets.len()))),
                )
            }
        };
        Expr {
            span: self.span,
            kind,
        }
    }

    fn eval(&self, locals: &mut Vec<Literal>) -> Fallible<Literal> {
        use Literal::{Bool, Int};
        let overflow = || {
            Diagnostic::new(
                "SHK-C003",
                self.span,
                "compile-time Int overflow or invalid shift",
            )
        };
        Ok(match &self.kind {
            Node::Literal(l) => l.clone(),
            Node::Slot(slot, _) => locals[*slot].clone(),
            Node::Unary(op, a) => match (op.as_str(), a.eval(locals)?) {
                ("-", Int(n)) => Int(n.checked_neg().ok_or_else(overflow)?),
                ("!", Bool(b)) => Bool(!b),
                _ => unreachable!("validated unary operator"),
            },
            Node::Binary(op, a, b) => {
                let left = a.eval(locals)?;
                if matches!(
                    (op.as_str(), &left),
                    ("&&", Bool(false)) | ("||", Bool(true))
                ) {
                    return Ok(left);
                }
                let right = b.eval(locals)?;
                match (op.as_str(), left, right) {
                    ("&&" | "||", _, b) => b,
                    ("==", a, b) => Bool(a == b),
                    ("!=", a, b) => Bool(a != b),
                    ("<", Int(a), Int(b)) => Bool(a < b),
                    ("<=", Int(a), Int(b)) => Bool(a <= b),
                    (">", Int(a), Int(b)) => Bool(a > b),
                    (">=", Int(a), Int(b)) => Bool(a >= b),
                    ("/" | "%", Int(_), Int(0)) => {
                        return Err(Diagnostic::new(
                            "SHK-C003",
                            self.span,
                            "compile-time division by zero",
                        ));
                    }
                    (op, Int(a), Int(b)) => Int(match op {
                        "+" => a.checked_add(b),
                        "-" => a.checked_sub(b),
                        "*" => a.checked_mul(b),
                        "/" => a.checked_div(b),
                        "%" => a.checked_rem(b),
                        "&" => Some(a & b),
                        "|" => Some(a | b),
                        "^" => Some(a ^ b),
                        "<<" => u32::try_from(b).ok().and_then(|n| a.checked_shl(n)),
                        ">>" => u32::try_from(b).ok().and_then(|n| a.checked_shr(n)),
                        _ => unreachable!("validated integer operator"),
                    }
                    .ok_or_else(overflow)?),
                    _ => unreachable!("validated binary operator"),
                }
            }
            Node::If(cond, yes, no) => {
                if cond.eval(locals)? == Bool(true) {
                    yes.eval(locals)?
                } else {
                    no.eval(locals)?
                }
            }
            Node::Block(lets, tail) => {
                let base = locals.len();
                for (_, value) in lets {
                    let v = value.eval(locals)?;
                    locals.push(v);
                }
                let result = tail.eval(locals)?;
                locals.truncate(base);
                result
            }
        })
    }
}

pub(super) fn evaluate(expr: &Expr) -> Fallible<Literal> {
    with_stack(|| Validator::default().check(expr, 0)?.eval(&mut vec![]))
}

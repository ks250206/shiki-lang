//! Whole-program lowering for monomorphic scalars and flat arrays. A failed
//! match anywhere discards the partial unit and selects the full runtime.
//! Operate only on the checked AST, never on snippets of source or host code.
use super::*;
use crate::Ty;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
};

fn scalar(ty: &Ty) -> Option<&'static str> {
    Some(match ty {
        Ty::Int => "i64",
        Ty::F64 => "f64",
        Ty::Bool => "bool",
        Ty::Char => "char",
        Ty::String => "String",
        Ty::Unit => "()",
        _ => return None,
    })
}

fn repr(ty: &Ty) -> Option<String> {
    match ty {
        Ty::Array(item) => Some(format!("Rc<Vec<{}>>", scalar(item)?)),
        // A vector is an array of its length (ADR 0107). A matrix is an
        // array of rows, outside the direct subset.
        Ty::Sized(item, dims) if dims.len() == 1 => Some(format!("Rc<Vec<{}>>", scalar(item)?)),
        // Tuples of direct values are Rust tuples: returning several values
        // (an array and a scalar, say) no longer leaves the direct subset.
        Ty::Named(name, items) if name == TUPLE => {
            // Larger Rust tuples lack PartialEq, which Shiki may require.
            if items.len() > 12 {
                return None;
            }
            let items = items.iter().map(repr).collect::<Option<Vec<_>>>()?;
            Some(format!("({},)", items.join(",")))
        }
        _ => Some(scalar(ty)?.into()),
    }
}

/// A function-typed parameter borrows its closure: it can be called and
/// passed on, but never returned or stored, so it cannot escape (ADR 0090).
/// The leading arguments are the call depth and the call site: a closure
/// checks the depth there, a named function at its own declaration.
/// Its own parameters are plain values: a nested `&dyn Fn` parameter would
/// need a higher-ranked closure type that rustc does not infer, so
/// higher-order function types use the full runtime.
fn callable(ty: &Ty) -> Option<String> {
    let Ty::Function(params, result, _) = ty else {
        return None;
    };
    let mut code = String::from("&dyn Fn(usize,&'static str");
    for p in params {
        write!(code, ",{}", repr(p)?).unwrap();
    }
    write!(code, ")->{}", repr(result)?).unwrap();
    Some(code)
}

/// A parameter or argument: a direct value or a borrowed closure.
fn argument(ty: &Ty) -> Option<String> {
    callable(ty).or_else(|| repr(ty))
}

fn location(s: Span) -> String {
    format!("\"{}:{}:{}\"", s.file, s.start, s.end)
}

struct Direct<'a> {
    checked: &'a Checked<'a>,
    functions: HashMap<&'a str, usize>,
    /// Function-typed locals in scope: closures and closure parameters.
    callables: RefCell<Vec<String>>,
    loops: Cell<bool>,
    /// The first (innermost) construct outside the direct subset, for
    /// `shiki build --explain`.
    reason: RefCell<Option<(Span, String)>>,
}

impl Direct<'_> {
    fn miss<T>(&self, span: Span, why: impl Into<String>) -> Option<T> {
        self.reason
            .borrow_mut()
            .get_or_insert_with(|| (span, why.into()));
        None
    }
}

pub(super) fn lower(checked: &Checked<'_>, entry: &str) -> Option<(String, bool)> {
    lower_or_explain(checked, entry).ok()
}

/// Why the whole program cannot use the direct subset: the span and a short
/// description of the first construct that left it.
pub(super) fn explain(checked: &Checked<'_>, entry: &str) -> Option<(Span, String)> {
    lower_or_explain(checked, entry).err()
}

fn lower_or_explain(checked: &Checked<'_>, entry: &str) -> Result<(String, bool), (Span, String)> {
    let program = checked.program;
    // Only functions reachable from the entry are lowered: an imported module
    // may define others the direct subset cannot express (ADR 0090). A call
    // to a runtime builtin or a method from an impl block is itself rejected.
    let direct = Direct {
        checked,
        callables: RefCell::new(vec![]),
        reason: RefCell::new(None),
        loops: Cell::new(false),
        functions: program
            .functions
            .iter()
            .enumerate()
            .map(|(i, f)| (f.name.text.as_str(), i))
            .collect(),
    };
    let fail = |direct: &Direct, span: Span, why: &str| {
        direct
            .reason
            .borrow_mut()
            .take()
            .unwrap_or((span, why.into()))
    };
    let mut code = String::from(include_str!("direct.rs.in"));
    // The bulk Array[F64] kernels are the interpreter's own (ADR 0090).
    writeln!(code, "mod bulk {{\n{}\n}}", include_str!("../bulk.rs")).unwrap();
    let reachable = reachable(program, &direct.functions, direct.functions[entry]);
    // Ghost fns are never executed (ADR 0074).
    for (i, f) in program
        .functions
        .iter()
        .enumerate()
        .filter(|&(i, f)| !f.ghost && reachable[i])
    {
        if f.generator || f.asynchronous {
            return Err((f.name.span, "generators and async functions".into()));
        }
        if !f.generics.is_empty() {
            return Err((f.name.span, "generic functions".into()));
        }
        if !f.requires.is_empty() || !f.ensures.is_empty() || f.decreases.is_some() {
            return Err((
                f.name.span,
                "contracts (requires, ensures, decreases)".into(),
            ));
        }
        let sig = &checked.globals.functions[&f.name.text];
        write!(code, "fn f{i}(d:usize").unwrap();
        direct.callables.borrow_mut().clear();
        for ((n, _), ty) in f.params.iter().zip(&sig.params) {
            let id = if n.text == "_" {
                "_".into()
            } else {
                local(&n.text)
            };
            let Some(rust) = argument(ty) else {
                return Err((n.span, format!("a parameter of type {ty}")));
            };
            if matches!(ty, Ty::Function(..)) {
                direct.callables.borrow_mut().push(n.text.clone());
            }
            // A parameter's last use can move it (ADR 0105).
            let id = if id == "_" { id } else { format!("mut {id}") };
            write!(code, ",{id}:{rust}").unwrap();
        }
        let Some(result) = repr(&sig.result) else {
            return Err((f.name.span, format!("the return type {}", sig.result)));
        };
        let Some(body) = direct.expr(&f.body) else {
            return Err(fail(&direct, f.body.span, "the function body"));
        };
        writeln!(
            code,
            ")->{result}{{enter(d,{}); {body} }}",
            location(f.name.span),
        )
        .unwrap();
    }
    writeln!(code, "#[unsafe(no_mangle)] pub extern \"C\" fn shiki_abi_version()->u32{{{}}}\nfn main(){{f{}(0);}}",
        crate::ABI_VERSION, direct.functions[entry]).unwrap();
    Ok((code, direct.loops.get()))
}

/// Functions the entry can call or name, directly or through other functions.
fn reachable(program: &Program, functions: &HashMap<&str, usize>, entry: usize) -> Vec<bool> {
    let mut seen = vec![false; program.functions.len()];
    let mut pending = vec![entry];
    seen[entry] = true;
    while let Some(i) = pending.pop() {
        let f = &program.functions[i];
        let mut found = vec![];
        let mut visit = |e: &Expr| {
            let name = match &e.kind {
                ExprKind::Call(n, _) => Some(n.text.as_str()),
                ExprKind::Var(n) => Some(n.text.as_str()),
                _ => None,
            };
            if let Some(&j) = name.and_then(|n| functions.get(n)) {
                found.push(j);
            }
            false
        };
        for e in f
            .requires
            .iter()
            .chain(&f.ensures)
            .chain(&f.decreases)
            .chain([&f.body])
        {
            e.any(&mut visit);
        }
        for j in found {
            if !seen[j] {
                seen[j] = true;
                pending.push(j);
            }
        }
    }
    seen
}

impl Direct<'_> {
    fn is_callable(&self, name: &str) -> bool {
        self.callables.borrow().iter().any(|n| n == name)
    }

    /// A closure literal: a `move` Rust closure over clones of its captures,
    /// which are immutable in Shiki. The caller supplies the call depth.
    fn closure(&self, e: &Expr, c: &Closure) -> Option<String> {
        let Some(Ty::Function(params, result, _)) = self.checked.type_at(e.span) else {
            return None;
        };
        let mut captures: Vec<&str> = self.checked.closure_captures(e.span).collect();
        captures.sort_unstable();
        let mut code = String::from("{");
        for name in captures {
            write!(code, "let {0}={0}.clone();", local(name)).unwrap();
        }
        code.push_str("move |d:usize,at:&'static str");
        // Like `callable`, its parameters are plain values (no closures).
        for ((n, _), ty) in c.params.iter().zip(params) {
            let id = if n.text == "_" {
                "_".into()
            } else {
                format!("mut {}", local(&n.text))
            };
            write!(code, ",{id}:{}", repr(ty)?).unwrap();
        }
        let body = self.expr(&c.body)?;
        write!(code, "|->{} {{ enter(d,at); {} }}}}", repr(result)?, body).unwrap();
        Some(code)
    }

    /// A top-level function used as a value becomes a closure that calls it.
    fn named(&self, n: &Name, ty: &Ty) -> Option<String> {
        let Ty::Function(params, result, _) = ty else {
            return None;
        };
        let index = self.functions.get(n.text.as_str())?;
        let mut code = String::from("(move |d:usize,_:&'static str");
        let mut args = String::new();
        for (i, p) in params.iter().enumerate() {
            write!(code, ",a{i}:{}", repr(p)?).unwrap();
            write!(args, ",a{i}").unwrap();
        }
        write!(code, "|->{} {{ f{index}(d{args}) }})", repr(result)?).unwrap();
        Some(code)
    }

    /// An argument for a parameter: closures are passed by reference.
    fn argument(&self, arg: &Expr) -> Option<String> {
        let code = self.expr(arg)?;
        Some(match self.checked.type_at(arg.span)? {
            Ty::Function(..) => format!("&({code})"),
            _ => code,
        })
    }

    fn expr(&self, e: &Expr) -> Option<String> {
        let code = stacker::maybe_grow(512 * 1024, 2 * 1024 * 1024, || self.expression(e));
        if code.is_none() {
            return self.miss(e.span, describe(self.checked, e));
        }
        code
    }

    fn expression(&self, e: &Expr) -> Option<String> {
        use ExprKind::*;
        let ty = self.checked.type_at(e.span)?;
        let at = location(e.span);
        // A function value is only named or written as a literal; branches
        // would join distinct Rust closure types.
        if matches!(ty, Ty::Function(..)) {
            return match &e.kind {
                Closure(c) => self.closure(e, c),
                Var(n) if self.is_callable(&n.text) => Some(format!("{}.clone()", local(&n.text))),
                Var(n) => self.named(n, ty),
                _ => None,
            };
        }
        let rust = repr(ty)?;
        Some(match &e.kind {
            Lit(Literal::Unit) => "()".into(),
            Lit(Literal::Bool(b)) => b.to_string(),
            Lit(Literal::Int(n)) => format!("{n}i64"),
            Lit(Literal::Float(x)) => format!("f64::from_bits({})", x.to_bits()),
            Lit(Literal::Char(c)) => format!("{c:?}"),
            Lit(Literal::String(s)) => format!("{s:?}.to_owned()"),
            Var(n) => match n.text.as_str() {
                "F64.PI" => "std::f64::consts::PI".into(),
                "F64.E" => "std::f64::consts::E".into(),
                "Int.MIN" | "I64.MIN" => "i64::MIN".into(),
                "Int.MAX" | "I64.MAX" => "i64::MAX".into(),
                // The last use of an array or string moves it (ADR 0105).
                _ if self.moved(e) => format!("std::mem::take(&mut {})", local(&n.text)),
                _ => format!("{}.clone()", local(&n.text)),
            },
            // A lemma call is a proof step, never run (ADR 0089).
            Call(..) if self.checked.erased_call(e) => "()".into(),
            // A closure: the depth check is at the call, as in the interpreter,
            // after the arguments are evaluated in order. A local closure or
            // parameter hides a builtin of the same name (print, format).
            Call(n, a) if self.is_callable(&n.text) => {
                let mut code = format!("{{let f={}.clone();", local(&n.text));
                let mut args = String::new();
                for (i, arg) in a.iter().enumerate() {
                    write!(code, "let x{i}={};", self.argument(arg)?).unwrap();
                    write!(args, ",x{i}").unwrap();
                }
                write!(code, "f(d+1,{at}{args})}}").unwrap();
                code
            }
            Call(n, a)
                if matches!(n.text.as_str(), "print" | "println")
                    && !self.functions.contains_key(n.text.as_str()) =>
            {
                let arg = self.checked.type_at(a[0].span)?;
                if !matches!(arg, Ty::Int | Ty::F64 | Ty::Bool | Ty::Char | Ty::String) {
                    return None;
                }
                format!("emit({}, {}, {at})", self.expr(&a[0])?, n.text == "println")
            }
            Call(n, a) if n.text == TUPLE => {
                let items = a.iter().map(|x| self.expr(x)).collect::<Option<Vec<_>>>()?;
                format!("({},)", items.join(","))
            }
            Call(n, a) if n.text == "format" && !self.functions.contains_key("format") => {
                self.format(a, &at)?
            }
            Call(n, a) => {
                let mut code = format!("f{}(d+1", self.functions.get(n.text.as_str())?);
                for arg in a {
                    write!(code, ",{}", self.argument(arg)?).unwrap();
                }
                code.push(')');
                code
            }
            Block(stmts, tail) => {
                let mut code = String::from("{\n");
                let depth = self.callables.borrow().len();
                let body = (|| {
                    for stmt in stmts {
                        writeln!(code, "{}", self.stmt(stmt)?).unwrap();
                    }
                    if let Some(tail) = tail {
                        code.push_str(&self.expr(tail)?);
                    }
                    Some(())
                })();
                self.callables.borrow_mut().truncate(depth);
                body?;
                code.push('}');
                code
            }
            If(c, yes, no) => {
                let other = match no {
                    Some(other) => self.expr(other)?,
                    None => "()".into(),
                };
                format!(
                    "(if ({}) {{ {} }} else {{ {other} }})",
                    self.expr(c)?,
                    self.expr(yes)?
                )
            }
            Field(base, n) => {
                let Some(Ty::Named(name, _)) = self.checked.type_at(base.span) else {
                    return None;
                };
                if name != TUPLE {
                    return None;
                }
                let idx: usize = n.text.parse().ok()?;
                format!("(({}).{idx}.clone())", self.expr(base)?)
            }
            While(c, spec, body) if plain(spec) => {
                self.loops.set(true);
                format!(
                    "{{while ({}){{let _={};}}}}",
                    self.expr(c)?,
                    self.expr(body)?
                )
            }
            For(p, items, spec, body) if plain(spec) => {
                self.loops.set(true);
                let name = match &p.kind {
                    PatKind::Bind(n) if n.text != "_" => format!("mut {}", local(&n.text)),
                    PatKind::Bind(_) | PatKind::Wild => "_".into(),
                    _ => return None,
                };
                if let Binary(op, a, b) = &items.kind
                    && matches!(op.as_str(), "..<" | "..=")
                {
                    let range = if op == "..<" { ".." } else { "..=" };
                    format!(
                        "{{for {name} in ({}){range}({}) {{let _={};}}}}",
                        self.expr(a)?,
                        self.expr(b)?,
                        self.expr(body)?
                    )
                } else if matches!(
                    self.checked.type_at(items.span),
                    Some(Ty::Array(_) | Ty::Sized(..))
                ) {
                    format!(
                        "{{let _xs={};for {name} in _xs.iter().cloned() {{let _={};}}}}",
                        self.expr(items)?,
                        self.expr(body)?
                    )
                } else {
                    return None;
                }
            }
            Unary(op, x) if op == "-" && matches!(ty, Ty::Array(_) | Ty::Sized(..)) => {
                let negate = match element(ty)? {
                    Ty::F64 => "-x".to_owned(),
                    Ty::Int => format!("integer(x.checked_neg(),{at})"),
                    _ => return None,
                };
                format!(
                    "{{let v={};Rc::new(v.iter().map(|&x|{negate}).collect::<Vec<_>>())}}",
                    self.expr(x)?
                )
            }
            Unary(op, x) if op == "-" && ty == &Ty::Int => {
                format!("integer(({}).checked_neg(), {at})", self.expr(x)?)
            }
            Unary(op, x) if matches!(op.as_str(), "-" | "!") => {
                format!("({op}({}))", self.expr(x)?)
            }
            // Rust spells the bitwise complement of an integer `!`.
            Unary(op, x) if op == "~" && ty == &Ty::Int => format!("(!({}))", self.expr(x)?),
            Binary(op, a, b)
                if let (Some(l), Some(r)) =
                    (self.checked.type_at(a.span), self.checked.type_at(b.span))
                    && !matches!(op.as_str(), "==" | "!=")
                    && (element(l).is_some() || element(r).is_some()) =>
            {
                elementwise(l, r, op, &self.expr(a)?, &self.expr(b)?, e.span)?
            }
            Binary(op, a, b) => binary(ty, op, &self.expr(a)?, &self.expr(b)?, e.span)?,
            Array(items) => {
                let elements = items
                    .iter()
                    .map(|x| self.expr(x))
                    .collect::<Option<Vec<_>>>()?;
                format!("{{let a:{rust}=Rc::new(vec![{}]);a}}", elements.join(","))
            }
            Index(a, i) => {
                // Borrow only across a pure index. A block can replace the
                // base while computing the index, requiring the old snapshot.
                // A moved base is read after its index (ADR 0105), which
                // then cannot assign, so it is borrowed as well.
                let base = if let Var(n) = &a.kind
                    && (pure_except(i, None) || crate::uniqueness::late_base(a, i) && self.moved(a))
                {
                    local(&n.text)
                } else {
                    self.expr(a)?
                };
                format!("read(&({base}), {}, {})", self.expr(i)?, location(i.span))
            }
            Method(a, name, args)
                if matches!(self.checked.type_at(a.span), Some(Ty::Sized(..))) =>
            {
                self.vector_method(a, &name.text, args, &at)?
            }
            Method(a, name, args) if args.is_empty() => {
                let receiver = self.checked.type_at(a.span)?;
                match (name.text.as_str(), receiver) {
                    ("collect", Ty::Iterator(_)) => self.collect(a, &rust, &at)?,
                    ("to_f64", Ty::Int) => format!("(({}) as f64)", self.expr(a)?),
                    ("to_string", Ty::Int | Ty::F64 | Ty::Bool | Ty::Char) => {
                        format!("({}).to_string()", self.expr(a)?)
                    }
                    ("abs", Ty::Int) => {
                        format!("integer(({}).checked_abs(), {at})", self.expr(a)?)
                    }
                    (
                        "count_ones" | "count_zeros" | "leading_zeros" | "trailing_zeros",
                        Ty::Int,
                    ) => {
                        format!("(({}).{}() as i64)", self.expr(a)?, name.text)
                    }
                    ("swap_bytes", Ty::Int) => format!("({}).swap_bytes()", self.expr(a)?),
                    (
                        "abs" | "sqrt" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sinh"
                        | "cosh" | "tanh" | "exp" | "ln" | "log2" | "log10" | "round" | "floor"
                        | "ceil" | "trunc" | "signum" | "is_finite",
                        Ty::F64,
                    ) => {
                        format!("({}).{}()", self.expr(a)?, name.text)
                    }
                    ("len", Ty::Array(_)) => {
                        let base = if let Var(n) = &a.kind {
                            local(&n.text)
                        } else {
                            self.expr(a)?
                        };
                        format!("(({base}).len() as i64)")
                    }
                    ("is_empty", Ty::Array(_)) => {
                        let base = if let Var(n) = &a.kind {
                            local(&n.text)
                        } else {
                            self.expr(a)?
                        };
                        format!("({base}).is_empty()")
                    }
                    _ => return None,
                }
            }
            Method(a, name, args) if is_bulk(self.checked.type_at(a.span)?, &name.text) => {
                // Receiver first, then each argument, as every other target.
                let mut code = format!("{{let a={};", self.receiver(a)?);
                for (i, arg) in args.iter().enumerate() {
                    write!(code, "let x{i}={};", self.expr(arg)?).unwrap();
                }
                let call = match name.text.as_str() {
                    op @ ("add" | "sub" | "mul" | "div") => {
                        format!("bulk::zip(&a[..],&x0[..],{op:?},|x|x)")
                    }
                    "scale" => "Ok(bulk::scale(&a[..],x0,|x|x))".into(),
                    "add_scaled" => "bulk::add_scaled(&a[..],x0,&x1[..],|x|x)".into(),
                    "shift" => "Ok(bulk::shift(&a[..],x0,x1,|x|x))".into(),
                    "shift2d" => "bulk::shift2d(&a[..],x0,x1,x2,x3,|x|x)".into(),
                    "roll2d" => "bulk::roll2d(&a[..],x0,x1,x2,|x|x)".into(),
                    "stencil2d" => "bulk::stencil2d(&a[..],x0,&x1[..],x2,|x|x)".into(),
                    _ => "bulk::select(&a[..],&x0[..],&x1[..],|x|x)".into(),
                };
                write!(code, "bulk_ok({call},{at})}}").unwrap();
                code
            }
            Method(a, name, args) if args.len() == 1 => {
                let receiver = self.checked.type_at(a.span)?;
                match (name.text.as_str(), receiver) {
                    ("min", Ty::F64) => format!(
                        "{{let x={};let y={};if x.is_nan()||y<x{{y}}else{{x}}}}",
                        self.expr(a)?,
                        self.expr(&args[0])?
                    ),
                    ("max", Ty::F64) => format!(
                        "{{let x={};let y={};if x.is_nan()||y>x{{y}}else{{x}}}}",
                        self.expr(a)?,
                        self.expr(&args[0])?
                    ),
                    // Modular counts, as shiki_syntax::bit_method.
                    ("rotate_left" | "rotate_right", Ty::Int) => format!(
                        "({}).{}(({}).rem_euclid(64) as u32)",
                        self.expr(a)?,
                        name.text,
                        self.expr(&args[0])?
                    ),
                    ("bit", Ty::Int) => format!(
                        "{{let x={};let i={};if !(0..64).contains(&i){{trap({at},\"SHK-R001\",\"bit index out of range\")}}(x>>i)&1==1}}",
                        self.expr(a)?,
                        self.expr(&args[0])?
                    ),
                    ("min" | "max", Ty::Int) => format!(
                        "({}).{}({})",
                        self.expr(a)?,
                        name.text,
                        self.expr(&args[0])?
                    ),
                    ("pow", Ty::F64) => {
                        format!("({}).powf({})", self.expr(a)?, self.expr(&args[0])?)
                    }
                    ("atan2" | "hypot", Ty::F64) => format!(
                        "({}).{}({})",
                        self.expr(a)?,
                        name.text,
                        self.expr(&args[0])?
                    ),
                    ("push", Ty::Array(_)) => self.grow(a, &args[0], "push(x)")?,
                    // operations.rs: receiver first, then the count; a
                    // negative count traps, a large one saturates at len.
                    ("take" | "skip", Ty::Array(_)) => format!(
                        "{{let xs={};let n={};if n<0{{trap({at},\"SHK-R007\",\"invalid {} count\")}}let n=usize::try_from(n).unwrap_or(usize::MAX).min(xs.len());Rc::new(xs[{}].to_vec())}}",
                        self.receiver(a)?,
                        self.expr(&args[0])?,
                        name.text,
                        if name.text == "take" { "..n" } else { "n.." }
                    ),
                    ("concat" | "extend", Ty::Array(_)) => {
                        self.grow(a, &args[0], "extend_from_slice(&x)")?
                    }
                    _ => return None,
                }
            }
            _ => return None,
        })
    }

<<<<<<< HEAD
    /// Methods of `Vector[T, N]` (ADR 0107), with the interpreter's order:
    /// sums start from the first element and run left to right.
    fn vector_method(&self, a: &Expr, name: &str, args: &[Expr], at: &str) -> Option<String> {
        let receiver = self.checked.type_at(a.span)?;
        let item = element(receiver)?;
        let v = self.expr(a)?;
        Some(match (name, item) {
            ("len", _) => format!("(({v}).len() as i64)"),
            ("to_array", _) => v,
            ("sum", Ty::F64) => {
                format!("{{let v={v};let mut s=v[0];for x in &v[1..]{{s=s+x;}}s}}")
            }
            ("dot", Ty::F64) => format!(
                "{{let a={v};let b={};bulk::dot(&a[..],&b[..]).unwrap_or_else(|m|trap({at},\"SHK-R007\",m))}}",
                self.expr(&args[0])?
            ),
            ("norm", Ty::F64) => format!(
                "{{let a={v};bulk::dot(&a[..],&a[..]).unwrap_or_else(|m|trap({at},\"SHK-R007\",m)).sqrt()}}"
            ),
            _ => return None,
        })
    }

    /// Whether `e` reads an array or string local at its last use, which
    /// moves the value (ADR 0105).
    fn moved(&self, e: &Expr) -> bool {
        matches!(&e.kind, ExprKind::Var(n) if self.checked.globals.moves.contains(&n.span))
            && matches!(
                self.checked.type_at(e.span),
                Some(Ty::Array(_) | Ty::String)
            )
    }

    /// A receiver evaluated before its arguments. Its last use follows
    /// arguments that cannot assign (ADR 0105), so it is shared, not moved.
    fn receiver(&self, e: &Expr) -> Option<String> {
        match &e.kind {
            ExprKind::Var(n) if self.moved(e) => Some(format!("{}.clone()", local(&n.text))),
            _ => self.expr(e),
        }
    }

    /// `xs.push(x)` or `xs.concat(ys)`: the receiver's storage is reused
    /// when it is uniquely owned, as after a move (ADR 0105). A moved
    /// variable receiver is read after the argument, as in the interpreter.
    fn grow(&self, receiver: &Expr, arg: &Expr, update: &str) -> Option<String> {
        let (base, x) = (self.expr(receiver)?, self.expr(arg)?);
        Some(
            if crate::uniqueness::late_receiver(receiver, std::slice::from_ref(arg))
                && self.moved(receiver)
            {
                format!("{{let x={x};let mut out={base};Rc::make_mut(&mut out).{update};out}}")
            } else {
                format!("{{let mut out={base};let x={x};Rc::make_mut(&mut out).{update};out}}")
            },
        )
    }

    // A range immediately mapped and collected has a single traversal.
    // Materialize directly into Vec<T>, preserving callback order and
    // avoiding an exact-size reservation on an untrusted integer range.
    fn collect(&self, e: &Expr, rust: &str, at: &str) -> Option<String> {
        use ExprKind::*;
        let Method(range, name, callbacks) = &e.kind else {
            return None;
        };
        let [callback] = callbacks.as_slice() else {
            return None;
        };
        let Closure(c) = &callback.kind else {
            return None;
        };
        let [(param, _)] = c.params.as_slice() else {
            return None;
        };
        let Binary(op, lo, hi) = &range.kind else {
            return None;
        };
        if name.text != "map" || !c.effects.is_empty() {
            return None;
        }
        let op = match op.as_str() {
            "..<" => "..",
            "..=" => "..=",
            _ => return None,
        };
        self.loops.set(true);
        let (lo, hi, body) = (self.expr(lo)?, self.expr(hi)?, self.expr(&c.body)?);
        Some(format!(
            "{{let mut items=Vec::new();for {} in ({lo}){op}({hi}){{let d=d+1;enter(d,{at});items.push({body});}}let items:{rust}=Rc::new(items);items}}",
            local(&param.text)
        ))
    }

    /// `format` with a literal template whose fields are `{}` or a precision
    /// (`{:.6f}`, `{:.3e}`): the runtime's basics::format, unrolled. Widths
    /// and other forms keep the full runtime.
    fn format(&self, args: &[Expr], at: &str) -> Option<String> {
        let (template, values) = args.split_first()?;
        let ExprKind::Lit(Literal::String(template)) = &template.kind else {
            return None;
        };
        // Shiki evaluates every argument before it begins rendering fields.
        let mut code = String::from("{");
        for (i, value) in values.iter().enumerate() {
            write!(code, "let arg{i}={};", self.expr(value)?).unwrap();
        }
        code.push_str("let mut s=String::new();");
        let mut rest = template.as_str();
        let mut values = values.iter().enumerate();
        while let Some(index) = rest.find(['{', '}']) {
            write!(code, "append(&mut s,{:?},{at});", &rest[..index]).unwrap();
            rest = &rest[index..];
            if rest.starts_with("{{") || rest.starts_with("}}") {
                write!(code, "append(&mut s,{:?},{at});", &rest[..1]).unwrap();
                rest = &rest[2..];
                continue;
            }
            let (item, next) = rest.strip_prefix('{')?.split_once('}')?;
            rest = next;
            let (i, value) = values.next()?;
            let ty = self.checked.type_at(value.span)?;
            let value = format!("arg{i}");
            if item.is_empty() {
                if !matches!(ty, Ty::Int | Ty::F64 | Ty::Bool | Ty::Char | Ty::String) {
                    return None;
                }
                write!(code, "append(&mut s,&{value}.to_string(),{at});").unwrap();
                continue;
            }
            let spec = item.strip_prefix(":.")?;
            let (digits, mode) = match spec.as_bytes().last()? {
                b'f' | b'e' | b'E' => (&spec[..spec.len() - 1], spec.as_bytes()[spec.len() - 1]),
                _ => (spec, b'f'),
            };
            let n: usize = digits.parse().ok()?;
            if ty != &Ty::F64 || n > 18 || !digits.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            write!(code, "append(&mut s,&fixed({value},{n},{mode},{at}),{at});").unwrap();
        }
        if values.next().is_some() {
            return None;
        }
        write!(code, "append(&mut s,{rest:?},{at});s}}").unwrap();
        Some(code)
    }

    fn stmt(&self, stmt: &Statement) -> Option<String> {
        let code = self.statement(stmt);
        if code.is_none() {
            let (span, what) = match stmt {
                Statement::Bind(p, _, _) => (p.span, "this destructuring pattern"),
                Statement::Assign(name, path, ..) if Place::element(path).is_none() => {
                    (name.span, "a field or nested element assignment")
                }
                Statement::Let { name, .. } | Statement::Assign(name, ..) => {
                    (name.span, "this binding")
                }
                Statement::Assert(e) | Statement::Discard(e) => (e.span, "this statement"),
            };
            return self.miss(span, what);
        }
        code
    }

    fn statement(&self, stmt: &Statement) -> Option<String> {
        Some(match stmt {
            // `let (a, b) = pair` binds each element; nested or literal
            // patterns keep the full runtime.
            Statement::Bind(pattern, _, value) => {
                let PatKind::Variant(name, fields) = &pattern.kind else {
                    return None;
                };
                if name.text != TUPLE {
                    return None;
                }
                let names = fields
                    .iter()
                    .map(|p| match &p.kind {
                        PatKind::Bind(n) if n.text != "_" => {
                            Some(format!("mut {}", local(&n.text)))
                        }
                        PatKind::Bind(_) | PatKind::Wild => Some("_".into()),
                        _ => None,
                    })
                    .collect::<Option<Vec<_>>>()?;
                format!("let ({},)={};", names.join(","), self.expr(value)?)
            }
            Statement::Let { name, value, .. } if name.text == "_" => {
                format!("let _={};", self.expr(value)?)
            }
            Statement::Let { name, value, .. } => {
                let code = format!("let mut {}={};", local(&name.text), self.expr(value)?);
                if matches!(self.checked.type_at(value.span), Some(Ty::Function(..))) {
                    // A local closure must not hide a function of the same name.
                    if self.functions.contains_key(name.text.as_str()) {
                        return None;
                    }
                    self.callables.borrow_mut().push(name.text.clone());
                } else if self.is_callable(&name.text) {
                    // A later value of another type would hide the closure.
                    return None;
                }
                code
            }
            Statement::Discard(e) => format!("let _={};", self.expr(e)?),
            Statement::Assert(e) if self.checked.ghost_clause(e) => String::new(),
            // Failed comparisons show both operands, rendered as println does.
            Statement::Assert(
                e @ Expr {
                    kind: ExprKind::Binary(op, l, r),
                    ..
                },
            ) if crate::value::is_comparison(op) => {
                let shown = |ty: &Ty| match ty {
                    Ty::Array(item) => scalar(item).is_some(),
                    _ => scalar(ty).is_some(),
                };
                if !shown(self.checked.type_at(l.span)?) {
                    return self.miss(e.span, "an assertion comparing compound values");
                }
                let test = binary(&Ty::Bool, op, "lhs", "rhs", e.span)?;
                format!(
                    "{{let lhs={};let rhs={};if !({test}){{trap({},\"SHK-R003\",assertion({op:?},&lhs,&rhs))}}}}",
                    self.expr(l)?,
                    self.expr(r)?,
                    location(e.span)
                )
            }
            Statement::Assert(e) => format!(
                "if !({}){{trap({},\"SHK-R003\",\"assertion failed\")}}",
                self.expr(e)?,
                location(e.span)
            ),
            // Each Rust closure has its own type: a closure is never reassigned.
            Statement::Assign(_, _, _, rhs)
                if matches!(self.checked.type_at(rhs.span), Some(Ty::Function(..))) =>
            {
                return None;
            }
            Statement::Assign(n, path, op, rhs) => {
                // Evaluate and check the index before the RHS. A rebind in
                // the RHS can change the length, so recheck before writing.
                // Records and nested arrays are outside the direct subset.
                let index = Place::element(path)?;
                let id = local(&n.text);
                if index.is_none() && op == "=" {
                    if let Some(kind) = crate::eval::self_mutate(n, rhs) {
                        let ty = self.checked.type_at(rhs.span)?;
                        match (kind, ty) {
                            (crate::eval::SelfMut::StringAdd(arg), Ty::String) => {
                                return Some(format!(
                                    "{{let arg={};{id}.push_str(&arg);}}",
                                    self.expr(arg)?
                                ));
                            }
                            (crate::eval::SelfMut::Method("push", args), Ty::Array(_)) => {
                                return Some(format!(
                                    "{{let arg={};Rc::make_mut(&mut {id}).push(arg);}}",
                                    self.expr(&args[0])?
                                ));
                            }
                            (
                                crate::eval::SelfMut::Method("concat" | "extend", args),
                                Ty::Array(_),
                            ) => {
                                return Some(format!(
                                    "{{let arg={};Rc::make_mut(&mut {id}).extend_from_slice(&arg);}}",
                                    self.expr(&args[0])?
                                ));
                            }
                            _ => {}
                        }
                    }
                    return Some(format!("{id}={};", self.expr(rhs)?));
                }
                let (before, after) = if let Some(i) = index {
                    let at = location(i.span);
                    // A disjoint RHS lets one checked mutable borrow serve
                    // both the old value and the store. Otherwise keep the
                    // old value and revalidate after possible rebinding.
                    if pure_except(rhs, Some(&n.text)) {
                        let next = if op == "=" {
                            "rhs".to_owned()
                        } else {
                            binary(
                                self.checked.type_at(rhs.span)?,
                                &op[..1],
                                "old",
                                "rhs",
                                n.span,
                            )?
                        };
                        let old = if op == "=" {
                            ""
                        } else {
                            "let old=slot.clone();"
                        };
                        return Some(format!(
                            "{{let i={};let slot=cell(&mut {id},i,{at});{old}let rhs={};*slot={next};}}",
                            self.expr(i)?,
                            self.expr(rhs)?
                        ));
                    }
                    (
                        format!("let i={};let old=read(&{id},i,{at});", self.expr(i)?),
                        format!(
                            "let j=offset(i,{id}.len(),{at}); Rc::make_mut(&mut {id})[j]=next;"
                        ),
                    )
                } else {
                    (format!("let old={id}.clone();"), format!("{id}=next;"))
                };
                let next = if op == "=" {
                    "rhs".into()
                } else if let Some(target) = self.checked.type_at(n.span)
                    && index.is_none()
                    && element(target).is_some()
                {
                    let rhs_ty = self.checked.type_at(rhs.span)?;
                    elementwise(target, rhs_ty, &op[..1], "old", "rhs", n.span)?
                } else {
                    binary(
                        self.checked.type_at(rhs.span)?,
                        &op[..1],
                        "old",
                        "rhs",
                        n.span,
                    )?
                };
                format!(
                    "{{{before}let rhs={};let next={next};{after}}}",
                    self.expr(rhs)?
                )
            }
        })
    }
}

/// Bulk `Array[F64]` methods and `Array[Bool].select` (ADR 0090).
fn is_bulk(receiver: &Ty, name: &str) -> bool {
    match receiver {
        Ty::Array(item) if **item == Ty::F64 => matches!(
            name,
            "add"
                | "sub"
                | "mul"
                | "div"
                | "scale"
                | "add_scaled"
                | "shift"
                | "shift2d"
                | "roll2d"
                | "stencil2d"
        ),
        Ty::Array(item) => **item == Ty::Bool && name == "select",
        _ => false,
    }
}

fn pure_except(e: &Expr, except: Option<&str>) -> bool {
    stacker::maybe_grow(512 * 1024, 2 * 1024 * 1024, || is_pure(e, except))
}

fn is_pure(e: &Expr, except: Option<&str>) -> bool {
    use ExprKind::*;
    match &e.kind {
        Lit(_) => true,
        Var(n) => Some(n.text.as_str()) != except,
        Binary(_, a, b) | Index(a, b) => pure_except(a, except) && pure_except(b, except),
        Unary(_, x) => pure_except(x, except),
        Method(x, n, args)
            if args.is_empty()
                && matches!(
                    n.text.as_str(),
                    "abs"
                        | "len"
                        | "is_empty"
                        | "to_f64"
                        | "to_string"
                        | "round"
                        | "floor"
                        | "ceil"
                        | "trunc"
                        | "sqrt"
                        | "sin"
                        | "cos"
                        | "exp"
                        | "ln"
                        | "is_finite"
                ) =>
        {
            pure_except(x, except)
        }
        _ => false,
    }
}

fn plain(spec: &LoopSpec) -> bool {
    spec.form == LoopForm::Ordinary && spec.decreases.is_none() && spec.invariants.is_empty()
}

fn binary(ty: &Ty, op: &str, a: &str, b: &str, span: Span) -> Option<String> {
    let at = location(span);
    if ty == &Ty::Int {
        if matches!(op, "&" | "|" | "^") {
            return Some(format!("(({a}) {op} ({b}))"));
        }
        let checked = match op {
            "+" => "checked_add",
            "-" => "checked_sub",
            "*" => "checked_mul",
            "/" => "checked_div",
            "%" => "checked_rem",
            _ => return None,
        };
        let zero = if matches!(op, "/" | "%") {
            format!("if b==0{{trap({at},\"SHK-R002\",\"division by zero\")}}")
        } else {
            String::new()
        };
        return Some(format!(
            "{{let a={a};let b={b};{zero}integer(a.{checked}(b),{at})}}"
        ));
    }
    match (ty, op) {
        (Ty::String, "+") => Some(format!("(({a}) + &({b}))")),
        (Ty::Bool, "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||")
        | (Ty::F64, "+" | "-" | "*" | "/" | "%") => Some(format!("(({a}) {op} ({b}))")),
        _ => None,
    }
}

/// The element of an array or a vector, whose operators apply element by
/// element (ADR 0107).
fn element(ty: &Ty) -> Option<&Ty> {
    match ty {
        Ty::Array(item) => Some(item),
        Ty::Sized(item, dims) if dims.len() == 1 => Some(item),
        _ => None,
    }
}

/// `a op b` with an array or vector operand (ADR 0107): F64 elements use the
/// interpreter's bulk kernels, Int elements the checked scalar operators in
/// order. Lengths that differ trap as in the interpreter.
fn elementwise(l: &Ty, r: &Ty, op: &str, a: &str, b: &str, span: Span) -> Option<String> {
    let at = location(span);
    let ordering = matches!(op, "<" | "<=" | ">" | ">=");
    let (x, y) = (element(l), element(r));
    let item = x.or(y)?;
    // Both operands share the element type, or one is a scalar of it.
    if x.is_some_and(|t| t != item) || y.is_some_and(|t| t != item) {
        return None;
    }
    if x.is_none() && l != item || y.is_none() && r != item {
        return None;
    }
    let head = format!("{{let a={a};let b={b};");
    if *item == Ty::F64 {
        let f = if ordering {
            format!("bulk::ordering({op:?})")
        } else {
            format!("bulk::arithmetic({op:?})")
        };
        return Some(match (x, y) {
            (Some(_), Some(_)) => {
                format!("{head}bulk_ok(bulk::pairwise(&a[..],&b[..],{f},|x|x),{at})}}")
            }
            (Some(_), None) => format!("{head}Rc::new(bulk::broadcast(&a[..],b,false,{f},|x|x))}}"),
            _ => format!("{head}Rc::new(bulk::broadcast(&b[..],a,true,{f},|x|x))}}"),
        });
    }
    if *item != Ty::Int {
        return None;
    }
    let f = if ordering {
        format!("(x {op} y)")
    } else {
        binary(&Ty::Int, op, "x", "y", span)?
    };
    Some(match (x, y) {
        (Some(_), Some(_)) => format!(
            "{head}if a.len()!=b.len(){{trap({at},\"SHK-R007\",format_args!(\"array lengths differ: {{}} and {{}}\",a.len(),b.len()))}}Rc::new(a.iter().zip(b.iter()).map(|(&x,&y)|{f}).collect::<Vec<_>>())}}"
        ),
        (Some(_), None) => {
            format!("{head}Rc::new(a.iter().map(|&x|{{let y=b;{f}}}).collect::<Vec<_>>())}}")
        }
        _ => format!("{head}Rc::new(b.iter().map(|&y|{{let x=a;{f}}}).collect::<Vec<_>>())}}"),
    })
}

/// A short description of an expression the direct subset rejected.
fn describe(checked: &Checked<'_>, e: &Expr) -> String {
    use ExprKind::*;
    let ty = checked.type_at(e.span);
    if let Some(ty) = ty
        && repr(ty).is_none()
    {
        return format!("a value of type {ty}");
    }
    match &e.kind {
        Call(n, _) => format!("the call to '{}'", n.text),
        Method(base, n, _) => match checked.type_at(base.span) {
            Some(ty) => format!("the method '{}' on {ty}", n.text),
            None => format!("the method '{}'", n.text),
        },
        For(_, _, spec, _) | While(_, spec, _) if !plain(spec) => {
            "a loop with invariants or a decreases clause".into()
        }
        For(..) => "a for loop that is not over a range".into(),
        Closure(_) => "a closure that is not bound with let or passed to a function".into(),
        Match(..) => "match".into(),
        Try(_) => "the ? operator".into(),
        Return(_) | Break(..) | Continue(_) => "early exit (return, break, continue)".into(),
        Field(..) => "field access".into(),
        Struct(..) | Validated(..) | Update(..) => "a struct value".into(),
        Unary(op, _) if op == "defer" => "defer".into(),
        Unary(op, _) => format!("the operator '{op}'"),
        Binary(op, _, _) => format!("the operator '{op}'"),
        Apply(..) => "a call through a function value".into(),
        _ => "this expression".into(),
    }
}

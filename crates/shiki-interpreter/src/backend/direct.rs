//! Whole-program lowering for monomorphic scalars and flat arrays. A failed
//! match anywhere discards the partial unit and selects the full runtime.
//! Operate only on the checked AST, never on snippets of source or host code.
use super::*;
use crate::Ty;
use std::{cell::Cell, collections::HashMap};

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
        _ => Some(scalar(ty)?.into()),
    }
}

fn location(s: Span) -> String {
    format!("\"{}:{}:{}\"", s.file, s.start, s.end)
}

struct Direct<'a> {
    checked: &'a Checked<'a>,
    functions: HashMap<&'a str, usize>,
    loops: Cell<bool>,
}

pub(super) fn lower(checked: &Checked<'_>, entry: &str) -> Option<(String, bool)> {
    let program = checked.program;
    if !checked.runtime.is_empty() || !program.impls.is_empty() {
        return None;
    }
    let direct = Direct {
        checked,
        loops: Cell::new(false),
        functions: program
            .functions
            .iter()
            .enumerate()
            .map(|(i, f)| (f.name.text.as_str(), i))
            .collect(),
    };
    let mut code = String::from(include_str!("direct.rs.in"));
    for (i, f) in program.functions.iter().enumerate() {
        if !f.generics.is_empty()
            || !f.requires.is_empty()
            || !f.ensures.is_empty()
            || f.decreases.is_some()
        {
            return None;
        }
        let sig = &checked.globals.functions[&f.name.text];
        write!(code, "fn f{i}(d:usize").unwrap();
        for ((n, _), ty) in f.params.iter().zip(&sig.params) {
            let id = if n.text == "_" {
                "_".into()
            } else {
                local(&n.text)
            };
            write!(code, ",{id}:{}", repr(ty)?).unwrap();
        }
        writeln!(
            code,
            ")->{}{{enter(d,{}); {} }}",
            repr(&sig.result)?,
            location(f.name.span),
            direct.expr(&f.body)?
        )
        .unwrap();
    }
    writeln!(code, "#[unsafe(no_mangle)] pub extern \"C\" fn shiki_abi_version()->u32{{{}}}\nfn main(){{f{}(0);}}",
        crate::ABI_VERSION, direct.functions[entry]).unwrap();
    Some((code, direct.loops.get()))
}

impl Direct<'_> {
    fn expr(&self, e: &Expr) -> Option<String> {
        stacker::maybe_grow(512 * 1024, 2 * 1024 * 1024, || self.expression(e))
    }

    fn expression(&self, e: &Expr) -> Option<String> {
        use ExprKind::*;
        let ty = self.checked.type_at(e.span)?;
        let rust = repr(ty)?;
        let at = location(e.span);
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
                _ => format!("{}.clone()", local(&n.text)),
            },
            Call(n, a)
                if matches!(n.text.as_str(), "print" | "println")
                    && !self.functions.contains_key(n.text.as_str()) =>
            {
                let arg = self.checked.type_at(a[0].span)?;
                if matches!(arg, Ty::Unit | Ty::Array(_)) {
                    return None;
                }
                format!("emit({}, {}, {at})", self.expr(&a[0])?, n.text == "println")
            }
            Call(n, a) => {
                let mut code = format!("f{}(d+1", self.functions.get(n.text.as_str())?);
                for arg in a {
                    write!(code, ",{}", self.expr(arg)?).unwrap();
                }
                code.push(')');
                code
            }
            Block(stmts, tail) => {
                let mut code = String::from("{\n");
                for stmt in stmts {
                    writeln!(code, "{}", self.stmt(stmt)?).unwrap();
                }
                if let Some(tail) = tail {
                    code.push_str(&self.expr(tail)?);
                }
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
                let Binary(op, a, b) = &items.kind else {
                    return None;
                };
                let range = match op.as_str() {
                    "..<" => "..",
                    "..=" => "..=",
                    _ => return None,
                };
                let name = match &p.kind {
                    PatKind::Bind(n) => local(&n.text),
                    PatKind::Wild => "_".into(),
                    _ => return None,
                };
                format!(
                    "{{for {name} in ({}){range}({}) {{let _={};}}}}",
                    self.expr(a)?,
                    self.expr(b)?,
                    self.expr(body)?
                )
            }
            Unary(op, x) if op == "-" && ty == &Ty::Int => {
                format!("integer(({}).checked_neg(), {at})", self.expr(x)?)
            }
            Unary(op, x) if matches!(op.as_str(), "-" | "!") => {
                format!("({op}({}))", self.expr(x)?)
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
                let base = if let Var(n) = &a.kind
                    && pure_except(i, None)
                {
                    local(&n.text)
                } else {
                    self.expr(a)?
                };
                format!("read(&({base}), {}, {})", self.expr(i)?, location(i.span))
            }
            Method(a, name, args) if args.is_empty() => {
                let receiver = self.checked.type_at(a.span)?;
                match (name.text.as_str(), receiver) {
                    ("collect", Ty::Iterator(_)) => self.collect(a, &rust, &at)?,
                    ("to_f64", Ty::Int) => format!("(({}) as f64)", self.expr(a)?),
                    ("to_string", Ty::Int | Ty::F64 | Ty::Bool | Ty::Char) => {
                        format!("({}).to_string()", self.expr(a)?)
                    }
                    ("abs", Ty::F64) => format!("({}).abs()", self.expr(a)?),
                    ("len", Ty::Array(_)) => {
                        let base = if let Var(n) = &a.kind {
                            local(&n.text)
                        } else {
                            self.expr(a)?
                        };
                        format!("(({base}).len() as i64)")
                    }
                    _ => return None,
                }
            }
            _ => return None,
        })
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

    fn stmt(&self, stmt: &Statement) -> Option<String> {
        Some(match stmt {
            Statement::Let { name, value, .. } if name.text == "_" => {
                format!("let _={};", self.expr(value)?)
            }
            Statement::Let { name, value, .. } => {
                format!("let mut {}={};", local(&name.text), self.expr(value)?)
            }
            Statement::Discard(e) => format!("let _={};", self.expr(e)?),
            Statement::Assert(e) => format!(
                "if !({}){{trap({},\"SHK-R003\",\"assertion failed\")}}",
                self.expr(e)?,
                location(e.span)
            ),
            Statement::Assign(n, index, op, rhs) => {
                // Evaluate and check the index before the RHS. A rebind in
                // the RHS can change the length, so recheck before writing.
                let id = local(&n.text);
                if index.is_none() && op == "=" {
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
            _ => return None,
        })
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
                && matches!(n.text.as_str(), "abs" | "len" | "to_f64" | "to_string") =>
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

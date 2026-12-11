use crate::{
    Checked,
    types::{Globals, tag},
    value::Value,
};
use shiki_syntax::*;
use std::{
    collections::{BTreeMap, HashMap},
    io::Write,
};

type Scope = HashMap<String, Value>;
type Env = Vec<Scope>;
type Eval = Result<Value, Exit>;
const UNIT: Value = Value::Lit(Literal::Unit);

enum Exit {
    Return(Value),
    Trap(Diagnostic),
}

impl From<Diagnostic> for Exit {
    fn from(error: Diagnostic) -> Self {
        Self::Trap(error)
    }
}

impl Checked<'_> {
    pub fn run(&self, out: &mut dyn Write) -> Fallible<()> {
        let sig =
            self.globals.functions.get("main").ok_or_else(|| {
                Diagnostic::new("SHK-N001", Span::default(), "missing main function")
            })?;
        if !sig.params.is_empty() {
            return Err(Diagnostic::new(
                "SHK-T002",
                sig.function.name.span,
                "main must take no arguments",
            ));
        }
        Vm {
            globals: &self.globals,
            out,
            depth: 0,
        }
        .invoke(sig.function, vec![])?;
        Ok(())
    }

    pub fn tests(&self, out: &mut dyn Write) -> Fallible<usize> {
        let mut count = 0;
        for f in self.program.functions.iter().filter(|f| f.test) {
            Vm {
                globals: &self.globals,
                out,
                depth: 0,
            }
            .invoke(f, vec![])?;
            count += 1;
        }
        Ok(count)
    }
}

struct Vm<'a> {
    globals: &'a Globals<'a>,
    out: &'a mut dyn Write,
    depth: usize,
}

impl Vm<'_> {
    fn invoke(&mut self, f: &Function, args: Vec<Value>) -> Fallible<Value> {
        if self.depth >= 512 {
            return Err(Diagnostic::new(
                "SHK-R005",
                f.name.span,
                "call depth limit exceeded",
            ));
        }
        self.depth += 1;
        let params = f
            .params
            .iter()
            .map(|(n, _)| n.text.clone())
            .zip(args)
            .collect();
        let mut env = vec![params];
        self.contract(&f.requires, &mut env, "precondition")?;
        let value = match self.expr(&f.body, &mut env) {
            Ok(v) | Err(Exit::Return(v)) => v,
            Err(Exit::Trap(e)) => return Err(e),
        };
        // Early exits bypass block cleanup. Postconditions see only parameters and result.
        env.truncate(1);
        env[0].insert("result".into(), value.clone());
        self.contract(&f.ensures, &mut env, "postcondition")?;
        self.depth -= 1;
        Ok(value)
    }

    fn contract(&mut self, clauses: &[Expr], env: &mut Env, kind: &str) -> Fallible<()> {
        for clause in clauses {
            match self.expr(clause, env) {
                Ok(v) if v.truth() => {}
                Err(Exit::Trap(e)) => return Err(e),
                _ => {
                    return Err(Diagnostic::new(
                        "SHK-R004",
                        clause.span,
                        format!("{kind} failed"),
                    ));
                }
            }
        }
        Ok(())
    }

    fn block(&mut self, stmts: &[Statement], tail: Option<&Expr>, env: &mut Env) -> Eval {
        env.push(Scope::new());
        for stmt in stmts {
            match stmt {
                Statement::Let { name, value, .. } => {
                    let v = self.expr(value, env)?;
                    if name.text != "_" {
                        env.last_mut().unwrap().insert(name.text.clone(), v);
                    }
                }
                Statement::Assign(name, op, value) => {
                    let old = lookup(env, name).clone();
                    let rhs = self.expr(value, env)?;
                    *lookup(env, name) = if op == "=" {
                        rhs
                    } else {
                        old.binary(&op[..1], rhs, name.span)?
                    };
                }
                Statement::Assert(test) => {
                    if !self.expr(test, env)?.truth() {
                        return Err(
                            Diagnostic::new("SHK-R003", test.span, "assertion failed").into()
                        );
                    }
                }
                Statement::Discard(e) => {
                    self.expr(e, env)?;
                }
            }
        }
        let value = if let Some(t) = tail {
            self.expr(t, env)?
        } else {
            UNIT
        };
        env.pop();
        Ok(value)
    }

    fn expr(&mut self, expr: &Expr, env: &mut Env) -> Eval {
        stacker::maybe_grow(1024 * 1024, 2 * 1024 * 1024, || self.eval(expr, env))
    }

    fn eval(&mut self, expr: &Expr, env: &mut Env) -> Eval {
        use ExprKind::*;
        let span = expr.span;
        Ok(match &expr.kind {
            Lit(l) => Value::Lit(l.clone()),
            Var(n) => {
                if let Some(v) = env.iter().rev().find_map(|s| s.get(&n.text)) {
                    v.clone()
                } else {
                    match n.text.as_str() {
                        "Int.MIN" | "I64.MIN" => Value::Lit(Literal::Int(i64::MIN)),
                        "Int.MAX" | "I64.MAX" => Value::Lit(Literal::Int(i64::MAX)),
                        _ => Value::variant(tag(&n.text), vec![], span)?,
                    }
                }
            }
            Call(n, args) => {
                let args = args
                    .iter()
                    .map(|arg| self.expr(arg, env))
                    .collect::<Result<Vec<_>, _>>()?;
                match n.text.as_str() {
                    "print" | "println" => {
                        let end = if n.text == "println" { "\n" } else { "" };
                        write!(self.out, "{}{end}", args[0])
                            .map_err(|e| Diagnostic::new("SHK-R006", span, e.to_string()))?;
                        UNIT
                    }
                    name => {
                        if let Some(sig) = self.globals.functions.get(name) {
                            self.invoke(sig.function, args)?
                        } else {
                            Value::variant(tag(name), args, span)?
                        }
                    }
                }
            }
            Struct(name, fields) => {
                let mut values = BTreeMap::new();
                for (n, e) in fields {
                    values.insert(n.text.clone(), self.expr(e, env)?);
                }
                Value::record(&name.text, values, span)?
            }
            Field(base, n) => {
                let Value::Record(_, fields, _) = self.expr(base, env)? else {
                    unreachable!("checked field")
                };
                fields[&n.text].clone()
            }
            Unary(op, v) => self.expr(v, env)?.unary(op, span)?,
            Binary(op, l, r) => {
                let left = self.expr(l, env)?;
                match op.as_str() {
                    "&&" if !left.truth() => left,
                    "||" if left.truth() => left,
                    "&&" | "||" => self.expr(r, env)?,
                    _ => left.binary(op, self.expr(r, env)?, span)?,
                }
            }
            Block(stmts, tail) => self.block(stmts, tail.as_deref(), env)?,
            If(cond, yes, no) => {
                if self.expr(cond, env)?.truth() {
                    self.expr(yes, env)?
                } else if let Some(no) = no {
                    self.expr(no, env)?
                } else {
                    UNIT
                }
            }
            While(cond, body) => {
                while self.expr(cond, env)?.truth() {
                    self.expr(body, env)?;
                }
                UNIT
            }
            Match(value, arms) => {
                let v = self.expr(value, env)?;
                for arm in arms {
                    let mut bindings = Scope::new();
                    if !matches_pattern(&arm.pattern, &v, &mut bindings) {
                        continue;
                    }
                    env.push(bindings);
                    if let Some(guard) = &arm.guard
                        && !self.expr(guard, env)?.truth()
                    {
                        env.pop();
                        continue;
                    }
                    let result = self.expr(&arm.body, env);
                    env.pop();
                    return result;
                }
                unreachable!("checked exhaustive match")
            }
            Try(value) => {
                let v = self.expr(value, env)?;
                let Value::Variant(name, fields, _) = &v else {
                    unreachable!("checked '?'")
                };
                if matches!(name.as_str(), "None" | "Err") {
                    return Err(Exit::Return(v));
                }
                fields[0].clone()
            }
            Return(v) => {
                let result = if let Some(v) = v {
                    self.expr(v, env)?
                } else {
                    UNIT
                };
                return Err(Exit::Return(result));
            }
        })
    }
}

fn lookup<'a>(env: &'a mut Env, name: &Name) -> &'a mut Value {
    env.iter_mut()
        .rev()
        .find_map(|s| s.get_mut(&name.text))
        .expect("resolved assignment")
}

fn matches_pattern(p: &Pattern, v: &Value, scope: &mut Scope) -> bool {
    match (&p.kind, v) {
        (PatKind::Wild, _) => true,
        (PatKind::Bind(n), _) => {
            scope.insert(n.text.clone(), v.clone());
            true
        }
        (PatKind::Lit(l), Value::Lit(other)) => l == other,
        (PatKind::Variant(n, patterns), Value::Variant(name, values, _)) => {
            tag(&n.text) == name
                && patterns
                    .iter()
                    .zip(values.iter())
                    .all(|(p, v)| matches_pattern(p, v, scope))
        }
        _ => false,
    }
}

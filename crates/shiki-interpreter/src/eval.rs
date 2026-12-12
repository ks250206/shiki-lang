use crate::{
    Checked,
    types::{Globals, tag},
    value::{Key, Pipeline, Source, Stage, Value},
};
use shiki_syntax::*;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::Write,
    rc::Rc,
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
        let sig = self
            .globals
            .functions
            .get("main")
            .or_else(|| self.globals.functions.get("@::main"))
            .ok_or_else(|| Diagnostic::new("SHK-N001", Span::default(), "missing main function"))?;
        if !sig.params.is_empty() {
            return Err(Diagnostic::new(
                "SHK-T002",
                sig.function.name.span,
                "main must take no arguments",
            ));
        }
        Vm {
            globals: &self.globals,
            captures: &self.captures,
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
                captures: &self.captures,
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
    captures: &'a HashMap<Span, HashSet<String>>,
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

    fn apply(&mut self, fun: &Value, args: Vec<Value>, span: Span) -> Eval {
        match fun {
            Value::NamedFn(name) => Ok(self.invoke(self.globals.functions[name].function, args)?),
            Value::Closure(c, captures, _) => {
                if self.depth >= 512 {
                    return Err(
                        Diagnostic::new("SHK-R005", span, "call depth limit exceeded").into(),
                    );
                }
                self.depth += 1;
                let params = c
                    .params
                    .iter()
                    .map(|(n, _)| n.text.clone())
                    .zip(args)
                    .collect();
                let mut env = vec![(**captures).clone(), params];
                let result = self.expr(&c.body, &mut env);
                self.depth -= 1;
                match result {
                    Err(Exit::Return(v)) => Ok(v),
                    other => other,
                }
            }
            _ => unreachable!("checked function"),
        }
    }

    // Each traversal owns its counters. Stop before pulling another element
    // as soon as any take stage has consumed its quota, even before a filter.
    fn traverse(
        &mut self,
        pipeline: &Pipeline,
        span: Span,
        mut consume: impl FnMut(&mut Self, Value) -> Result<(), Exit>,
    ) -> Result<(), Exit> {
        let mut stages = pipeline.stages.clone();
        'items: for mut v in pipeline.source.iter() {
            if stages.iter().any(|s| matches!(s, Stage::Take(0))) {
                break;
            }
            for stage in &mut stages {
                match stage {
                    Stage::Map(f) => v = self.apply(f, vec![v], span)?,
                    Stage::Filter(f) => {
                        if !self.apply(f, vec![v.clone()], span)?.truth() {
                            continue 'items;
                        }
                    }
                    Stage::Take(n) => *n -= 1,
                }
            }
            consume(self, v)?;
        }
        Ok(())
    }

    fn method(&mut self, base: Value, name: &Name, mut args: Vec<Value>, span: Span) -> Eval {
        let op = name.text.as_str();
        let owner = match &base {
            Value::Record(name, ..) => Some(name.as_str()),
            Value::Variant(tag, ..) => self.globals.variant_owner(tag),
            _ => None,
        };
        if let Some(sig) = owner
            .and_then(|n| self.globals.methods.get(n))
            .and_then(|m| m.get(op))
        {
            args.insert(0, base);
            return Ok(self.invoke(sig.function, args)?);
        }
        Ok(match (&base, op) {
            (Value::Record(_, fields, _), _) => self.apply(&fields[op], args, span)?,
            (Value::Array(xs, _), "len") => Value::Lit(Literal::Int(xs.len() as i64)),
            (Value::Array(xs, _), "get") => {
                let index = usize::try_from(args[0].integer()).ok();
                if let Some(v) = index.and_then(|i| xs.get(i)) {
                    Value::variant("Some", vec![v.clone()], span)?
                } else {
                    Value::variant("None", vec![], span)?
                }
            }
            (Value::Map(m, _), "len") => Value::Lit(Literal::Int(m.len() as i64)),
            (Value::Set(s), "len") => Value::Lit(Literal::Int(s.len() as i64)),
            (Value::Map(m, _), "contains_key") => {
                Value::Lit(Literal::Bool(m.contains_key(&Key::from_value(&args[0]))))
            }
            (Value::Map(m, _), "get") => match m.get(&Key::from_value(&args[0])) {
                Some(v) => Value::variant("Some", vec![v.clone()], span)?,
                None => Value::variant("None", vec![], span)?,
            },
            (Value::Map(..), "insert" | "remove") => {
                let Value::Map(mut map, _) = base else {
                    unreachable!()
                };
                let key = Key::from_value(&args[0]);
                if op == "insert" {
                    Rc::make_mut(&mut map).insert(key, args.pop().unwrap());
                } else {
                    Rc::make_mut(&mut map).remove(&key);
                }
                let depth = Value::depth(map.values(), span)?;
                Value::Map(map, depth)
            }
            (Value::Set(s), "contains") => {
                Value::Lit(Literal::Bool(s.contains(&Key::from_value(&args[0]))))
            }
            (Value::Set(_), "insert" | "remove") => {
                let Value::Set(mut set) = base else {
                    unreachable!()
                };
                let key = Key::from_value(&args[0]);
                if op == "insert" {
                    Rc::make_mut(&mut set).insert(key);
                } else {
                    Rc::make_mut(&mut set).remove(&key);
                }
                Value::Set(set)
            }
            (Value::Map(m, d), "values") => {
                Value::Iterator(Source::Values(m.clone()).pipeline(), *d)
            }
            (Value::Array(..) | Value::Set(_), "iter") | (Value::Map(..), "keys") => {
                let (p, d) = base.pipeline();
                Value::Iterator(p, d)
            }
            (Value::Iterator(p, _), "collect") => {
                let mut output = vec![];
                self.traverse(p, span, |_, v| {
                    output.push(v);
                    Ok(())
                })?;
                Value::array(output, span)?
            }
            (Value::Iterator(p, _), "fold") => {
                let f = args.pop().unwrap();
                let mut acc = args.pop().unwrap();
                self.traverse(p, span, |vm, v| {
                    acc = vm.apply(&f, vec![std::mem::replace(&mut acc, UNIT), v], span)?;
                    Ok(())
                })?;
                acc
            }
            (Value::Iterator(p, _), _) => {
                let depth = Value::depth(std::iter::once(&base).chain(args.iter()), span)?;
                let arg = args.pop().unwrap();
                let stage = match op {
                    "map" => Stage::Map(arg),
                    "filter" => Stage::Filter(arg),
                    "take" => Stage::Take(
                        usize::try_from(arg.integer())
                            .map_err(|_| Diagnostic::new("SHK-R007", span, "invalid take count"))?,
                    ),
                    _ => unreachable!("checked method"),
                };
                let mut next = (**p).clone();
                next.stages.push(stage);
                Value::Iterator(Rc::new(next), depth)
            }
            _ => unreachable!("checked receiver"),
        })
    }

    fn block(&mut self, stmts: &[Statement], tail: Option<&Expr>, env: &mut Env) -> Eval {
        env.push(Scope::new());
        self.statements(stmts, env)?;
        let value = if let Some(t) = tail {
            self.expr(t, env)?
        } else {
            UNIT
        };
        env.pop();
        Ok(value)
    }

    fn statements(&mut self, stmts: &[Statement], env: &mut Env) -> Result<(), Exit> {
        for stmt in stmts {
            match stmt {
                Statement::Let { name, value, .. } => {
                    let v = self.expr(value, env)?;
                    if name.text != "_" {
                        env.last_mut().unwrap().insert(name.text.clone(), v);
                    }
                }
                Statement::Assign(name, index, op, value) => {
                    let index = if let Some(i) = index {
                        Some((self.expr(i, env)?.integer(), i.span))
                    } else {
                        None
                    };
                    let old = lookup(env, name);
                    let old = if let Some((i, span)) = index {
                        old.at(i, span)?
                    } else {
                        old
                    }
                    .clone();
                    let rhs = self.expr(value, env)?;
                    let new = if op == "=" {
                        rhs
                    } else {
                        old.binary(&op[..1], rhs, name.span)?
                    };
                    let slot = lookup(env, name);
                    if let Some((i, span)) = index {
                        // The RHS may rebind the array to one of a different length.
                        slot.at(i, span)?;
                        let Value::Array(xs, depth) = slot else {
                            unreachable!("checked array")
                        };
                        Rc::make_mut(xs)[i as usize] = new;
                        *depth = Value::depth(xs.iter(), span)?;
                    } else {
                        *slot = new;
                    }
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
        Ok(())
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
                        name if self.globals.functions.contains_key(name) => {
                            Value::NamedFn(name.to_owned())
                        }
                        _ => Value::variant(tag(&n.text), vec![], span)?,
                    }
                }
            }
            Array(items) => {
                let values = items
                    .iter()
                    .map(|e| self.expr(e, env))
                    .collect::<Result<Vec<_>, _>>()?;
                Value::array(values, span)?
            }
            Index(base, i) => {
                let array = self.expr(base, env)?;
                array.at(self.expr(i, env)?.integer(), i.span)?.clone()
            }
            Method(base, name, args) => {
                let receiver = self.expr(base, env)?;
                let args = args
                    .iter()
                    .map(|arg| self.expr(arg, env))
                    .collect::<Result<Vec<_>, _>>()?;
                self.method(receiver, name, args, span)?
            }
            Closure(c) => {
                let mut captured = Scope::new();
                for name in self.captures.get(&span).into_iter().flatten() {
                    let v = env
                        .iter()
                        .rev()
                        .find_map(|scope| scope.get(name))
                        .expect("resolved capture");
                    captured.insert(name.clone(), v.clone());
                }
                let depth = Value::depth(captured.values(), span)?;
                Value::Closure(c.clone(), captured.into(), depth)
            }
            Apply(f, args) => {
                let fun = self.expr(f, env)?;
                let args = args
                    .iter()
                    .map(|arg| self.expr(arg, env))
                    .collect::<Result<Vec<_>, _>>()?;
                self.apply(&fun, args, span)?
            }
            Call(n, args) => {
                let local = env
                    .iter()
                    .rev()
                    .find_map(|scope| scope.get(&n.text))
                    .cloned();
                let args = args
                    .iter()
                    .map(|arg| self.expr(arg, env))
                    .collect::<Result<Vec<_>, _>>()?;
                if let Some(fun) = local {
                    return self.apply(&fun, args, span);
                }
                match n.text.as_str() {
                    "Map.new" => Value::Map(Default::default(), 1),
                    "Set.new" => Value::Set(Default::default()),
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
            For(pattern, items, body) => {
                let (pipeline, _) = self.expr(items, env)?.pipeline();
                self.traverse(&pipeline, span, |vm, item| {
                    let mut bindings = Scope::new();
                    let matched = matches_pattern(pattern, &item, &mut bindings);
                    debug_assert!(matched, "checked irrefutable pattern");
                    env.push(bindings);
                    vm.expr(body, env)?;
                    env.pop();
                    Ok(())
                })?;
                UNIT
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

/// One lexical scope across submissions. Each input keeps its own source ID
/// so that closure capture sites remain stable when more code is appended.
#[derive(Default)]
pub struct Session {
    inputs: Vec<String>,
    scope: Scope,
}

impl Session {
    pub fn submit(
        &mut self,
        input: &str,
        type_only: bool,
        out: &mut dyn Write,
    ) -> Fallible<Option<String>> {
        let mut program = parse("fn session() effects { Console } {}")?;
        program.functions[0].name.text = "@session".into();
        let mut statements = vec![];
        let mut start = 0;
        let mut tail_span = None;
        for (index, text) in self
            .inputs
            .iter()
            .map(String::as_str)
            .chain([input])
            .enumerate()
        {
            let id = index + 1;
            start = statements.len();
            tail_span = None;
            if let Ok(items) = parse_file(text, id) {
                if items.module.is_some() || !items.imports.is_empty() {
                    return Err(Diagnostic::new(
                        "SHK-I002",
                        Span::default(),
                        "module loading is unavailable in the REPL",
                    ));
                }
                program.functions.extend(items.functions);
                program.structs.extend(items.structs);
                program.enums.extend(items.enums);
                program.impls.extend(items.impls);
                program.traits.extend(items.traits);
                continue;
            }
            let mut wrapper = parse_file(&format!("fn session() {{\n{text}\n}}"), id)?;
            let ExprKind::Block(body, tail) = wrapper.functions.remove(0).body.kind else {
                unreachable!()
            };
            statements.extend(body);
            if let Some(expr) = tail {
                tail_span = Some(expr.span);
                statements.push(Statement::Discard(*expr));
            }
        }
        program.functions[0].body.kind = ExprKind::Block(statements, None);
        let checked = crate::check::check_with_layout(&program, crate::types::ModuleLayout::Repl)?;
        if type_only {
            let ty = tail_span.and_then(|s| checked.type_at(s)).ok_or_else(|| {
                Diagnostic::new("SHK-P001", Span::default(), ":type expects an expression")
            })?;
            return Ok(Some(ty.to_string()));
        }
        let ExprKind::Block(stmts, _) = &program.functions[0].body.kind else {
            unreachable!()
        };
        let mut env = vec![self.scope.clone()];
        let mut vm = Vm {
            globals: &checked.globals,
            captures: &checked.captures,
            out,
            depth: 0,
        };
        let eval = (|| -> Eval {
            let new = &stmts[start..];
            if let (Some(_), Some((Statement::Discard(last), rest))) = (tail_span, new.split_last())
            {
                vm.statements(rest, &mut env)?;
                vm.expr(last, &mut env)
            } else {
                vm.statements(new, &mut env)?;
                Ok(UNIT)
            }
        })();
        let result = match eval {
            Ok(v) => v,
            Err(Exit::Trap(d)) => return Err(d),
            Err(Exit::Return(_)) => {
                return Err(Diagnostic::new(
                    "SHK-T005",
                    Span::default(),
                    "return outside a function",
                ));
            }
        };
        // Commit bindings only after all the new statements succeed. Never
        // execute earlier statements again, even when a new definition arrives.
        self.scope = env.remove(0);
        self.inputs.push(input.to_owned());
        Ok((result != UNIT).then(|| result.to_string()))
    }
}

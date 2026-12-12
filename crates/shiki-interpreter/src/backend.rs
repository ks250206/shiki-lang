//! Lower checked Shiki to structured Rust, then use rustc's MIR and LLVM.
//! Only compiler-generated identifiers and escaped literal tokens enter the output.
mod direct;
use crate::{Checked, types::tag};
use shiki_syntax::*;
use std::{collections::HashSet, fmt::Write};

fn local(n: &str) -> String {
    let mut s = String::from("v");
    for b in n.bytes() {
        write!(s, "{b:02x}").unwrap();
    }
    s
}
fn lit(l: &Literal) -> String {
    let value = match l {
        Literal::Unit => "Unit".to_string(),
        Literal::Int(i) => format!("Int({i})"),
        Literal::Fixed(i) => format!("Fixed(Box::new(Fixed::{i:?}))"),
        Literal::Narrow(dt, f) => format!("Narrow(Dtype::{dt:?},f64::from_bits({}))", f.to_bits()),
        Literal::Bool(b) => format!("Bool({b})"),
        Literal::Float(f) => format!("Float(f64::from_bits({}))", f.to_bits()),
        Literal::String(s) => format!("String({s:?}.into())"),
        Literal::Char(c) => format!("Char({c:?})"),
    };
    format!("V::Lit(Literal::{value})")
}
struct Lower<'a> {
    checked: &'a Checked<'a>,
    locals: HashSet<String>,
}

impl Checked<'_> {
    /// Only these closed, compiler-selected runtime features need Cargo.
    pub fn runtime_features(&self) -> Vec<&'static str> {
        // Only modules with external standalone dependencies need Cargo features.
        self.runtime
            .iter()
            .copied()
            .filter(|&name| !matches!(name, "inference" | "random" | "crypto"))
            .collect()
    }

    fn require_sync(&self) -> Fallible<()> {
        if self.runtime.contains("crypto") {
            return Err(Diagnostic::new(
                "SHK-B001",
                Span::default(),
                "std.crypto requires the native interpreter",
            ));
        }
        if let Some(operation) = self.program.operations.first() {
            return Err(Diagnostic::new(
                "SHK-B001",
                operation.name.span,
                "user effects require the interpreter",
            ));
        }
        if let Some(span) = self.generator_or_defer {
            return Err(Diagnostic::new(
                "SHK-B001",
                span,
                "generators and defer require the interpreter",
            ));
        }
        if let Some(f) = self.program.functions.iter().find(|f| f.asynchronous) {
            return Err(Diagnostic::new(
                "SHK-B001",
                f.name.span,
                "async functions require the interpreter",
            ));
        }
        Ok(())
    }

    fn entry(&self) -> Fallible<&str> {
        self.require_sync()?;
        let main = self
            .globals
            .functions
            .get("main")
            .or_else(|| self.globals.functions.get("@::main"))
            .ok_or_else(|| Diagnostic::new("SHK-N001", Span::default(), "missing main function"))?;
        if !main.params.is_empty() {
            return Err(Diagnostic::new(
                "SHK-T002",
                main.function.name.span,
                "main must take no arguments",
            ));
        }
        Ok(&main.function.name.text)
    }

    /// Produce a standalone compilation unit with the versioned runtime ABI.
    pub fn lower(&self) -> Fallible<String> {
        Ok(self.lower_runtime(Some(self.entry()?)))
    }

    /// Use Rust scalars for a closed subset. The entry point and every
    /// function have already passed the same checks as the full backend.
    /// The flag requests LLVM optimization only for direct units with loops.
    pub fn lower_native(&self) -> Fallible<(String, bool)> {
        let name = self.entry()?;
        Ok(direct::lower(self, name).unwrap_or_else(|| (self.lower_runtime(Some(name)), false)))
    }

    /// Standalone library source, with no command entry or process exits.
    /// The caller supplies a trap boundary and checked foreign adapters.
    pub fn lower_library(&self) -> Fallible<String> {
        self.require_sync()?;
        if !self.runtime_features().is_empty() {
            return Err(Diagnostic::new(
                "SHK-B001",
                Span::default(),
                "library exports require a standalone runtime without Cargo features",
            ));
        }
        Ok(self.lower_runtime(None))
    }

    fn lower_runtime(&self, main: Option<&str>) -> String {
        let mut out = String::from(
            "#![allow(unused,unreachable_code,unused_parens,unexpected_cfgs)]\nextern crate self as shiki_syntax;\n",
        );
        out.push_str(include_str!("../../shiki-syntax/src/core_types.rs"));
        for (name, body) in [
            ("value", include_str!("value.rs")),
            ("autodiff", include_str!("autodiff.rs")),
            ("science", include_str!("science.rs")),
            ("graph", include_str!("graph.rs")),
            ("linear", include_str!("linear.rs")),
            ("operations", include_str!("operations.rs")),
        ] {
            writeln!(out, "mod {name} {{\n{body}\n}}").unwrap();
        }
        if !self.globals.codecs.is_empty() {
            writeln!(out, "mod codec {{\n{}\n}}", include_str!("codec.rs")).unwrap();
        }
        if !self.runtime.is_empty() {
            out.push_str("mod standard { mod common {\n");
            out.push_str(include_str!("standard/common.rs"));
            out.push_str("} use common::*;\n");
            for name in &self.runtime {
                let body = match *name {
                    "formats" => include_str!("standard/formats.rs"),
                    "calendar" => include_str!("standard/calendar.rs"),
                    "binary" => include_str!("standard/binary.rs"),
                    "pattern" => include_str!("standard/pattern.rs"),
                    "exact" => include_str!("standard/exact.rs"),
                    "raster" => include_str!("standard/raster.rs"),
                    "safetensors" => include_str!("standard/safetensors.rs"),
                    "inference" => include_str!("standard/inference.rs"),
                    "random" => include_str!("standard/random.rs"),
                    _ => unreachable!(),
                };
                writeln!(out, "pub(crate) mod {name} {{\n{body}\n}}").unwrap();
            }
            out.push_str("}\n");
        }
        out.push_str(include_str!("compiled.rs.in"));
        let mut funcs = String::new();
        let mut methods = String::new();
        let mut owners = String::new();
        let mut lower = Lower {
            checked: self,
            locals: HashSet::new(),
        };
        for (i, f) in self.program.functions.iter().enumerate() {
            writeln!(funcs, "{:?}=>f{i}(a,d),", f.name.text).unwrap();
            lower.function(&mut out, &format!("f{i}"), f);
        }
        for e in &self.program.enums {
            for (v, _) in &e.variants {
                writeln!(owners, "{:?}=>{:?},", v.text, e.name.text).unwrap();
            }
        }
        for (i, imp) in self.program.impls.iter().enumerate() {
            for (j, f) in imp.methods.iter().enumerate() {
                let id = format!("m{i}_{j}");
                writeln!(
                    methods,
                    "({:?},{:?})=>{{a.insert(0,v);return {id}(a,d+1)}},",
                    imp.target.text, f.name.text
                )
                .unwrap();
                lower.function(&mut out, &id, f);
            }
        }
        writeln!(out,r#"
fn dispatch(n:&str,a:Vec<V>,d:usize)->V{{match n{{ {funcs} _=>unreachable!() }} }}
fn method(v:V,n:&str,mut a:Vec<V>,d:usize,s:Span)->V{{
 let owner=match &v{{ V::Record(t,..)=>t.as_str(), V::Variant(t,..)=>match t.as_str(){{ {owners} _=>"" }},_=>"" }};
 match (owner,n){{ {methods} _=>finish(Engine(d).builtin(v,n,a,s)) }}
}}
"#).unwrap();
        let Some(main) = main else { return out };
        out.push_str(
            r#"
fn fail(d: Diagnostic) -> ! {
    eprintln!(
        "{}:{}:{}: error[{}]: {}",
        d.span.file, d.span.start, d.span.end, d.code, d.message
    );
    std::process::exit(1)
}
"#,
        );
        writeln!(
            out,
            r#"#[unsafe(no_mangle)] pub extern "C" fn shiki_abi_version()->u32{{{}}}
fn main(){{dispatch({:?},vec![],0);}}"#,
            crate::ABI_VERSION,
            main
        )
        .unwrap();
        out
    }
}
impl Lower<'_> {
    fn bind(&mut self, n: &Name) -> String {
        if n.text != "_" {
            self.locals.insert(n.text.clone());
        }
        local(&n.text)
    }
    fn params(&mut self, params: &[(Name, Type)]) -> String {
        let mut s = String::new();
        for (i, (n, _)) in params.iter().enumerate() {
            writeln!(s, "let {}=args[{i}].clone();", self.bind(n)).unwrap();
        }
        s
    }
    fn function(&mut self, out: &mut String, id: &str, f: &Function) {
        self.locals.clear();
        writeln!(
            out,
            "fn {id}(args:Vec<V>,d:usize)->V{{enter(d,{:?});{}",
            f.name.span,
            self.params(&f.params)
        )
        .unwrap();
        for e in &f.requires {
            self.contract(out, e, "precondition")
        }
        if let Some(m) = &f.decreases {
            writeln!(
                out,
                "begin({id:?},finish((||->Result<V,Flow>{{Ok({})}})()).integer(),{:?});",
                self.expr(m),
                m.span
            )
            .unwrap();
        }
        writeln!(
            out,
            "let answer=finish((|| ->Result<V,Flow>{{ Ok({}) }})());",
            self.expr(&f.body)
        )
        .unwrap();
        if !f.ensures.is_empty() {
            self.locals.insert("result".into());
            writeln!(out, "let {}=answer.clone();", local("result")).unwrap();
        }
        for e in &f.ensures {
            self.contract(out, e, "postcondition")
        }
        if f.decreases.is_some() {
            out.push_str("end();");
        }
        writeln!(out, "answer}}").unwrap();
    }
    fn contract(&mut self, out: &mut String, e: &Expr, kind: &str) {
        writeln!(
            out,
            "guard(finish((||->Result<V,Flow>{{Ok({})}})()),\"SHK-R004\",\"{kind} failed\",{:?});",
            self.expr(e),
            e.span
        )
        .unwrap()
    }
    fn args(&mut self, args: &[Expr]) -> String {
        format!(
            "vec![{}]",
            args.iter()
                .map(|a| self.expr(a))
                .collect::<Vec<_>>()
                .join(",")
        )
    }
    fn opt(&mut self, e: Option<&Expr>) -> String {
        e.map_or_else(|| "UNIT".into(), |e| self.expr(e))
    }
    fn pattern(&mut self, p: &Pattern, v: &str, bindings: &mut String) -> String {
        match &p.kind {
            PatKind::Wild => "true".into(),
            PatKind::Bind(n) => {
                writeln!(bindings, "let {}=(*{v}).clone();", self.bind(n)).unwrap();
                "true".into()
            }
            PatKind::Lit(l) => format!("*{v}=={}", lit(l)),
            PatKind::Variant(n, ps) => {
                let mut check = format!("variant({v},{:?})", tag(&n.text));
                for (i, sub) in ps.iter().enumerate() {
                    let cond = self.pattern(sub, &format!("part({v},{i})"), bindings);
                    write!(check, "&&({cond})").unwrap();
                }
                check
            }
        }
    }
    fn stmt(&mut self, s: &Statement) -> String {
        match s {
            Statement::Bind(p, _, value) => {
                let rhs = self.expr(value);
                let mut bindings = String::new();
                self.pattern(p, "&unpacked", &mut bindings);
                format!("let unpacked={rhs};{bindings}")
            }
            Statement::Let { name, value, .. } => {
                let rhs = self.expr(value);
                format!("let mut {}={rhs};", self.bind(name))
            }
            Statement::Discard(e) => format!("let _={};", self.expr(e)),
            Statement::Assert(e) => format!(
                "guard({},\"SHK-R003\",\"assertion failed\",{:?});",
                self.expr(e),
                e.span
            ),
            Statement::Assign(n, index, op, rhs) => {
                let id = local(&n.text);
                let mut body = String::from("{");
                if let Some(i) = index {
                    write!(
                        body,
                        "let idx=({}).integer();let old=must({id}.at(idx,{:?})).clone();",
                        self.expr(i),
                        i.span
                    )
                    .unwrap();
                } else {
                    write!(body, "let old={id}.clone();").unwrap();
                }
                write!(body, "let rhs={};", self.expr(rhs)).unwrap();
                if op != "=" {
                    write!(
                        body,
                        "let rhs=must(old.binary({:?},rhs,{:?}));",
                        &op[..1],
                        n.span
                    )
                    .unwrap();
                }
                if let Some(i) = index {
                    write!(body, "update(&mut {id},idx,rhs,{:?});", i.span).unwrap();
                } else {
                    write!(body, "{id}=rhs;").unwrap();
                }
                body.push('}');
                body
            }
        }
    }
    fn expr(&mut self, e: &Expr) -> String {
        stacker::maybe_grow(512 * 1024, 2 * 1024 * 1024, || self.expression(e))
    }
    fn expression(&mut self, e: &Expr) -> String {
        use ExprKind::*;
        let s = e.span;
        match &e.kind {
            Construct(spec, v, csv) => {
                let target = match spec {
                    Numeric::Complex(_) => unreachable!("Complex uses a two-argument call"),
                    Numeric::Quantity(dim) => format!("Numeric::Quantity(Dimension({:?}))", dim.0),
                    Numeric::Tensor(dt, shape) => {
                        format!("Numeric::Tensor(Dtype::{dt:?},vec!{shape:?})")
                    }
                };
                format!(
                    "must(science::construct({target},{},{csv},{s:?}))",
                    self.expr(v)
                )
            }
            Lit(l) => lit(l),
            Var(n) if self.locals.contains(&n.text) => format!("{}.clone()", local(&n.text)),
            Var(n) => match n.text.as_str() {
                "Int.MIN" | "I64.MIN" => lit(&Literal::Int(i64::MIN)),
                "Int.MAX" | "I64.MAX" => lit(&Literal::Int(i64::MAX)),
                id if let Some(x) = self.checked.globals.fixed_limit(id) => {
                    lit(&Literal::Fixed(Box::new(x)))
                }
                id if self.checked.globals.functions.contains_key(id) => {
                    format!("V::NamedFn({id:?}.into())")
                }
                id => format!("must(V::variant({:?},vec![],{s:?}))", tag(id)),
            },
            Call(n, a) => {
                let args = self.args(a);
                let id = n.text.as_str();
                if let Some(schema) = self.checked.globals.codecs.get(&n.span) {
                    let shape = schema.source();
                    if crate::standard::is_format(id) {
                        return format!(
                            "must(standard::formats::convert(&{shape},{id:?},&{args}[0],{s:?}))"
                        );
                    }
                    return format!("must(({shape}).run({id:?},&{args}[0],{s:?}))");
                }
                match id {
                    _ if self.locals.contains(id) => format!(
                        "finish(Engine(d).apply(&{}.clone(),{args},{s:?}))",
                        local(id)
                    ),
                    _ if let Some(runtime) = crate::standard::runtime(id) => {
                        format!("must(standard::{runtime}::call({id:?},&{args},{s:?}))")
                    }
                    "Console.capture" | "Console.handle" => format!("with_console({args},d,{s:?})"),
                    "print" | "println" => format!("echo({args},{},d,{s:?})", id == "println"),
                    _ if self.checked.globals.complex_constructor(id) => {
                        format!("science::complex(&{args})")
                    }
                    "Map.new" => "V::Map(Default::default(),1)".into(),
                    "Set.new" => "V::Set(Default::default())".into(),
                    _ if self.checked.globals.functions.contains_key(id) => {
                        format!("dispatch({id:?},{args},d+1)")
                    }
                    _ => format!("must(V::variant({:?},{args},{s:?}))", tag(id)),
                }
            }
            Apply(f, a) => format!(
                "finish(Engine(d).apply(&({}),{},{s:?}))",
                self.expr(f),
                self.args(a)
            ),
            Closure(c) => {
                let saved = std::mem::take(&mut self.locals);
                let mut captures = String::new();
                let mut reads = String::new();
                let mut names: Vec<_> = self
                    .checked
                    .captures
                    .get(&s)
                    .into_iter()
                    .flatten()
                    .collect();
                names.sort();
                for n in names {
                    self.locals.insert(n.clone());
                    let id = local(n);
                    write!(captures, "({n:?}.into(),{id}.clone()),").unwrap();
                    write!(reads, "let {id}=cap[{n:?}].clone();").unwrap();
                }
                let params = self.params(&c.params);
                let body = self.expr(&c.body);
                self.locals = saved;
                format!(
                    "make_closure(Captures::from([{captures}]),Closure(|cap,args,d|{{{reads}{params}finish((||->Result<V,Flow>{{Ok({body})}})())}}),{s:?})"
                )
            }
            Array(items) => format!("must(V::array({},{s:?}))", self.args(items)),
            Index(a, i) => format!(
                "must(({}).at(({}).integer(),{:?})).clone()",
                self.expr(a),
                self.expr(i),
                i.span
            ),
            Method(v, n, a) => format!(
                "method({},{:?},{},d,{s:?})",
                self.expr(v),
                n.text,
                self.args(a)
            ),
            Struct(n, fields) | Validated(n, fields) => {
                let fs = fields
                    .iter()
                    .map(|(k, v)| format!("({:?}.into(),{})", k.text, self.expr(v)))
                    .collect::<Vec<_>>()
                    .join(",");
                format!("must(V::record({:?},[{fs}].into(),{s:?}))", n.text)
            }
            Field(v, n) => format!("field({},{:?})", self.expr(v), n.text),
            Unary(op, x) => format!("must(({}).unary({op:?},{s:?}))", self.expr(x)),
            Binary(op, l, r) if op == "&&" || op == "||" => format!(
                "V::Lit(Literal::Bool(({}).truth(){op}({}).truth()))",
                self.expr(l),
                self.expr(r)
            ),
            Binary(op, l, r) => format!(
                "must(({}).binary({op:?},{},{s:?}))",
                self.expr(l),
                self.expr(r)
            ),
            Block(stmts, tail) => {
                let saved = self.locals.clone();
                let mut code = String::from("{\n");
                for st in stmts {
                    writeln!(code, "{}", self.stmt(st)).unwrap();
                }
                write!(code, "{}}}", self.opt(tail.as_deref())).unwrap();
                self.locals = saved;
                code
            }
            If(c, y, n) => format!(
                "if ({}).truth(){{{}}}else{{{}}}",
                self.expr(c),
                self.expr(y),
                self.opt(n.as_deref())
            ),
            Break => "{break 'iteration true;UNIT}".into(),
            Continue => "{break 'iteration false;UNIT}".into(),
            While(c, spec, b) => {
                let mut inv = String::new();
                for e in &spec.invariants {
                    self.contract(&mut inv, e, "invariant");
                }
                let (mut before, mut after) = (String::new(), String::new());
                if let Some(m) = &spec.decreases {
                    let mval = self.expr(m);
                    before = format!("let old=decrease(({mval}).integer(),None,{:?});", m.span);
                    after = format!("decrease(({mval}).integer(),Some(old),{:?});", m.span);
                }
                format!(
                    "{{{inv}while ({}).truth(){{{before}let stop='iteration:{{let _={};false}};if stop{{break;}}{inv}{after}}} UNIT}}",
                    self.expr(c),
                    self.expr(b)
                )
            }
            For(p, items, spec, b) => {
                let items = self.expr(items);
                let saved = self.locals.clone();
                let mut bind = String::new();
                self.pattern(p, "&item", &mut bind);
                for e in &spec.invariants {
                    self.contract(&mut bind, e, "invariant");
                }
                if let Some(m) = &spec.decreases {
                    write!(
                        bind,
                        "prev=Some(decrease(({}).integer(),prev,{:?}));",
                        self.expr(m),
                        m.span
                    )
                    .unwrap();
                }
                let body = self.expr(b);
                self.locals = saved;
                format!(
                    "{{let mut prev:Option<i64>=None;let (p,_)=({items}).pipeline();Engine(d).traverse(&p,{s:?},|_,item|{{{bind}let stop='iteration:{{let _={body};false}};Ok(stop)}})?;UNIT}}"
                )
            }
            Match(v, arms) => {
                let mut body = format!("'choice:{{let item={};", self.expr(v));
                for arm in arms {
                    let saved = self.locals.clone();
                    let mut bind = String::new();
                    let check = self.pattern(&arm.pattern, "&item", &mut bind);
                    let guard = arm
                        .guard
                        .as_ref()
                        .map_or_else(|| "true".into(), |g| format!("({}).truth()", self.expr(g)));
                    write!(
                        body,
                        "if {check}{{{bind}if {guard}{{break 'choice {};}}}}",
                        self.expr(&arm.body)
                    )
                    .unwrap();
                    self.locals = saved;
                }
                body.push_str("unreachable!()}");
                body
            }
            Try(x) => format!(
                "{{let tmp={};if variant(&tmp,\"Err\")||variant(&tmp,\"None\"){{return Err(Flow::Return(tmp))}}part(&tmp,0).clone()}}",
                self.expr(x)
            ),
            Return(x) => format!(
                "{{return Err(Flow::Return({}));UNIT}}",
                self.opt(x.as_deref())
            ),
        }
    }
}

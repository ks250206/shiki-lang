//! Verified Core to the standalone Rust ABI (ADR 0270).
use super::{Checked, Lowered, direct::location, locate};
use crate::ir::{self, core::*, *};
use shiki_syntax::{Span, TUPLE};
use std::{collections::HashMap, fmt::Write};

impl Checked<'_> {
    /// Both standalone targets use the same ABI and Rust source. Target
    /// cfgs in the direct runtime select stack management and WASI exports.
    pub fn lower_core_rust(&self, table: &str, _wasi: bool) -> Result<Lowered, Unsupported> {
        let name = self.entry().map_err(|e| Unsupported {
            span: e.span,
            feature: "main signature",
        })?;
        let p = ir::lower_reachable(self, &[name])?;
        ir::core::check_portable_subset(&p)?;
        let verified = ir::verify(&p).map_err(|e| Unsupported {
            span: e[0].span,
            feature: "unverified Core IR",
        })?;
        let mut code = Emitter(&verified).emit(name)?;
        locate(&mut code, table, &self.program.shifted);
        Ok(Lowered {
            code,
            linked: None,
            optimize: true,
        })
    }
}

struct Emitter<'a>(&'a Verified<'a>);
fn list(items: impl Iterator<Item = String>) -> String {
    items.collect::<Vec<_>>().join(",")
}
fn tuple(items: impl Iterator<Item = String>) -> String {
    format!("({})", items.map(|x| format!("{x},")).collect::<String>())
}
fn aggregate_depth(children: impl Iterator<Item = String>) -> String {
    let parts = list(children.map(|x| format!("{x}.depth()")));
    format!("1+[{parts}].into_iter().max().unwrap_or(0usize)")
}
fn read(v: ValueId) -> String {
    format!("v{}.as_ref().unwrap().clone()", v.0)
}

// Bound stack growth independently of the ADT graph. Any edge to
// another ADT (including through a type parameter) keeps indirection.
fn inline(a: &Adt) -> bool {
    let small = |fs: &[Field]| {
        fs.len() <= 4
            && fs
                .iter()
                .all(|f| matches!(f.ty, IrTy::Int | IrTy::Bool | IrTy::Unit))
    };
    match &a.shape {
        Shape::Record(fs) => small(fs),
        Shape::Enum(vs) => vs.iter().all(|(_, fs)| small(fs)),
    }
}

impl Emitter<'_> {
    fn p(&self) -> &Program<Function> {
        self.0.program()
    }
    fn ty(&self, t: &IrTy) -> String {
        match t {
            IrTy::Unit | IrTy::Never => "()".into(),
            IrTy::Char => "char".into(),
            IrTy::F64 => unreachable!("checked portable subset"),
            IrTy::Int => "i64".into(),
            IrTy::Bool => "bool".into(),
            IrTy::String => "Rc<str>".into(),
            IrTy::StrView => "Text".into(),
            IrTy::Array(x) => format!("Cached<Rc<Vec<{}>>>", self.ty(x)),
            IrTy::Slice(x) => format!("Cached<Slice<{}>>", self.ty(x)),
            IrTy::Param(i) => format!("T{}", i.0),
            IrTy::Environment(f) => {
                tuple(self.p().functions[f.0].captures.iter().map(|x| self.ty(x)))
            }
            IrTy::Function(args, r, _) => self.fun(args.iter(), r),
            IrTy::Dyn(id, _) => format!("Cached<D{}>", id.0),
            IrTy::Adt(id, args) => {
                let name = &self.p().adts[id.0].item.name;
                let ts = args.iter().map(|x| self.ty(x));
                match name.as_str() {
                    TUPLE => tuple(ts),
                    "Option" | "Result" => format!("{name}<{}>", list(ts)),
                    _ if inline(&self.p().adts[id.0]) => format!("A{}<{}>", id.0, list(ts)),
                    _ => format!("Cached<Rc<A{}<{}>>>", id.0, list(ts)),
                }
            }
        }
    }
    fn fun<'a>(&self, args: impl Iterator<Item = &'a IrTy>, r: &IrTy) -> String {
        format!(
            "Cached<Fun<dyn Fn(usize,&'static str,{}) -> Run<{}>>>",
            list(args.map(|x| self.ty(x))),
            self.ty(r)
        )
    }
    fn emit(&self, name: &str) -> Result<String, Unsupported> {
        let p = self.p();
        let mut out = String::from(include_str!("direct.rs.in"));
        out.push_str(include_str!("xid.rs.in"));
        out.push_str(include_str!("core_rust.rs.in"));
        writeln!(
            out,
            "const FRAME_LIMIT:usize={};",
            shiki_syntax::MAX_BACKTRACE_FRAMES
        )
        .unwrap();
        for (i, a) in p.adts.iter().enumerate() {
            self.adt(&mut out, i, a)
        }
        for (i, _) in p.traits.iter().enumerate() {
            let mut methods = p
                .functions
                .iter()
                .filter_map(|f| {
                    f.declaration
                        .filter(|d| d.0.0 == i)
                        .map(|(_, k)| (k, &f.signature))
                })
                .collect::<Vec<_>>();
            methods.sort_by_key(|m| m.0);
            let fields = list(
                methods
                    .into_iter()
                    .map(|(_, s)| self.fun(s.params.iter().skip(1).map(|x| &x.ty), &s.result)),
            );
            writeln!(out, "#[derive(Clone)]struct D{i}(Rc<dyn Show>,{fields});impl Show for D{i}{{fn show(&self,f:&mut std::fmt::Formatter)->std::fmt::Result{{self.0.show(f)}} fn nested(&self,f:&mut std::fmt::Formatter)->std::fmt::Result{{self.0.nested(f)}}}}").unwrap();
        }
        let mut main = None;
        for (i, f) in p.functions.iter().enumerate() {
            if f.declaration.is_some() {
                continue;
            }
            if f.signature.item.name == name {
                if !matches!(f.signature.result, IrTy::Int | IrTy::Bool | IrTy::Unit) {
                    return Err(Unsupported {
                        span: f.signature.item.span,
                        feature: "main result",
                    });
                }
                main = Some(i)
            }
            self.function(&mut out, i, f)?;
        }
        let main = main.ok_or(Unsupported {
            span: Span::default(),
            feature: "missing main",
        })?;
        writeln!(out,"#[unsafe(no_mangle)] pub extern \"C\" fn shiki_abi_version()->u32{{{}}}\nfn main(){{big_stack(||if let Err(e)=f{main}(0){{e.report()}})}}",crate::ABI_VERSION).unwrap();
        Ok(out)
    }

    fn adt(&self, out: &mut String, i: usize, a: &Adt) {
        let name = a.item.name.as_str();
        if matches!(name, "Option" | "Result") {
            return;
        }
        let n = a.params.len();
        let ts = list((0..n).map(|j| format!("T{j}")));
        let bounds = list((0..n).map(|j| format!("T{j}:Show")));
        let mut show = String::new();
        let types = |fs: &[Field]| list(fs.iter().map(|x| self.ty(&x.ty)));
        let phantom = format!("std::marker::PhantomData<({ts})>");
        let derive = if inline(a) { "#[derive(Clone)]" } else { "" };
        let repr = if inline(a) {
            format!("A{i}<{ts}>")
        } else {
            format!("Rc<A{i}<{ts}>>")
        };
        if name == TUPLE || inline(a) {
            let depth_bounds = list((0..n).map(|j| format!("T{j}:Depth")));
            let (ty, depth) = if name == TUPLE {
                (
                    tuple((0..n).map(|j| format!("T{j}"))),
                    aggregate_depth((0..n).map(|j| format!("self.{j}"))),
                )
            } else {
                // Inline ADTs have only scalar fields.
                (repr.clone(), "1".into())
            };
            writeln!(
                out,
                "impl<{depth_bounds}> Depth for {ty}{{fn depth(&self)->usize{{{depth}}}}}"
            )
            .unwrap();
        }
        let rust = match &a.shape {
            Shape::Record(fs) => {
                let is_tuple = name == TUPLE;
                let title = if is_tuple {
                    ""
                } else {
                    shiki_syntax::variant_name(name)
                };
                let positional = is_tuple
                    || fs
                        .first()
                        .is_some_and(|x| matches!(x.item.name.as_str(), "0" | "@inner"));
                let mut order = (0..fs.len()).collect::<Vec<_>>();
                if !positional {
                    order.sort_by_key(|&j| &fs[j].item.name)
                }
                let open = if positional {
                    "("
                } else if fs.is_empty() {
                    " {"
                } else {
                    " { "
                };
                let close = if positional {
                    ")"
                } else if fs.is_empty() {
                    "}"
                } else {
                    " }"
                };
                write!(show, "f.write_str({:?})?;", format!("{title}{open}")).unwrap();
                for (k, j) in order.into_iter().enumerate() {
                    let mut prefix = if k == 0 { String::new() } else { ", ".into() };
                    if !positional {
                        write!(prefix, "{}: ", fs[j].item.name).unwrap()
                    }
                    write!(show, "f.write_str({prefix:?})?;self.{j}.nested(f)?;").unwrap()
                }
                write!(show, "f.write_str({close:?})").unwrap();
                if is_tuple {
                    tuple((0..n).map(|j| format!("T{j}")))
                } else {
                    writeln!(
                        out,
                        "{derive}struct A{i}<{ts}>({phantom_fields}{phantom});",
                        phantom_fields = fs
                            .iter()
                            .map(|x| format!("{},", self.ty(&x.ty)))
                            .collect::<String>()
                    )
                    .unwrap();
                    repr
                }
            }
            Shape::Enum(vs) => {
                write!(out, "{derive}enum A{i}<{ts}>{{Marker({phantom}),").unwrap();
                show.push_str(if inline(a) {
                    "match self{"
                } else {
                    "match self.as_ref(){"
                });
                for (j, (v, fs)) in vs.iter().enumerate() {
                    write!(out, "V{j}({}),", types(fs)).unwrap();
                    let pat = list((0..fs.len()).map(|k| format!("x{k}")));
                    let label = shiki_syntax::variant_name(&v.name);
                    write!(show, "A{i}::V{j}({pat})=>{{").unwrap();
                    if matches!(&fs[..],[Field{ty:IrTy::Adt(id,_),..}] if self.p().adts[id.0].item.name.rsplit("::").next().unwrap().contains('@'))
                    {
                        show.push_str("x0.show(f)},");
                        continue;
                    }
                    write!(show, "f.write_str({label:?})?;").unwrap();
                    for k in 0..fs.len() {
                        let sep = if k == 0 { "(" } else { ", " };
                        write!(show, "f.write_str({sep:?})?;x{k}.nested(f)?;").unwrap()
                    }
                    if !fs.is_empty() {
                        show.push_str("f.write_str(\")\")?;")
                    }
                    show.push_str("Ok(())},")
                }
                out.push_str("}\n");
                show.push_str("_=>unreachable!()}");
                repr
            }
        };
        writeln!(out,"impl<{bounds}> Show for {rust}{{fn show(&self,f:&mut std::fmt::Formatter)->std::fmt::Result{{{show}}}}}").unwrap()
    }
    fn function(&self, out: &mut String, i: usize, f: &Function) -> Result<(), Unsupported> {
        let sig = &f.signature;
        let args = list(
            f.blocks[0]
                .params
                .iter()
                .map(|d| format!("a{}:{}", d.id.0, self.ty(&d.ty))),
        );
        let ret = self.ty(&sig.result);
        let site = location(sig.item.span);
        writeln!(out,"fn f{i}(d:usize,{args})->Run<{ret}>{{let name={:?};if d>={limit}{{return Err(fault({site},\"SHK-R005\",\"call depth limit exceeded\").frame(name))}}enter(d,{site});",crate::types::display_name(&sig.item.name),limit=crate::CALL_DEPTH_LIMIT).unwrap();
        if sig.item.name == "std::bench::black_box" && f.blocks[0].params.len() == 1 {
            let id = f.blocks[0].params[0].id.0;
            writeln!(out, "let a{id}=std::hint::black_box(a{id});").unwrap();
        }
        // A typed slot starts empty unless it is an entry parameter. The
        // verifier proves dominance, including exceptional predecessors.
        let mut types = HashMap::new();
        for (b, block) in f.blocks.iter().enumerate() {
            for def in block
                .params
                .iter()
                .chain(block.instructions.iter().map(|x| &x.result))
            {
                types.insert(def.id, &def.ty);
                let id = def.id.0;
                let init = if b == 0 && block.params.iter().any(|p| p.id == def.id) {
                    format!("Some(a{id})")
                } else {
                    "None".into()
                };
                writeln!(out, "let mut v{id}:Option<{}>={init};", self.ty(&def.ty)).unwrap()
            }
        }
        out.push_str("let mut pc=0usize;let mut pending:Option<Box<Fault>>=None;loop{let mut handler:Option<usize>=None;\n");
        writeln!(out, "let step:Run<Option<{ret}>>=(||match pc{{").unwrap();
        let last = seq::last_uses(f);
        for (b, block) in f.blocks.iter().enumerate() {
            writeln!(out, "{b}=>{{handler={:?};", block.unwind.map(|h| h.0)).unwrap();
            for (k, instr) in block.instructions.iter().enumerate() {
                let expr = self.expression(instr, &types, &last[b][k])?;
                writeln!(out, "v{}=Some({expr});", instr.result.id.0).unwrap()
            }
            let term = block.terminator.as_ref().unwrap();
            // Destructuring assignment evaluates the complete RHS before
            // overwriting any parameter. Switch bindings come first.
            let edge = |e: &Edge, n: usize| {
                let args = tuple(
                    (0..n)
                        .map(|j| format!("Some(x{j}.clone())"))
                        .chain(e.args.iter().map(|&v| format!("Some({})", read(v)))),
                );
                let lhs = tuple(
                    f.blocks[e.target.0]
                        .params
                        .iter()
                        .map(|d| format!("v{}", d.id.0)),
                );
                format!("{{{lhs}={args};pc={};Ok(None)}}", e.target.0)
            };
            let exit = match &term.kind {
                Exit::Return(v) => format!("Ok(Some({}))", read(*v)),
                Exit::Jump(e) => edge(e, 0),
                // Core Rust takes unoptimized Core, which has no tail edge (ADR 0281).
                Exit::TailJump(_) => {
                    return Err(Unsupported {
                        span: term.span,
                        feature: "tail jump",
                    });
                }
                Exit::Branch {
                    condition,
                    then_,
                    else_,
                } => format!(
                    "if {}{}else{}",
                    read(*condition),
                    edge(then_, 0),
                    edge(else_, 0)
                ),
                Exit::Switch {
                    value,
                    cases,
                    default,
                } => {
                    let mut s = format!("match {}{{", self.scrutinee(types[value], *value));
                    for c in cases {
                        let (pat, n) = self.variant(types[value], c.variant, None);
                        write!(s, "{pat}=>{},", edge(&c.edge, n)).unwrap()
                    }
                    write!(
                        s,
                        "_=>{}}}",
                        default
                            .as_ref()
                            .map_or("unreachable!()".into(), |e| edge(e, 0))
                    )
                    .unwrap();
                    s
                }
                Exit::Trap { code, message } => {
                    format!("Err(fault({},{code:?},{message:?}))", location(term.span))
                }
                Exit::Unreachable => "unreachable!()".into(),
                Exit::Resume => "Err(pending.take().unwrap())".into(),
            };
            writeln!(out, "{exit}}},").unwrap()
        }
        // One fallible step per block. A handler that traps preserves
        // the original fault, including its innermost frame and call site.
        out.push_str("_=>unreachable!()})();match step{Ok(Some(x))=>return Ok(x),Ok(None)=>(),Err(e)=>{let e=pending.take().unwrap_or(e);if let Some(h)=handler{pending=Some(e);pc=h}else{return Err(e.frame(name))}}}}}\n");
        Ok(())
    }
    fn scrutinee(&self, t: &IrTy, v: ValueId) -> String {
        let IrTy::Adt(id, _) = t else { unreachable!() };
        if matches!(self.p().adts[id.0].item.name.as_str(), "Option" | "Result")
            || inline(&self.p().adts[id.0])
        {
            read(v)
        } else {
            format!("&**{}", read(v))
        }
    }
    fn variant(&self, t: &IrTy, v: VariantId, args: Option<String>) -> (String, usize) {
        let IrTy::Adt(id, _) = t else { unreachable!() };
        let adt = &self.p().adts[id.0];
        let Shape::Enum(vs) = &adt.shape else {
            unreachable!()
        };
        let (tag, fs) = &vs[v.0];
        let n = fs.len();
        let construct = args.is_some();
        let xs = args.unwrap_or_else(|| list((0..n).map(|j| format!("x{j}"))));
        let s = if matches!(adt.item.name.as_str(), "Option" | "Result") {
            if n == 0 {
                "None".into()
            } else {
                format!("{}({xs})", tag.name)
            }
        } else {
            let s = format!("A{}::V{}({xs})", id.0, v.0);
            if construct && !inline(adt) {
                format!("Rc::new({s})")
            } else {
                s
            }
        };
        (s, n)
    }
    fn adapter(&self, f: FnId, env: String, closure: bool, at: &str) -> String {
        let func = &self.p().functions[f.0];
        let n = func.signature.params.len() - 1;
        let xs = list((0..n).map(|j| format!("x{j}")));
        if closure && let Some(target) = func.item_target() {
            return format!(
                "Cached{{depth:1,data:Fun(Rc::new(move |d,_,{xs}|f{}(d,{xs})))}}",
                target.0
            );
        }
        // The environment is a compiler tuple, not an extra value level.
        let depth = if closure {
            aggregate_depth((0..func.captures.len()).map(|j| format!("env.{j}")))
        } else {
            "env.depth()".into()
        };
        let (site, guard) = if closure {
            (
                "at",
                format!(
                    "if d>={}{{return Err(fault(at,\"SHK-R005\",\"call depth limit exceeded\"))}}",
                    crate::CALL_DEPTH_LIMIT
                ),
            )
        } else {
            ("_", String::new())
        };
        format!(
            "{{let env={env};Cached{{depth:checked_depth({depth},{at})?,data:Fun(Rc::new(move |d,{site},{xs}|{{{guard}f{}(d,env.clone(),{xs})}}))}}}}",
            f.0
        )
    }
    fn expression(
        &self,
        instr: &Instruction,
        types: &HashMap<ValueId, &IrTy>,
        last: &[ValueId],
    ) -> Result<String, Unsupported> {
        use Op::*;
        let span = instr.result.span;
        let at = location(span);
        let ty = &instr.result.ty;
        let get = |v: &ValueId| read(*v);
        let args = |vs: &[ValueId]| list(vs.iter().map(get));
        let take = |v: &ValueId| {
            if last.contains(v) {
                format!("v{}.take().unwrap()", v.0)
            } else {
                get(v)
            }
        };
        let aggregate = |value: String, children: &[ValueId]| {
            if let IrTy::Adt(id, _) = ty {
                let adt = &self.p().adts[id.0];
                if inline(adt) || matches!(adt.item.name.as_str(), TUPLE | "Option" | "Result") {
                    return format!("checked_value({value},{at})?");
                }
            }
            let depth = aggregate_depth(
                children
                    .iter()
                    .map(|v| format!("v{}.as_ref().unwrap()", v.0)),
            );
            format!("Cached{{depth:checked_depth({depth},{at})?,data:{value}}}")
        };
        let binary = |a: &ValueId, b: &ValueId, op: &str| {
            format!("check({}.checked_{op}({}),{at})?", get(a), get(b))
        };
        Ok(match &instr.op {
            Literal(ir::Literal::Char(c)) => format!("char::from_u32({}).unwrap()", u32::from(*c)),
            Intrinsic(op, args) if op.xid_bit().is_some() => {
                format!("xid({}, {})", get(&args[0]), op.xid_bit().unwrap())
            }
            Handle(..) | Intrinsic(..) | Literal(ir::Literal::F64(_)) => {
                return Err(Unsupported {
                    span,
                    feature: "Core Rust operation",
                });
            }
            Literal(ir::Literal::Unit) => "()".into(),
            Literal(ir::Literal::Int(i)) => format!("{i}i64"),
            Literal(ir::Literal::Bool(b)) => b.to_string(),
            CheckedAdd(a, b) => binary(a, b, "add"),
            CheckedSub(a, b) => binary(a, b, "sub"),
            CheckedMul(a, b) => binary(a, b, "mul"),
            CheckedDiv(a, b) | CheckedRem(a, b) => {
                let op = if matches!(instr.op, CheckedDiv(..)) {
                    "div"
                } else {
                    "rem"
                };
                format!(
                    "{{if {}==0{{return Err(fault({at},\"SHK-R002\",\"division by zero\"))}}{}}}",
                    get(b),
                    binary(a, b, op)
                )
            }
            CheckedNeg(a) => format!("check({}.checked_neg(),{at})?", get(a)),
            Compare(c, a, b) => {
                let op = match c {
                    ir::core::Compare::Eq => "==",
                    ir::core::Compare::Ne => "!=",
                    ir::core::Compare::Lt => "<",
                    ir::core::Compare::Le => "<=",
                    ir::core::Compare::Gt => ">",
                    ir::core::Compare::Ge => ">=",
                };
                format!("{}{op}{}", get(a), get(b))
            }
            Not(a) => format!("!{}", get(a)),
            Call {
                target, args: vs, ..
            } => {
                let call = match target {
                    Callee::Direct(f) => format!("f{}(d+1,{})", f.0, args(vs)),
                    Callee::Closure(v) => format!("({}.0)(d+1,{at},{})", get(v), args(vs)),
                    Callee::Dyn { receiver, method } => format!(
                        "({}.{}.0)(d+1,{at},{})",
                        get(receiver),
                        1 + self.p().functions[method.0].declaration.unwrap().1,
                        args(vs)
                    ),
                };
                format!("{call}.map_err(|mut e|{{e.next={at};e}})?")
            }
            Perform(id, vs)
                if self.p().operations[id.0].item.name == "$dbg" && matches!(vs.len(), 1 | 2) =>
            {
                let parts = vs
                    .iter()
                    .map(|v| format!("Shown(&{})", get(v)))
                    .collect::<Vec<_>>()
                    .join(",");
                let fmt = "{}".repeat(vs.len());
                format!(
                    r#"if std::env::var("SHIKI_NO_DBG").as_deref()!=Ok("1"){{eprintln!("{fmt}",{parts})}}"#
                )
            }
            Perform(id, vs) => {
                let op = CONSOLE
                    .iter()
                    .position(|x| *x == self.p().operations[id.0].item.name)
                    .ok_or(Unsupported {
                        span,
                        feature: "host operation",
                    })?;
                format!("console({},{op},{at})?", args(vs))
            }
            Record(fs) => {
                let IrTy::Adt(id, _) = ty else { unreachable!() };
                let mut fields = fs.clone();
                fields.sort_by_key(|x| x.0);
                let xs = fields.iter().map(|x| get(&x.1));
                if self.p().adts[id.0].item.name == TUPLE {
                    aggregate(tuple(xs), &[])
                } else {
                    let value = format!(
                        "A{}{}",
                        id.0,
                        tuple(xs.chain(["std::marker::PhantomData".into()]))
                    );
                    if inline(&self.p().adts[id.0]) {
                        aggregate(value, &[])
                    } else {
                        aggregate(
                            format!("Rc::new({value})"),
                            &fields.iter().map(|x| x.1).collect::<Vec<_>>(),
                        )
                    }
                }
            }
            Field(v, j) | Capture(v, j) => format!("{}.{}.clone()", get(v), j.0),
            Variant(id, vs) => aggregate(self.variant(ty, *id, Some(args(vs))).0, vs),
            IsVariant(v, id) => format!(
                "matches!({},{})",
                self.scrutinee(types[v], *v),
                self.variant(types[v], *id, None).0
            ),
            Environment(_, vs) => tuple(vs.iter().map(get)),
            Closure(f, v) => self.adapter(*f, get(v), true, &at),
            MakeDyn { value, methods } => {
                let IrTy::Dyn(id, _) = ty else { unreachable!() };
                format!(
                    "Cached{{depth:checked_depth(v{}.as_ref().unwrap().depth(),{at})?,data:D{}(Rc::new({}),{})}}",
                    value.0,
                    id.0,
                    get(value),
                    list(
                        methods
                            .iter()
                            .map(|&f| self.adapter(f, get(value), false, &at))
                    )
                )
            }
            Array(vs) => aggregate(format!("Rc::new(vec![{}])", args(vs)), vs),
            Text(s) => format!("Rc::<str>::from({s:?})"),
            Length(v) if matches!(types[v], IrTy::String | IrTy::StrView) => {
                format!("{}.chars().count() as i64", get(v))
            }
            Length(v) | ByteLength(v) => format!("{}.len() as i64", get(v)),
            Index(v, i) => format!(
                "{{let a={};a[idx({},a.len(),{at})?].clone()}}",
                get(v),
                get(i)
            ),
            Update {
                source,
                index,
                value,
            } => format!(
                "{{let mut a={};let i=idx({},a.len(),{at})?;let x={};let data=a.deepen(&x,{at})?;data[i]=x;a}}",
                take(source),
                get(index),
                get(value)
            ),
            Push(v, x) => format!(
                "{{let mut a={};let x={};a.deepen(&x,{at})?.push(x);a}}",
                take(v),
                get(x)
            ),
            Concat(a, b) => format!(
                "Rc::<str>::from(format!(\"{{}}{{}}\",{},{}))",
                get(a),
                get(b)
            ),
            Own(v) if matches!(ty, IrTy::String) => format!("Rc::<str>::from(&*{})", get(v)),
            Own(v) => format!(
                "{{let s={};Cached{{depth:s.depth,data:Rc::new(s.to_vec())}}}}",
                get(v)
            ),
            View { source, start, end } => {
                let base = match types[source] {
                    IrTy::Slice(_) => "let base=s.1;let data=s.data.0;",
                    IrTy::Array(_) => "let base=0;let data=s.data;",
                    IrTy::StrView => "let base=s.1;let data=s.0;",
                    _ => "let base=0;let data=s;",
                };
                let body = if matches!(ty, IrTy::StrView) {
                    format!(
                        "let(a,b)=range(a,b,s.chars().count(),{at})?;let off=|i|s.char_indices().nth(i).map_or(s.len(),|x|x.0);let(a,b)=(off(a),off(b));{base}Text(data,base+a,base+b)"
                    )
                } else {
                    format!(
                        "let(a,b)=range(a,b,s.len(),{at})?;{base}Cached{{depth:s.depth,data:Slice(data,base+a,base+b)}}"
                    )
                };
                format!(
                    "{{let s={};let a={};let b={};{body}}}",
                    get(source),
                    get(start),
                    get(end)
                )
            }
        })
    }
}
